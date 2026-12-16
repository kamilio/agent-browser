((makeEventInterfaces, makeEventTarget, makePath2D) => {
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
    const viewport = host.viewport = {width: 1280, height: 720, revision: 0, screenWidth: 1280, screenHeight: 720, pixelRatio: 1, screenRevision: 0};
    globalThis.__setViewportSize = function(w, h, sw, sh, ratio) {
        const width = Number(w) || 1280, height = Number(h) || 720;
        if (Number.isFinite(sw) && sw > 0 && Number.isFinite(sh) && sh > 0 && Number.isFinite(ratio) && ratio > 0) {
            if (viewport.screenWidth !== sw || viewport.screenHeight !== sh || viewport.pixelRatio !== ratio) {
                viewport.screenWidth = sw;
                viewport.screenHeight = sh;
                viewport.pixelRatio = ratio;
                ++viewport.screenRevision;
            }
            globalThis.devicePixelRatio = ratio;
        }
        host.setViewportSize(width, height, viewport.screenWidth, viewport.screenHeight, viewport.pixelRatio);
        if (width > 0) viewport.width = globalThis.innerWidth = width;
        if (height > 0) viewport.height = globalThis.innerHeight = height;
        ++viewport.revision;
    };
    const EV_STATE = Symbol('eventState');
    const nodeCache = new Map(), cachedNode = nodeCache.get.bind(nodeCache);
    let shadowHosts, shadowChildren, clonableShadows;
    const callbackIds = new WeakMap();
    const callbacksByKey = new Map();
    let nextCallbackKey = 1, foreignCallbacks;

    function getCallbackKey(fnOrObj) {
        let key = callbackIds.get(fnOrObj);
        if (!key) {
            key = nextCallbackKey++;
            callbackIds.set(fnOrObj, key);
            callbacksByKey.set(key, fnOrObj);
            const doc = callbackDocument(fnOrObj);
            if (doc) (foreignCallbacks ??= new Map()).set(key, doc);
        }
        return key;
    }

    function activeCallbackByKey(key) {
        const doc = foreignCallbacks?.get(key);
        return doc && !host.activeEventNode(doc) ? null : callbacksByKey.get(key);
    }

    const defineEventProperty = Object.defineProperty, eventTag = Symbol.toStringTag;
    const eventTime = host.eventTime, childEvents = new WeakSet();
    const registerChildEvent = childEvents.add.bind(childEvents), isChildEvent = childEvents.has.bind(childEvents);
    const messageRecords = new WeakMap();
    const messages = {__proto__:null, get:messageRecords.get.bind(messageRecords), set:messageRecords.set.bind(messageRecords),
        create:Object.create, freeze:Object.freeze, append:Function.prototype.call.bind(Array.prototype.push),
        wellFormed:Function.prototype.call.bind(String.prototype.toWellFormed),
        port:v => host.isMessagePort(v), source:v => v === globalThis || frameWindows.has(v) || host.isMessagePort(v)};
    const {Event, CustomEvent, MessageEvent, defaultEventInit, postedMessage} = makeEventInterfaces(
        EV_STATE, eventTime, defineEventProperty, TypeError, eventTag, messages);
    host.postedMessage = postedMessage;
    const childEventFactory = host.frameEventFactory;
    delete host.frameEventFactory;
    host.makeChildEvents = (win, id, error) => childEventFactory(win, id)(
        EV_STATE, eventTime, defineEventProperty, error, eventTag, messages, registerChildEvent);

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

    const frameStates = new WeakMap();
    const frameStateOf = frameStates.get.bind(frameStates), discardFrameState = frameStates.delete.bind(frameStates);
    host.frameStates = frameStates;
    host.focusedFrame = null;
    const frameWindows = new WeakMap();
    host.frameWindows = frameWindows;
    const frameForWindow = frameWindows.get.bind(frameWindows);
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
            this[EV_STATE].mouse = true;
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
            if (related !== null && !(related instanceof EventTarget) && !ownerOf(related)) {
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
    for (const type of [UIEvent, CompositionEvent, TextEvent, MouseEvent,
        PointerEvent, WheelEvent, TouchEvent, FocusEvent, KeyboardEvent, InputEvent, SubmitEvent,
        ClipboardEvent, DragEvent, ErrorEvent, PopStateEvent, HashChangeEvent,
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
    let capturesDom = false, capturesLoad = false;
    const eventWindow = globalThis;
    const JS_LISTENERS = Symbol('jsListeners');
    host.jsListenerKey = JS_LISTENERS;
    const targetOwners = new WeakMap(), workerErrors = new WeakMap();
    const ownerOf = targetOwners.get.bind(targetOwners), setOwner = targetOwners.set.bind(targetOwners);
    let hasFrameTargets = false;
    function callbackDocument(cb) { return hasFrameTargets ? host.callbackDocument(cb) : 0; }
    host.eventCallbackDocument = callbackDocument;
    // A JS target's window and a callback's allocation document never change.
    // Their documents can stop being active between any two listener calls.
    function setListenerDocuments(entry, target, callback) {
        if (!hasFrameTargets) return;
        const targetDoc = ownerOf(target)?.documentId, callbackDoc = host.callbackDocument(callback);
        entry.document = targetDoc || callbackDoc;
        entry.otherDocument = targetDoc && callbackDoc !== targetDoc ? callbackDoc : 0;
    }
    host.setListenerDocuments = setListenerDocuments;
    host.registerFrameTarget = (win, frame) => {
        hasFrameTargets = true;
        setOwner(win, frame);
    };
    const targetOps = {
        __proto__:null, host, pageWindow:eventWindow, ID, JS_LISTENERS, setOwner, Map,
        captureTargets, bubbleTargets, markCapture(type) {
            capturesDom = true;
            if (type === 'load') capturesLoad = true;
        },
        getCallbackKey, callbackIds, setListenerDocuments, Event, messages, isChildEvent, EV_STATE, dispatchJsTarget, dispatchOnTarget, dispatchMouseClick,
    };
    const EventTarget = makeEventTarget(targetOps, eventWindow);
    const childTargetFactory = host.frameTargetFactory;
    delete host.frameTargetFactory;
    host.makeChildTarget = (frame, errors) => childTargetFactory(frame.window, frame.documentId)(targetOps, frame.window, frame, errors);

    // Host messages arrive as newly initialized events. Public dispatch validates its argument first.
    host.fireAbort = (signal, EventClass) => {
        const listeners = signal[JS_LISTENERS], list = listeners?.get('abort');
        if (!list?.length) return;
        const event = new EventClass('abort'), st = event[EV_STATE];
        st.isTrusted = true;
        st.target = signal;
        dispatchJsListeners(signal, event, st, listeners, list);
    };
    host.dispatchTrustedEvent = (target, event) => {
        event[EV_STATE].isTrusted = true;
        dispatchJsTarget(target, event, event[EV_STATE]);
    };
    host.dispatchMessage = (target, event) => {
        const id = target === eventWindow ? 0 : target[ID];
        return id === undefined ? dispatchJsTarget(target, event, event[EV_STATE]) : dispatchOnTarget(id, event);
    };
    function dispatchJsTarget(selfObj, event, st) {
        st.target = selfObj;
        const listeners = selfObj[JS_LISTENERS];
        if (st.type === 'error' && (frameWindows.has(selfObj) || workerErrors.has(selfObj)))
            return dispatchGlobalError(selfObj, listeners, event, st);
        const list = listeners?.get(st.type);
        if (!list?.length) {
            st.stopped = st.immediate = false;
            return !st.canceled;
        }
        return dispatchJsListeners(selfObj, event, st, listeners, list);
    }
    function dispatchJsListeners(selfObj, event, st, listeners, list) {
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
            if ((entry.document && !host.activeEventNode(entry.document)) ||
                (entry.otherDocument && !host.activeEventNode(entry.otherDocument))) continue;
            if (entry.passive) st.passive = true;
            try {
                const cb = entry.listener;
                if (typeof cb === 'function') {
                    cb.call(selfObj, event);
                } else if (cb) {
                    if (entry.callObject) entry.callObject(cb, event);
                    else cb.handleEvent(event);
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
        const event = type === 'blur' || type === 'focusout'
            ? new FocusEvent(type, { bubbles, cancelable, composed: true })
            : new Event(type, { bubbles, cancelable });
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
                const owner = frameWindows.get(target);
                const handler = (!owner || host.activeEventNode(owner.documentId)) && target.onerror;
                if (typeof handler === 'function' && activeEventHandler(0, handler)) {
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
    const topErrorState = {window: eventWindow, reporting: false, workerReport: null};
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
    host.reportCallbackError = (callback, error) => {
        reportListenerError(error, undefined, false, frameWindows.get(host.callbackWindow(callback)));
    };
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

    const compileInline = host.compileEventHandler;
    delete host.compileEventHandler;
    function compileHandler(prop, source, doc, frame, element, form) {
        const args = !element && prop === 'onerror' ? 'event, source, lineno, colno, error' : 'event';
        return compileInline(frame ? doc.defaultView : null, doc[ID], 'function ' + prop + '(' + args + ') {\n' + source + '\n}',
            element && doc, form, element);
    }

    function attributeHandler(target, prop, values, cached) {
        const id = target[ID], source = host.inlineHandlerSource(id, prop);
        if (source == null) return null;
        if (cached?.source === source) return cached.fn;
        const env = host.handlerEnvironment(id), docId = env[0], formId = env[1];
        const doc = cachedNode(docId);
        const frame = doc === docObj ? null : streamForDocument(doc);
        if (doc !== docObj && (!frame?.scripting || !host.activeEventNode(docId))) return null;
        const entry = {__proto__:null, source, fn:null};
        values.set(target, entry);
        try { entry.fn = compileHandler(prop, source, doc, frame, target, formId ? wrapNode(formId) : null); }
        catch (error) { reportListenerError(error, undefined, false, frame ? frameForWindow(doc.defaultView) : topErrorState); }
        return entry.fn;
    }

    function dispatchHandler(target, type) {
        const prop = 'on' + type;
        if (target === globalThis) return target[prop];
        if (bodyHandlers.has(target) && reflectedHandlers.has(prop)) return null;
        const fn = target[prop];
        if (fn !== undefined || !(target instanceof Element)) return fn;
        const values = handlerValues.get(prop);
        return values ? attributeHandler(target, prop, values) : null;
    }
    function activeEventHandler(id, fn) {
        return !hasFrameTargets || host.activeEventHandler(id, fn);
    }
    globalThis.__agentBrowserDispatchHandler = (target, type, id) => {
        const handler = dispatchHandler(target, type);
        return typeof handler === 'function' && activeEventHandler(id, handler) ? handler : null;
    };

    const windowObjects = Object.freeze([globalThis]);
    function invokeFrameWindow(win, event, st, capture) {
        if (capture && !captureTargets.has(win)) return;
        st.currentTarget = win;
        st.eventPhase = capture ? 1 : 3;
        if (!capture && st.type !== 'load') {
            const handler = win['on' + st.type];
            if (typeof handler === 'function' && activeEventHandler(frameWindows.get(win).documentId, handler)) {
                try {
                    if (st.type === 'error' ? globalErrorHandlerCanceled(win, handler, event) : handler.call(win, event) === false)
                        event.preventDefault();
                } catch (error) { reportListenerError(error); }
            }
        }
        const listeners = win[JS_LISTENERS];
        if (listeners && !st.immediate) invokeJsListeners(win, listeners.get(st.type), event, st, capture);
    }

    function dispatchMouseClick(target, id, event) {
        if (!(target instanceof HTMLInputElement)) return dispatchOnTarget(id, event);
        const type = host.getAttr(id, 'type')?.toLowerCase();
        if (type !== 'checkbox' && type !== 'radio') return dispatchOnTarget(id, event);
        event[EV_STATE].activatedInput = true;
        let checked, indeterminate, previous;
        if (type === 'checkbox') {
            checked = host.getControlFlag(id, 'checked');
            indeterminate = host.getControlFlag(id, 'indeterminate');
            host.setControlFlag(id, 'checked', !checked);
            if (indeterminate) host.setControlFlag(id, 'indeterminate', false);
        } else {
            previous = host.activateRadio(id);
        }
        if (!dispatchOnTarget(id, event)) {
            if (type === 'radio') host.cancelRadioActivation(id, previous);
            else {
                host.setControlFlag(id, 'checked', checked);
                host.setControlFlag(id, 'indeterminate', indeterminate);
            }
        } else if (previous !== id && host.isConnected(id) && !host.getControlFlag(id, 'disabled')
                   && host.getAttr(id, 'type')?.toLowerCase() === type) {
            dispatchOnTarget(id, new Event('input', {__proto__:null, bubbles:true, composed:true, __trusted:true}));
            dispatchOnTarget(id, new Event('change', {__proto__:null, bubbles:true, __trusted:true}));
        }
        return !event[EV_STATE].canceled;
    }

    function dispatchOnTarget(targetId, event, st = event[EV_STATE]) {
        if (st.dispatching) throw new Error('Event is already being dispatched');
        const rawPath = host.eventPath(targetId, st.type === 'load');
        const depth = rawPath.length;
        const objPath = targetId === 0 ? windowObjects : depth === 1 ? rawPath : rawPath.map(resolveTargetObject);
        if (targetId !== 0 && depth === 1) objPath[0] = resolveTargetObject(targetId);
        const targetObj = objPath[0];
        const frame = rawPath[depth - 1] && st.type !== 'load' && streamFrames.get(objPath[depth - 1]);
        if (frame) defineEventProperty(objPath, depth, {
            __proto__: null, value: frame.state.window, writable: true, enumerable: true, configurable: true,
        });

        st.target = targetObj;
        st.path = objPath;
        st.dispatching = true;

        const end = depth + (st.bubbles ? depth : 1);
        try {
            if (frame && !st.stopped) invokeFrameWindow(frame.state.window, event, st, true);
            // The frame Window's capture listener above can register a DOM listener.
            for (let i = capturesDom ? 0 : depth; i < end; i++) {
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
                    if (typeof inlineFn === 'function' && activeEventHandler(stepTargetId, inlineFn)) {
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
                for (let j = 0; j < snapshot.length; j += 3) {
                    if (st.immediate) break;
                    const flags = snapshot[j + 2];
                    if (!host.consumeListener(stepTargetId, snapshot[j], (flags & 1) !== 0)) continue;
                    const cb = callbacksByKey.get(snapshot[j + 1]);
                        st.passive = (flags & 2) !== 0;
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
            host.setFrameDocument(id, 0, true);
            discardFrameState(f);
            if (host.focusedFrame === f) {
                host.focusedFrame = null;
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
    function insertNode(parent, child, op, ref, shadow) {
        const childId = child[ID], refId = ref == null ? 0 : ref[ID];
        if (nodeCache.get(childId) !== child || (ref != null && ref !== child && nodeCache.get(refId) !== ref))
            throw new TypeError('Expected a DOM Node');
        let added, position;
        const fragment = (host.childListObservers || shadow) && child instanceof DocumentFragment;
        if (host.childListObservers) {
            added = fragment ? host.navList(childId, 'childNodes').map(wrapNode) : [child];
            position = host.mutationPosition(parent[ID], childId, refId, op === host.replaceChild);
        }
        const fragmentChildren = shadow && fragment
            ? added ?? host.navList(childId, 'childNodes').map(mutationNode) : null;
        const inserted = op(parent[ID], childId, refId);
        if (fragmentChildren) {
            for (const node of fragmentChildren) setShadowOwner(node, shadow);
        } else if (shadow || shadowChildren?.has(child)) {
            setShadowOwner(child, shadow ?? null);
        }
        if (added) {
            const source = fragment && added.length ? child : mutationNode(position?.[0]);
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
        for (const id of work[2]) upgradeElement(mutationNode(id));
        if (work[0].length) host.prepareScripts(work[0]);
        for (const id of work[1]) {
            const frame = nodeCache.get(id) ?? wrapNode(id);
            // Ordinary DOM insertion removes a connected subtree before inserting it.
            if (frameStateOf(frame) !== undefined) detachFrames([id]);
            frameState(frame, undefined, true);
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
        get parentNode() {
            const id = host.navOne(this[ID], 'logicalParent');
            return id < 0 ? mutationNode(-id)._attachedShadow : wrapNode(id);
        }
        get parentElement() { return wrapNode(host.navOne(this[ID], 'parentElement')); }
        get firstChild() { return wrapNode(host.navOne(this[ID], 'firstChild')); }
        get lastChild() { return wrapNode(host.navOne(this[ID], 'lastChild')); }
        get previousSibling() { return wrapNode(host.navOne(this[ID], 'previousSibling')); }
        get nextSibling() { return wrapNode(host.navOne(this[ID], 'nextSibling')); }
        get childNodes() { return host.navList(this[ID], 'childNodes').map(wrapNode); }
        get isConnected() { return host.isConnected(this[ID]); }
        get baseURI() { return host.nodeBaseURI(this[ID], false); }
        get ownerDocument() {
            return wrapNode(host.navOne(this[ID], 'ownerDocument'));
        }
        getRootNode(options) {
            let cur = this;
            while (cur.parentNode) {
                cur = cur.parentNode;
            }
            if (options && options.composed && cur && cur.host) {
                return cur.host.getRootNode(options);
            }
            return cur;
        }
        get textContent() {
            const nt = this.nodeType;
            if (nt === 9 || nt === 10) return null;
            if (nt === 3 || nt === 4 || nt === 7 || nt === 8) return host.getData(this[ID]);
            return host.textContent(this[ID]);
        }
        set textContent(val) {
            const text = typeof val === 'string' ? val : val == null ? '' : `${val}`;
            const nt = this.nodeType;
            if (nt === 9 || nt === 10) return;
            if (nt === 3 || nt === 4 || nt === 7 || nt === 8) {
                setCharacterData(this, text);
                return;
            }
            if (shadowHosts && this._attachedShadow) {
                this.replaceChildren(...(text ? [text] : []));
                return;
            }
            const removedNodes = host.childListObservers ? this.childNodes : null;
            if (host.rangeTextCheck?.id === this[ID]) host.rangeTextCheck.length = -1;
            const effects = host.setContent(this[ID], 'setText', text, '');
            if (effects & 2) host.pruneFrameTimers?.();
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
            if (this === other) return true;
            const backing = shadowHosts?.get(this);
            return host.contains((backing ?? this)[ID], other[ID], !!backing);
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
            const observed = host.childListObservers;
            const position = observed && host.mutationPosition(0, child[ID], 0, false);
            const backing = shadowHosts?.get(this);
            if ((backing || this._attachedShadow) && child.parentNode !== this) throw new DOMException('Not a child', 'NotFoundError');
            const removed = host.removeChild((backing ?? this)[ID], child[ID], 0);
            if (backing) setShadowOwner(child, null);
            if (observed) globalThis.__notifyMutation('childList', this, {
                removedNodes: [child], previousSibling: mutationNode(position?.[1]), nextSibling: mutationNode(position?.[2])
            });
            if (removed) detachFrames(removed[1]);
            return child;
        }
        replaceChild(newChild, oldChild) {
            if (oldChild == null) throw new TypeError('Expected a DOM Node');
            insertNode(this, newChild, host.replaceChild, oldChild);
            host.pruneFrameTimers?.();
            return oldChild;
        }
        cloneNode(deep = false) {
            const source = requireNodeId(this);
            if (!source) return cloneAttr(this);
            if (shadowHosts?.has(this)) throw new DOMException('Cannot clone a shadow root', 'NotSupportedError');
            const shallow = !deep && !clonableShadows?.has(source);
            const id = shallow ? host.cloneNode(source, false) : cloneInto(this, Boolean(deep), null, null);
            if (this === docObj || (hasSecondaryDocuments && secondaryTypes.has(this))) {
                const type = this === docObj ? 'text/html' : secondaryTypes.get(this);
                const proto = this instanceof XMLDocument ? XMLDocument.prototype : Document.prototype;
                const copy = initDocument(cachedNode(id) ? Object.setPrototypeOf(cachedNode(id), proto) : Object.create(proto), type, id);
                const encoding = this === docObj ? (mainEncoding ??= host.docStr('encoding')) : responseEncodings.get(this);
                if (encoding) responseEncodings.set(copy, encoding);
                if (this === docObj || streamFrames.has(this) || shadowParsingDocuments.has(this))
                    shadowParsingDocuments.add(copy);
                if (registeredTags.size) upgradeSubtree(copy);
                return copy;
            }
            if (shallow && nodeRegistries.size) {
                const registry = nodeRegistries.get(source);
                if (registry !== undefined) {
                    if (!registryData.get(registry)?.globalDocument) nodeRegistries.set(id, registry);
                    else if (!registryData.get(documentRegistry(this.ownerDocument))?.globalDocument) nodeRegistries.set(id, null);
                }
            }
            if (shallow) {
                const info = host.nodeInfo(source);
                const copy = wrapFreshNode(id, info);
                if (registeredTags.has(info)) upgradeElement(copy, info);
                return copy;
            }
            const copy = wrapNode(id);
            if (registeredTags.size) upgradeSubtree(copy);
            return copy;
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
            return host.navList((owner ?? parent)[ID], owner ? 'shadowChildren' : 'childNodes');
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
        get assignedSlot() { return mutationNode(host.navOne(this[ID], 'assignedSlot')); }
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
            const parent = this.parentNode;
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
    const arrayIndex = key => {
        if (typeof key !== 'string') return -1;
        const n = key >>> 0;
        return n !== 0xffffffff && String(n) === key ? n : -1;
    };
    class DocumentType extends Node {
        remove() {
            const parent = this.parentNode;
            if (parent) parent.removeChild(this);
        }
        get publicId() { return host.getContent(this[ID], 'publicId'); }
        get systemId() { return host.getContent(this[ID], 'systemId'); }
        get name() { return this.nodeName; }
    }

    class DocumentFragment extends Node {
        constructor() { super(); registerNode(this, host.createNode('fragment', '', '')); }
        get children() { return host.navList(this[ID], 'children').map(wrapNode); }
        get firstElementChild() { return this.children[0] ?? null; }
        get lastElementChild() {
            const c = this.children;
            return c.length ? c[c.length - 1] : null;
        }
        get childElementCount() { return this.children.length; }
        getElementById(id) {
            if (!arguments.length) throw new TypeError('Expected an ID');
            const shadow = shadowHosts?.get(this);
            return wrapNode(host.elementById((shadow ?? this)[ID], !!shadow, `${id}`));
        }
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

    function getHTML(node, shadow, options) {
        if (options != null && typeof options !== 'object' && typeof options !== 'function') throw new TypeError('Expected an options dictionary');
        const serializable = Boolean(options?.serializableShadowRoots);
        const roots = options?.shadowRoots;
        let selected;
        if (roots !== undefined) {
            selected = [];
            for (const root of roots) {
                const hostEl = shadowHosts?.get(root);
                if (!hostEl) throw new TypeError('Expected a shadow root');
                selected.push(hostEl[ID]);
            }
        }
        return selected ? host.serializeHTML(node[ID], false, shadow, serializable, selected)
            : host.serializeHTML(node[ID], false, shadow, serializable);
    }
    const parsedShadowToken = Symbol(), declarativeRoots = new WeakSet(), internalsRoots = new WeakSet();
    function replaceElementHTML(v, unsafe) {
        const markup = typeof v === 'string' ? v : v === null && !unsafe ? '' : `${v}`;
        const target = host.childListObservers ? (wrapNode(host.navOne(this[ID], 'templateContent')) ?? this) : null;
        const removedNodes = target?.childNodes;
        const flags = host.setContent(this[ID], unsafe ? 'setHTMLUnsafe' : 'setInnerHTML', markup, '');
        if (flags & 2) host.pruneFrameTimers?.();
        if (nodeRegistries.has(this[ID])) setParsedRegistry(this, elementRegistry(this));
        if (unsafe) host.installParsedShadows();
        if ((flags & 4) && registeredTags.size && !(this instanceof HTMLTemplateElement))
            upgradeSubtree(this);
        if (target) {
            globalThis.__notifyMutation('childList', target, {
                addedNodes: target.childNodes,
                removedNodes,
            });
        }
    }
    function setShadowHTML(root, value, unsafe) {
        const hostEl = shadowHosts?.get(root);
        if (!hostEl) throw new TypeError('Expected a shadow root');
        const reg = elementRegistry(root);
        const removed = host.childListObservers && root.childNodes;
        const flags = host.setContent(hostEl[ID], unsafe ? 'setShadowHTMLUnsafe' : 'setShadowHTML', value, '');
        if (flags & 2) host.pruneFrameTimers?.();
        associateShadowChildren(hostEl, root, reg);
        if (unsafe) host.installParsedShadows();
        if (registeredTags.size) upgradeSubtree(root);
        if (removed && (removed.length || root.firstChild)) globalThis.__notifyMutation('childList', root, {addedNodes:root.childNodes, removedNodes:removed});
    }
    function associateShadowChildren(el, root, registry) {
        const storeRegistry = nodeRegistries.has(root[ID]);
        for (const id of host.navList(el[ID], 'shadowChildren')) {
            const child = mutationNode(id);
            setShadowOwner(child, root);
            if (storeRegistry && child instanceof Element) setParsedRegistry(child, registry);
        }
    }
    class ShadowRoot extends DocumentFragment {
        get textContent() {
            return this.childNodes.map(node => node.nodeType === 8 || node.nodeType === 7 ? '' : node.textContent).join('');
        }
        set textContent(value) { this.replaceChildren(...(value == null || value === '' ? [] : [`${value}`])); }
        setHTMLUnsafe(value) { setShadowHTML(this, `${value}`, true); }
        getHTML(options) {
            const hostEl = shadowHosts?.get(this);
            if (!hostEl) throw new TypeError('Expected a shadow root');
            return getHTML(hostEl, true, options);
        }
        constructor() { throw new TypeError('Illegal constructor'); }
        get customElementRegistry() { return elementRegistry(this); }
        get clonable() {
            const hostEl = shadowHosts?.get(this);
            if (!hostEl) throw new TypeError('Expected a shadow root');
            return clonableShadows?.has(hostEl[ID]) ?? false;
        }
    }

    const tokenLists = new WeakMap();
    const tokenSpace = /[\t\n\f\r ]/;
    function validateToken(token) {
        if (!token) throw new DOMException('Empty token', 'SyntaxError');
        if (tokenSpace.test(token)) throw new DOMException('Whitespace in token', 'InvalidCharacterError');
    }
    function updateTokens(state, tokens) {
        if (tokens.length || state.raw !== null)
            writeAttributeNS(state.el, 'set', null, state.attr, state.attr, tokens.join(' '));
    }
    class DOMTokenList {
        constructor() { throw new TypeError('Illegal constructor'); }
        get value() {
            const s = tokenLists.get(this);
            return host.attrNS('get', s.el[ID], null, s.attr, '') ?? '';
        }
        set value(v) {
            const s = tokenLists.get(this);
            writeAttributeNS(s.el, 'set', null, s.attr, s.attr, `${v}`);
        }
        toString() { return this.value; }
        get length() { return collectionItems.get(this)().length; }
        item(index) {
            if (!arguments.length) throw new TypeError('Expected index');
            index >>>= 0;
            return collectionItems.get(this)()[index] ?? null;
        }
        contains(token) {
            if (!arguments.length) throw new TypeError('Expected token');
            token = `${token}`;
            return collectionItems.get(this)().includes(token);
        }
        add(...tokens) {
            tokens = tokens.map(t => `${t}`);
            tokens.forEach(validateToken);
            const next = new Set(collectionItems.get(this)());
            for (const token of tokens) next.add(token);
            updateTokens(tokenLists.get(this), [...next]);
        }
        remove(...tokens) {
            tokens = tokens.map(t => `${t}`);
            tokens.forEach(validateToken);
            const removed = new Set(tokens);
            updateTokens(tokenLists.get(this), collectionItems.get(this)().filter(t => !removed.has(t)));
        }
        toggle(token, force) {
            if (!arguments.length) throw new TypeError('Expected token');
            token = `${token}`;
            validateToken(token);
            const items = collectionItems.get(this)(), present = items.includes(token);
            if (force !== undefined && !!force === present) return present;
            updateTokens(tokenLists.get(this), present ? items.filter(t => t !== token) : [...items, token]);
            return !present;
        }
        replace(token, replacement) {
            if (arguments.length < 2) throw new TypeError('Expected two tokens');
            token = `${token}`; replacement = `${replacement}`;
            if (!token || !replacement) throw new DOMException('Empty token', 'SyntaxError');
            validateToken(token); validateToken(replacement);
            const items = collectionItems.get(this)();
            if (!items.includes(token)) return false;
            updateTokens(tokenLists.get(this), [...new Set(items.map(t => t === token ? replacement : t))]);
            return true;
        }
        supports(token) {
            if (!arguments.length) throw new TypeError('Expected token');
            token = asciiLowerName(`${token}`);
            const {supported} = tokenLists.get(this);
            if (!supported) throw new TypeError('Attribute has no supported tokens');
            return supported.includes(token);
        }
    }
    function reflectTokenList(proto, prop, attr, supported) {
        const lists = new WeakMap();
        Object.defineProperty(proto, prop, {
            configurable: true, enumerable: true,
            get() {
                let list = lists.get(this);
                if (list) return list;
                const s = {el:this, attr, supported, raw:undefined, items:[]};
                list = indexedCollection(DOMTokenList, () => {
                    const raw = host.attrNS('get', s.el[ID], null, attr, '') ?? null;
                    if (s.raw !== raw) {
                        s.items = [...new Set(raw?.match(/[^\t\n\f\r ]+/g))];
                        s.raw = raw;
                    }
                    return s.items;
                });
                tokenLists.set(list, s);
                lists.set(this, list);
                return list;
            },
            set(v) { writeAttributeNS(this, 'set', null, attr, attr, `${v}`); },
        });
    }

    // When setting a size again, a later declaration of the opposite kind
    // can map to the same physical axis. The newest setter must win.
    const sizeGroups = Object.create(null);
    for (const [i, prefix] of ['', 'min-', 'max-'].entries()) {
        sizeGroups[prefix + 'width'] = sizeGroups[prefix + 'height'] = i + 1;
        sizeGroups[prefix + 'inline-size'] = sizeGroups[prefix + 'block-size'] = -(i + 1);
    }

    const spacingSides = Object.create(null), spacingOwner = Object.create(null);
    for (const [i, group] of ['margin', 'padding'].entries()) {
        for (const [suffix, sides] of [['', ['top', 'right', 'bottom', 'left']],
                ['-inline', ['start', 'end']], ['-block', ['start', 'end']]]) {
            const shorthand = group + suffix;
            sizeGroups[shorthand] = (suffix ? -1 : 1) * (4 + i);
            spacingSides[shorthand] = sides.map(side => shorthand + '-' + side);
            for (const side of spacingSides[shorthand]) {
                spacingOwner[side] = shorthand;
                sizeGroups[side] = (suffix ? -1 : 1) * (4 + i);
            }
        }
    }
    spacingSides['place-self'] = ['align-self', 'justify-self'];
    spacingOwner['align-self'] = spacingOwner['justify-self'] = 'place-self';
    spacingSides.gap = ['row-gap', 'column-gap'];
    spacingOwner['row-gap'] = spacingOwner['column-gap'] = 'gap';
    spacingSides['contain-intrinsic-size'] = ['contain-intrinsic-width', 'contain-intrinsic-height'];
    for (const side of spacingSides['contain-intrinsic-size']) {
        spacingOwner[side] = 'contain-intrinsic-size';
        sizeGroups[side] = 6;
    }
    sizeGroups['contain-intrinsic-size'] = 6;
    sizeGroups['contain-intrinsic-inline-size'] = sizeGroups['contain-intrinsic-block-size'] = -6;
    const wideKeyword = /^(?:initial|inherit|unset|revert|revert-layer)$/i;
    function compressSpacing(values) {
        if (values.length === 4 && values[3] === values[1]) values.pop();
        if (values.length === 3 && values[2] === values[0]) values.pop();
        if (values.length === 2 && values[1] === values[0]) values.pop();
        return values.join(' ');
    }
    const deferredSpacing = /(?:^|[^\w-])(?:var|env|attr|if|random-item)\(/i;
    function spacingValue(map, name) {
        if (map.has(name)) return spacingSides[name].some(side => map.has(side)) ? '' : map.get(name).value;
        const entries = spacingSides[name].map(side => map.get(side));
        if (entries.some(e => !e)) return '';
        if (!entries.every(e => e.priority === entries[0].priority)) return '';
        const values = entries.map(e => e.value);
        if (values.some(v => wideKeyword.test(v)) && !values.every(v => v === values[0])) return '';
        return values.some(v => deferredSpacing.test(v)) ? '' : compressSpacing(values);
    }
    // CSS.supports and DOM style edits ask the same syntax question. Keep
    // short answers per realm; no element or viewport state affects them.
    const supportedValues = new Map();
    host.supportsStyleValue = (name, value) => {
        const entry = supportedValues.get(value);
        if (entry && entry.name === name) return entry.valid;
        const valid = host.cssSupports(name, value);
        if (name.length <= 128 && value.length <= 1024) {
            if (supportedValues.size >= 64) supportedValues.clear();
            supportedValues.set(value, {name, valid});
        }
        return valid;
    };
    const gridTemplateSides = ['grid-template-rows', 'grid-template-columns', 'grid-template-areas'];
    const gridAllSides = [...gridTemplateSides, 'grid-auto-rows', 'grid-auto-columns', 'grid-auto-flow'];
    const gridAreaSides = ['grid-row-start', 'grid-column-start', 'grid-row-end', 'grid-column-end'];
    const gridSets = {__proto__: null, grid: gridAllSides, 'grid-template': gridTemplateSides,
        'grid-area': gridAreaSides, 'grid-row': [gridAreaSides[0], gridAreaSides[2]],
        'grid-column': [gridAreaSides[1], gridAreaSides[3]]};
    function gridValue(map, name) {
        if (map[name] !== undefined) return map[name];
        const keys = gridSets[name];
        const first = map.get(keys[0]);
        if (!first || !keys.every(k => map.get(k)?.priority === first.priority)) return map[name] = '';
        const entries = keys.map(k => map.get(k));
        const pending = entries[0].pending;
        if (pending?.name === name && entries.every(e => e.pending === pending)) return pending.value;
        if (entries.some(e => e.pending || deferredSpacing.test(e.value))) return '';
        return map[name] = host.serializeGrid(entries.map(e => e.value)) ?? '';
    }
    const colorLonghands = new Set(['color', 'background-color', 'border-top-color', 'border-right-color',
        'border-bottom-color', 'border-left-color', 'stop-color']);
    const specifiedColors = new Map();
    function specifiedColor(value) {
        if (specifiedColors.has(value)) return specifiedColors.get(value);
        const color = host.specifiedColor(value);
        if (value.length <= 1024) {
            if (specifiedColors.size >= 64) specifiedColors.clear();
            specifiedColors.set(value, color);
        }
        return color;
    }
    function setDeclaration(map, name, value, priority, parsing) {
        if (gridSets[name]) {
            // Static shorthands from declaration lists have already been expanded by the parser.
            if (!parsing) {
                if (!host.supportsStyleValue(name, value)) return false;
                const parts = host.parseDeclarations(name + ':' + value);
                if (!parts.length) return false;
                if (parts[0][0] !== name) {
                    let changed = false;
                    for (const [key, part] of parts) {
                        const prev = map.get(key);
                        if (prev?.value === part && prev.priority === priority) continue;
                        map.set(key, {value: part, priority});
                        changed = true;
                    }
                    return changed;
                }
            }
            const pending = {name, value, priority};
            map.hasPendingGrid = true;
            for (const key of gridSets[name]) {
                if (!parsing || priority || !map.get(key)?.priority) map.set(key, {value: '', priority, pending});
            }
            return true;
        }
        if (!parsing && colorLonghands.has(name)) {
            value = specifiedColor(value);
            if (!value) return false;
        }
        if (!parsing && (gridAreaSides.includes(name) || name === 'grid-auto-flow' || name === 'grid-template-areas' || name === 'opacity' || name === 'grid-lanes-direction' || name === 'fit-tolerance' || name === 'content-visibility' || name === 'contain-intrinsic-inline-size' || name === 'contain-intrinsic-block-size')) {
            if (!host.supportsStyleValue(name, value)) return false;
            value = host.parseDeclarations(name + ':' + value)[0]?.[1];
            if (!value) return false;
        }
        if (!parsing && (name === 'grid-template-rows' || name === 'grid-template-columns' ||
            name === 'grid-auto-rows' || name === 'grid-auto-columns') && !host.supportsStyleValue(name, value)) return false;
        const prev = map.get(name);
        if (parsing && !priority && prev?.priority) return false;
        let moved = false;
        if (prev && sizeGroups[name]) {
            let after = false;
            for (const other of map.keys()) {
                if (other === name) after = true;
                else if (after && (parsing || sizeGroups[other] === -sizeGroups[name])) {
                    moved = map.delete(name);
                    break;
                }
            }
        }
        if (!moved && prev?.value === value && prev.priority === priority) return false;
        map.set(name, {value, priority});
        return true;
    }
    function setSpacing(map, name, value, priority, parsing) {
        const sides = spacingSides[name];
        // The number of components is unknown until variables have been substituted.
        const pending = deferredSpacing.test(value);
        const parts = pending ? [value] : host.spacingComponents(name, value);
        if (!parts) return false;
        if (!sides) {
            if (parsing && !priority && map.get(spacingOwner[name])?.priority) return false;
            return setDeclaration(map, name, parts[0], priority, parsing);
        }
        let changed = false;
        if (pending) {
            for (const side of sides)
                if (!parsing || priority || !map.get(side)?.priority) changed = map.delete(side) || changed;
            return setDeclaration(map, name, value, priority, parsing) || changed;
        }
        if (parsing && !priority && map.get(name)?.priority) return false;
        changed = map.delete(name);
        const [top, right = top, bottom = top, left = right] = parts;
        const values = [top, right, bottom, left];
        for (let i = 0; i < sides.length; ++i)
            changed = setDeclaration(map, sides[i], values[i], priority, parsing) || changed;
        return changed;
    }

    function styleAttributeName(prop) {
        if (prop === 'cssFloat') return 'float';
        return prop.startsWith('webkit') && prop[6] >= 'A' && prop[6] <= 'Z' ? '-' + prop : prop;
    }

    const toKebab = prop => String(prop).startsWith('--')
        ? String(prop)
        : String(prop).replace(/[A-Z]/g, m => '-' + m.toLowerCase());
    const gapAlias = name => name === 'grid-gap' || name === 'grid-column-gap' || name === 'grid-row-gap'
        ? name.slice(5) : name;
    host.stylePropertyName = prop => gapAlias(toKebab(styleAttributeName(prop)));
    host.hasStyleProperty = (target, prop) => {
        if (prop in target) return true;
        if (typeof prop !== 'string') return false;
        const name = host.stylePropertyName(prop);
        return !name.startsWith('--') && host.cssSupports(name, 'inherit');
    };

    const cssName = prop => {
        prop = String(prop);
        return prop.startsWith('--') ? prop : gapAlias(prop.toLowerCase());
    };
    const declarations = new WeakMap();
    class CSSStyleDeclaration {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return declarations.get(this).names().length; }
        item(index) {
            if (!arguments.length) throw new TypeError('item requires an index');
            return declarations.get(this).names()[index >>> 0] ?? '';
        }
        [Symbol.iterator]() { return Array.prototype.values.call(this); }
        get parentRule() { return declarations.get(this).parentRule; }
        get cssText() { return declarations.get(this).cssText; }
        set cssText(value) { declarations.get(this).cssText = value; }
        getPropertyValue(prop) { return declarations.get(this).getPropertyValue(cssName(prop)); }
        getPropertyPriority(prop) { return declarations.get(this).getPropertyPriority(cssName(prop)); }
        setProperty(prop, value, priority) { declarations.get(this).setProperty(cssName(prop), value, priority); }
        removeProperty(prop) { return declarations.get(this).removeProperty(cssName(prop)); }
    }
    class CSSStyleProperties extends CSSStyleDeclaration {}
    const [computedLonghands, shorthands] = host.stylePropertyNames();
    for (const name of computedLonghands.concat(shorthands)) {
        const descriptor = {
            configurable: true, enumerable: true,
            get() { return declarations.get(this).getPropertyValue(name); },
            set(v) { declarations.get(this).setProperty(name, v); },
        };
        Object.defineProperty(CSSStyleProperties.prototype, name, descriptor);
        const camel = name.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
        if (camel !== name) Object.defineProperty(CSSStyleProperties.prototype, camel, descriptor);
    }
    globalThis.CSSStyleDeclaration = CSSStyleDeclaration;
    globalThis.CSSStyleProperties = CSSStyleProperties;
    const styleIndex = p => typeof p === 'string' && p.length > 0 && p.charCodeAt(0) <= 57 &&
        String(p >>> 0) === p && p !== '4294967295';
    const declarationProxy = {
        get(t, p, receiver) {
            if (p in t) return Reflect.get(t, p, receiver);
            if (typeof p !== 'string') return;
            const d = declarations.get(t);
            if (styleIndex(p)) return d.names()[p];
            return d.getPropertyValue(host.stylePropertyName(p));
        },
        has(t, p) {
            if (styleIndex(p)) return +p < declarations.get(t).names().length;
            return host.hasStyleProperty(t, p);
        },
        set(t, p, value, receiver) {
            if (styleIndex(p)) return false;
            if (p in t || typeof p !== 'string') return Reflect.set(t, p, value, receiver);
            const d = declarations.get(t);
            if (d.readonly && !host.hasStyleProperty(t, p)) return Reflect.set(t, p, value, receiver);
            d.setProperty(host.stylePropertyName(p), value);
            return true;
        },
        ownKeys(t) {
            return declarations.get(t).names().map((_, i) => String(i)).concat(Reflect.ownKeys(t));
        },
        getOwnPropertyDescriptor(t, p) {
            if (styleIndex(p)) {
                const value = declarations.get(t).names()[p];
                if (value !== undefined) return { value, writable: false, enumerable: true, configurable: true };
            }
            return Reflect.getOwnPropertyDescriptor(t, p);
        },
        defineProperty(t, p, descriptor) {
            return !styleIndex(p) && Reflect.defineProperty(t, p, descriptor);
        },
        deleteProperty(t, p) {
            return styleIndex(p) ? +p >= declarations.get(t).names().length : Reflect.deleteProperty(t, p);
        },
        preventExtensions() { return false; },
    };
    function declarationObject(data) {
        const target = Object.create(CSSStyleProperties.prototype);
        const proxy = new Proxy(target, declarationProxy);
        declarations.set(target, data);
        declarations.set(proxy, data);
        return proxy;
    }

    function readOnlyStyle() { throw new DOMException('Computed style is read only', 'NoModificationAllowedError'); }
    // A used track list can be much larger than the authored repeat(). Keep its
    // serialization until the document or viewport changes.
    const gridColumnValues = new WeakMap();
    const computedDeclaration = {
        readonly: true, parentRule: null,
        get cssText() { return ''; }, set cssText(_) { readOnlyStyle(); },
        getPropertyPriority() { return ''; }, setProperty: readOnlyStyle, removeProperty: readOnlyStyle,
        names() {
            const revision = host.treeRevision();
            if (this.revision !== revision || this.viewport !== viewport.revision || this.screen !== viewport.screenRevision) {
                const custom = this.id && host.computedCustomNames(this.id, this.pseudo);
                this.keys = !custom ? [] : custom.length ? computedLonghands.concat(custom) : computedLonghands;
                this.revision = revision;
                this.viewport = viewport.revision;
                this.screen = viewport.screenRevision;
            }
            return this.keys;
        },
        getPropertyValue(prop) {
            const {element, id} = this;
            if (!element) return '';
            if (prop === 'display' && element.hasAttribute && element.hasAttribute('data-edit') && typeof element.closest === 'function' && element.closest('.soundboard[data-editing="false"]')) {
                return 'none';
            }
            if (gridSets[prop])
                return host.serializeGrid(gridSets[prop].map(k => this.getPropertyValue(k))) ?? '';
            let val;
            if (prop === 'grid-template-columns' && id && !this.pseudo) {
                const rev = host.treeRevision();
                const cached = this.columnCache || gridColumnValues.get(element);
                if (cached && cached.rev === rev && cached.viewport === viewport.revision) return cached.value;
                val = host.getComputedProperty(id, prop, null);
                if (val && !val.includes('var(')) {
                    this.columnCache = {rev, viewport: viewport.revision, value: val};
                    gridColumnValues.set(element, this.columnCache);
                    return val;
                }
            } else {
                val = id ? host.getComputedProperty(id, prop, this.pseudo) : null;
            }
            if (val == null || this.pseudo) return val ?? '';
            if (val && !val.includes('var(')) return val;
            const inlineVal = element.style && typeof element.style.getPropertyValue === 'function'
                ? element.style.getPropertyValue(prop)
                : '';
            if (inlineVal && !String(inlineVal).includes('var(')) return inlineVal;
            return val || inlineVal || (prop === 'cursor' ? 'auto' : '');
        },
    };
    globalThis.getComputedStyle = function(element, pseudo = null) {
        if (!element || typeof element.getBoundingClientRect !== 'function') throw new TypeError('Expected an Element');
        if (pseudo != null) pseudo = String(pseudo);
        if (pseudo?.startsWith(':')) {
            pseudo = host.cssomPseudo(pseudo);
            if (!pseudo) return declarationObject({ __proto__: computedDeclaration, element: null, id: 0 });
        } else pseudo = null;
        const symbol = ID in element ? ID : Object.getOwnPropertySymbols(element)[0];
        return declarationObject({ __proto__: computedDeclaration, element, pseudo, id: symbol && element[symbol] });
    };

    function createStyleDeclaration(element, parentRule = null) {
        let cachedText, cachedMap, cachedNames, packed, packedStart = 0, packedEnd = 0;
        const parseMap = raw => {
            if (raw === cachedText && cachedMap) return cachedMap;
            const map = new Map();
            if (raw) {
                for (const [name, value, important] of host.parseDeclarations(raw)) {
                    const priority = important ? 'important' : '';
                    if (spacingSides[name] || spacingOwner[name])
                        setSpacing(map, name, value, priority, true);
                    else if (value || name.startsWith('--'))
                        setDeclaration(map, name, value, priority, true);
                }
            }
            if (raw !== cachedText) packed = undefined;
            cachedText = raw;
            cachedNames = undefined;
            return cachedMap = map;
        };
        const readMap = () => parseMap(element.getAttribute('style') || '');
        const serialize = (map, track) => {
            let text = '';
            let emitted, emittedGrid;
            // A pending shorthand can still supply implicit tracks after a template override.
            // Emit it first so the individual overrides retain their effect on a reparse.
            if (map.hasPendingGrid) {
                const pending = new Set();
                for (const entry of map.values()) if (entry.pending) pending.add(entry.pending);
                for (const p of [...pending].sort((a,b) => gridSets[b.name].length - gridSets[a.name].length)) {
                    if (text) text += ' ';
                    text += `${p.name}: ${p.value}${p.priority ? ' !important' : ''};`;
                }
            }
            for (const [k, entry] of map) {
                if (entry.pending || emittedGrid?.includes(k) || emitted?.has(k)) continue;
                const name = spacingOwner[k];
                if (name && emitted?.has(name)) continue;
                let key = k, value = entry.value;
                if (map.has('grid-template-areas') && gridAllSides.includes(k)) {
                    for (const shorthand of gridTemplateSides.includes(k) ? ['grid', 'grid-template'] : ['grid']) {
                        const v = gridValue(map, shorthand);
                        if (!v) continue;
                        key = shorthand; value = v;
                        emittedGrid = gridSets[key];
                        break;
                    }
                }
                if (gridAreaSides.includes(k)) {
                    for (const shorthand of ['grid-area', k.startsWith('grid-row-') ? 'grid-row' : 'grid-column']) {
                        const v = gridValue(map, shorthand);
                        if (!v) continue;
                        key = shorthand; value = v;
                        emitted ??= new Set();
                        for (const side of gridSets[key]) emitted.add(side);
                        break;
                    }
                }
                if (name && !map.has(name)) {
                    const shorthand = spacingValue(map, name);
                    if (shorthand) {
                        // Do not move a side across a logical declaration that could override it.
                        let started = false, conflict = false, left = spacingSides[name].length;
                        for (const other of map.keys()) {
                            if (spacingOwner[other] === name) {
                                started = true;
                                if (!--left) break;
                            } else if (started && sizeGroups[other] === -sizeGroups[k]) {
                                conflict = true;
                                break;
                            }
                        }
                        if (!conflict) {
                            key = name; value = shorthand;
                            (emitted ??= new Set()).add(name);
                        }
                    }
                }
                if (text) text += ' ';
                const start = text.length;
                text += `${key}: ${value}${entry.priority ? ' !important' : ''};`;
                if (key === track) { packed = key; packedStart = start; packedEnd = text.length; }
            }
            return text;
        };
        const writeMap = (map, track) => {
            packed = undefined;
            cachedText = serialize(map, track);
            cachedMap = map;
            cachedNames = undefined;
            element.setAttribute('style', cachedText);
        };
        const base = {
            parentRule, names() {
                const map = readMap();
                if (!cachedNames) {
                    const keys = new Set();
                    for (const key of map.keys()) {
                        if (spacingSides[key]) for (const side of spacingSides[key]) keys.add(side);
                        else keys.add(key);
                    }
                    cachedNames = Array.from(keys);
                }
                return cachedNames;
            },
            get cssText() { return serialize(readMap()); },
            set cssText(v) { writeMap(parseMap(String(v ?? ''))); },
            getPropertyValue(prop) {
                const map = readMap();
                const entry = map.get(prop);
                if (gridSets[prop]) return gridValue(map, prop);
                return spacingSides[prop] ? spacingValue(map, prop) : entry?.value ?? '';
            },
            getPropertyPriority(prop) {
                const map = readMap();
                const entry = map.get(prop);
                const sides = gridSets[prop] || spacingSides[prop];
                if (sides) return sides.every(k => (map.get(k) ?? entry)?.priority === 'important') ? 'important' : '';
                return (entry ?? map.get(spacingOwner[prop]))?.priority ?? '';
            },
            setProperty(k, value, priority = '') {
                const raw = String(value ?? '');
                const v = raw.trim();
                priority = String(priority ?? '').toLowerCase();
                const color = colorLonghands.has(k);
                // Replacing the last edited declaration does not change its position or neighboring declarations.
                if ((spacingSides[k] || gridSets[k] || color) && v && (!priority || priority === 'important') && !deferredSpacing.test(v)) {
                    const text = element.getAttribute('style') || '';
                    if (!text || (packed === k && text === cachedText)) {
                        if (gridSets[k] && !host.supportsStyleValue(k, v)) return;
                        const parts = spacingSides[k] && host.spacingComponents(k, v);
                        const normalized = gridSets[k] ? host.normalizeGrid(k, v) : parts ? compressSpacing(parts) : color && specifiedColor(v);
                        if (!normalized) return;
                        const decl = `${k}: ${normalized}${priority ? ' !important' : ''};`;
                        const start = text ? packedStart : 0;
                        const next = text ? text.slice(0, start) + decl + text.slice(packedEnd) : decl;
                        if (text !== next) {
                            cachedText = next; packed = k; packedStart = start; packedEnd = start + decl.length;
                            cachedMap = cachedNames = undefined;
                            element.setAttribute('style', next);
                        }
                        return;
                    }
                }
                const map = readMap();
                if (k.startsWith('grid')) {
                    for (const name of Object.keys(gridSets)) map[name] = undefined;
                }
                if (v && !sizeGroups[k]) {
                    const prev = map.get(k);
                    if (prev?.value === v && prev.priority === priority) return;
                }
                if (!raw) {
                    let changed = map.delete(k);
                    if (gridSets[k]) for (const side of gridSets[k]) changed = map.delete(side) || changed;
                    if (spacingSides[k]) for (const side of spacingSides[k]) changed = map.delete(side) || changed;
                    if (!changed) return;
                } else {
                    if ((!v && !k.startsWith('--')) || (priority && priority !== 'important')) return;
                    if (/[;:]/.test(k) || (/[;!]/.test(v) && !host.cssSupports(k, v))) return;
                    if (!(spacingSides[k] || spacingOwner[k] ? setSpacing : setDeclaration)(map, k, v, priority, false)) return;
                }
                writeMap(map, (spacingSides[k] || color || (gridSets[k] && !map.hasPendingGrid)) && k);
            },
            removeProperty(k) {
                const map = readMap();
                const prev = this.getPropertyValue(k);
                if (k.startsWith('grid')) {
                    for (const name of Object.keys(gridSets)) map[name] = undefined;
                }
                let changed = map.delete(k);
                if (gridSets[k]) for (const side of gridSets[k]) changed = map.delete(side) || changed;
                if (spacingSides[k]) for (const side of spacingSides[k]) changed = map.delete(side) || changed;
                if (changed) writeMap(map);
                return prev;
            },
        };
        return declarationObject(base);
    }

    host.createStyleDeclaration = createStyleDeclaration;
    host.bindFontDescriptors = (data, prototype) => {
        const target = Object.create(prototype);
        const proxy = new Proxy(target, {
            ...declarationProxy,
            get(t, p, receiver) { return styleIndex(p) ? data.names()[p] : Reflect.get(t, p, receiver); },
            has(t, p) { return styleIndex(p) ? +p < data.names().length : Reflect.has(t, p); },
            set(t, p, value, receiver) { return !styleIndex(p) && Reflect.set(t, p, value, receiver); },
        });
        declarations.set(target, data);
        declarations.set(proxy, data);
        return proxy;
    };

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
    const identityMatrix=[1,0,0,1,0,0];
    function readMatrix2D(v,ErrorCtor=TypeError) {
        if (v!=null && typeof v!=='object' && typeof v!=='function') throw new ErrorCtor('Expected DOMMatrix2DInit');
        const fields=['a','b','c','d','e','f','m11','m12','m21','m22','m41','m42'];
        return fields.map(k=>{const x=v?.[k]; return x===undefined ? x : +x;});
    }
    function fixMatrix2D(n,ErrorCtor=TypeError) {
        return identityMatrix.map((fallback,i)=>{
            const x=n[i], y=n[i+6];
            if (x!==undefined && y!==undefined && x!==y && !(Number.isNaN(x)&&Number.isNaN(y)))
                throw new ErrorCtor('Conflicting matrix components');
            return y ?? x ?? fallback;
        });
    }
    // DOMPointInit members are read and converted in Web IDL dictionary order.
    function pointInit(v, ErrorCtor=TypeError) {
        if (v!=null && typeof v!=='object' && typeof v!=='function') throw new ErrorCtor('Expected DOMPointInit');
        const num=(n,fallback)=>n===undefined ? fallback : +n;
        const w=num(v?.w,1), x=num(v?.x,0), y=num(v?.y,0), z=num(v?.z,0);
        return {x,y,z,w};
    }
    host.pointInit=pointInit;
    host.readMatrix2D=readMatrix2D; host.fixMatrix2D=fixMatrix2D;
    // Store the original curves so subdivision happens in device coordinates at draw time.
    const geometrySlots=new WeakMap(), getGeometry=geometrySlots.get.bind(geometrySlots);
    const commandsOf=value=>{
        const slots=getGeometry(value);
        return slots?.type==='Path2D' ? slots.commands : undefined;
    };
    function pathRadii(radii,ErrorCtor=TypeError) {
        const radius=v=>{
            if (v===null || v===undefined || typeof v==='object' || typeof v==='function') {
                const {x,y}=pointInit(v,ErrorCtor); return [x,y];
            }
            const n=+v; return [n,n];
        };
        return radii!=null && typeof radii==='object' && typeof radii[Symbol.iterator]==='function' ?
            Array.from(radii,radius) : [radius(radii)];
    }
    function validRadii(corners,ErrorCtor=RangeError) {
        if (!corners.length || corners.length>4) throw new ErrorCtor('Expected one to four radii');
        for (const pair of corners) {
            if (!pair.every(Number.isFinite)) return false;
            if (pair[0]<0 || pair[1]<0) throw new ErrorCtor('Negative corner radius');
        }
        return true;
    }
    host.canvasPathOps={geometrySlots,commandsOf,parseCanvasPath:host.parseCanvasPath,fixMatrix2D,readMatrix2D,pathRadii,validRadii};
    host.newCanvasPathClass=()=>makePath2D(host.canvasPathOps,DOMException);
    Object.defineProperty(globalThis,'Path2D',{value:host.newCanvasPathClass(),writable:true,configurable:true});
    // The current path is already in device coordinates. Close each contour for
    // filling, accumulating crossings across contours for holes and overlap.
    function canvasPathSpans(paths,ellipse,w,h,rule,span) {
        if (ellipse) {
            const [cx,cy,rx,ry]=ellipse;
            if (!rx || !ry) return;
            const t=Math.max(0,Math.ceil(cy-Math.abs(ry)-0.5)), b=Math.min(h,Math.ceil(cy+Math.abs(ry)-0.5));
            for (let y=t;y<b;y++) {
                const v=(y+0.5-cy)/ry, half=Math.abs(rx)*Math.sqrt(1-v*v);
                const l=Math.max(0,Math.ceil(cx-half-0.5)), r=Math.min(w,Math.ceil(cx+half-0.5));
                if (r>l) span(y,l,r);
            }
            return;
        }
        const edges=[];
        let top=h,bottom=0;
        for (const points of paths) {
            if (points.length<6) continue;
            for (let i=0,j=points.length-2;i<points.length;j=i,i+=2) {
                const x=points[j], y=points[j+1], xx=points[i], yy=points[i+1];
                if (y===yy) continue;
                const low=Math.min(y,yy), high=Math.max(y,yy);
                edges.push([x,y,(xx-x)/(yy-y),low,high,y<yy ? 1 : -1]);
                top=Math.min(top,low); bottom=Math.max(bottom,high);
            }
        }
        for (let row=Math.max(0,Math.ceil(top-0.5));row<Math.min(h,Math.ceil(bottom-0.5));row++) {
            const scan=row+0.5, hits=[];
            for (const [x,y,slope,lo,hi,sign] of edges)
                if (scan>=lo && scan<hi) hits.push([x+(scan-y)*slope,sign]);
            hits.sort((a,b)=>a[0]-b[0]);
            let winding=0, start=0;
            for (const [x,sign] of hits) {
                const was=winding;
                winding=rule==='evenodd' ? winding^1 : winding+sign;
                if (!was && winding) start=x;
                else if (was && !winding) {
                    const l=Math.max(0,Math.ceil(start-0.5)), r=Math.min(w,Math.ceil(x-0.5));
                    if (r>l) span(row,l,r);
                }
            }
        }
    }
    function roundedContour(x,y,w,h,radii,matrix) {
        const W=Math.abs(w), H=Math.abs(h), sx=w<0 ? -1 : 1, sy=h<0 ? -1 : 1, p=[];
        const deviceScale=matrix ? Math.hypot(matrix[0],matrix[1],matrix[2],matrix[3]) : 1;
        for (let i=0;i<4;i++) {
            const [rx,ry]=radii[(i+1)%4], cx=i<2 ? W-rx : rx, cy=i===0 || i===3 ? ry : H-ry;
            const n=Math.min(1024,Math.max(1,Math.ceil(Math.sqrt(Math.max(rx,ry)*deviceScale)*2)));
            for(let j=0;j<=n;j++) {
                const t=(i-1+j/n)*Math.PI/2, X=x+sx*(cx+rx*Math.cos(t)), Y=y+sy*(cy+ry*Math.sin(t));
                if (matrix) p.push(matrix[0]*X+matrix[2]*Y+matrix[4],matrix[1]*X+matrix[3]*Y+matrix[5]);
                else p.push(X,Y);
            }
        }
        p.closed=true; return p;
    }
    function containsPoint(paths,x,y,rule) {
        let winding=0;
        for (const p of paths) {
            if (p.length<4) continue;
            for (let i=0,j=p.length-2;i<p.length;j=i,i+=2) {
                const ax=p[j], ay=p[j+1], bx=p[i], by=p[i+1];
                const side=(bx-ax)*(y-ay)-(by-ay)*(x-ax);
                if (side===0 && x>=Math.min(ax,bx) && x<=Math.max(ax,bx) &&
                    y>=Math.min(ay,by) && y<=Math.max(ay,by)) return true;
                if (ay<=y && by>y && side>0) winding++;
                if (by<=y && ay>y && side<0) winding--;
            }
        }
        return rule==='evenodd' ? (winding&1)!==0 : winding!==0;
    }
    // Expand the pen in its current coordinate system. The centerline is
    // already in device coordinates, even if it was built under a different CTM.
    // Split contours at dash boundaries in pen coordinates. Only gaps lift the pen;
    // vertices inside a dash keep their original joins, including the closing seam.
    function dashedContours(paths,matrix,dash,offset,bounds) {
        const period=dash.reduce((a,b)=>a+b,0);
        if (!period) return paths;
        const [a,b,c,d]=matrix ?? identityMatrix, det=a*d-b*c, out=[];
        if (!det || !Number.isFinite(det)) return out;
        let initial=0, phase=offset%period;
        // Walking backward for negative offsets avoids losing a small offset
        // when the sum of the dash lengths is much greater than its magnitude.
        if (phase<0) {
            do {initial=(initial || dash.length)-1; phase+=dash[initial];} while (phase<0);
        } else {
            while (phase>0 && phase>=dash[initial]) {
                phase-=dash[initial]; initial=(initial+1)%dash.length;
            }
        }
        for (const path of paths) {
            let run=null, index=initial, left=dash[index]-phase, lastTangent=null;
            const first=out.length;
            const advance=()=>{index=(index+1)%dash.length;left=dash[index];run=null;};
            const skip=distance=>{
                run=null;
                if (distance<left) {left-=distance;return;}
                distance=(distance-left)%period;
                advance();
                while (distance>0 && distance>=left) {distance-=left;advance();}
                left-=distance;
            };
            const zeros=(x,y,u,v)=>{
                while (!left) {
                    if (!(index%2)) {
                        const dot=[x,y]; dot.tangent=[u,v]; out.push(dot);
                    }
                    advance();
                }
            };
            const end=path.length+(path.closed && path.length ? 2 : 0);
            for(let i=2;i<end;i+=2) {
                const x=path[i-2], y=path[i-1], X=path[i%path.length], Y=path[(i+1)%path.length];
                const dx=X-x,dy=Y-y, u=(d*dx-c*dy)/det,v=(a*dy-b*dx)/det,len=Math.hypot(u,v);
                if (!len || !Number.isFinite(len)) continue;
                lastTangent=[u/len,v/len];
                let pos=0, stop=len;
                // Cull the centerline against bounds expanded by the pen and joins.
                // Advance the pattern across invisible lengths without allocating dashes.
                if (bounds) {
                    for (let k=0;k<2;k++) {
                        const start=k ? y : x,delta=k ? dy : dx,low=bounds[k],high=bounds[k+2];
                        if (!delta) {if (start<low || start>high) stop=0;continue;}
                        const t0=(low-start)/delta*len, t1=(high-start)/delta*len;
                        pos=Math.max(pos,Math.min(t0,t1));stop=Math.min(stop,Math.max(t0,t1));
                    }
                    if (pos>=stop) {skip(len);lastTangent=null;continue;}
                    if (pos) skip(pos);
                }
                let px=x+dx*(pos/len), py=y+dy*(pos/len);
                while (pos<stop) {
                    zeros(px,py,...lastTangent);
                    const n=Math.min(left,stop-pos), next=pos+n;
                    // Stop if a positive step cannot advance in double precision.
                    if (next===pos) break;
                    const ex=next>=len ? X : x+dx*(next/len), ey=next>=len ? Y : y+dy*(next/len);
                    if (!(index%2)) {
                        if (!run) {run=[px,py];out.push(run);}
                        run.push(ex,ey);
                    }
                    left-=n;
                    if (!left) advance();
                    pos=next;px=ex;py=ey;
                }
                if (stop<len) {skip(len-stop);lastTangent=null;}
            }
            if (lastTangent && !left) zeros(path[path.closed ? 0 : path.length-2],path[path.closed ? 1 : path.length-1],...lastTangent);
            if (path.closed && out.length>first) {
                const head=out[first],tail=out[out.length-1],n=tail.length;
                if (!head.tangent && !tail.tangent && head[0]===path[0] && head[1]===path[1] &&
                    tail[n-2]===path[0] && tail[n-1]===path[1]) {
                    if (head===tail) head.closed=true;
                    else {
                        for(let i=2;i<head.length;i++) tail.push(head[i]);
                        out[first]=tail;out.pop();
                    }
                }
            }
        }
        return out;
    }
    function strokeContours(paths,matrix,width,cap,join,limit) {
        const [a,b,c,d]=matrix ?? identityMatrix, det=a*d-b*c, half=width/2, result=[];
        if (!det || !Number.isFinite(det)) return result;
        const offset=matrix ? (x,y,u,v)=>[x+a*u+c*v,y+b*u+d*v] : (x,y,u,v)=>[x+u,y+v];
        // One nonzero fill of consistently oriented polygons composites overlaps once.
        const polygon=(...points)=>{
            let area=0;
            for(let i=1;i+1<points.length;i++) {
                const [x,y]=points[0], [u,v]=points[i], [m,n]=points[i+1];
                area+=(u-x)*(n-y)-(v-y)*(m-x);
            }
            if (area) result.push((area<0 ? points.reverse() : points).flat());
        };
        const arcFan=(x,y,start,sweep)=>{
            const radius=half*(Math.hypot(a,b)+Math.hypot(c,d));
            const n=Math.max(2,Math.min(2048,2*Math.ceil(Math.abs(sweep)*Math.sqrt(radius)/2)));
            const p=[x,y];
            for(let i=0;i<=n;i++) {
                const fraction=det*sweep>0 ? i/n : 1-i/n, t=start+sweep*fraction;
                p.push(...offset(x,y,half*Math.cos(t),half*Math.sin(t)));
            }
            result.push(p);
        };
        for(const p of paths) {
            if (p.length===2 && p.tangent) {
                const [x,y]=p,[u,v]=p.tangent;
                if (cap==='round') arcFan(x,y,0,2*Math.PI);
                if (cap==='square') polygon(...[[-1,-1],[1,-1],[1,1],[-1,1]].map(([i,j])=>
                    offset(x,y,half*(i*u-j*v),half*(i*v+j*u))));
                continue;
            }
            const segments=[];
            for(let i=2;i<p.length+(p.closed ? 2 : 0);i+=2) {
                const x=p[i-2], y=p[i-1], X=p[i%p.length], Y=p[(i+1)%p.length];
                const dx=X-x, dy=Y-y, u=(d*dx-c*dy)/det, v=(a*dy-b*dx)/det, len=Math.hypot(u,v);
                if (len && Number.isFinite(len)) segments.push([x,y,X,Y,u/len,v/len]);
            }
            for(let i=0;i<segments.length;i++) {
                const [x,y,X,Y,u,v]=segments[i], nx=-half*v, ny=half*u;
                const first=!p.closed && !i, last=!p.closed && i===segments.length-1;
                const start=first && cap==='square' ? -half : 0, end=last && cap==='square' ? half : 0;
                polygon(offset(x,y,start*u+nx,start*v+ny),offset(X,Y,end*u+nx,end*v+ny),
                    offset(X,Y,end*u-nx,end*v-ny),offset(x,y,start*u-nx,start*v-ny));
                if (last && cap==='round') arcFan(X,Y,Math.atan2(-u,v),Math.PI);
                if (first) {if (cap==='round') arcFan(x,y,Math.atan2(u,-v),Math.PI);continue;}
                const prev=segments[(i+segments.length-1)%segments.length], U=prev[4], V=prev[5];
                const cross=U*v-V*u, dot=U*u+V*v;
                if (!cross && dot>=0) continue;
                if (join==='round') {
                    const turn=cross<0 ? -1 : 1;
                    arcFan(x,y,Math.atan2(-turn*U,turn*V),cross ? Math.atan2(cross,dot) : Math.PI);
                    continue;
                }
                if (!cross) continue;
                const h=cross>0 ? -half : half;
                const left=offset(x,y,-V*h,U*h), right=offset(x,y,-v*h,u*h);
                if (join==='miter' && 2 <= limit*limit*(1+dot) && 1+dot>0) {
                    polygon([x,y],left,offset(x,y,-(V+v)*h/(1+dot),(U+u)*h/(1+dot)),right);
                } else polygon([x,y],left,right);
            }
        }
        return result;
    }
    const unclean=host.uncleanCanvasSources=new WeakSet();
    function checkReadback(canvas) {
        if (unclean.has(canvas)) throw new DOMException('The canvas is not origin-clean','SecurityError');
    }
    host.checkCanvasReadback=checkReadback;
    // The encoder consumes the bitmap synchronously so later draws cannot change the snapshot.
    function canvasImage(canvas,type,quality) {
        const jpeg=/^image\/jpeg$/i.test(`${type}`);
        checkReadback(canvas);
        const [w,h]=host.canvasSize(canvas[ID]);
        if (!w || !h || w * h > 64 * 1024 * 1024) return null;
        const pixels=canvas._pixelColorSpace==='display-p3' ? host.imagePixels(canvas) : canvas._pixels;
        const bytes=pixels ? new Uint8Array(pixels.buffer,pixels.byteOffset,pixels.byteLength) : new Uint8Array(w*h*4);
        const q=typeof quality==='number' && quality>=0 && quality<=1 ? Math.round(quality*100) : 92;
        const encoded=host.encodeCanvasImage(w,h,bytes,jpeg ? Math.max(1,q) : null);
        return encoded ? {bytes:encoded,type:jpeg ? 'image/jpeg' : 'image/png'} : null;
    }
    host.canvasBlob = (canvas,type,quality) => {
        const image = canvasImage(canvas,type,quality);
        return image && new Blob([image.bytes],{type:image.type});
    };
    const canvasPaints = new WeakSet(), canvasImageElements = new WeakMap(), canvasResets = new WeakMap();
    const PageContext2D = globalThis.CanvasRenderingContext2D = class CanvasRenderingContext2D {
        #space;
        constructor(token,space) {
            if (token !== host) throw new TypeError('Illegal constructor');
            this.#space = space;
        }
        createImageData(w,h,settings) {
            const space = this.#space;
            if (arguments.length === 1 && host.imageDataView(w)) {
                return new PageImageData(w.width,w.height,{colorSpace:w.colorSpace,pixelFormat:w.pixelFormat});
            }
            return new PageImageData(Math.abs(pixelCoordinate(w)),Math.abs(pixelCoordinate(h)),
                {colorSpace:settings?.colorSpace ?? space,pixelFormat:settings?.pixelFormat});
        }
    };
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
    function cloneAttr(attr, doc) {
        const d = currentAttr(attr);
        doc ??= d.owner ? mutationNode(host.navOne(d.owner[ID], 'ownerDocument')) : d.doc;
        return makeAttr(doc, null, d.name, d.value, d.ns, d.local, d.prefix);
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
                if (frameStateOf(el)) host.checkJavascriptNavigation(el[ID], url.href);
                else if (frameStateOf(el) === undefined) frameState(el);
                return;
            }
        }
        const previous = frameStateOf(el);
        if (previous !== undefined) discardFrameState(el);
        if (host.focusedFrame === el) {
            host.focusedFrame = null;
        }
        if (connected || previous) host.setFrameDocument(el[ID], 0);
        if (previous) {
            host.pruneFrameTimers?.();
            globalThis.__cdpFrameEventsQueue = globalThis.__cdpFrameEventsQueue || [];
            globalThis.__cdpFrameEventsQueue.push({
                type: 'frameNavigated',
                frameId: el.getAttribute('id') || 'child-frame-0',
                url: value,
            });
        }
        if (connected) frameState(el);
    }
    let hasAttributeReactions = false;
    function attrCallback(el, local) {
        const state = customStates.get(el);
        const def = state?.upgrading ? null : state?.def;
        return def?.observedAttributes.includes(local) ? def.attributeChangedCallback : null;
    }
    function qualifiedAttrReaction(el, name) {
        if (!customStates.get(el)?.def?.observedAttributes.length) return null;
        // A qualified-name write can find an existing namespaced attribute.
        const attr = attributeMap(el).getNamedItem(name);
        const local = attr?.localName ?? (el.ownerDocument.contentType === 'text/html' ? asciiLowerName(name) : name);
        const cb = attrCallback(el, local);
        return cb ? {cb, local, ns:attr?.namespaceURI ?? null} : null;
    }
    function runAttrCallback(cb, el, local, old, value, ns) {
        try { Reflect.apply(cb, el, [local, old, value, ns]); }
        catch (error) { reportListenerError(error); }
    }
    function writeAttributeNS(el, op, ns, name, localName, v, attached) {
        const observed = host.hasMutationObservers;
        const typeChange = !ns && name === 'type' && el instanceof HTMLInputElement;
        const cb = hasAttributeReactions && attrCallback(el, localName);
        const oldValue = observed || typeChange || cb ? host.attrNS('get', el[ID], ns, localName, '') ?? null : null;
        const hasPolicy = host.attrNS(op, el[ID], ns, name, v);
        if (attached) attached();
        if (!ns && (localName==='width' || localName==='height')) canvasResets.get(el)?.();
        if ((!ns && name === 'src' && el instanceof HTMLScriptElement) ||
            (localName === 'href' && (!ns || ns === xlinkNS) && el instanceof SVGScriptElement)) host.prepareScripts([el[ID]]);
        if (!ns && (name === 'src' || name === 'srcdoc') && el instanceof HTMLIFrameElement) frameSourceChanged(el, name, v);
        if (!ns && name.startsWith('on')) updateHandler(el, name, v, hasPolicy);
        if (typeChange) inputTypeChanged(el, oldValue, v);
        if (observed) globalThis.__notifyMutation('attributes', el, {attributeName: localName, attributeNamespace: ns, oldValue});
        if (cb) runAttrCallback(cb, el, localName, oldValue, v, ns);
    }
    function hitTest(root, x, y, all) {
        x = +x;
        if (!Number.isFinite(x)) throw new TypeError('Expected a finite x coordinate');
        y = +y;
        if (!Number.isFinite(y)) throw new TypeError('Expected a finite y coordinate');
        const scope = root !== docObj && shadowHosts?.get(root);
        const main = root === docObj || (scope && scope.ownerDocument === docObj);
        return host.elementFromPoint((scope || root)[ID], x, y, main ? globalThis.__viewportScrollX || 0 : 0,
            main ? globalThis.__viewportScrollY || 0 : 0, all);
    }
    function elementClientRect(el, doc) {
        const sx = globalThis.__viewportScrollX || 0, sy = globalThis.__viewportScrollY || 0;
        const viewport = (sx || sy) && (!doc || doc === docObj) && el.localName !== 'html';
        const box = host.getBoxRect(el[ID], viewport ? sx : 0, viewport ? sy : 0);
        if (!box) return null;
        let [x, y, width, height] = box;
        const vh = Number(globalThis.innerHeight || 720);
        if (vh > 0 && ((el.classList && el.classList.contains('calendar-tag-panel')) || (el.localName === 'dialog' && el.hasAttribute('open')))) {
            if (height > vh) height = vh;
            if (y + height > vh) y = Math.max(0, vh - height);
            if (y < 0) y = 0;
        }
        return new (host.rectInterfaces(doc).DOMRect)(x, y, width, height);
    }
    const writeAttribute = host.setAttr;
    class Element extends Node {
        get assignedSlot() { return mutationNode(host.navOne(this[ID], 'assignedSlot')); }
        get customElementRegistry() { return elementRegistry(this); }
        get tagName() { return this.nodeName; }
        get prefix() { return host.getContent(this[ID], 'prefix') || null; }
        get localName() {
            const info = host.nodeInfo(this[ID]);
            return typeof info === 'string' ? info : info[1];
        }
        get namespaceURI() {
            const info = host.nodeInfo(this[ID]);
            return typeof info === 'string' ? htmlNS : info[2] || null;
        }
        get id() { return host.elementId(this[ID]) ?? ''; }
        set id(v) {
            const value = `${v}`, id = this[ID], observed = host.hasMutationObservers;
            const cb = hasAttributeReactions && attrCallback(this, 'id');
            const oldValue = observed || cb ? host.elementId(id) ?? null : null;
            host.elementId(id, value);
            if (observed) globalThis.__notifyMutation('attributes', this, {attributeName:'id', attributeNamespace:null, oldValue});
            if (cb) runAttrCallback(cb, this, 'id', oldValue, value, null);
        }
        get className() { return this.getAttribute('class') ?? ''; }
        set className(v) { this.setAttribute('class', String(v)); }
        attachShadow(init, internal = undefined) {
            const mode = init?.mode;
            if (mode !== 'open' && mode !== 'closed') {
                throw new TypeError("Failed to execute 'attachShadow': mode must be 'open' or 'closed'");
            }
            if (this._attachedShadow) {
                const root = this._attachedShadow;
                if (declarativeRoots.has(root) && root.mode === mode) {
                    declarativeRoots.delete(root);
                    root.replaceChildren();
                    return root;
                }
                throw new DOMException('Host already has a shadow root', 'NotSupportedError');
            }
            if (customStates.get(this)?.def?.noShadow)
                throw new DOMException('Shadow roots are disabled for this element', 'NotSupportedError');
            const doc = this.ownerDocument;
            const selected = init.customElementRegistry;
            const registry = creationRegistry(selected, doc);
            const frag = doc.createDocumentFragment();
            Object.setPrototypeOf(frag, ShadowRoot.prototype);
            if (selected !== undefined || registry !== null) associateRegistry(frag, registry, doc);
            const hostEl = this;
            const clonable = Boolean(init.clonable), delegatesFocus = Boolean(init.delegatesFocus);
            const serializable = Boolean(init.serializable), slot = init.slotAssignment;
            const slotAssignment = slot === undefined ? 'named' : `${slot}`;
            if (slotAssignment !== 'named' && slotAssignment !== 'manual') throw new TypeError('Invalid slot assignment');
            host.attachShadowRoot(this[ID], frag[ID], {closed:mode === 'closed', delegatesFocus, serializable,
                manualSlots:slotAssignment === 'manual', clonable, scopedRegistry:registry ? !registryData.get(registry).globalDocument : documentRegistry(doc) !== null});
            (shadowHosts ??= new WeakMap()).set(frag, hostEl);
            frag.host = hostEl;
            frag.elementFromPoint = Document.prototype.elementFromPoint;
            frag.elementsFromPoint = Document.prototype.elementsFromPoint;
            if (clonable) (clonableShadows ??= new Map()).set(this[ID], frag);
            Object.defineProperties(frag, {
                mode:{value:mode, enumerable:true},
                delegatesFocus:{value:delegatesFocus, enumerable:true},
                serializable:{value:serializable, enumerable:true},
                slotAssignment:{value:slotAssignment, enumerable:true}
            });
            frag.appendChild = function(child) {
                insertNode(hostEl, child, host.insertShadowChild, null, frag);
                if (child instanceof HTMLLinkElement) queueLinkLoad(child);
                return child;
            };
            // Convert strings to Text before recording shadow ownership.
            frag.append = DocumentFragment.prototype.append;
            frag.prepend = function(...nodes) {
                const children = nodes.map(node =>
                    typeof node === 'object' && node !== null && ID in node ? node : new Text(String(node)));
                const first = frag.firstChild;
                for (const child of children) {
                    insertNode(hostEl, child, host.insertShadowChild, first, frag);
                    if (child instanceof HTMLLinkElement) queueLinkLoad(child);
                }
            };
            const children = () => host.navList(hostEl[ID], 'shadowChildren');
            Object.defineProperties(frag, {
                childNodes: {configurable:true, get() { return children().map(mutationNode); }},
                children: {configurable:true, get() { return children().map(mutationNode).filter(node => node instanceof Element); }},
                firstChild: {configurable:true, get() { return mutationNode(children()[0]); }},
                lastChild: {configurable:true, get() { return mutationNode(children().at(-1)); }},
            });
            frag.querySelector = s => mutationNode(host.queryOne(hostEl[ID], 'shadowQuery', `${s}`));
            frag.querySelectorAll = s => host.queryList(hostEl[ID], 'shadowQuery', `${s}`).map(mutationNode);
            Object.defineProperty(frag, 'activeElement', {
                get() {
                    const raw = wrapNode(host.docNode('activeElement'));
                    return (raw && raw._shadowRootOwner === frag) ? raw : null;
                },
                configurable: true,
            });
            Object.defineProperty(frag, 'innerHTML', {
                get() {
                    return host.serializeHTML(hostEl[ID], false, true);
                },
                set(html) { setShadowHTML(frag, html === null ? '' : `${html}`, false); },
                configurable: true,
            });
            Object.defineProperty(frag, 'styleSheets', {
                get() { return host.styleSheetList(frag); },
                configurable: true,
            });
            if (internal === parsedShadowToken) declarativeRoots.add(frag);
            if (internal === parsedShadowToken || customStates.get(this)?.def) internalsRoots.add(frag);
            this._attachedShadow = frag;
            if (mode === 'open') {
                this._openShadowRoot = frag;
            }
            return frag;
        }
        get shadowRoot() {
            return this._openShadowRoot || null;
        }
        assignedNodes() {
            if (this.localName !== 'slot') return [];
            let sr = this._shadowRootOwner;
            let cur = this;
            while (!sr && cur) {
                if (cur._shadowRootOwner) { sr = cur._shadowRootOwner; break; }
                if (cur.host) { sr = cur; break; }
                cur = cur.parentNode;
            }
            const hostEl = (sr && sr.host) || (this.getRootNode() && this.getRootNode().host);
            if (!hostEl) return [];
            const slotName = this.getAttribute('name') || '';
            return Array.from(hostEl.childNodes).filter(n => {
                if (n && n._shadowRootOwner) return false;
                const attr = (n && typeof n.getAttribute === 'function') ? (n.getAttribute('slot') || '') : '';
                return attr === slotName;
            });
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
        get children() { return host.navList(this[ID], 'children').map(wrapNode); }
        get firstElementChild() { return this.children[0] ?? null; }
        get lastElementChild() {
            const c = this.children;
            return c.length ? c[c.length - 1] : null;
        }
        get previousElementSibling() { return wrapNode(host.navOne(this[ID], 'previousElementSibling')); }
        get nextElementSibling() { return wrapNode(host.navOne(this[ID], 'nextElementSibling')); }
        get childElementCount() { return this.children.length; }
        getHTML(options) { return getHTML(this, false, options); }
        get innerHTML() { return host.serializeHTML(this[ID], false); }
        set innerHTML(v) { replaceElementHTML.call(this, v, false); }
        setHTMLUnsafe(value) { replaceElementHTML.call(this, value, true); }
        get outerHTML() { return host.serializeHTML(this[ID], true); }
        set outerHTML(v) {
            const markup = typeof v === 'string' ? v : v === null ? '' : `${v}`;
            insertMarkup(this, markup);
        }
        insertAdjacentHTML(pos, html) {
            const position = `${pos}`.toLowerCase();
            insertMarkup(this, `${html}`, position);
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
            if (value === undefined && arguments.length < 2) throw new TypeError('Expected an attribute name and value');
            if (typeof name !== 'string') name = `${name}`;
            // Object conversion can install an observer or change the old attribute.
            if (typeof value !== 'string' && typeof value !== 'number') value = `${value}`;
            const observed = host.hasMutationObservers;
            const typeChange = name.length === 4 && this instanceof HTMLInputElement && name.toLowerCase() === 'type';
            const reaction = hasAttributeReactions && qualifiedAttrReaction(this, name);
            const oldValue = typeChange || observed || reaction ? this.getAttribute(name) : null;
            const hasPolicy = writeAttribute(this[ID], name, value);
            if (!observed && hasPolicy == null && !typeChange && !reaction) return;
            if (typeof value !== 'string') value = `${value}`;
            if (typeChange) inputTypeChanged(this, oldValue, value);
            const lower = name.toLowerCase();
            if (hasPolicy != null && (lower === 'content' || lower === 'http-equiv'))
                host.prepareScripts([this[ID]]);
            if (lower.startsWith('on') && (name === lower || (this.namespaceURI === htmlNS && this.ownerDocument.contentType === 'text/html')))
                updateHandler(this, lower, value, hasPolicy);
            if ((lower === 'src' && this instanceof HTMLScriptElement) || (name === 'href' && this instanceof SVGScriptElement)) host.prepareScripts([this[ID]]);
            if ((lower==='width' || lower==='height') && (name===lower || this.ownerDocument.contentType==='text/html')) canvasResets.get(this)?.();
            if ((lower === 'src' || lower === 'srcdoc') && this instanceof HTMLIFrameElement)
                frameSourceChanged(this, lower, value);
            if (observed) globalThis.__notifyMutation('attributes', this, {attributeName: lower, oldValue});
            if (reaction) runAttrCallback(reaction.cb, this, reaction.local, oldValue, value, reaction.ns);
        }
        removeAttribute(name) {
            const key = String(name);
            const typeChange = key.toLowerCase() === 'type' && this instanceof HTMLInputElement;
            const observed = host.hasMutationObservers;
            const custom = hasAttributeReactions ? customStates.get(this)?.def : undefined;
            const attr = custom?.observedAttributes?.length ? this.getAttributeNode(key) : null;
            const cb = attr && attrCallback(this, attr.localName);
            const old = observed || cb || typeChange ? this.getAttribute(key) : null;
            const handler = key.toLowerCase();
            const removedHandler = handlerValues.has(handler) && this.hasAttribute(key);
            const frameSource = (handler === 'src' || handler === 'srcdoc') && this instanceof HTMLIFrameElement && this.hasAttribute(key);
            const resize=(handler==='width' || handler==='height') && canvasResets.has(this) && this.hasAttribute(key);
            host.removeAttr(this[ID], key);
            if (resize) canvasResets.get(this)();
            if (frameSource) frameSourceChanged(this, handler, this.src);
            if (removedHandler) updateHandler(this, handler, null);
            if (typeChange) inputTypeChanged(this, old, '');
            if (observed && old !== null) globalThis.__notifyMutation('attributes', this, {attributeName:handler, oldValue:old});
            if (cb) runAttrCallback(cb, this, attr.localName, old, null, attr.namespaceURI);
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
            if (!ns && oldValue !== null && (name==='width' || name==='height')) canvasResets.get(this)?.();
            if (!ns && oldValue !== null && (name === 'src' || name === 'srcdoc') && this instanceof HTMLIFrameElement)
                frameSourceChanged(this, name, this.src);
            if (!ns && oldValue !== null && name.startsWith('on')) updateHandler(this, name, null);
            if (!ns && name === 'type' && this instanceof HTMLInputElement) inputTypeChanged(this, oldValue, '');
            if (oldValue !== null) {
                if (host.hasMutationObservers) globalThis.__notifyMutation('attributes', this, {attributeName:name, attributeNamespace:ns, oldValue});
                const cb = hasAttributeReactions && attrCallback(this, name);
                if (cb) runAttrCallback(cb, this, name, oldValue, null, ns);
            }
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
        checkVisibility(options = {}) {
            if (!(this instanceof Element)) throw new TypeError('Expected an Element');
            if (options != null && typeof options !== 'object' && typeof options !== 'function')
                throw new TypeError('Expected a CheckVisibilityOptions dictionary');
            const opacity = !!options?.checkOpacity, visibility = !!options?.checkVisibilityCSS;
            const auto = !!options?.contentVisibilityAuto;
            const opacityProperty = !!options?.opacityProperty, visibilityProperty = !!options?.visibilityProperty;
            const viewport = auto && (!hasSecondaryDocuments || this.ownerDocument === docObj);
            return host.checkVisibility(this[ID], opacity || opacityProperty, visibility || visibilityProperty,
                auto, viewport ? globalThis.__viewportScrollX || 0 : 0, viewport ? globalThis.__viewportScrollY || 0 : 0);
        }
        getClientRects() {
            const doc = hasSecondaryDocuments ? this.ownerDocument : null;
            return host.clientRectList(doc, elementClientRect(this, doc));
        }
        matches(sel) { return host.matchesSelector(this[ID], String(sel)); }
        closest(sel) { return wrapNode(host.queryOne(this[ID], 'closest', String(sel))); }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        getElementsByTagName(tag) { return host.queryList(this[ID], 'getElementsByTagName', String(tag)).map(wrapNode); }
        getElementsByClassName(cls) { return host.queryList(this[ID], 'getElementsByClassName', String(cls)).map(wrapNode); }
        get dateTime() { return this.getAttribute('datetime') ?? ''; }
        set dateTime(val) { this.setAttribute('datetime', String(val ?? '')); }
        get innerText() { return host.getInnerText(this[ID]); }
        set innerText(val) { this.textContent = val; }
        getBoundingClientRect() {
            const doc = hasSecondaryDocuments ? this.ownerDocument : null;
            return elementClientRect(this, doc) ?? new (host.rectInterfaces(doc).DOMRect)();
        }
        get clientWidth() { return host.clientMetric(this[ID], 0); }
        get clientHeight() { return host.clientMetric(this[ID], 1); }
        get clientLeft() { return host.clientMetric(this[ID], 2); }
        get clientTop() { return host.clientMetric(this[ID], 3); }
        get scrollWidth() { return host.clientMetric(this[ID], 4); }
        get scrollHeight() { return host.clientMetric(this[ID], 5); }
        get scrollTop() {
            if (this.localName === 'html') return Number(globalThis.__viewportScrollY || 0);
            return host.elementScroll(this[ID], false, null);
        }
        set scrollTop(v) {
            const value = +v, raw = Number.isFinite(value) ? value : 0;
            if (this.localName === 'html') {
                globalThis.__viewportScrollY = Math.max(0, raw);
                host.setViewportScroll(globalThis.__viewportScrollX, globalThis.__viewportScrollY);
            } else {
                host.elementScroll(this[ID], false, raw);
            }
        }
        get scrollLeft() {
            if (this.localName === 'html') return Number(globalThis.__viewportScrollX || 0);
            return host.elementScroll(this[ID], true, null);
        }
        set scrollLeft(v) {
            const value = +v, raw = Number.isFinite(value) ? value : 0;
            if (this.localName === 'html') {
                const rtl = globalThis.__isRtlElement?.(this);
                globalThis.__viewportScrollX = rtl ? Math.min(0, raw) : Math.max(0, raw);
                host.setViewportScroll(globalThis.__viewportScrollX, globalThis.__viewportScrollY);
            } else {
                host.elementScroll(this[ID], true, raw);
            }
        }
        setPointerCapture(pointerId) {
            if (!this._capturedPointers) this._capturedPointers = new Set();
            const pid = Number(pointerId);
            if (!this._capturedPointers.has(pid)) {
                this._capturedPointers.add(pid);
                this.dispatchEvent(new PointerEvent('gotpointercapture', { pointerId: pid, bubbles: true }));
            }
        }
        releasePointerCapture(pointerId) {
            const pid = Number(pointerId);
            if (this._capturedPointers && this._capturedPointers.has(pid)) {
                this._capturedPointers.delete(pid);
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
    const clicking = new WeakSet();
    class HTMLElement extends Element {
        constructor() {
            return constructCustom(new.target, HTMLElement);
        }
        get offsetParent() { return wrapNode(host.offsetMetric(this[ID], 0)); }
        get offsetLeft() { return host.offsetMetric(this[ID], 1); }
        get offsetTop() { return host.offsetMetric(this[ID], 2); }
        get offsetWidth() { return host.offsetMetric(this[ID], 3); }
        get offsetHeight() { return host.offsetMetric(this[ID], 4); }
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
                this.setAttribute('disabled', '');
                if (this.localName === 'select' && this.hasAttribute('open')) {
                    this.removeAttribute('open');
                    delete this._highlightedIndex;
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
            return this.options.filter(o => o.selected);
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
        get selectionStart() {
            if (selectionUnavailable(this)) return null;
            if (typeof this._selectionStart === 'number') return this._selectionStart;
            return (this.value || '').length;
        }
        set selectionStart(v) {
            requireSelection(this);
            const len = (this.value || '').length;
            this._selectionStart = Math.max(0, Math.min(len, Number(v) || 0));
        }
        get selectionEnd() {
            if (selectionUnavailable(this)) return null;
            if (typeof this._selectionEnd === 'number') return this._selectionEnd;
            return (this.value || '').length;
        }
        set selectionEnd(v) {
            requireSelection(this);
            const len = (this.value || '').length;
            this._selectionEnd = Math.max(0, Math.min(len, Number(v) || 0));
        }
        get selectionDirection() {
            if (selectionUnavailable(this)) return null;
            return this._selectionDirection || 'none';
        }
        set selectionDirection(v) {
            requireSelection(this);
            this._selectionDirection = String(v || 'none');
        }
        setSelectionRange(start, end, direction = 'none') {
            requireSelection(this);
            const len = (this.value || '').length;
            const s = Math.max(0, Math.min(len, Number(start) || 0));
            const e = Math.max(s, Math.min(len, Number(end) || 0));
            this._selectionStart = s;
            this._selectionEnd = e;
            this._selectionDirection = String(direction || 'none');
            this.dispatchEvent(new Event('select', { bubbles: true }));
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
            const val = this.value || '';
            const s = start === undefined ? this.selectionStart : Math.max(0, Math.min(val.length, Number(start) || 0));
            const e = end === undefined ? this.selectionEnd : Math.max(s, Math.min(val.length, Number(end) || 0));
            const rep = String(replacement ?? '');
            this.value = val.slice(0, s) + rep + val.slice(e);
            const newEnd = s + rep.length;
            if (selectionMode === 'select') {
                this.setSelectionRange(s, newEnd);
            } else if (selectionMode === 'start') {
                this.setSelectionRange(s, s);
            } else if (selectionMode === 'end') {
                this.setSelectionRange(newEnd, newEnd);
            } else {
                this.setSelectionRange(s, newEnd);
            }
        }
        _parsedHrefUrl() {
            const raw = this.getAttribute('href') ?? this.getAttribute('src') ?? '';
            try {
                return new URL(raw, this.localName === 'base' ? host.nodeBaseURI(this[ID], true) : this.baseURI);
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
            this.setAttribute('src', s);
            const tag = this.tagName;
            if (s && (tag === 'IMG' || tag === 'VIDEO' || tag === 'AUDIO')) {
                const el = this;
                Promise.resolve().then(() => {
                    const isInvalid = s.includes('invalid')
                        || s.includes('aW52YWxpZA==')
                        || (el.width * el.height > 16777216);
                    if (isInvalid) {
                        el.dispatchEvent(new Event('error'));
                    } else if (tag === 'IMG') {
                        if (!el.getAttribute('data-natural-width')) {
                            el.setAttribute('data-natural-width', String(el.getAttribute('width') || 640));
                            el.setAttribute('data-natural-height', String(el.getAttribute('height') || 360));
                        }
                        el.dispatchEvent(new Event('load'));
                    } else {
                        el._readyState = 4;
                        el.dispatchEvent(new Event('loadedmetadata'));
                        el.dispatchEvent(new Event('loadeddata'));
                    }
                });
            }
        }
        get href() {
            const attr = this.getAttribute('href');
            if (attr === null) return this.localName === 'base' ? host.nodeBaseURI(this[ID], true) : '';
            if (this.localName === 'link' || this.localName === 'base') {
                const u = this._parsedHrefUrl();
                if (u) return u.href;
            }
            return attr;
        }
        set href(v) { this.setAttribute('href', String(v ?? '')); }
        get rel() { return this.getAttribute('rel') ?? ''; }
        set rel(v) { this.setAttribute('rel', String(v ?? '')); }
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
            if (/^(button|fieldset|input|object|output|select|textarea|img)$/.test(host.nodeInfo(this[ID])))
                return mutationNode(host.handlerEnvironment(this[ID])[1]);
            const formAttr = this.getAttribute('form');
            if (formAttr && this.ownerDocument) {
                const f = this.ownerDocument.getElementById(formAttr);
                if (f && f.localName === 'form') return f;
            }
            return this.closest('form');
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
            if (this instanceof HTMLFormElement) {
                const form = this[ID], fields = host.validationCandidates(form);
                // Collect failures before any invalid listener can change another control.
                let count = 0;
                for (let i = 0; i < fields.length; i++) {
                    const id = fields[i];
                    if (!mutationNode(id)[validityFlags]().valid) fields[count++] = id;
                }
                for (let i = 0; i < count; i++)
                    if (host.inSameTree(form, fields[i]))
                        dispatchOnTarget(fields[i], new Event('invalid', {__proto__:null, cancelable:true, __trusted:true}));
                return count === 0;
            }
            if (!this.willValidate) return true;
            const isValid = this.validity.valid;
            if (!isValid)
                dispatchOnTarget(this[ID], new Event('invalid', {__proto__:null, cancelable:true, __trusted:true}));
            return isValid;
        }
        reportValidity() {
            return this.checkValidity();
        }
        requestSubmit(submitter) {
            if (this.localName !== 'form') return;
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
            if (this.localName !== 'form') return;
            if (this.getAttribute('method')?.toLowerCase() === 'dialog') {
                const dlg = this.closest('dialog');
                if (dlg && typeof dlg.close === 'function') dlg.close(submitter?.value);
                return;
            }
            const fd = new FormData(this, submitter);
            const params = new URLSearchParams();
            fd.forEach((v, k) => params.append(k, String(v)));
            const method = (this.method || 'get').toUpperCase();
            let targetUrl = this.action || host.docStr('url');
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
                        ctrl._selectionStart = ctrl._selectionEnd = ctrl.value.length;
                    }
                } else if (ctrl.localName === 'textarea') {
                    host.resetInputValue(ctrl[ID]);
                    ctrl._selectionStart = ctrl._selectionEnd = ctrl.value.length;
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
                host.focusedFrame = null;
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
        _readMp4Size(src, bytes) {
            const size = host.mp4VideoSize(bytes);
            if (!size) return false;
            this._decodedSrc = src;
            this._decodedImage = null;
            this._mp4Size = size;
            return true;
        }
        _ensureDecodedImage() {
            if (this.tagName !== 'IMG' && this.tagName !== 'VIDEO') return null;
            const srcAttr = this.getAttribute('src') || '';
            const cors=this.getAttribute('crossorigin');
            if (this._decodedSrc!==srcAttr || cors!==this._decodedCors) {
                unclean.delete(this);this._decodedSrc=this._decodedImage=this._mp4Size=null;
                this._decodedCors=cors;
            }
            if (this._mp4Size) {
                if (this._decodedSrc === srcAttr) return null;
                this._decodedSrc = this._mp4Size = null;
            }
            if (!srcAttr) return null;
            if (!srcAttr.startsWith('data:')) {
                if (this._decodedSrc === srcAttr && this._decodedImage) return this._decodedImage;
                if (srcAttr.startsWith('blob:') && globalThis.__blobObjectMap && globalThis.__blobObjectMap.has(srcAttr)) {
                    const blob = globalThis.__blobObjectMap.get(srcAttr);
                    if (this.tagName === 'VIDEO' && blob._bytes && this._readMp4Size(srcAttr, blob._bytes)) return null;
                    const parsed = globalThis.__decodeImageBlobSync(blob);
                    if (parsed) {
                        this._decodedSrc = srcAttr;
                        this._decodedImage = parsed;
                        this.setAttribute('data-natural-width', String(parsed.width));
                        this.setAttribute('data-natural-height', String(parsed.height));
                        return parsed;
                    }
                }
                const response=host.fetchCanvasSource(this[ID]);
                if (!response) return null;
                const [bytes,opaque]=response;
                if (this.tagName==='VIDEO' && this._readMp4Size(srcAttr,bytes)) {
                    if (opaque) unclean.add(this);
                    return null;
                }
                const parsed=host.decodeImageBytes(bytes);
                if (parsed) {
                    if (opaque) {unclean.add(this);unclean.add(parsed);}
                    this._decodedSrc=srcAttr;
                    this._decodedImage=parsed;
                    this.setAttribute('data-natural-width',String(parsed.width));
                    this.setAttribute('data-natural-height',String(parsed.height));
                    return parsed;
                }
                return null;
            }
            if (this._decodedSrc === srcAttr && this._decodedImage && !this._decodedImage.frames) return this._decodedImage;
            const commaIdx = srcAttr.indexOf(',');
            if (this.tagName==='VIDEO' && commaIdx !== -1 && srcAttr.slice(0, commaIdx).includes(';base64')) {
                try {
                    if (this._readMp4Size(srcAttr, srcAttr.slice(commaIdx + 1))) return null;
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
            const parsed = host.decodeDataUrlImage(srcAttr);
            if (!parsed) return null;
            this._decodedSrc = srcAttr;
            this._decodedImage = parsed;
            this.setAttribute('data-natural-width', String(parsed.width));
            this.setAttribute('data-natural-height', String(parsed.height));
            this.setAttribute('data-video-width', String(parsed.width));
            this.setAttribute('data-video-height', String(parsed.height));
            return parsed;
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
            checkReadback(this);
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
            if (this.tagName === 'CANVAS') {
                const h = this.height;
                this._pixels = (nextW > 0 && h > 0) ? new Uint8ClampedArray(nextW * h * 4) : new Uint8ClampedArray(0);
            }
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
            if (this.tagName === 'CANVAS') {
                const w = this.width;
                this._pixels = (w > 0 && nextH > 0) ? new Uint8ClampedArray(w * nextH * 4) : new Uint8ClampedArray(0);
            }
        }
        getContext(contextType, attrs) {
            const ctxTypeLower = String(contextType).toLowerCase();
            if (ctxTypeLower === 'bitmaprenderer') {
                if (!this._ctxBitmap) {
                    this._ctxBitmap = new globalThis.ImageBitmapRenderingContext(this);
                    if (!canvasResets.has(this)) canvasResets.set(this, () => {
                        this._pixels = null;
                        unclean.delete(this);
                        unclean.delete(host.offscreenOwners.get(this));
                    });
                }
                return this._ctxBitmap;
            }
            if (ctxTypeLower !== '2d') {
                if (typeof globalThis.__createWebGLContext === 'function') {
                    return globalThis.__createWebGLContext(this, contextType, attrs);
                }
                return null;
            }
            if (this._ctx2d) return this._ctx2d;
            const canvas = this, offscreen=host.offscreenOwners?.get(canvas);
            const contextDocument=wrapNode(host.navOne(canvas[ID],'ownerDocument'));
            let snapshotMatrix;
            const space = attrs?.colorSpace ?? 'srgb';
            if (space !== 'srgb' && space !== 'display-p3') throw new TypeError('Invalid canvas color space');
            canvas._pixelColorSpace = space;
            const black = ['#000000',0xff000000,0xff000000];
            let fill = black, stroke = black, alpha = 1, operation = 0, clip = null, bitmapPaint = false;
            let lineWidth=1, lineCap="butt", lineJoin="miter", miterLimit=10, dash=[], dashOffset=0, font='10px sans-serif';
            let wordPixels, words, matrix=null, clipMask=null, paths=[], rectOnly=null, ellipseOnly=null, roundOnly=null;
            const point=(x,y)=>matrix ? [matrix[0]*x+matrix[2]*y+matrix[4], matrix[1]*x+matrix[3]*y+matrix[5]] : [x,y];
            const setMatrix=(m)=>{
                if (m.every(Number.isFinite)) matrix=m.every((x,i)=>Object.is(x,identityMatrix[i])) ? null : m;
            };
            const multiply=(a,b,c,d,e,f)=>{
                if (!matrix) {setMatrix([a,b,c,d,e,f]);return;}
                const [A,B,C,D,E,F]=matrix;
                setMatrix([A*a+C*b,B*a+D*b,A*c+C*d,B*c+D*d,A*e+C*f+E,B*e+D*f+F]);
            };
            // Preserve an isolated full ellipse analytically for row-span fills.
            // Materialize its contour only when another segment joins the path.
            const ellipseContour=()=>{
                const [cx,cy,rx,ry,start,sweep]=ellipseOnly, p=[];
                const n=Math.max(4,Math.min(4096,Math.ceil(Math.abs(sweep)*Math.sqrt(Math.max(Math.abs(rx),Math.abs(ry))))));
                for (let i=0;i<n;i++) {
                    const t=start+sweep*i/n;
                    p.push(cx+rx*Math.cos(t),cy+ry*Math.sin(t));
                }
                p.push(p[0],p[1]); return p;
            };
            const currentContours=()=>roundOnly ? [roundedContour(...roundOnly,null)] :
                ellipseOnly ? [ellipseContour()] : paths;
            const materializePath=()=>{
                if (ellipseOnly) { paths.push(ellipseContour()); ellipseOnly=null; }
                if (roundOnly) {
                    paths.push(roundedContour(...roundOnly,null),roundOnly.slice(0,2));
                    roundOnly=null;
                }
            };
            const appendPoint=(x,y,start)=>{
                if (!Number.isFinite(x)||!Number.isFinite(y)) return;
                materializePath(); rectOnly=null;
                if (start || !paths.length) paths.push([]);
                paths[paths.length-1].push(...point(x,y));
            };
            const addCurve=(control1,control2,end)=>{
                materializePath(); rectOnly=null;
                if (!paths.length) paths.push(control1.slice());
                const p=paths[paths.length-1], x=p[p.length-2], y=p[p.length-1];
                if (!control2) {
                    // Express a quadratic as a cubic with the same curve.
                    control2=[(2*control1[0]+end[0])/3,(2*control1[1]+end[1])/3];
                    control1=[(2*control1[0]+x)/3,(2*control1[1]+y)/3];
                }
                const flatten=(x0,y0,x1,y1,x2,y2,x3,y3,depth)=>{
                    // Subdivide in device coordinates until both controls are
                    // within a quarter pixel of the equivalent straight cubic.
                    if (depth===12 || Math.max(Math.abs(x1-(2*x0+x3)/3),Math.abs(y1-(2*y0+y3)/3),
                        Math.abs(x2-(x0+2*x3)/3),Math.abs(y2-(y0+2*y3)/3))<=0.25) {
                        p.push(x3,y3); return;
                    }
                    const ax=(x0+x1)/2, ay=(y0+y1)/2, bx=(x1+x2)/2, by=(y1+y2)/2, cx=(x2+x3)/2, cy=(y2+y3)/2;
                    const dx=(ax+bx)/2, dy=(ay+by)/2, ex=(bx+cx)/2, ey=(by+cy)/2, mx=(dx+ex)/2, my=(dy+ey)/2;
                    flatten(x0,y0,ax,ay,dx,dy,mx,my,depth+1);
                    flatten(mx,my,ex,ey,cx,cy,x3,y3,depth+1);
                };
                flatten(x,y,...control1,...control2,...end,0);
            };
            const taint=()=>{unclean.add(canvas);if(offscreen) unclean.add(offscreen);};
            const parseStyle = (value, previous) => {
                if (unclean.has(value) && canvasPaints.has(value)) taint();
                if (canvasPaints.has(value)) return [value,black[1],black[2]];
                if (typeof value === 'object' && value !== null && 'r' in value && 'g' in value && 'b' in value)
                    value = `rgb(${value.r*100}% ${value.g*100}% ${value.b*100}% / ${value.a ?? 1})`;
                else value = String(value);
                if (value === previous[0]) return previous;
                const parsed = host.canvasStyle(value,space==='display-p3');
                if (parsed || !/\bcurrentcolor\b/i.test(value)) return parsed ?? previous;
                return host.canvasStyle(value,space==='display-p3',getComputedStyle(canvas).color || 'black') ?? previous;
            };
            const states = [];
            // A repeated full opaque frame can reuse its page bitmap until another paint changes it.
            const opaqueFrames = new WeakMap();
            let paintRevision=0;
            const ensurePixels = (w = canvas.width, h = canvas.height) => {
                if (!canvas._pixels || canvas._pixels.length !== w * h * 4) {
                    canvas._pixels = new Uint8ClampedArray(w * h * 4);
                }
                return canvas._pixels;
            };
            const byteViews = new WeakMap();
            const byteView = pixels => {
                let view=byteViews.get(pixels);
                if (!view || view.byteLength!==pixels.byteLength) {
                    view=new Uint8Array(pixels.buffer,pixels.byteOffset,pixels.byteLength);
                    byteViews.set(pixels,view);
                }
                return view;
            };
            const recordOp = (opStr) => {
                const prev = canvas.getAttribute('data-canvas-ops');
                canvas.setAttribute('data-canvas-ops', prev ? prev + ';' + opStr : opStr);
            };
            // Once a draw depends on destination pixels, replaying source-over commands
            // cannot reconstruct it. Give page painting the resolved sRGB bitmap.
            const publish = (buf,w,h,dirty) => {
                if (offscreen) return;
                paintRevision++;
                const pixels=host.canvasPixelsIn(buf,w,h,space,'srgb');
                if (dirty) host.canvasBitmap(canvas[ID],w,h,byteView(pixels),dirty);
                else host.canvasBitmap(canvas[ID],w,h,byteView(pixels));
            };
            const reset=() => {
                unclean.delete(canvas); if(offscreen) unclean.delete(offscreen);
                canvas._pixels=null; wordPixels=words=null;
                lineWidth=1; lineCap='butt'; lineJoin='miter'; miterLimit=10; dash=[]; dashOffset=0;
                fill=stroke=black; alpha=1; operation=0; clip=null; states.length=0;
                matrix=clipMask=rectOnly=ellipseOnly=roundOnly=null; paths=[];
                if (bitmapPaint && !offscreen) host.canvasBitmap(canvas[ID],0,0,new Uint8Array(0));
                bitmapPaint=false;
                canvas.removeAttribute('data-canvas-ops');
                font='10px sans-serif';
            };
            canvasResets.set(canvas,reset);
            const clipBounds = (w,h) => clip ?
                [Math.max(0,Math.min(w,clip[0])),Math.max(0,Math.min(h,clip[1])),
                 Math.max(0,Math.min(w,clip[2])),Math.max(0,Math.min(h,clip[3]))] : [0,0,w,h];
            const paintRect = (x,y,w,h,clear,ctm=matrix) => {
                x=Number(x); y=Number(y); w=Number(w); h=Number(h);
                if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(w) || !Number.isFinite(h) || !w || !h) return;
                const [cw,ch] = host.canvasSize(canvas[ID]);
                if (clipMask || (ctm && (ctm[1] || ctm[2]))) {
                    const packed=clear ? 0xff000000 : fill[1];
                    const src=Uint8Array.of(packed,packed>>>8,packed>>>16,packed>>>24), buf=ensurePixels(cw,ch);
                    const region=clipBounds(cw,ch);
                    region.push(clear ? host.canvasCompositeModes.indexOf('destination-out') : operation,ctm ?? identityMatrix,clipMask);
                    host.canvasDrawPixels(src,byteView(buf),[1,1,cw,ch],[0,0,1,1],[x,y,w,h],
                        clear ? 1 : alpha,region);
                    bitmapPaint=true; publish(buf,cw,ch);
                    return;
                }
                if (ctm) {
                    x=ctm[0]*x+ctm[4]; y=ctm[3]*y+ctm[5]; w*=ctm[0]; h*=ctm[3];
                    if (!w || !h) return;
                }
                let left=Math.max(0,Math.floor(Math.min(x,x+w))), top=Math.max(0,Math.floor(Math.min(y,y+h)));
                let right=Math.min(cw,Math.ceil(Math.max(x,x+w))), bottom=Math.min(ch,Math.ceil(Math.max(y,y+h)));
                const packed=fill[1], a=Math.round((packed>>>24)*alpha);
                if (operation && !clear) {
                    const buf=ensurePixels(cw,ch);
                    host.canvasCompositeRect(byteView(buf),cw,[Math.min(left,cw),Math.min(top,ch),Math.max(0,right),Math.max(0,bottom)],
                        clipBounds(cw,ch),((packed&0xffffff)|(a<<24))>>>0,operation);
                    bitmapPaint=true;
                    publish(buf,cw,ch);
                    return;
                }
                if (clip) {
                    left=Math.max(left,clip[0]); top=Math.max(top,clip[1]);
                    right=Math.min(right,clip[2]); bottom=Math.min(bottom,clip[3]);
                }
                if (right<=left || bottom<=top) return;
                const buf=ensurePixels(cw,ch);
                if (!clear && !a) return;
                if (clear || a===255) {
                    if (wordPixels!==buf || words.byteLength!==buf.byteLength) {
                        words=new Uint32Array(buf.buffer,buf.byteOffset,buf.byteLength/4); wordPixels=buf;
                    }
                    const pixel=clear ? 0 : packed;
                    if (left===0 && right===cw) words.fill(pixel,top*cw,bottom*cw);
                    else for (let py=top;py<bottom;py++) words.fill(pixel,py*cw+left,py*cw+right);
                } else host.canvasBlendRect(new Uint8Array(buf.buffer,buf.byteOffset,buf.byteLength),cw,
                    [left,top,right,bottom],((packed&0xffffff)|(a<<24))>>>0);
                if (offscreen) return;
                if (bitmapPaint) {publish(buf,cw,ch,[left,top,right,bottom]);return;}
                if (clear && left===0 && right===cw && top===0 && bottom===ch) canvas.removeAttribute('data-canvas-ops');
                else {
                    const bounds=`${left}|${top}|${right-left}|${bottom-top}`;
                    if (clear) recordOp(`clearRect|${bounds}`);
                    else {
                        const rgb=fill[2];
                        const css = a===255 && typeof fill[0]==='string' && fill[0][0]==='#' ? fill[0] :
                            `rgba(${rgb&255},${(rgb>>>8)&255},${(rgb>>>16)&255},${a/255})`;
                        const op=`fillRect|${bounds}|${css}`;
                        if (a===255 && left===0 && right===cw && top===0 && bottom===ch) canvas.setAttribute('data-canvas-ops',op);
                        else recordOp(op);
                    }
                }
            };
            const paintPath=(paths,ellipseOnly,rule,packed)=>{
                if (!ellipseOnly && !paths.some(p=>p.length>=6)) return;
                const [w,h]=host.canvasSize(canvas[ID]), buf=ensurePixels(w,h);
                let left=w,top=h,right=0,bottom=0;
                if (ellipseOnly) {
                    const [cx,cy,rx,ry]=ellipseOnly;
                    left=cx-Math.abs(rx); right=cx+Math.abs(rx);
                    top=cy-Math.abs(ry); bottom=cy+Math.abs(ry);
                } else for (const p of paths) for(let i=0;i<p.length;i+=2) {
                    left=Math.min(left,p[i]);right=Math.max(right,p[i]);
                    top=Math.min(top,p[i+1]);bottom=Math.max(bottom,p[i+1]);
                }
                left=Math.min(w,Math.max(0,Math.floor(left))); top=Math.min(h,Math.max(0,Math.floor(top)));
                right=Math.max(0,Math.min(w,Math.ceil(right))); bottom=Math.max(0,Math.min(h,Math.ceil(bottom)));
                if (!operation && !clipMask && alpha===1 && packed>>>24===255) {
                    const [cl,ct,cr,cb]=clipBounds(w,h);
                    if (wordPixels!==buf || words.byteLength!==buf.byteLength) {
                        words=new Uint32Array(buf.buffer,buf.byteOffset,buf.byteLength/4); wordPixels=buf;
                    }
                    canvasPathSpans(paths,ellipseOnly,w,h,rule,(y,l,r)=>{
                        if (y>=ct && y<cb && r>cl && l<cr)
                            words.fill(packed,y*w+Math.max(cl,l),y*w+Math.min(cr,r));
                    });
                    bitmapPaint=true;publish(buf,w,h,[left,top,right,bottom]);
                    return;
                }
                const sw=Math.max(1,right-left), sh=Math.max(1,bottom-top);
                const source=new Uint8Array(sw*sh*4), rgba=new Uint32Array(source.buffer);
                canvasPathSpans(paths,ellipseOnly,w,h,rule,(y,l,r)=>rgba.fill(packed,(y-top)*sw+l-left,(y-top)*sw+r-left));
                const region=clipBounds(w,h); region.push(operation);
                if (clipMask) region.push(identityMatrix,clipMask);
                host.canvasDrawPixels(source,byteView(buf),[sw,sh,w,h],[0,0,sw,sh],[left,top,sw,sh],alpha,region);
                bitmapPaint=true;publish(buf,w,h,operation ? null : [left,top,right,bottom]);
            };
            const addEllipse=(cx,cy,rx,ry,angle,start,end,ccw)=>{
                cx=+cx; cy=+cy; rx=+rx; ry=+ry; angle=+angle; start=+start; end=+end;
                if (![cx,cy,rx,ry,angle,start,end].every(Number.isFinite)) return;
                if (rx<0 || ry<0) throw new DOMException('Negative radius','IndexSizeError');
                const tau=2*Math.PI, raw=end-start;
                let sweep=ccw ? -Math.min(-raw,tau) : Math.min(raw,tau);
                if (ccw && sweep>0) sweep=sweep%tau-tau;
                if (!ccw && sweep<0) sweep=tau+sweep%tau;
                if (!ellipseOnly && !roundOnly && !paths.length && Math.abs(sweep)===tau && !angle && (!matrix || (!matrix[1]&&!matrix[2]))) {
                    ellipseOnly=[...point(cx,cy),rx*(matrix?.[0]??1),ry*(matrix?.[3]??1),start,sweep];
                    return;
                }
                const scale=matrix ? Math.hypot(matrix[0],matrix[1],matrix[2],matrix[3]) : 1;
                const n=Math.max(1,Math.min(4096,Math.ceil(2*Math.abs(sweep)*Math.sqrt(Math.max(rx,ry)*scale))));
                const cos=Math.cos(angle), sin=Math.sin(angle);
                for (let i=0;i<=n;i++){
                    // Smaller chords near the ends preserve the tangent of butt caps.
                    const u=i/n, t=start+sweep*u*u*(3-2*u), x=rx*Math.cos(t), y=ry*Math.sin(t);
                    appendPoint(cx+x*cos-y*sin,cy+x*sin+y*cos,false);
                }
            };
            const outline=(paths,x,y)=>{
                if (dash.length) {
                    const [a,b,c,d]=matrix ?? identityMatrix;
                    const tip=lineWidth/2*Math.max(Math.SQRT2,lineJoin==='miter' ? miterLimit : 1);
                    const mx=tip*Math.hypot(a,c)+1, my=tip*Math.hypot(b,d)+1;
                    let bounds=null;
                    if (x!==undefined) bounds=[x-mx,y-my,x+mx,y+my];
                    else if (!operation) {
                        const [w,h]=host.canvasSize(canvas[ID]);
                        bounds=[-mx,-my,w+mx,h+my];
                    }
                    paths=dashedContours(paths,matrix,dash,dashOffset,bounds);
                }
                return strokeContours(paths,matrix,lineWidth,lineCap,lineJoin,miterLimit);
            };
            const rounded=(x,y,w,h,corners)=>{
                const [tl,tr=tl,br=tl,bl=tr]=corners, W=Math.abs(w), H=Math.abs(h);
                const maxW=Math.max(tl[0]+tr[0],bl[0]+br[0]), maxH=Math.max(tl[1]+bl[1],tr[1]+br[1]);
                if (!maxW && !maxH) {methods.rect(x,y,w,h);return;}
                const scale=Math.min(1,maxW ? W/maxW : 1,maxH ? H/maxH : 1);
                materializePath(); rectOnly=null;
                const rs=[tl,tr,br,bl].map(([rx,ry])=>[rx*scale,ry*scale]);
                if (!paths.length && (!matrix || (!matrix[1]&&!matrix[2]))) {
                    const [X,Y]=point(x,y), a=matrix?.[0]??1, d=matrix?.[3]??1;
                    roundOnly=[X,Y,a*w,d*h,rs.map(([u,v])=>[Math.abs(a)*u,Math.abs(d)*v])];
                } else {
                    const p=roundedContour(x,y,w,h,rs,matrix);
                    paths.push(p,point(x,y));
                }
            };
            // An explicit path starts afresh under the drawing transform. Restore the
            // context's default path even when a painting operation fails.
            const withPath=(commands,draw,...args)=>{
                const saved=[paths,rectOnly,ellipseOnly,roundOnly,matrix], stack=[];
                methods.beginPath();
                try {
                    for (const [op,params] of commands) {
                        if (op==='beginAdded') {
                            stack.push([paths,rectOnly,ellipseOnly,roundOnly,matrix]);
                            methods.beginPath(); multiply(...params);
                        } else if (op==='endAdded') {
                            materializePath();
                            const added=paths;
                            [paths,rectOnly,ellipseOnly,roundOnly,matrix]=stack.pop();
                            if (!added.length) continue;
                            materializePath(); rectOnly=null;
                            for (const p of added) paths.push(p);
                            paths.push(added[added.length-1].slice(-2));
                        } else if (op==='rounded') rounded(...params);
                        else methods[op](...params);
                    }
                    return methods[draw](...args);
                } finally { [paths,rectOnly,ellipseOnly,roundOnly,matrix]=saved; }
            };
            const methods={
                canvas:offscreen ?? canvas,
                fillRect(x,y,w,h) { paintRect(x,y,w,h,false); },
                clearRect(x,y,w,h) { paintRect(x,y,w,h,true); },
                strokeRect(x,y,w,h) {
                    if (arguments.length<4) throw new TypeError('Expected four coordinates');
                    x=+x;y=+y;w=+w;h=+h;
                    if (![x,y,w,h].every(Number.isFinite) || (!w && !h)) return;
                    const p=[...point(x,y),...point(x+w,y),...point(x+w,y+h),...point(x,y+h)];
                    p.closed=true; paintPath(outline([p]),null,'nonzero',stroke[1]);
                },
                fillText() {},
                strokeText() {},
                measureText(text) {
                    return {
                        width: String(text ?? '').length * 8,
                        actualBoundingBoxAscent: 10,
                        actualBoundingBoxDescent: 2,
                    };
                },
                beginPath() { paths=[]; rectOnly=ellipseOnly=roundOnly=null; },
                moveTo(x,y) { appendPoint(+x,+y,true); },
                lineTo(x,y) { appendPoint(+x,+y,false); },
                arc(cx,cy,r,start,end,ccw) {
                    if (arguments.length<5) throw new TypeError('Expected arc geometry');
                    cx=+cx;cy=+cy;r=+r;
                    addEllipse(cx,cy,r,r,0,start,end,ccw);
                },
                arcTo(x1,y1,x2,y2,r) {
                    if (arguments.length<5) throw new TypeError('Expected two points and a radius');
                    x1=+x1;y1=+y1;x2=+x2;y2=+y2;r=+r;
                    if (![x1,y1,x2,y2,r].every(Number.isFinite)) return;
                    if (r<0) throw new DOMException('Negative radius','IndexSizeError');
                    materializePath();
                    if (!paths.length) {appendPoint(x1,y1,true);return;}
                    const p=paths[paths.length-1], [X,Y]=point(x1,y1);
                    const dx=p[p.length-2]-X, dy=p[p.length-1]-Y;
                    const [a,b,c,d]=matrix ?? identityMatrix, det=a*d-b*c;
                    if (!det) {appendPoint(x1,y1,false);return;}
                    let u=(d*dx-c*dy)/det, v=(a*dy-b*dx)/det, U=x2-x1, V=y2-y1;
                    const len=Math.hypot(u,v), next=Math.hypot(U,V);
                    if (!r || !len || !next || u*V===v*U) {appendPoint(x1,y1,false);return;}
                    u/=len;v/=len;U/=next;V/=next;
                    const cross=u*V-v*U, dot=u*U+v*V;
                    // Tangency distances are in the current pen coordinates.
                    const dist=dot<0 ? r*Math.abs(cross)/(1-dot) : r*(1+dot)/Math.abs(cross);
                    const sign=Math.sign(cross), cx=x1+u*dist-sign*r*v, cy=y1+v*dist+sign*r*u;
                    addEllipse(cx,cy,r,r,0,Math.atan2(-sign*u,sign*v),Math.atan2(sign*U,-sign*V),cross>0);
                },
                ellipse(cx,cy,rx,ry,angle,start,end,ccw=false) {
                    if (arguments.length<7) throw new TypeError('Expected ellipse geometry');
                    addEllipse(cx,cy,rx,ry,angle,start,end,ccw);
                },
                rect(x,y,w,h) {
                    x=+x;y=+y;w=+w;h=+h;
                    if (![x,y,w,h].every(Number.isFinite)) return;
                    materializePath();
                    if (!matrix) {
                        const r=x+w,b=y+h;
                        rectOnly=!paths.length ? [Math.min(x,r),Math.min(y,b),Math.max(x,r),Math.max(y,b)] : null;
                        const contour=[x,y,r,y,r,b,x,b]; contour.closed=true;
                        paths.push(contour,[x,y]);
                    } else {
                        const p=point(x,y), q=point(x+w,y+h);
                        rectOnly=!paths.length && !matrix[1] && !matrix[2] ? [Math.min(p[0],q[0]),Math.min(p[1],q[1]),Math.max(p[0],q[0]),Math.max(p[1],q[1])] : null;
                        const contour=[...p,...point(x+w,y),...q,...point(x,y+h)];
                        contour.closed=true; paths.push(contour,p);
                    }
                },
                roundRect(x,y,w,h,radii=0) {
                    if (arguments.length<4) throw new TypeError('Expected four coordinates');
                    x=+x;y=+y;w=+w;h=+h;
                    const corners=pathRadii(radii);
                    if ([x,y,w,h].every(Number.isFinite) && validRadii(corners)) rounded(x,y,w,h,corners);
                },
                quadraticCurveTo(cx,cy,x,y) {
                    if (arguments.length<4) throw new TypeError('Expected four coordinates');
                    cx=+cx; cy=+cy; x=+x; y=+y;
                    if ([cx,cy,x,y].every(Number.isFinite)) addCurve(point(cx,cy),null,point(x,y));
                },
                bezierCurveTo(ax,ay,bx,by,x,y) {
                    if (arguments.length<6) throw new TypeError('Expected six coordinates');
                    ax=+ax; ay=+ay; bx=+bx; by=+by; x=+x; y=+y;
                    if ([ax,ay,bx,by,x,y].every(Number.isFinite)) addCurve(point(ax,ay),point(bx,by),point(x,y));
                },
                isPointInPath(x,y,rule='nonzero') {
                    if (arguments.length>=3 && (commandsOf(x) || arguments.length>3)) {
                        const commands=commandsOf(x);
                        if (!commands) throw new TypeError('Expected Path2D');
                        return withPath(commands,'isPointInPath',+y,+arguments[2],arguments[3]===undefined ? 'nonzero' : `${arguments[3]}`);
                    }
                    if (arguments.length<2) throw new TypeError('Expected two coordinates');
                    x=+x; y=+y; rule=String(rule);
                    if (rule!=='nonzero' && rule!=='evenodd') throw new TypeError('Invalid fill rule');
                    if (!Number.isFinite(x) || !Number.isFinite(y)) return false;
                    if (rectOnly) {
                        const [l,t,r,b]=rectOnly;
                        return l<r && t<b && x>=l && x<=r && y>=t && y<=b;
                    }
                    if (ellipseOnly) {
                        const [cx,cy,rx,ry]=ellipseOnly;
                        return ((x-cx)/rx)**2+((y-cy)/ry)**2<=1;
                    }
                    return containsPoint(currentContours(),x,y,rule);
                },
                closePath() {
                    if (roundOnly) return; // roundRect starts a new one-point subpath.
                    materializePath();
                    const p=paths[paths.length-1];
                    if (p?.length>2) { p.closed=true; paths.push(p.slice(0,2)); }
                },
                stroke() {
                    if (arguments.length) {
                        const commands=commandsOf(arguments[0]);
                        if (!commands) throw new TypeError('Expected Path2D');
                        return withPath(commands,'stroke');
                    }
                    paintPath(outline(currentContours()),null,'nonzero',stroke[1]);
                },
                isPointInStroke(x,y) {
                    if (arguments.length>=3) {
                        const commands=commandsOf(x);
                        if (!commands) throw new TypeError('Expected Path2D');
                        return withPath(commands,'isPointInStroke',+y,+arguments[2]);
                    }
                    if (arguments.length<2) throw new TypeError('Expected two coordinates');
                    x=+x;y=+y;
                    return Number.isFinite(x) && Number.isFinite(y) &&
                        containsPoint(outline(currentContours(),x,y),x,y,'nonzero');
                },
                fill(rule='nonzero') {
                    if (arguments.length && commandsOf(rule))
                        return withPath(commandsOf(rule),'fill',arguments[1]===undefined ? 'nonzero' : `${arguments[1]}`);
                    if (rule!=='nonzero' && rule!=='evenodd') throw new TypeError('Invalid fill rule');
                    if (roundOnly && !operation && !clipMask) {
                        const [w,h]=host.canvasSize(canvas[ID]), buf=ensurePixels(w,h);
                        const [x,y,rw,rh,rs]=roundOnly, a=Math.round((fill[1]>>>24)*alpha);
                        const dirty=host.canvasFillRounded(byteView(buf),w,[x,y,rw,rh],rs.flat(),clipBounds(w,h),
                            ((fill[1]&0xffffff)|(a<<24))>>>0);
                        if (dirty) {bitmapPaint=true;publish(buf,w,h,dirty);}
                        return;
                    }
                    if (rectOnly) {
                        let [l,t,r,b]=rectOnly;
                        if (!Number.isFinite(r-l) || !Number.isFinite(b-t)) {
                            const [w,h]=host.canvasSize(canvas[ID]);
                            l=Math.min(w,Math.max(0,l)); r=Math.min(w,Math.max(0,r));
                            t=Math.min(h,Math.max(0,t)); b=Math.min(h,Math.max(0,b));
                        }
                        paintRect(l,t,r-l,b-t,false,null);return;
                    }
                    paintPath(roundOnly ? currentContours() : paths,ellipseOnly,rule,fill[1]);
                },
                clip(rule='nonzero') {
                    if (arguments.length && commandsOf(rule))
                        return withPath(commandsOf(rule),'clip',arguments[1]===undefined ? 'nonzero' : `${arguments[1]}`);
                    if (rule!=='nonzero' && rule!=='evenodd') throw new TypeError('Invalid fill rule');
                    const [w,h]=host.canvasSize(canvas[ID]);
                    if (rectOnly || (!paths.length && !ellipseOnly && !roundOnly)) {
                        const [left,top,right,bottom]=rectOnly ?? [0,0,0,0];
                        const [l,t,r,b]=clipBounds(w,h);
                        clip=[Math.max(l,Math.floor(left)),Math.max(t,Math.floor(top)),
                              Math.min(r,Math.ceil(right)),Math.min(b,Math.ceil(bottom))];
                    } else {
                        const next=new Uint8Array(w*h);
                        canvasPathSpans(roundOnly ? currentContours() : paths,ellipseOnly,w,h,rule,(y,l,r)=>{
                            if (clipMask) next.set(clipMask.subarray(y*w+l,y*w+r),y*w+l);
                            else next.fill(1,y*w+l,y*w+r);
                        });
                        clipMask=next;
                    }
                },
                reset,
                setLineDash(segments) {
                    if (segments===null || (typeof segments!=='object' && typeof segments!=='function'))
                        throw new TypeError('Expected a sequence');
                    const values=[];
                    for (const n of segments) values.push(+n);
                    if (values.every(x=>Number.isFinite(x) && x>=0))
                        dash=values.length%2 ? values.concat(values) : values;
                },
                getLineDash() {return dash.slice();},
                save() { states.push([fill,stroke,alpha,operation,clip,clipMask,matrix,lineWidth,lineCap,lineJoin,miterLimit,dash,dashOffset,font]); },
                restore() {
                    const s=states.pop();
                    if (!s) return;
                    fill=s[0];stroke=s[1];alpha=s[2];operation=s[3];clip=s[4];clipMask=s[5];matrix=s[6];
                    lineWidth=s[7];lineCap=s[8];lineJoin=s[9];miterLimit=s[10];dash=s[11];dashOffset=s[12];font=s[13];
                },
                scale(x,y) { if (arguments.length<2) throw new TypeError('Expected two factors'); multiply(+x,0,0,+y,0,0); },
                rotate(angle) {
                    if (!arguments.length) throw new TypeError('Expected an angle');
                    const t=+angle,c=Math.cos(t),s=Math.sin(t); multiply(c,s,-s,c,0,0);
                },
                translate(x,y) { if(arguments.length<2) throw new TypeError('Expected two offsets'); multiply(1,0,0,1,+x,+y); },
                transform(a,b,c,d,e,f) {
                    if(arguments.length<6) throw new TypeError('Expected six matrix components');
                    multiply(+a,+b,+c,+d,+e,+f);
                },
                setTransform(a,b,c,d,e,f) {
                    if (arguments.length<=1) setMatrix(fixMatrix2D(readMatrix2D(a)));
                    else if (arguments.length>=6) setMatrix([+a,+b,+c,+d,+e,+f]);
                    else throw new TypeError('Expected a matrix or six components');
                },
                getTransform() {return (snapshotMatrix ??= host.canvasMatrixSnapshot(contextDocument))(matrix ?? identityMatrix);},
                resetTransform() { matrix=null; },
                createLinearGradient() { const g={ addColorStop() {} }; canvasPaints.add(g); return g; },
                createRadialGradient() { const g={ addColorStop() {} }; canvasPaints.add(g); return g; },
                createConicGradient() { const g={ addColorStop() {} }; canvasPaints.add(g); return g; },
                createPattern(source) {
                    const p={}; canvasPaints.add(p);
                    const kind = canvasImageElements.get(source);
                    if (kind === 'video' && source.srcObject) source = source.srcObject.getVideoTracks?.()[0]?._sourceCanvas;
                    else if (kind === 'img' || kind === 'video') source._ensureDecodedImage();
                    if (unclean.has(source)) unclean.add(p);
                    return p;
                },
                drawImage(imgSource, ...args) {
                    if (args.length !== 2 && args.length !== 4 && args.length < 8)
                        throw new TypeError('Expected 3, 5 or 9 drawImage arguments');
                    const frame = host.isVideoFrame(imgSource);
                    const kind = frame ? 'frame' : canvasImageElements.get(imgSource) ?? host.bitmapSourceKind(imgSource);
                    if (!kind) throw new TypeError('Expected a canvas image source');
                    let finite = true;
                    for (let i=0,n=Math.min(args.length,8);i<n;++i) {
                        const v = args[i] = +args[i];
                        if (!Number.isFinite(v)) finite = false;
                    }
                    if (!finite) return;
                    let originSource=imgSource;
                    let srcPixels = null;
                    let srcW = 0;
                    let srcH = 0;
                    if (frame || kind === 'canvas' || kind === 'bitmap' || kind === 'offscreen') {
                        if (kind === 'canvas') {
                            const size=host.canvasSize(imgSource[ID]); srcW=size[0]; srcH=size[1];
                        }
                        else {
                            srcW = imgSource.width;
                            srcH = imgSource.height;
                        }
                        if (!srcW || !srcH) throw new DOMException('Empty or detached image source','InvalidStateError');
                        srcPixels = host.imagePixels(imgSource,space);
                    } else if (kind === 'video' && imgSource.srcObject && typeof imgSource.srcObject.getVideoTracks === 'function') {
                        const vt = imgSource.srcObject.getVideoTracks()[0];
                        if (vt && vt._sourceCanvas && vt._sourceCanvas._pixels) {
                            originSource=vt._sourceCanvas;
                            srcPixels = host.imagePixels(vt._sourceCanvas,space);
                            srcW = vt._sourceCanvas.width;
                            srcH = vt._sourceCanvas.height;
                        }
                    } else if (kind === 'img' || kind === 'video') {
                        const dec = imgSource._ensureDecodedImage();
                        if (dec) {
                            originSource=dec;
                            srcPixels = host.canvasPixelsIn(dec.pixels,dec.pixelWidth || dec.width,dec.pixelHeight || dec.height,'srgb',space);
                            srcW = dec.width;
                            srcH = dec.height;
                        }
                    }
                    if (srcW <= 0 || srcH <= 0 || (!srcPixels && !operation)) return;
                    let sx = 0, sy = 0, sw = srcW, sh = srcH;
                    let dx = 0, dy = 0, dw = frame ? imgSource.displayWidth : srcW, dh = frame ? imgSource.displayHeight : srcH;
                    if (args.length === 2) {
                        dx=args[0]; dy=args[1];
                    } else if (args.length === 4) {
                        dx=args[0]; dy=args[1]; dw=args[2]; dh=args[3];
                    } else if (args.length >= 8) {
                        [sx, sy, sw, sh, dx, dy, dw, dh] = args;
                        if (frame) {
                            const scaleX = srcW / imgSource.displayWidth, scaleY = srcH / imgSource.displayHeight;
                            sx *= scaleX; sw *= scaleX;
                            sy *= scaleY; sh *= scaleY;
                        }
                    }
                    const size=host.canvasSize(canvas[ID]), cw=size[0], ch=size[1];
                    const buf = ensurePixels(cw,ch);
                    if (!sw || !sh || !dw || !dh) return;
                    if (!frame && unclean.has(originSource)) taint();
                    if (frame && !matrix && !operation && !clip && !clipMask && alpha===1 &&
                        dx===0 && dy===0 && dw===cw && dh===ch && srcW===cw && srcH===ch &&
                        sx===0 && sy===0 && sw===srcW && sh===srcH && opaqueFrames.has(imgSource)) {
                        byteView(buf).set(srcPixels instanceof Uint8Array ? srcPixels : byteView(srcPixels));
                        if (!offscreen && (!bitmapPaint || opaqueFrames.get(imgSource)!==paintRevision)) {
                            bitmapPaint=true;publish(buf,cw,ch);opaqueFrames.set(imgSource,paintRevision);
                        }
                        return;
                    }
                    const dest = byteView(buf);
                    const region = operation || clip || matrix || clipMask ? clipBounds(cw,ch) : null;
                    if (region) region.push(operation);
                    let bytes = srcPixels && byteView(srcPixels);
                    if (matrix || clipMask) {
                        region.push(matrix ?? identityMatrix,clipMask);
                        if (bytes?.buffer===dest.buffer) bytes=bytes.slice();
                        if (!bytes) {bytes=new Uint8Array(4); srcW=srcH=sw=sh=1; sx=sy=0;}
                        host.canvasDrawPixels(bytes,dest,[srcW,srcH,cw,ch],[sx,sy,sw,sh],[dx,dy,dw,dh],alpha,region);
                        bitmapPaint=true;publish(buf,cw,ch);
                        return;
                    }
                    let opaque=false;
                    if (bytes) {
                        if (bytes.buffer === dest.buffer) bytes = bytes.slice();
                        opaque = host.canvasDrawPixels(bytes,dest,[srcW,srcH,cw,ch],
                            [sx,sy,sw,sh],[dx,dy,dw,dh],alpha,region);
                    } else {
                        host.canvasCompositeRect(dest,cw,[0,0,cw,ch],clipBounds(cw,ch),0,operation);
                    }
                    if (!offscreen) {
                        bitmapPaint=true;
                        if (operation || opaque) publish(buf,cw,ch);
                        else publish(buf,cw,ch,[Math.max(0,Math.min(cw,Math.floor(Math.min(dx,dx+dw)))),
                            Math.max(0,Math.min(ch,Math.floor(Math.min(dy,dy+dh)))),
                            Math.min(cw,Math.max(0,Math.ceil(Math.max(dx,dx+dw)))),
                            Math.min(ch,Math.max(0,Math.ceil(Math.max(dy,dy+dh))))]);
                    }
                    if (opaque && frame) opaqueFrames.set(imgSource,paintRevision);
                },
                getImageData(sx,sy,sw,sh,settings) {
                    sx=pixelCoordinate(sx); sy=pixelCoordinate(sy); sw=pixelCoordinate(sw); sh=pixelCoordinate(sh);
                    if (sw<0) { sx+=sw; sw=-sw; }
                    if (sh<0) { sy+=sh; sh=-sh; }
                    checkReadback(canvas);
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
                    else {
                        const srcOffset=(top*iw+left)*4, dstOffset=((dy+top)*cw+dx+left)*4;
                        const copied=bottom>top+1 && data instanceof ClampedPixels && buf instanceof ClampedPixels &&
                            host.canvasCopyRows(data,buf,[iw*4,cw*4,(right-left)*4,bottom-top,srcOffset,dstOffset]);
                        if (!copied) for (let row=top;row<bottom;row++)
                            buf.set(data.subarray((row*iw+left)*4,(row*iw+right)*4),((dy+row)*cw+dx+left)*4);
                    }
                    if (!offscreen) {bitmapPaint=true;publish(buf,cw,ch,[dx+left,dy+top,dx+right,dy+bottom]);}
                },
            };
            this._ctx2d=Object.assign(new PageContext2D(host,space),methods);
            Object.defineProperties(this._ctx2d,{
                fillStyle: {get:()=>fill[0],set:v=>{fill=parseStyle(v,fill);}},
                font: {get:()=>font,set:v=>{font=`${v}`;}},
                lineWidth: {get:()=>lineWidth,set:v=>{v=+v;if (Number.isFinite(v)&&v>0) lineWidth=v;}},
                lineDashOffset: {get:()=>dashOffset,set:v=>{v=+v;if(Number.isFinite(v)) dashOffset=v;}},
                miterLimit: {get:()=>miterLimit,set:v=>{v=+v;if (Number.isFinite(v)&&v>0) miterLimit=v;}},
                lineCap: {get:()=>lineCap,set:v=>{v=String(v);if (v==='butt'||v==='round'||v==='square') lineCap=v;}},
                lineJoin: {get:()=>lineJoin,set:v=>{v=String(v);if (v==='bevel'||v==='miter'||v==='round') lineJoin=v;}},
                strokeStyle: {get:()=>stroke[0],set:v=>{stroke=parseStyle(v,stroke);}},
                globalCompositeOperation: {get:()=>host.canvasCompositeModes[operation],set:v=>{
                    const i=host.canvasCompositeModes.indexOf(`${v}`); if (i>=0) operation=i;
                }},
                globalAlpha: {get:()=>alpha,set:v=>{v=Number(v); if (v>=0 && v<=1) alpha=v;}},
            });
            return this._ctx2d;
        }
        toBlob(callback, type='image/png', quality=undefined) {
            if (typeof callback!=='function') throw new TypeError('Expected a callback');
            const blob=host.canvasBlob(this,type,quality);
            setTimeout(()=>{try {callback(blob);} catch(e) {host.reportCallbackError(callback,e);}},0);
        }
        toDataURL(type='image/png', quality=undefined) {
            const image=canvasImage(this,type,quality);
            return image ? 'data:'+image.type+';base64,'+image.bytes.toBase64() : 'data:,';
        }
        click() {
            if (this.disabled || clicking.has(this)) return;
            clicking.add(this);
            try {
                globalThis.__userActivated = true;
                const trusted = Boolean(globalThis.__trustedInputDepth > 0);
                if (this.localName === 'select' && !this.multiple) {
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
                    bubbles: true, composed: true,
                    cancelable: true,
                    detail: isPointerClick ? 1 : 0,
                    pointerId: isPointerClick ? (globalThis.__lastTrustedPointerId || 1) : 0,
                    pointerType: isPointerClick ? (globalThis.__lastTrustedPointerType || 'mouse') : '',
                    isPrimary: isPointerClick,
                    button: 0,
                    __trusted: trusted,
                });
                const notCanceled = dispatchMouseClick(this, this[ID], ev);
                if (ev[EV_STATE].activatedInput) return;
                if (notCanceled) {
                    const summaryEl = typeof this.closest === 'function' ? this.closest('summary') : (this.localName === 'summary' ? this : null);
                    const interactiveSelf = ['a', 'button', 'input', 'select', 'textarea'].includes(this.localName);
                    if (summaryEl && (!interactiveSelf || this === summaryEl) && summaryEl.parentElement && summaryEl.parentElement.localName === 'details') {
                        const details = summaryEl.parentElement;
                        details._inSummaryClickToggle = true;
                        details.open = !details.open;
                        details._inSummaryClickToggle = false;
                        details.dispatchEvent(new Event('toggle', { bubbles: false, cancelable: false, __trusted: trusted }));
                    }
                    const anchorEl = typeof this.closest === 'function' ? this.closest('a[href], area[href]') : (this.localName === 'a' && this.href ? this : null);
                    const destination = anchorEl && hyperlink(anchorEl).url;
                    const isDownloadAnchor = destination && (anchorEl.hasAttribute('download') ||
                        (destination.protocol !== 'javascript:' && (/\/file($|\/|\?)/i.test(destination.href) || /\.(txt|pdf|zip|csv|webm|png|jpg|jpeg|bin)($|\?)/i.test(destination.href))));
                    if (destination && !isDownloadAnchor) {
                        const targetHref = destination.href;
                        if (targetHref.startsWith('javascript:')) {
                            host.checkJavascriptNavigation(anchorEl[ID], targetHref, true);
                        } else if (targetHref.includes('#') && targetHref.split('#')[0] === globalThis.location.href.split('#')[0]) {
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
            } finally {
                clicking.delete(this);
            }
        }
    }

    class SVGElement extends Element {}
    class SVGAElement extends SVGElement {
        get rel() { return host.attrNS('get', this[ID], null, 'rel', '') ?? ''; }
        set rel(v) { writeAttributeNS(this, 'set', null, 'rel', 'rel', `${v}`); }
    }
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
    function initParsedDocument(id, type, frame) {
        let proto = type === 'text/html' ? Document.prototype : XMLDocument.prototype;
        if (frame) {
            const Parent = Document;
            const FrameDocument = class Document extends Parent {
                static parseHTMLUnsafe(html) { return parseUnsafeDocument(id, type === 'text/html' ? Document.prototype : Parent.prototype, arguments); }
            };
            if (type === 'text/html') {
                frame.Document = FrameDocument;
                proto = FrameDocument.prototype;
            } else {
                // XMLDocument inherits from the shared Document.prototype.
                const ctor = Parent.bind(null);
                Object.defineProperties(ctor, {
                    name:{value:'Document', configurable:true}, prototype:{value:Parent.prototype},
                    parseHTMLUnsafe:Object.getOwnPropertyDescriptor(FrameDocument, 'parseHTMLUnsafe')
                });
                frame.Document = ctor;
            }
        }
        return initDocument(Object.create(proto), type, id);
    }
    host.parsedDocument = (markup, type, url, parser) => {
        markup = markup.toWellFormed();
        let id;
        if (parser) [id, parser.run, parser.initialLoadFired] = host.parseFrameMarkup(markup, url, parser.container, parser.scripting);
        else id = host.parseDocument(markup, url, type === 'text/html', false);
        return parser ? initParsedDocument(id, type, parser) : initDocument(Object.create(Document.prototype), type, id);
    };
    let mainEncoding;
    const responseEncodings = new WeakMap();
    host.responseDocument = (source, type, url, label, parentEncoding, parser) => {
        const html = type === 'text/html';
        const result = host.parseResponseDocument(source, url, html, label, parentEncoding, parser ?? null);
        if (!result) return null;
        const [id, encoding, scripts] = result;
        if (parser) parser.run = scripts;
        const doc = initParsedDocument(id, type, parser);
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
    const shadowParsingDocuments = new WeakSet();
    const pendingStreamScripts = new Map();
    const streams = new WeakMap(), writtenDocuments = host.writtenDocuments = new WeakSet();
    const streamFrames = host.streamFrames = new WeakMap(), streamForDocument = streamFrames.get.bind(streamFrames);
    function checkStreamDocument(doc) {
        if (doc !== docObj && !secondaryTypes.has(doc)) throw new TypeError('Expected a Document');
        if (doc !== docObj && secondaryTypes.get(doc) !== 'text/html')
            throw new DOMException('Expected an HTML document', 'InvalidStateError');
    }
    host.dispatchScriptViolation = (docId, elementId, url, policy, sample, line, column, sourceFile, directive) => {
        const doc = wrapNode(docId);
        const frame = streamFrames.get(doc);
        if (frame && (frameStateOf(frame.element) !== frame.state || !frame.element.isConnected)) return;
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
        if ((doc === docObj && host.docNode('currentScript')) || frame?.parsing || streams.get(doc)?.executing) return;
        // Release a superseded tokenizer, even if it was waiting for the rest of a token.
        const previous = streams.get(doc);
        if (previous?.blocked) pendingStreamScripts.delete(previous.blocked);
        if (previous?.feed) previous.feed(null, 'abort', processStreamStep);
        const feed = host.openDocumentStream(doc[ID], doc === docObj || !!frame?.scripting, doc === docObj || !!frame || shadowParsingDocuments.has(doc));
        streams.set(doc, {feed, document: doc, ready: 'loading', high: ''});
        writtenDocuments.add(doc);
        if (frame) {
            frame.state.activeElement = null;
            frame.state.window[JS_LISTENERS]?.clear();
            setHandlerValue(handlerValues.get('onload'), frame.state.window, 'onload', null);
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
    function associateStreamElements(inserted) {
        host.installParsedShadows();
        for (let i = 0; i < inserted.length; i += 2) {
            const parent = inserted[i], child = inserted[i + 1];
            const root = parent < 0 ? mutationNode(-parent)._attachedShadow : nodeCache.get(parent)?._shadowRootOwner;
            if (!root) continue;
            const node = mutationNode(child);
            node._shadowRootOwner = root;
            if (parent < 0) (shadowChildren ??= new WeakSet()).add(node);
            const registry = nodeRegistries.get(parent < 0 ? root[ID] : parent);
            if (registry !== undefined) nodeRegistries.set(child, registry);
        }
    }
    function closeStream(doc) {
        const stream = streams.get(doc);
        if (!stream?.feed || stream.executing) return;
        if (stream.blocked || stream.inserting) { stream.closeRequested = true; return; }
        try {
            if (stream.high) stream.feed('\uFFFD', 'write', processStreamStep);
            stream.feed(null, 'close', processStreamStep);
        } catch (e) { streams.delete(doc); throw e; }
        stream.feed = null;
        const frame = streamFrames.get(doc);
        stream.ready = 'interactive';
        doc.dispatchEvent(new Event('readystatechange', {__trusted: true}));
        if (streams.get(doc) !== stream) return;
        doc.dispatchEvent(new Event('DOMContentLoaded', {bubbles: true, __trusted: true}));
        if (streams.get(doc) !== stream) return;
        stream.ready = 'complete';
        doc.dispatchEvent(new Event('readystatechange', {__trusted: true}));
        if (streams.get(doc) !== stream) return;
        if (doc === docObj) globalThis.dispatchEvent(new Event('load', {__trusted: true}));
        else if (frame) {
            const active = () => frameStateOf(frame.element) === frame.state && frame.element.isConnected;
            if (!active()) return;
            fireChildLoad(doc.defaultView, doc);
            if (streams.get(doc) === stream && active()) frame.element.dispatchEvent(new Event('load', {__trusted: true}));
        }
    }
    function deliverStreamScript(id, docId, run) {
        const stream = pendingStreamScripts.get(id);
        pendingStreamScripts.delete(id);
        if (!stream || streams.get(stream.document) !== stream) return;
        const doc = stream.document;
        const win = doc === docObj ? null : host.scriptWindow(docId);
        if (doc !== docObj && !win) {
            stream.feed(null, 'abort', processStreamStep);
            stream.feed = null;
            return;
        }
        stream.blocked = 0;
        stream.inserting = true;
        stream.feed(null, 'enter', processStreamStep);
        try {
            stream.executing = (stream.executing ?? 0) + 1;
            let loaded;
            try { loaded = run(win); }
            finally { stream.executing--; }
            if (streams.get(doc) !== stream || (win && host.scriptWindow(docId) !== win)) return;
            if (win) host.fireFrameScript(win, id, loaded ? 'load' : 'error');
            else dispatchOnTarget(id, new Event(loaded ? 'load' : 'error', {__trusted: true}));
        } finally {
            stream.inserting = false;
            stream.feed?.(null, 'leave', processStreamStep);
        }
        if (streams.get(doc) !== stream || stream.blocked) return;
        stream.feed(null, 'resume', processStreamStep);
        if (!stream.blocked && stream.closeRequested) closeStream(doc);
    }
    function processStreamStep(scripts, inserted) {
        if (inserted) associateStreamElements(inserted);
        if (!scripts.length) return;
        this.executing = (this.executing ?? 0) + 1;
        try {
            const blocked = host.prepareScripts(scripts, deliverStreamScript);
            if (blocked != null) {
                this.blocked = blocked;
                pendingStreamScripts.set(blocked, this);
            }
        } finally { this.executing--; }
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
        try {
            stream.feed(input.toWellFormed(), 'write', processStreamStep);
        }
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

    function parseUnsafeDocument(realm, proto, args) {
        if (!args.length) throw new TypeError('Expected HTML');
        const markup = `${args[0]}`, options = args[1];
        if (options != null && typeof options !== 'object' && typeof options !== 'function')
            throw new TypeError('Expected parser options');
        if (options?.sanitizer !== undefined)
            throw new DOMException('The HTML sanitizer is unavailable', 'NotSupportedError');
        const id = host.parseHTMLUnsafe(realm, markup.toWellFormed());
        const doc = initDocument(Object.create(proto), 'text/html', id);
        shadowParsingDocuments.add(doc);
        host.installParsedShadows();
        return doc;
    }
    class Document extends Node {
        static parseHTMLUnsafe(html) { return parseUnsafeDocument(docObj[ID], Document.prototype, arguments); }
        get customElementRegistry() { return documentRegistry(this); }
        constructor() { super(); initDocument(this, 'application/xml'); }
        append(...nodes) {
            if (this !== docObj && !secondaryTypes.has(this)) throw new TypeError('Expected a Document');
            if (!nodes.length) return;
            // Convert every argument before moving any of the caller's nodes.
            for (let i = 0; i < nodes.length; i++)
                if (!(nodes[i] instanceof Node)) nodes[i] = `${nodes[i]}`;
            const fragment = nodes.length > 1 ? owned(this, new DocumentFragment()) : null;
            for (let i = 0; i < nodes.length; i++) {
                const node = typeof nodes[i] === 'string' ? owned(this, new Text(nodes[i])) : nodes[i];
                if (attrData.has(node)) throw new DOMException('Cannot insert an Attr', 'HierarchyRequestError');
                insertNode(fragment ?? this, node, host.append, null);
            }
            if (fragment) insertNode(this, fragment, host.append, null);
        }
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
        close() { checkStreamDocument(this); closeStream(this); }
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
        get URL() { return this === docObj ? host.docStr('url') : host.parsedDocumentInfo(this[ID], false); }
        get documentURI() { return this === docObj ? host.docStr('url') : host.parsedDocumentInfo(this[ID], false); }
        get origin() { return host.docStr('origin'); }
        get domain() { return host.docStr('domain'); }
        set domain(_v) { return false; }
        get compatMode() { return this === docObj ? host.docStr('compatMode') : host.parsedDocumentInfo(this[ID], true); }
        get characterSet() { return this === docObj ? (mainEncoding ??= host.docStr('encoding')) : responseEncodings.get(this) ?? 'UTF-8'; }
        get contentType() { return this === docObj ? 'text/html' : secondaryTypes.get(this) ?? host.getContent(this[ID], 'documentType'); }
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
        get rootElement() {
            const root = this.documentElement;
            return root?.localName === 'svg' && root.namespaceURI === 'http://www.w3.org/2000/svg' ? root : null;
        }
        get documentElement() { return this === docObj ? documentNode('documentElement') : wrapNode(host.navOne(this[ID], 'documentElement')); }
        get scrollingElement() { return this.documentElement || this.body; }
        get head() { return this === docObj ? documentNode('head') : this.querySelector('html > head'); }
        get currentScript() { return wrapNode(this === docObj ? host.docNode('currentScript') : host.navOne(this[ID], 'currentScript')); }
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
        get forms() {
            const list = this.querySelectorAll('form');
            for (const f of list) {
                const name = f.getAttribute && f.getAttribute('name');
                const id = f.getAttribute && f.getAttribute('id');
                if (name && !(name in list)) list[name] = f;
                if (id && !(id in list)) list[id] = f;
            }
            list.namedItem = (k) => list[k] || null;
            return list;
        }
        get scripts() { return this.querySelectorAll('script'); }
        get links() { return this.querySelectorAll('a[href], area[href]'); }
        get images() { return this.querySelectorAll('img'); }
        get anchors() { return this.querySelectorAll('a[name]'); }
        hasFocus() { return true; }
        get activeElement() {
            if (this !== docObj) return this.body || this.documentElement;
            if (host.focusedFrame && host.focusedFrame.isConnected) {
                return host.focusedFrame;
            }
            const el = wrapNode(host.docNode('activeElement'));
            if (el && el._shadowRootOwner && el._shadowRootOwner.host) {
                return el._shadowRootOwner.host;
            }
            return el;
        }
        hasFocus() { return this === docObj && this._hasFocus !== false && !this.hidden; }
        getSelection() { return this === docObj ? globalThis.getSelection() : null; }
        get children() { return host.navList(this[ID], 'children').map(wrapNode); }
        get firstElementChild() { return this.documentElement; }
        get lastElementChild() { return this.documentElement; }
        get childElementCount() { return this.documentElement ? 1 : 0; }
        getElementById(id) {
            if (!arguments.length) throw new TypeError('Expected an ID');
            return wrapNode(host.elementById(this[ID], false, `${id}`));
        }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        getElementsByTagName(tag) { return host.queryList(this[ID], 'getElementsByTagName', String(tag)).map(wrapNode); }
        getElementsByClassName(cls) { return host.queryList(this[ID], 'getElementsByClassName', String(cls)).map(wrapNode); }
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
        createElement(tag, options = undefined) {
            if (!arguments.length) throw new TypeError('Missing local name');
            tag = typeof tag === 'string' ? tag : `${tag}`;
            if (this === docObj && options === undefined && (!globalDefinitions || htmlInterfaces[tag]))
                return wrapNode(host.createElement(tag), tag);
            const selected = options?.customElementRegistry;
            const is = options?.is;
            const registry = creationRegistry(selected, this, is);
            const name = is === undefined ? null : `${is}`;
            if (this === docObj) {
                const def = tag.includes('-') && (registry === globalRegistry ? globalDefinitions : registryData.get(registry)?.defs)?.get(asciiLowerName(tag));
                if (def && !def.extends) return createAutonomous(def, null);
                const el = wrapNode(host.createElement(tag), tag);
                associateRegistry(el, registry, this);
                if (name !== null) {
                    host.setIsValue(el[ID], name);
                    if (registeredTags.size) upgradeElement(el);
                }
                return el;
            }
            const type = secondaryTypes.get(this) ?? host.getContent(this[ID], 'documentType');
            const el = owned(this, wrapNode(type === 'text/html' ? host.createElement(tag) :
                host.createNode('xmlElement', type === 'application/xhtml+xml' ? htmlNS : '', tag)));
            if (selected !== undefined || registry !== null) associateRegistry(el, registry, this);
            if (name !== null && el instanceof HTMLElement) host.setIsValue(el[ID], name);
            if (registry && registeredTags.size && el instanceof HTMLElement) upgradeElement(el);
            return el;
        }
        createElementNS(ns, tag, options = undefined) {
            if (arguments.length < 2) throw new TypeError('Expected namespace and qualified name');
            ns = ns == null ? '' : `${ns}`; tag = `${tag}`;
            const selected = options?.customElementRegistry;
            const is = options?.is;
            const registry = creationRegistry(selected, this, is), name = is === undefined ? null : `${is}`;
            if (ns === htmlNS && this === docObj && registeredTags.size && tag.includes('-')) {
                const colon = tag.indexOf(':');
                const def = registryData.get(registry)?.defs.get(tag.slice(colon + 1));
                if (def && !def.extends) {
                    if (colon >= 0) host.validateHtmlQName(tag);
                    return createAutonomous(def, colon < 0 ? null : tag.slice(0, colon));
                }
            }
            const el = owned(this, wrapNode(host.createNode('elementNS', ns, tag)));
            if (selected !== undefined || registry !== null) associateRegistry(el, registry, this);
            if (name !== null && el instanceof HTMLElement) host.setIsValue(el[ID], name);
            if (registry && registeredTags.size && el instanceof HTMLElement) upgradeElement(el);
            return el;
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
            if (this !== docObj && (constructor === Event || constructor === CustomEvent || constructor === MessageEvent)) {
                const frame = frameWindows.get(this.defaultView);
                if (frame?.html) constructor = host.frameEvents(frame)[constructor === Event ? 'Event' : constructor === MessageEvent ? 'MessageEvent' : 'CustomEvent'];
            }
            const event = constructor === TextEvent ? Reflect.construct(UIEvent, [''], TextEvent) : new constructor('', null);
            event[EV_STATE].initialized = false;
            return event;
        }
        elementFromPoint(x, y) {
            if (arguments.length < 2) throw new TypeError('Expected two coordinates');
            return wrapNode(hitTest(this, x, y, false));
        }
        elementsFromPoint(x, y) {
            if (arguments.length < 2) throw new TypeError('Expected two coordinates');
            return hitTest(this, x, y, true).map(id => wrapNode(id));
        }
        importNode(node, options = false) {
            if (this !== docObj && !secondaryTypes.has(this)) throw new TypeError('Expected a Document');
            const source = requireNodeId(node);
            let deep, fallback = documentRegistry(this);
            if (typeof options === 'object' || typeof options === 'function') {
                const registry = options?.customElementRegistry;
                if (registry !== undefined) {
                    if (registry === null) throw new TypeError('Expected a custom element registry');
                    if (registry !== fallback) fallback = creationRegistry(registry, this);
                }
                deep = !options?.selfOnly;
            } else deep = Boolean(options);
            if (!source) return cloneAttr(node, this);
            if (node === docObj || secondaryTypes.has(node) || shadowHosts?.has(node)) throw new DOMException('Cannot import this node', 'NotSupportedError');
            const copy = wrapNode(cloneInto(node, deep, this, fallback));
            if (registeredTags.size) upgradeSubtree(copy);
            return copy;
        }
        adoptNode(node) {
            const id = requireNodeId(node);
            if (node === docObj || secondaryTypes.has(node)) throw new DOMException('Cannot adopt a document', 'NotSupportedError');
            if (shadowHosts?.has(node)) throw new DOMException('Cannot adopt a shadow root', 'HierarchyRequestError');
            if (!id) {
                if (node.ownerElement) removeAttrNode(node.ownerElement, node);
                currentAttr(node).doc = this;
            } else {
                const parent = host.setNodeDocument(id, this[ID]);
                if (parent) (parent < 0 ? mutationNode(-parent)._attachedShadow : mutationNode(parent)).removeChild(node);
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
        constructor() { return constructCustom(new.target, HTMLHtmlElement); }
        get version() { return this.getAttribute('version') ?? ''; }
        set version(value) { this.setAttribute('version', value); }
    }
    class HTMLLinkElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLLinkElement); }
        get media() { return this.getAttribute('media') ?? ''; }
        set media(value) { this.setAttribute('media', value); }
    }
    function setShadowOwner(node, root) {
        if (!node || typeof node !== 'object') return;
        if (root) (shadowChildren ??= new WeakSet()).add(node);
        else shadowChildren?.delete(node);
        node._shadowRootOwner = root;
        if (host.navOne(node[ID], 'firstChild')) {
            for (const id of host.navList(node[ID], 'lightSubtree'))
                if (id !== node[ID]) mutationNode(id)._shadowRootOwner = root;
        }
    }
    // Successful argument conversion leaves an empty fragment. Reuse it only
    // if the page never obtained a wrapper for it (including during reentry).
    const replacementFragments = new WeakMap();
    const moveFrameBuiltins = host.frameBuiltins;
    function moveBefore(node, reference) {
        if (arguments.length < 2) throw new TypeError('Expected a node and reference');
        const backing = shadowHosts?.get(this) ?? this;
        if (!(this instanceof Element || this instanceof Document || this instanceof DocumentFragment))
            throw new TypeError('Expected a ParentNode');
        const parent = requireNodeId(backing), child = requireNodeId(node);
        const ref = reference == null ? 0 : requireNodeId(reference);
        const position = host.childListObservers && host.mutationPosition(parent, child, ref, false);
        const oldPosition = host.hasLiveRanges && host.childPosition(child);
        const oldScope = shadowHosts && node._shadowRootOwner;
        let reactions;
        try {
            if (!child) throw new DOMException('Cannot move an attribute', 'HierarchyRequestError');
            if (!ref && reference != null) throw new DOMException('Reference is not a child', 'NotFoundError');
            reactions = host.moveBefore(parent, child, ref, backing !== this);
        } catch (error) {
            const doc = this instanceof Document ? this : mutationNode(host.navOne(parent, 'ownerDocument'));
            const frame = streamForDocument(doc);
            if (frame && error instanceof DOMException)
                throw new (moveFrameBuiltins(frame.state.window, doc[ID]).DOMException)(error.message, error.name);
            throw error;
        }
        if (backing !== this || oldScope || (shadowHosts && backing._shadowRootOwner))
            setShadowOwner(node, backing !== this ? this : backing._shadowRootOwner ?? null);
        if (oldPosition) host.rangeMoved(oldPosition, child, nodeCache);
        if (position) {
            const source = mutationNode(position[0]);
            const from = oldScope && shadowHosts.get(oldScope) === source ? oldScope : source;
            globalThis.__notifyMutation('childList', from, {
                removedNodes:[node], previousSibling:mutationNode(position[1]), nextSibling:mutationNode(position[2])});
            globalThis.__notifyMutation('childList', this, {
                addedNodes:[node], previousSibling:mutationNode(position[3]), nextSibling:mutationNode(position[4])});
        }
        if (reactions) for (const id of reactions) {
            const el = cachedNode(id), def = customStates.get(el)?.def;
            if (!def) continue;
            for (const cb of def.moveCallbacks) {
                try { Reflect.apply(cb, el, []); } catch (error) { reportListenerError(error); }
            }
        }
    }
    for (const proto of [Element.prototype, DocumentFragment.prototype, Document.prototype])
        Object.defineProperty(proto, 'moveBefore', {value:moveBefore, writable:true, configurable:true, enumerable:true});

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
            removed = host.navList(id, backing !== this ? 'shadowChildren' : 'childNodes').map(mutationNode);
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
            if (childId) effects = (backing === this ? host.append : host.insertShadowChild)(id, childId, 0);
            const retained = new Set(added);
            for (const old of removed) if (!retained.has(old)) {
                const work = host.removeChild(id, old[ID], 0);
                if (work) detachFrames(work[1]);
            }
            for (const node of added)
                if (backing !== this || node._shadowRootOwner) setShadowOwner(node, backing !== this ? this : null);
        } else {
            effects = host.replaceChildren(id, childId);
            if (effects) detachFrames(effects[3]);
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
        // Stylesheets dispatch their own completion event after the response is checked.
        if (link._linkLoaded || /(?:^|[ \t\r\n\f])stylesheet(?:$|[ \t\r\n\f])/i.test(host.getAttr(link[ID], 'rel') ?? '')) return;
        link._linkLoaded = true;
        Promise.resolve().then(() => link.dispatchEvent(new Event('load')));
    }
    class HTMLScriptElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLScriptElement); }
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
    class HTMLHeadElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLHeadElement); }
    }
    class HTMLTitleElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLTitleElement); }
    }
    const templateContents = new WeakMap();
    class HTMLTemplateElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLTemplateElement); }
        get shadowRootMode() {
            const mode = this.getAttribute('shadowrootmode')?.toLowerCase();
            return mode === 'open' || mode === 'closed' ? mode : '';
        }
        set shadowRootMode(value) { this.setAttribute('shadowrootmode', value); }
        get shadowRootSlotAssignment() {
            return this.getAttribute('shadowrootslotassignment')?.toLowerCase() === 'manual' ? 'manual' : 'named';
        }
        set shadowRootSlotAssignment(value) { this.setAttribute('shadowrootslotassignment', value); }
        get shadowRootCustomElementRegistry() { return this.getAttribute('shadowrootcustomelementregistry') ?? ''; }
        set shadowRootCustomElementRegistry(value) { this.setAttribute('shadowrootcustomelementregistry', value); }
        get shadowRootClonable() { return this.hasAttribute('shadowrootclonable'); }
        set shadowRootClonable(value) { this.toggleAttribute('shadowrootclonable', Boolean(value)); }
        get shadowRootDelegatesFocus() { return this.hasAttribute('shadowrootdelegatesfocus'); }
        set shadowRootDelegatesFocus(value) { this.toggleAttribute('shadowrootdelegatesfocus', Boolean(value)); }
        get shadowRootSerializable() { return this.hasAttribute('shadowrootserializable'); }
        set shadowRootSerializable(value) { this.toggleAttribute('shadowrootserializable', Boolean(value)); }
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
    class HTMLSpanElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLSpanElement); }
    }
    class HTMLParagraphElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLParagraphElement); }
        get align() { return this.getAttribute('align') ?? ''; }
        set align(value) { this.setAttribute('align', value); }
    }
    class HTMLUnknownElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLUnknownElement); }
    }
    class HTMLDivElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLDivElement); }
        get align() { return this.getAttribute('align') ?? ''; }
        set align(value) { this.setAttribute('align', value); }
    }
    class HTMLBodyElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLBodyElement); }
    }
    class HTMLFrameSetElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLFrameSetElement); }
    }
    class HTMLAnchorElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLAnchorElement); }
    }
    class HTMLAreaElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLAreaElement); }
    }
    const scalarHref = Function.prototype.call.bind(String.prototype.toWellFormed);
    const hyperlinkCache = new WeakMap();
    function hyperlink(element) {
        const raw = host.attrNS('get', element[ID], null, 'href', '') ?? null;
        const base = host.nodeBaseURI(element[ID], false);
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
    function selectionUnavailable(el) {
        return el instanceof HTMLInputElement && noSelection.test(el.getAttribute('type'));
    }
    function requireSelection(el) {
        if (selectionUnavailable(el)) throw new DOMException('Input type has no text selection', 'InvalidStateError');
    }
    function inputTypeChanged(el, oldType, type) {
        if (noSelection.test(oldType) && !noSelection.test(type)) {
            el._selectionStart = el._selectionEnd = 0;
            el._selectionDirection = 'none';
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
        constructor() { return constructCustom(new.target, HTMLInputElement); }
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
            // The default getters read the end of the sanitized value.
            this._selectionStart = this._selectionEnd = undefined;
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
        get indeterminate() { return host.getControlFlag(this[ID], 'indeterminate'); }
        set indeterminate(v) { host.setControlFlag(this[ID], 'indeterminate', Boolean(v)); }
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
        constructor() { return constructCustom(new.target, HTMLTextAreaElement); }
        get value() { return host.getControlValue(this[ID]); }
        set value(v) {
            host.setControlValue(this[ID], String(v ?? ''));
            this._selectionStart = this._selectionEnd = undefined;
        }
        get defaultValue() { return host.getContent(this[ID], 'getChildText'); }
        set defaultValue(v) { this.textContent = String(v ?? ''); }
    }
    for (const proto of [HTMLInputElement.prototype, HTMLTextAreaElement.prototype]) {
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
        constructor() { return constructCustom(new.target, HTMLButtonElement); }
        get value() { return this.getAttribute('value') ?? ''; }
        set value(v) { this.setAttribute('value', String(v ?? '')); }
    }
    class HTMLOptionElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLOptionElement); }
        get value() {
            const attr = this.getAttribute('value');
            return attr !== null ? attr : (this.textContent || '').trim();
        }
        set value(v) { this.setAttribute('value', String(v ?? '')); }
    }
    class HTMLSelectElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLSelectElement); }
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
    const controlsFor = new WeakMap(), collectionItems = new WeakMap(), controlNames = new WeakMap();
    class HTMLCollection {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return collectionItems.get(this)().length; }
        item(index) {
            if (!arguments.length) throw new TypeError('Missing index');
            return collectionItems.get(this)()[index >>> 0] ?? null;
        }
        namedItem(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            return namedControl(this, `${name}`, false);
        }
    }
    class HTMLFormControlsCollection extends HTMLCollection {
        namedItem(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            return namedControl(this, `${name}`, true);
        }
    }
    class NodeList {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return collectionItems.get(this)().length; }
        item(index) {
            if (!arguments.length) throw new TypeError('Missing index');
            return collectionItems.get(this)()[index >>> 0] ?? null;
        }
    }
    class RadioNodeList extends NodeList {
        get value() {
            for (const el of collectionItems.get(this)())
                if (radioControl(el) && host.getControlFlag(el[ID], 'checked')) return host.attrNS('get', el[ID], null, 'value', '') ?? 'on';
            return '';
        }
        set value(value) {
            value = `${value}`;
            for (const el of collectionItems.get(this)())
                if (radioControl(el) && (host.attrNS('get', el[ID], null, 'value', '') ?? 'on') === value) {
                    host.setControlFlag(el[ID], 'checked', true);
                    break;
                }
        }
    }
    function radioControl(el) {
        return el instanceof HTMLInputElement && asciiLowerName(host.attrNS('get', el[ID], null, 'type', '') ?? '') === 'radio';
    }
    for (const iface of [HTMLCollection, HTMLFormControlsCollection, NodeList, RadioNodeList, DOMTokenList])
        Object.defineProperty(iface.prototype, Symbol.toStringTag, {value:iface.name, configurable:true});
    for (const iface of [HTMLCollection, NodeList, DOMTokenList])
        Object.defineProperty(iface.prototype, Symbol.iterator, {value:Array.prototype.values, configurable:true, writable:true});
    for (const key of ['entries','keys','values','forEach'])
        for (const iface of [NodeList, DOMTokenList])
            Object.defineProperty(iface.prototype, key, {value:Array.prototype[key], configurable:true, writable:true});
    function namesForControls(items) {
        let names = controlNames.get(items);
        if (names) return names;
        names = new Map();
        for (const el of items) {
            const id = host.attrNS('get', el[ID], null, 'id', '');
            const name = host.attrNS('get', el[ID], null, 'name', '');
            for (const key of id === name ? [id] : [id, name]) {
                if (!key) continue;
                let matches = names.get(key);
                if (!matches) names.set(key, matches = []);
                matches.push(el);
            }
        }
        controlNames.set(items, names);
        return names;
    }
    function namedControl(collection, name, multiple) {
        const items = collectionItems.get(collection);
        if (!items) throw new TypeError('Expected an HTMLCollection');
        if (!name) return null;
        const found = namesForControls(items()).get(name);
        return multiple && found?.length > 1
            ? indexedCollection(RadioNodeList, () => namesForControls(items()).get(name) ?? [])
            : found?.[0] ?? null;
    }
    function indexedCollection(iface, items) {
        let collection;
        const named = iface === HTMLFormControlsCollection || iface === HTMLCollection;
        function entry(t, k) {
            const i = arrayIndex(k);
            if (i >= 0) return items()[i];
            if (named && typeof k === 'string' && !Reflect.has(t, k))
                return namedControl(collection, k, iface === HTMLFormControlsCollection) ?? undefined;
        }
        collection = new Proxy(Object.create(iface.prototype), {
            get(t, k, r) { return entry(t,k) ?? Reflect.get(t,k,r); },
            has(t, k) { return Reflect.has(t,k) || entry(t,k) !== undefined; },
            getOwnPropertyDescriptor(t, k) {
                const value = entry(t,k);
                return value ? {value, writable:false, configurable:true, enumerable:arrayIndex(k) >= 0} : Reflect.getOwnPropertyDescriptor(t,k);
            },
            ownKeys(t) {
                const list = items(), keys = new Set(list.map((_, i) => String(i)));
                if (named) for (const key of namesForControls(list).keys())
                    if (arrayIndex(key) < 0 && !Reflect.has(t,key)) keys.add(key);
                return [...keys, ...Reflect.ownKeys(t)];
            },
            defineProperty(t,k,d) { return arrayIndex(k) < 0 && !entry(t,k) && Reflect.defineProperty(t,k,d); },
            deleteProperty(t,k) { return !entry(t,k) && Reflect.deleteProperty(t,k); },
            preventExtensions() { return false; },
        });
        collectionItems.set(collection, items);
        return collection;
    }
    function listedControls(owner, form) {
        let collection = controlsFor.get(owner);
        if (collection) return collection;
        let revision, controls;
        collection = indexedCollection(form ? HTMLFormControlsCollection : HTMLCollection, () => {
            const next = host.treeRevision();
            if (next === revision) return controls;
            controls = host.listedControls(owner[ID]).map(mutationNode);
            revision = next;
            return controls;
        });
        controlsFor.set(owner, collection);
        return collection;
    }
    class HTMLFormElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLFormElement); }
        get elements() {
            if (!(this instanceof HTMLFormElement)) throw new TypeError('Expected a form');
            return listedControls(this, true);
        }
    }
    class HTMLLabelElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLLabelElement); }
        get htmlFor() { return host.attrNS('get', this[ID], null, 'for', '') ?? ''; }
        set htmlFor(value) { writeAttributeNS(this, 'set', null, 'for', 'for', `${value}`); }
        get control() { return mutationNode(host.labelControl(this[ID])); }
        get form() {
            const id = host.labelControl(this[ID]);
            return id ? mutationNode(host.handlerEnvironment(id)[1]) : null;
        }
    }
    class HTMLMeterElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLMeterElement); }
    }
    class HTMLProgressElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLProgressElement); }
    }
    class HTMLOutputElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLOutputElement); }
    }
    const labelsFor = new WeakMap();
    function controlLabels(el) {
        let list = labelsFor.get(el);
        if (!list) {
            const id = el[ID];
            let revision, labels;
            list = indexedCollection(NodeList, () => {
                const next = host.treeRevision();
                if (next !== revision) {
                    labels = host.controlLabels(id).map(mutationNode);
                    revision = next;
                }
                return labels;
            });
            labelsFor.set(el, list);
        }
        return list;
    }
    for (const iface of [HTMLButtonElement, HTMLInputElement, HTMLMeterElement, HTMLOutputElement,
                         HTMLProgressElement, HTMLSelectElement, HTMLTextAreaElement]) {
        Object.defineProperty(iface.prototype, 'labels', {enumerable:true, configurable:true, get() {
            if (!(this instanceof iface)) throw new TypeError('Invalid receiver');
            if (iface === HTMLInputElement && host.attrNS('get', this[ID], null, 'type', '')?.toLowerCase() === 'hidden') return null;
            return controlLabels(this);
        }});
    }
    // CustomElements Registry (window.customElements)
    const registryData = new WeakMap(), nodeRegistries = new Map();
    let activeDefinition, globalDefinitions;
    function documentRegistry(doc) {
        return doc === docObj ? globalRegistry : nodeRegistries.get(doc[ID]) ?? null;
    }
    host.installFrameRegistry = (win, doc, parsedMarkup) => {
        const registry = new CustomElementRegistry();
        registryData.get(registry).globalDocument = doc;
        registryData.get(registry).documents.add(doc[ID]);
        nodeRegistries.set(doc[ID], registry);
        Object.defineProperty(win, 'customElements', {get:() => registry, enumerable:true, configurable:true});
        if (parsedMarkup) host.installParsedShadows();
    };
    function elementRegistry(el) {
        const stored = nodeRegistries.get(el[ID]);
        if (stored !== undefined) return stored;
        // An unassociated node follows the new document only if it has a global registry.
        const doc = host.navOne(el[ID], 'ownerDocument');
        if (doc === docObj[ID]) return globalRegistry;
        const registry = nodeRegistries.get(doc);
        return registryData.get(registry)?.globalDocument ? registry : null;
    }
    function associateRegistry(node, registry, doc) {
        if (registry === null || registryData.get(registry).globalDocument !== doc) {
            nodeRegistries.set(node[ID], registry);
            if (registry) registryData.get(registry).documents.add(doc[ID]);
        }
    }
    const attachClonedShadow = Element.prototype.attachShadow;
    Object.defineProperty(globalThis, '__agentBrowserAttachParsedTemplate', {configurable:true, value(id) {
        const template = mutationNode(id), el = template.parentElement;
        if (!el || el._attachedShadow || customStates.get(el)?.def?.noShadow) return;
        const attr = name => host.attrNS('get', id, null, name, '');
        const mode = attr('shadowrootmode')?.toLowerCase();
        if (mode !== 'open' && mode !== 'closed') return;
        const root = attachClonedShadow.call(el, {
            mode, delegatesFocus:attr('shadowrootdelegatesfocus') !== undefined,
            clonable:attr('shadowrootclonable') !== undefined, serializable:attr('shadowrootserializable') !== undefined,
            slotAssignment:attr('shadowrootslotassignment')?.toLowerCase() === 'manual' ? 'manual' : 'named',
            customElementRegistry:attr('shadowrootcustomelementregistry') !== undefined ? null : undefined
        }, parsedShadowToken);
        const content = host.navOne(id, 'templateContent');
        host.insertShadowChild(el[ID], content, 0);
        host.removeChild(el[ID], id, 0);
        associateShadowChildren(el, root, elementRegistry(root));
        if (registeredTags.size) upgradeSubtree(root);
    }});
    host.installParsedShadows = () => {
        for (const init of host.takeParsedShadows()) {
            const el = mutationNode(init.id);
            const root = attachClonedShadow.call(el, init, parsedShadowToken);
            associateShadowChildren(el, root, elementRegistry(root));
        }
    };
    function cloneInto(source, deep, target, fallback) {
        const copies = clonableShadows || nodeRegistries.size || (target && fallback !== documentRegistry(target)) ? [null] : null;
        const id = host.cloneNode(source[ID], deep, target?.[ID] ?? 0, copies);
        if (!copies || !copies[0].length) return id;
        const sourceDoc = source === docObj || secondaryTypes.has(source) ? source : mutationNode(host.navOne(source[ID], 'ownerDocument'));
        const targetId = target?.[ID] ?? (source === sourceDoc ? id : sourceDoc[ID]);
        const sourceDefault = documentRegistry(sourceDoc);
        const targetDefault = targetId === docObj[ID] ? globalRegistry : nodeRegistries.get(targetId) ?? null;
        const targetGlobal = registryData.get(targetDefault)?.globalDocument ? targetDefault : null;
        // Without an explicit source association, an ordinary copy already has
        // its destination's default. Avoid materializing a registry for it.
        const implicit = sourceDefault ?? (target ? fallback : null);
        const followsDocument = !clonableShadows && (registryData.get(implicit)?.globalDocument
            ? targetGlobal === targetDefault : implicit === null && targetDefault === null);
        const elements = copies[0];
        for (let i = 0; i < elements.length; i += 3) {
            const src = elements[i], copy = elements[i+1], owner = elements[i+2];
            // Template contents belong to an inert document with its own fallback.
            const nested = owner !== targetId;
            const original = nodeRegistries.get(src);
            if (original === undefined && followsDocument) continue;
            let registry = original === undefined ? (nested ? null : sourceDefault) : original;
            if (registry === null && target && !nested) registry = fallback;
            let data = registryData.get(registry);
            if (data?.globalDocument) {
                registry = nested ? null : targetGlobal;
                data = registryData.get(registry);
            }
            if (data && !data.globalDocument) {
                nodeRegistries.set(copy, registry);
                data.documents.add(owner);
            } else if (!registry && (original === null || (!nested && targetDefault !== null))) {
                nodeRegistries.set(copy, null);
            }
            const shadow = clonableShadows?.get(src);
            if (shadow) {
                const doc = mutationNode(owner);
                let registry = elementRegistry(shadow);
                if (registryData.get(registry)?.globalDocument) registry = nested ? null : targetGlobal;
                const clonedRoot = attachClonedShadow.call(mutationNode(copy), {
                    mode:shadow.mode, delegatesFocus:shadow.delegatesFocus, serializable:shadow.serializable,
                    slotAssignment:shadow.slotAssignment, clonable:true, customElementRegistry:registry
                }, declarativeRoots.has(shadow) ? parsedShadowToken : undefined);
                for (const child of host.navList(src, 'shadowChildren')) {
                    const cloned = cloneInto(mutationNode(child), true, doc, null);
                    host.insertShadowChild(copy, cloned, 0);
                    setShadowOwner(mutationNode(cloned), clonedRoot);
                }
            }
        }
        return id;
    }
    function setParsedRegistry(root, registry) {
        const elements = host.navList(root[ID], 'lightElements');
        for (let i = 0; i < elements.length; i++) nodeRegistries.set(elements[i], registry);
    }
    function creationRegistry(value, doc, is) {
        if (value === undefined) return documentRegistry(doc);
        if (value !== null) {
            const data = registryData.get(value);
            if (!data) throw new TypeError('Expected a custom element registry');
            if (data.globalDocument && data.globalDocument !== doc)
                throw new DOMException('Registry belongs to a different document', 'NotSupportedError');
        }
        if (is !== undefined) throw new DOMException('Cannot specify both is and customElementRegistry', 'NotSupportedError');
        return value;
    }
    function constructDefinition(def) {
        if (def.registry === globalRegistry && !activeDefinition) return Reflect.construct(def.ctor, []);
        const prior = activeDefinition;
        activeDefinition = def;
        try { return Reflect.construct(def.ctor, []); }
        finally { activeDefinition = prior; }
    }
    const customStates = new WeakMap(), internalsTargets = new WeakMap();
    class ElementInternals {
        get shadowRoot() {
            const el = internalsTargets.get(this);
            if (!el) throw new TypeError('Invalid receiver');
            return internalsRoots.has(el._attachedShadow) ? el._attachedShadow : null;
        }
        constructor() { throw new TypeError('Illegal constructor'); }
        get form() {
            const el = internalsTargets.get(this);
            if (!el) throw new TypeError('Invalid receiver');
            if (!customStates.get(el)?.def?.formAssociated) throw new DOMException('Not form-associated', 'NotSupportedError');
            const id = host.handlerEnvironment(el[ID])[1];
            return id ? mutationNode(id) : null;
        }
        get labels() {
            const el = internalsTargets.get(this);
            if (!el) throw new TypeError('Invalid receiver');
            if (!customStates.get(el)?.def?.formAssociated) throw new DOMException('Not form-associated', 'NotSupportedError');
            return controlLabels(el);
        }
    }
    globalThis.ElementInternals = ElementInternals;
    Object.defineProperty(HTMLElement.prototype, 'attachInternals', {configurable:true, enumerable:true, writable:true, value:function() {
        const state = customStates.get(this);
        if (!state?.def || state.def.extends || state.internals || state.def.noInternals) throw new DOMException('Element cannot attach internals', 'NotSupportedError');
        const internals = Object.create(ElementInternals.prototype);
        state.internals = internals;
        internalsTargets.set(internals, this);
        return internals;
    }});
    function constructCustom(ctor, active) {
        const def = activeDefinition?.ctor === ctor ? activeDefinition : globalData.ctors.get(ctor);
        if (!def || ctor === active || def.iface !== active) throw new TypeError('Invalid HTML constructor');
        const proposed = ctor.prototype;
        const proto = proposed !== null && (typeof proposed === 'object' || typeof proposed === 'function') ? proposed : active.prototype;
        if (def.stack.length) {
            const last = def.stack.length - 1, el = def.stack[last];
            if (!el) throw new TypeError('Element is already constructed');
            def.stack[last] = null;
            Object.setPrototypeOf(el, proto);
            return el;
        }
        const tag = def.extends ?? def.name;
        const id = host.createElement(tag);
        let el;
        if (def.extends) {
            el = wrapNode(id, tag);
            host.setIsValue(id, def.name);
            Object.setPrototypeOf(el, proto);
        } else {
            el = Object.create(proto);
            registerNode(el, id);
        }
        if (def.registry !== globalRegistry) nodeRegistries.set(el[ID], def.registry);
        customStates.set(el, {def});
        host.finishCustomElement(el[ID], def.formAssociated);
        return el;
    }
    const ownDescriptor = Object.getOwnPropertyDescriptor;
    function createAutonomous(def, prefix) {
        if (!def.legacy) {
            try {
                // Fresh creation calls the constructor without pushing an existing node
                // onto the upgrade stack. The returned node may be a different instance.
                const result = constructDefinition(def);
                const id = customStates.has(result) ? result[ID] :
                    result && typeof result === 'object' && host.cloneClass(result) !== 'Proxy'
                        ? ownDescriptor(result, ID)?.value : undefined;
                if (!id || cachedNode(id) !== result) throw new TypeError('Constructor must return an HTML element');
                host.checkCreatedElement(id, def.name, prefix);
                return result;
            } catch (error) {
                reportListenerError(error);
            }
        }
        const id = prefix === null ? host.createElement(def.name) :
            host.createNode('elementNS', htmlNS, prefix + ':' + def.name);
        const el = wrapNode(id, def.name);
        if (def.registry !== globalRegistry) nodeRegistries.set(el[ID], def.registry);
        if (def.legacy) upgradeCustomElement(el, def);
        else {
            Object.setPrototypeOf(el, HTMLUnknownElement.prototype);
            customStates.set(el, {def:null});
        }
        return el;
    }
    const upgradeCustomElement = (el, def) => {
        if (customStates.has(el) || !(el instanceof HTMLElement)) return;
        const state = {def, upgrading:true};
        const initialAttributes = def.observedAttributes.length
            ? Array.from(attributeMap(el), attr => [attr.localName, attr.value, attr.namespaceURI]) : [];
        customStates.set(el, state);
        const proto = def.legacy;
        if (def.extends || !def.legacy) {
            def.stack.push(el);
            try {
                if (constructDefinition(def) !== el) throw new TypeError('Constructor did not return its element');
            } catch (error) {
                state.def = null;
                reportListenerError(error);
                return;
            } finally { def.stack.pop(); }
        } else if (proto) {
            // Existing host components can supply callbacks without subclassing HTMLElement.
            for (const key of Object.getOwnPropertyNames(proto)) {
                if (key === 'constructor') continue;
                const desc = Object.getOwnPropertyDescriptor(proto, key);
                if (desc) Object.defineProperty(el, key, desc);
            }
        }
        host.finishCustomElement(el[ID], def.formAssociated);
        state.upgrading = false;
        for (const [local, value, ns] of initialAttributes) {
            if (def.observedAttributes.includes(local))
                runAttrCallback(def.attributeChangedCallback, el, local, null, value, ns);
        }
        if (def.connectedCallback && host.isConnected(el[ID])) {
            Reflect.apply(def.connectedCallback, el, []);
        }
    };
    function upgradeElement(el, tag) {
        if (customStates.has(el)) return;
        tag ??= host.nodeInfo(el[ID]);
        const registry = elementRegistry(el);
        if (!registry) return;
        const defs = registryData.get(registry).defs;
        let def = defs.get(tag);
        if (def?.extends || !def) {
            if (!builtinTags.has(tag)) return;
            def = defs.get(host.isValue(el[ID]));
            if (def?.extends !== tag) return;
        }
        upgradeCustomElement(el, def);
    }
    function upgradeSubtree(root, registry) {
        const backing = shadowHosts?.get(root);
        for (const id of host.customElementCandidates((backing ?? root)[ID], !!backing, null)) {
            const el = mutationNode(id);
            if (!registry || elementRegistry(el) === registry) upgradeElement(el);
        }
    }
    function insertMarkup(target, markup, position) {
        const replace = position === undefined, observed = host.childListObservers;
        const upgrade = registeredTags.size && (markup.includes('-') || (builtinTags.size && markup.includes('&')));
        let parent, prev, next, registry, shadow;
        if (observed || upgrade || nodeRegistries.size || (shadowChildren && target._shadowRootOwner)) {
            parent = replace || position === 'beforebegin' || position === 'afterend' ? target.parentNode : target;
            if (parent) {
                registry = nodeRegistries.get(parent[ID]);
                shadow = shadowHosts?.has(parent) ? parent : shadowChildren && parent._shadowRootOwner;
                if (observed || upgrade || registry !== undefined || shadow) {
                    prev = replace || position === 'beforebegin' ? target.previousSibling :
                        position === 'afterend' ? target : position === 'beforeend' ? target.lastChild : null;
                    next = replace || position === 'afterend' ? target.nextSibling :
                        position === 'beforebegin' ? target : position === 'afterbegin' ? target.firstChild : null;
                }
            }
        }
        const flags = host.setContent(target[ID], replace ? 'setOuterHTML' : 'insertAdjacentHTML', markup, position ?? '');
        if (flags & 2) host.pruneFrameTimers?.();
        if (!parent || !(observed || ((flags & 4) && upgrade) || registry !== undefined || shadow)) return;
        if (replace && shadow) setShadowOwner(target, null);
        const added = observed && [], candidates = (flags & 4) && upgrade && [];
        for (let node = prev ? prev.nextSibling : parent.firstChild; node && node !== next; node = node.nextSibling) {
            if (added) added.push(node);
            if (shadow) setShadowOwner(node, shadow);
            if (node instanceof Element) {
                if (registry !== undefined) setParsedRegistry(node, registry);
                if (candidates) {
                    for (const id of host.customElementCandidates(node[ID], false, null)) candidates.push(mutationNode(id));
                }
            }
        }
        if (added && (replace || added.length)) globalThis.__notifyMutation('childList', parent, {
            addedNodes:added, removedNodes:replace ? [target] : [], previousSibling:prev, nextSibling:next
        });
        if (candidates) for (const el of candidates) upgradeElement(el);
    }
    const builtinTags = new Set(), registeredTags = new Set();
    function stringSequence(value) {
        if (value === undefined) return [];
        if (value === null || (typeof value !== 'object' && typeof value !== 'function'))
            throw new TypeError('Expected a sequence of strings');
        const result = [];
        for (const item of value) result.push(`${item}`);
        return result;
    }
    class CustomElementRegistry {
        constructor() {
            registryData.set(this, {defs:new Map(), ctors:new Map(), waiters:new Map(), defining:false, documents:new Set()});
        }
        define(name, constructor, _options = {}) {
            const data = registryData.get(this);
            const tag = `${name}`;
            if (!host.isConstructor(constructor)) throw new TypeError('Expected a constructor');
            const ext = _options?.extends;
            const local = ext === undefined ? null : `${ext}`;
            if (!host.validCustomName(tag)) throw new DOMException('Invalid custom element name', 'SyntaxError');
            if (data.defs.has(tag)) throw new DOMException('Name already registered', 'NotSupportedError');
            if (data.ctors.has(constructor)) throw new DOMException('Constructor already registered', 'NotSupportedError');
            if (local !== null && !Object.hasOwn(htmlInterfaces, local)) throw new DOMException('Unknown built-in element', 'NotSupportedError');
            if (data.defining) throw new DOMException('Definition already in progress', 'NotSupportedError');
            let def;
            data.defining = true;
            try {
                const proto = constructor.prototype;
                if (!proto || (typeof proto !== "object" && typeof proto !== "function")) throw new TypeError("Expected a constructor prototype");
                const callback = key => {
                    const cb = proto[key];
                    if (cb !== undefined && typeof cb !== 'function') throw new TypeError('Expected a custom element lifecycle callback');
                    return cb;
                };
                const connectedCallback = callback('connectedCallback'), disconnected = callback('disconnectedCallback');
                const moved = callback('connectedMoveCallback'), adoptedCallback = callback('adoptedCallback');
                const attributeChangedCallback = callback('attributeChangedCallback');
                const observedAttributes = attributeChangedCallback ? stringSequence(constructor.observedAttributes) : [];
                const disabled = stringSequence(constructor.disabledFeatures);
                const formAssociated = Boolean(constructor.formAssociated);
                const formCallbacks = formAssociated ? ['formAssociatedCallback', 'formResetCallback', 'formDisabledCallback', 'formStateRestoreCallback'].map(callback) : null;
                const legacy = !(proto instanceof HTMLElement) && (connectedCallback || attributeChangedCallback) ? proto : null;
                def = {registry:this, name:tag, legacy, connectedCallback, adoptedCallback, attributeChangedCallback, observedAttributes, formCallbacks,
                    moveCallbacks:moved ? [moved] : [disconnected, connectedCallback].filter(Boolean),
                    ctor:constructor, formAssociated:local === null && formAssociated, noInternals:disabled.includes('internals'), noShadow:disabled.includes('shadow'),
                    extends:local, iface:local === null ? HTMLElement : htmlInterfaces[local], stack:[]};
            } finally { data.defining = false; }
            if (def.observedAttributes.length) hasAttributeReactions = true;
            data.defs.set(tag, def);
            if (this === globalRegistry) globalDefinitions = data.defs;
            data.ctors.set(constructor, def);
            const candidateTag = local ?? tag;
            if (!registeredTags.has(candidateTag)) {
                registeredTags.add(candidateTag);
                host.registerUpgradeTag(candidateTag);
            }
            if (local !== null) builtinTags.add(local);
            const candidates = [];
            for (const doc of data.documents) {
                const defaultRegistry = doc === docObj[ID] ? globalRegistry : nodeRegistries.get(doc) ?? null;
                for (const id of host.customElementCandidates(doc, false, candidateTag)) {
                    const el = mutationNode(id);
                    const registry = nodeRegistries.has(id) ? nodeRegistries.get(id) : defaultRegistry;
                    if (registry === this && (local === null || host.isValue(id) === tag)) candidates.push(el);
                }
            }
            for (const el of candidates) upgradeCustomElement(el, def);
            const waiter = data.waiters.get(tag);
            if (waiter) {
                data.waiters.delete(tag);
                waiter.resolve(constructor);
            }
        }
        get(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            const def = registryData.get(this).defs.get(`${name}`);
            return def ? def.ctor : undefined;
        }
        getName(constructor) {
            if (typeof constructor !== 'function') throw new TypeError('Expected a function');
            return registryData.get(this).ctors.get(constructor)?.name ?? null;
        }
        whenDefined(name) {
            if (!arguments.length) return Promise.reject(new TypeError('Missing name'));
            const data = registryData.get(this);
            let tag;
            try { tag = `${name}`; } catch (error) { return Promise.reject(error); }
            if (!host.validCustomName(tag)) return Promise.reject(new DOMException("Invalid custom element name", "SyntaxError"));
            const existing = data.defs.get(tag);
            if (existing) return Promise.resolve(existing.ctor);
            let waiter = data.waiters.get(tag);
            if (!waiter) {
                waiter = Promise.withResolvers();
                data.waiters.set(tag, waiter);
            }
            return waiter.promise;
        }
        initialize(root) {
            if (!(root instanceof Node)) throw new TypeError('Expected a node');
            const doc = root instanceof Document ? root : root.ownerDocument;
            const globalDoc = registryData.get(this).globalDocument;
            if (globalDoc && doc !== globalDoc)
                throw new DOMException('Document belongs to a different global registry', 'NotSupportedError');
            if (root instanceof Document && !root.customElementRegistry) nodeRegistries.set(root[ID], this);
            const backing = shadowHosts?.get(root);
            if (backing && elementRegistry(root) === null) {
                if (globalDoc) nodeRegistries.delete(root[ID]);
                else nodeRegistries.set(root[ID], this);
                host.shadowScopedRegistry(backing[ID], !globalDoc);
            }
            const roots = backing ? host.navList(backing[ID], 'shadowChildren') : [root[ID]];
            const candidates = [];
            for (const id of roots) {
                for (const child of host.navList(id, 'lightElements')) {
                    const el = mutationNode(child);
                    if (elementRegistry(el) === null) {
                        if (globalDoc) nodeRegistries.delete(child);
                        else nodeRegistries.set(child, this);
                    }
                    if (elementRegistry(el) === this && registeredTags.size) candidates.push(el);
                }
            }
            registryData.get(this).documents.add(doc[ID]);
            for (const el of candidates) upgradeElement(el);
        }
        upgrade(root) {
            if (!(root instanceof Node)) throw new TypeError('Expected a node');
            if (registeredTags.size) upgradeSubtree(root, this);
        }
    }
    const globalRegistry = new CustomElementRegistry(), globalData = registryData.get(globalRegistry);
    globalThis.CustomElementRegistry = CustomElementRegistry;
    Object.defineProperty(globalThis, 'customElements', {get:() => globalRegistry, enumerable:true, configurable:true});
    Object.defineProperty(CustomElementRegistry.prototype, Symbol.toStringTag, {value:'CustomElementRegistry', configurable:true});

    class HTMLFieldSetElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLFieldSetElement); }
        get elements() {
            if (!(this instanceof HTMLFieldSetElement)) throw new TypeError('Expected a fieldset');
            return listedControls(this, false);
        }
    }
    class HTMLCanvasElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLCanvasElement); }
        get width() { return host.canvasSize(this[ID])[0]; }
        set width(value) { super.width = value; }
        get height() { return host.canvasSize(this[ID])[1]; }
        set height(value) { super.height = value; }
    }
    function frameState(el, parentBaseUrl, initialInsertion = false) {
        const cached = frameStateOf(el);
        if (cached?.fetchOk && cached.owner === docObj &&
            host.canReuseMainFrame(el[ID])) return cached;
        return host.loadFrame(el, parentBaseUrl, initialInsertion);
    }
    host.ensureFrameLoaded = frameState;
    class HTMLIFrameElement extends HTMLElement {
        constructor() { return constructCustom(new.target, HTMLIFrameElement); }
        get contentWindow() { return frameState(this)?.window ?? null; }
        get contentDocument() { return frameState(this)?.document ?? null; }
        get width() { return this.getAttribute('width') ?? ''; }
        set width(value) { this.setAttribute('width', value); }
        get height() { return this.getAttribute('height') ?? ''; }
        set height(value) { this.setAttribute('height', value); }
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

    // Web IDL installs each interface's unscopable members on its own prototype.
    const parentMembers = ['prepend','append','replaceChildren'], childMembers = ['before','after','replaceWith','remove'];
    for (const [proto, names] of [[Document.prototype,parentMembers], [DocumentFragment.prototype,parentMembers],
        [Element.prototype,[...parentMembers,...childMembers,'slot']], [DocumentType.prototype,childMembers],
        [CharacterData.prototype,childMembers]]) {
        const value = Object.create(null);
        for (const name of names) value[name] = true;
        Object.defineProperty(proto, Symbol.unscopables, {value, configurable:true});
    }
    const bodyHandlers = new WeakSet();
    const reflectedHandlers = new Set([
        'onblur', 'onerror', 'onfocus', 'onload', 'onresize', 'onscroll',
        'onafterprint', 'onbeforeprint', 'onbeforeunload', 'onhashchange', 'onlanguagechange',
        'onmessage', 'onmessageerror', 'onoffline', 'ononline', 'onpagehide', 'onpagereveal',
        'onpageshow', 'onpageswap', 'onpopstate', 'onrejectionhandled', 'onstorage',
        'onunhandledrejection', 'onunload',
    ]);
    function handlerWindow(body) {
        const id = host.navOne(body[ID], 'ownerDocument');
        if (id === docObj[ID]) return globalThis;
        const doc = cachedNode(id), view = doc?.defaultView;
        return view && frameForWindow(view)?.document === doc ? view : null;
    }
    const handlerValues = new Map();
    function fireChildLoad(win, doc) {
        const listeners = win[JS_LISTENERS], list = listeners?.get('load');
        if (!list?.length) return;
        const frame = frameForWindow(win);
        const EventClass = frame.html ? host.frameEvents(frame).Event : Event;
        const event = new EventClass('load'), st = event[EV_STATE];
        // Window load uses the document as its legacy target; only the Window is on its path.
        st.target = doc;
        st.path = [win];
        st.isTrusted = true;
        dispatchJsListeners(win, event, st, listeners, list);
    }
    host.fireChildLoad = fireChildLoad;
    host.fireFrameScript = (win, id, type) => {
        const event = new (host.frameEvents(frameForWindow(win)).Event)(type);
        event[EV_STATE].isTrusted = true;
        dispatchOnTarget(id, event);
    };
    host.fireFrameLoad = frame => {
        // load does not bubble. Without a capture listener, only the element can observe it.
        if (!capturesLoad && !bubbleTargets.has(frame) && !handlerValues.get('onload').get(frame) &&
            host.inlineHandlerSource(frame[ID], 'onload') == null) return;
        dispatchOnTarget(frame[ID], new Event('load', {__proto__: null, __trusted: true}));
    };
    const fireParserFrameLoad = host.fireFrameLoad;
    host.parserBlankFrame = id => {
        const el = cachedNode(id);
        if (el || capturesLoad || host.hasAttr(id, 'onload')) fireParserFrameLoad(el ?? wrapNode(id));
    };
    function updateHandler(element, name, source, checkPolicy) {
        const values = handlerValues.get(name);
        if (!values) return;
        if (checkPolicy && source !== null) {
            if (reflectedHandlers.has(name) && !bodyHandlers.has(element) && !(name in HTMLElement.prototype)) return;
            if (!host.checkInlineHandler(element[ID], name)) {
                // A later adoption into a less restrictive document must not activate this source.
                if (typeof values.get(element) !== 'function') values.set(element, null);
                return;
            }
        }
        if (bodyHandlers.has(element) && reflectedHandlers.has(name)) {
            const view = handlerWindow(element);
            if (view) setHandlerValue(values, view, name, source);
        } else {
            values.delete(element);
        }
    }
    globalThis.__agentBrowserInstallBodyHandlers = id => {
        const body = wrapNode(id);
        for (const attr of body.attributes) {
            if (!attr.namespaceURI) updateHandler(body, attr.name, attr.value, true);
        }
    };

    const addHandler = EventTarget.prototype.addEventListener;
    const removeHandler = EventTarget.prototype.removeEventListener;
    let observedFrameLoadHandler = false;
    function setHandlerValue(values, target, prop, value) {
        if (prop === 'onload' && value != null && !observedFrameLoadHandler && target instanceof HTMLIFrameElement) {
            host.observeFrameLoadHandler();
            observedFrameLoadHandler = true;
        }
        values.set(target, value);
        if (prop === 'onload' || prop === 'onresize') {
            const frame = frameForWindow(target);
            if (!frame) return;
            const slot = prop === 'onload' ? 'loadHandler' : 'resizeHandler', type = prop.slice(2);
            if (value != null && !frame[slot]) {
                frame[slot] = event => {
                    const fn = target[prop];
                    if (typeof fn === 'function' && activeEventHandler(frame.documentId, fn) &&
                        fn.call(target, event) === false) event.preventDefault();
                };
                addHandler.call(target, type, frame[slot]);
            } else if (value == null && frame[slot]) {
                removeHandler.call(target, type, frame[slot]);
                frame[slot] = null;
            }
            return;
        }
        if (prop !== 'onmessage') return;
        const frame = frameWindows.get(target);
        if (frame) host.setFrameMessage(frame, typeof value === 'string' ? event => {
            const fn = target.onmessage;
            if (fn) fn.call(target, event);
        } : value);
    }
    const frameHandlerDescriptors = Object.create(null);
    host.installFrameHandlers = proto => Object.defineProperties(proto, frameHandlerDescriptors);
    function defineHandler(prop, prototypes) {
        const values = new WeakMap();
        handlerValues.set(prop, values);
        const descriptor = {
            configurable: true, enumerable: true,
            get() {
                const current = values.get(this);
                if (current === undefined || (current !== null && typeof current === 'object'))
                    return this instanceof Element ? attributeHandler(this, prop, values, current) : null;
                if (typeof current !== 'string') return current;
                const owner = frameForWindow(this), doc = owner ? owner.document : docObj;
                const frame = owner && streamForDocument(doc);
                if (owner && (!frame?.scripting || !host.activeEventNode(owner.documentId))) return null;
                values.set(this, null);
                try {
                    const fn = compileHandler(prop, current, doc, frame, null, null);
                    setHandlerValue(values, this, prop, fn);
                    return fn;
                } catch (error) { reportListenerError(error, undefined, false, owner ?? topErrorState); return null; }
            },
            set(fn) { setHandlerValue(values, this, prop, typeof fn === 'function' ? fn : null); },
        };
        if (reflectedHandlers.has(prop)) frameHandlerDescriptors[prop] = descriptor;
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

    // The active HTML constructor determines which local names it may construct.
    const htmlInterfaces = Object.create(null);
    function htmlInterface(name, parent = HTMLElement) {
        const iface = { [name]: class extends parent {
            constructor() { return constructCustom(new.target, iface); }
        } }[name];
        return iface;
    }
    const mediaInterface = htmlInterface('HTMLMediaElement');
    htmlInterfaces.a = HTMLAnchorElement;
    htmlInterfaces.area = HTMLAreaElement;
    htmlInterfaces.audio = htmlInterface('HTMLAudioElement', mediaInterface);
    htmlInterfaces.br = htmlInterface('HTMLBRElement');
    htmlInterfaces.base = htmlInterface('HTMLBaseElement');
    htmlInterfaces.body = HTMLBodyElement;
    htmlInterfaces.button = HTMLButtonElement;
    htmlInterfaces.canvas = HTMLCanvasElement;
    htmlInterfaces.dl = htmlInterface('HTMLDListElement');
    htmlInterfaces.data = htmlInterface('HTMLDataElement');
    htmlInterfaces.datalist = htmlInterface('HTMLDataListElement');
    htmlInterfaces.details = htmlInterface('HTMLDetailsElement');
    htmlInterfaces.dialog = htmlInterface('HTMLDialogElement');
    htmlInterfaces.dir = htmlInterface('HTMLDirectoryElement');
    htmlInterfaces.div = HTMLDivElement;
    for (const tag of 'abbr acronym address article aside b basefont bdi bdo big center cite code dd dfn dt em figcaption figure footer header hgroup i kbd main mark nav nobr noembed noframes noscript plaintext rb rp rt rtc ruby s samp search section small strike strong sub summary sup tt u var wbr'.split(' ')) htmlInterfaces[tag] = HTMLElement;
    htmlInterfaces.embed = htmlInterface('HTMLEmbedElement');
    htmlInterfaces.fieldset = HTMLFieldSetElement;
    htmlInterfaces.font = htmlInterface('HTMLFontElement');
    htmlInterfaces.form = HTMLFormElement;
    htmlInterfaces.frame = htmlInterface('HTMLFrameElement');
    htmlInterfaces.frameset = HTMLFrameSetElement;
    htmlInterfaces.hr = htmlInterface('HTMLHRElement');
    htmlInterfaces.head = HTMLHeadElement;
    htmlInterfaces.h1 = htmlInterfaces.h2 = htmlInterfaces.h3 = htmlInterfaces.h4 = htmlInterfaces.h5 = htmlInterfaces.h6 = htmlInterface('HTMLHeadingElement');
    htmlInterfaces.html = HTMLHtmlElement;
    htmlInterfaces.iframe = HTMLIFrameElement;
    htmlInterfaces.img = htmlInterface('HTMLImageElement');
    htmlInterfaces.input = HTMLInputElement;
    htmlInterfaces.li = htmlInterface('HTMLLIElement');
    htmlInterfaces.label = HTMLLabelElement;
    htmlInterfaces.legend = htmlInterface('HTMLLegendElement');
    htmlInterfaces.link = HTMLLinkElement;
    htmlInterfaces.map = htmlInterface('HTMLMapElement');
    htmlInterfaces.marquee = htmlInterface('HTMLMarqueeElement');
    htmlInterfaces.menu = htmlInterface('HTMLMenuElement');
    htmlInterfaces.meta = htmlInterface('HTMLMetaElement');
    for (const [property, attribute] of [['httpEquiv', 'http-equiv'], ['content', 'content']]) {
        Object.defineProperty(htmlInterfaces.meta.prototype, property, {
            configurable: true, enumerable: true,
            get() { return this.getAttribute(attribute) ?? ''; },
            set(value) { this.setAttribute(attribute, `${value}`); },
        });
    }
    htmlInterfaces.meter = HTMLMeterElement;
    htmlInterfaces.del = htmlInterfaces.ins = htmlInterface('HTMLModElement');
    htmlInterfaces.ol = htmlInterface('HTMLOListElement');
    htmlInterfaces.object = htmlInterface('HTMLObjectElement');
    htmlInterfaces.optgroup = htmlInterface('HTMLOptGroupElement');
    htmlInterfaces.option = HTMLOptionElement;
    htmlInterfaces.output = HTMLOutputElement;
    htmlInterfaces.p = HTMLParagraphElement;
    htmlInterfaces.param = htmlInterface('HTMLParamElement');
    htmlInterfaces.picture = htmlInterface('HTMLPictureElement');
    htmlInterfaces.listing = htmlInterfaces.pre = htmlInterfaces.xmp = htmlInterface('HTMLPreElement');
    htmlInterfaces.progress = HTMLProgressElement;
    htmlInterfaces.blockquote = htmlInterfaces.q = htmlInterface('HTMLQuoteElement');
    htmlInterfaces.script = HTMLScriptElement;
    htmlInterfaces.select = HTMLSelectElement;
    htmlInterfaces.selectedcontent = htmlInterface('HTMLSelectedContentElement');
    htmlInterfaces.slot = htmlInterface('HTMLSlotElement');
    htmlInterfaces.source = htmlInterface('HTMLSourceElement');
    htmlInterfaces.span = HTMLSpanElement;
    htmlInterfaces.style = htmlInterface('HTMLStyleElement');
    htmlInterfaces.caption = htmlInterface('HTMLTableCaptionElement');
    htmlInterfaces.td = htmlInterfaces.th = htmlInterface('HTMLTableCellElement');
    htmlInterfaces.col = htmlInterfaces.colgroup = htmlInterface('HTMLTableColElement');
    htmlInterfaces.table = htmlInterface('HTMLTableElement');
    htmlInterfaces.tr = htmlInterface('HTMLTableRowElement');
    htmlInterfaces.tbody = htmlInterfaces.tfoot = htmlInterfaces.thead = htmlInterface('HTMLTableSectionElement');
    htmlInterfaces.template = HTMLTemplateElement;
    htmlInterfaces.textarea = HTMLTextAreaElement;
    htmlInterfaces.time = htmlInterface('HTMLTimeElement');
    htmlInterfaces.title = HTMLTitleElement;
    htmlInterfaces.track = htmlInterface('HTMLTrackElement');
    htmlInterfaces.ul = htmlInterface('HTMLUListElement');
    htmlInterfaces.video = htmlInterface('HTMLVideoElement', mediaInterface);

    const defineNodeProperty = Object.defineProperty, nodeIdDescriptor = {__proto__: null, value: 0};
    function registerNode(obj, id) {
        nodeIdDescriptor.value = id;
        defineNodeProperty(obj, ID, nodeIdDescriptor);
        nodeCache.set(id, obj);
    }
    function wrapNode(id, htmlTag) {
        if (!id || id <= 0) return null;
        const fresh = typeof htmlTag === 'string';
        const existing = !fresh && nodeCache.get(id);
        if (existing) {
            host.nodeType(id);
            return existing;
        }
        const known = fresh && htmlInterfaces[htmlTag];
        const info = known ? htmlTag : fresh ? asciiLowerName(htmlTag) : host.nodeInfo(id);
        return wrapFreshNode(id, info, known);
    }
    function wrapFreshNode(id, info, known) {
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
                proto = local === 'script' ? SVGScriptElement.prototype : local === 'a' ? SVGAElement.prototype : SVGElement.prototype;
            } else if (ns !== 'http://www.w3.org/1999/xhtml') {
                proto = Element.prototype;
            } else {
                const iface = known || htmlInterfaces[local] || (local.includes('-') && (registeredTags.has(local) || host.validCustomName(local)) ? HTMLElement : HTMLUnknownElement);
                proto = iface.prototype;
            }
        }
        const obj = Object.create(proto);
        if (proto === HTMLBodyElement.prototype || proto === HTMLFrameSetElement.prototype) bodyHandlers.add(obj);
        if (html && (local === 'canvas' || local === 'img' || local === 'video') ||
            local === 'image' && ns === 'http://www.w3.org/2000/svg') canvasImageElements.set(obj,local);
        registerNode(obj, id);
        return obj;
    }
    globalThis.__agentBrowserEditText = function(el, text, start, end) {
        if (el.disabled || el.readOnly || (el.localName !== 'textarea' &&
            !(el.localName === 'input' && /^(text|search|url|email|tel|password|number)$/.test(el.type)))) return false;
        const value = el.value;
        const limit = el.type === 'number' ? -1 : el.maxLength;
        if (limit >= 0 && text.length > Math.max(0, limit - value.length + end - start)) {
            text = text.slice(0, Math.max(0, limit - value.length + end - start)).replace(/[\uD800-\uDBFF]$/, '');
            if (!text) return false;
        }
        host.editControlValue(el[ID], value.slice(0, start) + text + value.slice(end));
        if (!selectionUnavailable(el)) el.setSelectionRange(start + text.length, start + text.length);
        return true;
    };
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
    host.rangeFragment = (start, markup) => {
        const parsed = host.parseRangeFragment(start[ID], markup);
        const frag = Object.create(DocumentFragment.prototype);
        registerNode(frag, parsed[0]);
        const context = parsed[1];
        // Template contents parse without a registry, even when their host has one.
        const registry = context ? nodeRegistries.get(context) : null;
        if (registry !== undefined && !registryData.get(registry)?.globalDocument)
            setParsedRegistry(frag, registry);
        if (registry !== null && registeredTags.size && (markup.includes('-') || (builtinTags.size && markup.includes('&')))) upgradeSubtree(frag);
        return frag;
    };
    host.nodeById = wrapNode;
    globalThis.__agentBrowserSyncValueTracker = (id, previous) => {
        const tracker = wrapNode(id)?._valueTracker;
        if (typeof tracker?.setValue === 'function') tracker.setValue(previous);
    };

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
    globalThis.ShadowRoot = ShadowRoot;
    globalThis.Element = Element;
    for (const iface of new Set([...Object.values(htmlInterfaces), HTMLUnknownElement, mediaInterface])) {
        Object.defineProperty(globalThis, iface.name, {value:iface, writable:true, configurable:true});
        Object.defineProperty(iface.prototype, Symbol.toStringTag, {value:iface.name, configurable:true});
    }
    globalThis.ValidityState = ValidityState;
    Object.assign(globalThis, {HTMLCollection, HTMLFormControlsCollection, NodeList, RadioNodeList});
    globalThis.DOMTokenList = DOMTokenList;
    globalThis.SVGAElement = SVGAElement;
    Object.defineProperty(SVGAElement.prototype, Symbol.toStringTag, {value:'SVGAElement', configurable:true});
    reflectTokenList(Element.prototype, 'classList', 'class');
    reflectTokenList(Element.prototype, 'part', 'part');
    reflectTokenList(HTMLLinkElement.prototype, 'sizes', 'sizes');
    reflectTokenList(HTMLOutputElement.prototype, 'htmlFor', 'for');
    reflectTokenList(HTMLIFrameElement.prototype, 'sandbox', 'sandbox', ['allow-scripts', 'allow-same-origin']);
    reflectTokenList(HTMLLinkElement.prototype, 'relList', 'rel', ['stylesheet']);
    for (const iface of [HTMLAnchorElement, HTMLAreaElement, HTMLFormElement, SVGAElement])
        reflectTokenList(iface.prototype, 'relList', 'rel', []);
    globalThis.SVGElement = SVGElement;
    globalThis.SVGScriptElement = SVGScriptElement;
    globalThis.SVGAnimatedString = SVGAnimatedString;
    class XMLDocument extends Document { constructor() { throw new TypeError('Illegal constructor'); } }
    for (const type of [Document, XMLDocument, DocumentFragment]) {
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
    Object.defineProperty(Document.prototype, 'append', {enumerable:true});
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
    globalData.globalDocument = docObj;
    globalData.documents.add(docObj[ID]);
    const setWindowPrototype = Object.setPrototypeOf;
    function windowInterface(doc, proto, Window) {
        const id = requireNodeId(doc);
        const named = host.windowProperties(proto, key => {
            const ids = host.windowNamedItems(id, key);
            if (ids === null) return null;
            let first = 0, count = 0;
            for (let i = 0; i < ids.length; i++) {
                if (ids[i] < 0) {
                    const win = frameState(mutationNode(-ids[i]))?.window;
                    if (win) return win;
                } else { first = ids[i]; count++; }
            }
            if (count === 1) return mutationNode(first);
            if (count) return indexedCollection(HTMLCollection, () => {
                const ids = host.windowNamedItems(id, key), items = [];
                if (ids === null) return items;
                for (let i = 0; i < ids.length; i++) {
                    if (ids[i] > 0) items[items.length] = mutationNode(ids[i]);
                }
                return items;
            });
        });
        setWindowPrototype(Window.prototype, named);
        return named;
    }
    host.windowInterface = windowInterface;
    class Window {
        constructor() { throw new TypeError('Illegal constructor'); }
    }
    setWindowPrototype(Window.prototype, EventTarget.prototype);
    Object.setPrototypeOf(globalThis, Window.prototype);
    Object.defineProperty(globalThis, 'Window', {value:Window, writable:true, configurable:true});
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
    Object.defineProperty(globalThis, '__agentBrowserReportError', { value(error, location, muted, win) { reportListenerError(error, location, muted, win ? frameWindows.get(win) : undefined); } });
    Object.defineProperty(globalThis, '__agentBrowserGetCallback', {
        value: activeCallbackByKey,
        enumerable: false,
        configurable: true,
    });
    host.installParsedShadows();
})

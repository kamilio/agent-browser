((EV_STATE, eventTime, defineEventProperty, TypeError, tag, messages, register) => {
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
    function initialize(st, type, bubbles, cancelable) {
        st.type = type;
        st.initialized = true;
        st.target = null;
        st.isTrusted = false;
        st.bubbles = !!bubbles;
        st.cancelable = !!cancelable;
        st.canceled = false;
        st.stopped = false;
        st.immediate = false;
    }
    class Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            if (typeof type !== 'string') type = `${type}`;
            if (type.length > 256) throw new TypeError('Invalid event type');
            if (init != null && typeof init !== 'object' && typeof init !== 'function') {
                throw new TypeError('Invalid event init dictionary');
            }
            if (register) register(this);
            this[EV_STATE] = {
                __proto__: null,
                type,
                bubbles: !!init?.bubbles,
                cancelable: !!init?.cancelable,
                composed: !!init?.composed,
                isTrusted: !register && !!init?.__trusted,
                timeStamp: eventTime(),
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
            initialize(st, type, bubbles, cancelable);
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
    defineEventProperty(Event.prototype, 'srcElement', {
        __proto__: null,
        get() { return this.target; },
        configurable: true,
    });

    class CustomEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this[EV_STATE].detail = init?.detail ?? null;
        }
        get detail() { return this[EV_STATE].detail; }
        initCustomEvent(type, bubbles = false, cancelable = false, detail = null) {
            if (!arguments.length) throw new TypeError('Expected an event type');
            type = `${type}`;
            const st = this[EV_STATE];
            if (st.dispatching) return;
            initialize(st, type, bubbles, cancelable);
            st.detail = detail;
        }
    }

    function portList(value) {
        if (value === undefined) return undefined;
        if (value === null || (typeof value !== 'object' && typeof value !== 'function'))
            throw new TypeError('Expected a sequence of MessagePorts');
        const ports = [];
        for (const port of value) {
            if (!messages.port(port)) throw new TypeError('Expected a MessagePort');
            messages.append(ports, port);
        }
        return messages.freeze(ports);
    }
    function messageSource(value) {
        if (value != null && !messages.source(value)) throw new TypeError('Invalid message source');
        return value ?? null;
    }
    class MessageEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            const data = init?.data, id = init?.lastEventId;
            const lastEventId = id === undefined ? '' : `${id}`;
            const raw = init?.origin, origin = raw === undefined ? '' : messages.wellFormed(`${raw}`);
            const ports = portList(init?.ports), source = messageSource(init?.source);
            messages.set(this, {__proto__:null, data:data === undefined ? null : data, origin, lastEventId, ports, source});
            this[EV_STATE].isTrusted = false;
        }
        get data() { return messages.get(this).data; }
        get origin() { return messages.get(this).origin ?? ''; }
        get lastEventId() { return messages.get(this).lastEventId ?? ''; }
        get source() { return messages.get(this).source ?? null; }
        get ports() { return messages.get(this).ports ??= messages.freeze([]); }
        initMessageEvent(type, bubbles = false, cancelable = false, data = null, origin = '', lastEventId = '', source = null, ports = undefined) {
            if (!arguments.length || !messages.get(this)) throw new TypeError('Expected a MessageEvent and type');
            type = `${type}`;
            origin = messages.wellFormed(`${origin}`);
            lastEventId = `${lastEventId}`;
            source = messageSource(source);
            ports = portList(ports);
            const state = this[EV_STATE];
            if (state.dispatching) return;
            initialize(state, type, bubbles, cancelable);
            messages.set(this, {__proto__:null, data, origin, lastEventId, source, ports});
        }
    }

    function postedMessage(record) {
        const event = messages.create(MessageEvent.prototype);
        event[EV_STATE] = {__proto__:null, type:'message', bubbles:false, cancelable:false,
            composed:false, isTrusted:true, timeStamp:eventTime()};
        defineEventProperty(event, 'isTrusted', trustedDescriptor);
        if (record.ports) messages.freeze(record.ports);
        messages.set(event, record);
        return event;
    }

    defineEventProperty(Event.prototype, tag, {__proto__: null, value: 'Event', configurable: true});
    defineEventProperty(CustomEvent.prototype, tag, {__proto__: null, value: 'CustomEvent', configurable: true});
    defineEventProperty(MessageEvent.prototype, tag, {__proto__: null, value: 'MessageEvent', configurable: true});
    return {__proto__: null, Event, CustomEvent, MessageEvent, defaultEventInit, postedMessage};
})

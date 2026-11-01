((EV_STATE, eventTime, defineEventProperty, TypeError, tag, register) => {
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

    defineEventProperty(Event.prototype, tag, {__proto__: null, value: 'Event', configurable: true});
    defineEventProperty(CustomEvent.prototype, tag, {__proto__: null, value: 'CustomEvent', configurable: true});
    return {__proto__: null, Event, CustomEvent, defaultEventInit};
})

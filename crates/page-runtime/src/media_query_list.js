((EventTarget, Event, ops, frame) => {
    class MediaQueryListEvent extends Event {
        #media; #matches;
        constructor(type, init = {}) {
            if (!arguments.length) throw new TypeError('Expected an event type');
            super(type, init);
            this.#media = init?.media === undefined ? '' : `${init.media}`;
            this.#matches = !!init?.matches;
        }
        get media() { return this.#media; }
        get matches() { return this.#matches; }
    }
    const key = Symbol();
    class MediaQueryList extends EventTarget {
        #query;
        constructor(token, query) {
            if (token !== key) throw new TypeError('Illegal constructor');
            super();
            this.#query = ops.register(this, frame, query);
        }
        get media() { return ops.serialize(this.#query); }
        get matches() {
            const q = this.#query;
            if (!frame && !q.pointer && typeof innerWidth === 'number' && q.width === innerWidth &&
                typeof innerHeight === 'number' && q.height === innerHeight)
                return q.matches;
            return ops.matches(frame, q);
        }
        addListener(callback) {
            if (!arguments.length) throw new TypeError('Expected a listener');
            this.addEventListener('change', callback);
        }
        removeListener(callback) {
            if (!arguments.length) throw new TypeError('Expected a listener');
            this.removeEventListener('change', callback);
        }
        #onchange = null;
        get onchange() { return this.#onchange; }
        set onchange(value) {
            const fn = typeof value === 'function' ? value : null;
            if (!this.#onchange && fn) this.addListener(this.#handle);
            if (this.#onchange && !fn) this.removeListener(this.#handle);
            this.#onchange = fn;
        }
        #handle(event) { this.#onchange?.(event); }
    }
    function matchMedia(query) {
        'use strict';
        if (!arguments.length) throw new TypeError('Expected a media query');
        const target = ops.receiver(this, frame);
        if (target === undefined) throw new TypeError('Expected a Window');
        if (target !== frame) return ops.match(target, query);
        const raw = `${query}`;
        return new MediaQueryList(key, raw);
    }
    return {matchMedia, MediaQueryList, MediaQueryListEvent};
})

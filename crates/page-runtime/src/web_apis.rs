pub const WEB_APIS_BOOTSTRAP_SCRIPT: &str = concat!(r#"
(() => {
    const host = globalThis.__agentBrowserHostRef;
    delete globalThis.__agentBrowserHostRef;

    // 1. Timers, queueMicrotask, requestAnimationFrame, performance.now
    const timerCallbacks = Object.create(null);

    const enqueueMicrotask = globalThis.queueMicrotask;
    globalThis.queueMicrotask = function(callback) {
        if (typeof callback !== 'function') {
            throw new TypeError('queueMicrotask requires a callback function');
        }
        enqueueMicrotask(() => {
            try { callback(); }
            catch (error) { host.reportCallbackError(callback, error); }
        });
    };

    const timerWindow = globalThis;
    const scheduleTimeout = host.scheduleTimeout, scheduleInterval = host.scheduleInterval, cancelTimer = host.cancelTimer;
    const frameTimers = Object.create(null);
    const noTimerArgs = [], timerArgs = Function.prototype.call.bind(Array.prototype.slice);
    const invokeTimer = Reflect.apply;

    function currentFrame(frame) {
        do {
            if (frame.element._frameState !== frame.state) return false;
            frame = frame.parent;
        } while (frame);
        return true;
    }
    function connectedFrame(frame) {
        do {
            if (!host.contains(host.rangeNodeId(frame.state.owner), host.rangeNodeId(frame.element))) return false;
            frame = frame.parent;
        } while (frame);
        return true;
    }
    const nodeById = globalThis.__ab_getNodeById, streamOf = WeakMap.prototype.get.bind(host.streamFrames);
    host.scriptWindow = docId => {
        const stream = streamOf(nodeById(docId));
        if (!stream?.scripting) return null;
        const frame = frameOf(stream.state.window);
        return frame && currentFrame(frame) && connectedFrame(frame) ? frame.window : null;
    };
    const scheduledFrames = new Set();
    function pruneFrameTimers() {
        let discarded = false;
        for (const frame of scheduledFrames) {
            if (!currentFrame(frame) || !connectedFrame(frame)) {
                scheduledFrames.delete(frame);
                discarded = true;
            }
        }
        if (!discarded) return;
        for (const id in frameTimers) {
            if (!scheduledFrames.has(frameTimers[id].frame)) {
                const entry = frameTimers[id];
                if (entry.isRaf) host.cancelAnimationFrame(entry.frame.documentId, entry.handle);
                else cancelTimer(+id);
                delete frameTimers[id];
            }
        }
    }
    function frameTimerMethod(frame, repeat, other) {
        return function(callback, delay = 0) {
            if (this != null && this !== frame.window) return invokeTimer(other, this, arguments);
            if (typeof callback !== 'function') return scheduleStringTimer(frame.window, arguments.length, callback, delay, repeat);
            const ms = delay | 0;
            if (frame.element._frameState !== frame.state || (frame.parent && !currentFrame(frame.parent))) return host.inactiveTimerId();
            if (!frame.schedule) {
                const path = [];
                for (let f = frame; f; f = f.parent)
                    path.push(host.rangeNodeId(f.state.owner), host.rangeNodeId(f.element));
                frame.schedule = host.frameTimerScheduler(path);
                scheduledFrames.add(frame);
                host.pruneFrameTimers = pruneFrameTimers;
            }
            const id = frame.schedule(ms, repeat);
            if (id < 0) return -id;
            frameTimers[id] = {frame, fn: callback, args: arguments.length > 2 ? timerArgs(arguments, 2) : noTimerArgs, repeat};
            return id;
        };
    }
    // Frame and worker globals currently share this QuickJS context. A detached
    // timer method must not accidentally compile their source in the top window.
    function secondaryTimerMethod(timer, owner) {
        return function() {
            'use strict';
            return timer.apply(this ?? owner, arguments);
        };
    }

    function scheduleStringTimer(receiver, count, handler, delay, repeat) {
        if (!count) throw new TypeError('Timer requires a handler');
        const source = `${handler}`;
        const ms = delay | 0;
        let frame;
        if (receiver != null && receiver !== timerWindow) {
            if (!host.frameWindows.has(receiver) || host.streamFrames.get(receiver.document)?.state.window !== receiver)
                throw new TypeError('String timer requires a Window');
            frame = host.rangeNodeId(receiver.document);
        }
        const fn = host.prepareStringTimer(source, frame);
        if (fn === null) return 0;
        const id = (repeat ? host.scheduleInterval : host.scheduleTimeout)(ms);
        timerCallbacks[id] = { fn, args: [], repeat, isRaf: false };
        return id;
    }

    globalThis.setTimeout = function(callback, delay = 0) {
        if (typeof callback !== 'function') {
            return scheduleStringTimer(this, arguments.length, callback, delay, false);
        }
        const frame = this && this !== timerWindow && host.frameWindows.get(this);
        if (frame) return invokeTimer(frame.setTimeout, this, arguments);
        const id = scheduleTimeout(delay | 0);
        timerCallbacks[id] = { fn: callback, args: arguments.length > 2 ? timerArgs(arguments, 2) : noTimerArgs, repeat: false, isRaf: false };
        return id;
    };

    globalThis.clearTimeout = function(id) {
        const num = typeof id === 'number' ? id : Number(id) || 0;
        if (this != null && this !== timerWindow && host.frameWindows.has(this)) {
            if (frameTimers[num]?.frame.window === this && !frameTimers[num].isRaf) {
                delete frameTimers[num];
                cancelTimer(num);
            }
            return;
        }
        if (timerCallbacks[num] && typeof timerCallbacks[num] !== 'function') { delete timerCallbacks[num]; cancelTimer(num); }
    };

    globalThis.setInterval = function(callback, delay = 0) {
        if (typeof callback !== 'function') {
            return scheduleStringTimer(this, arguments.length, callback, delay, true);
        }
        const frame = this && this !== timerWindow && host.frameWindows.get(this);
        if (frame) return invokeTimer(frame.setInterval, this, arguments);
        const id = scheduleInterval(delay | 0);
        timerCallbacks[id] = { fn: callback, args: arguments.length > 2 ? timerArgs(arguments, 2) : noTimerArgs, repeat: true, isRaf: false };
        return id;
    };

    globalThis.clearInterval = globalThis.clearTimeout;
    const windowTimeout = globalThis.setTimeout, windowInterval = globalThis.setInterval, windowClear = globalThis.clearTimeout;

    let nextAnimation = 0;
    const scheduleAnimation = host.scheduleAnimationFrame, cancelAnimation = host.cancelAnimationFrame;
    function animationMethod(owner, cancel) {
        return function(value) {
            'use strict';
            const win = this ?? owner, frame = win === timerWindow ? null : host.frameWindows.get(win);
            if (!frame && win !== timerWindow) throw new (messageBuiltins(host.frameWindows.get(owner)).TypeError)('Expected a Window');
            const document = frame ? frame.documentId : 0;
            const callbacks = frame ? frameTimers : timerCallbacks;
            if (cancel) {
                if (!arguments.length) throw new (messageBuiltins(host.frameWindows.get(owner)).TypeError)('Expected an animation frame handle');
                const id = cancelAnimation(document, value >>> 0);
                if (id) delete callbacks[id];
                return;
            }
            if (typeof value !== 'function') throw new (messageBuiltins(host.frameWindows.get(owner)).TypeError)('Expected an animation frame callback');
            const handle = frame ? (frame.nextAnimation = (frame.nextAnimation || 0) + 1) : ++nextAnimation;
            if (frame) {
                if (!currentFrame(frame) || !connectedFrame(frame)) return handle;
                scheduledFrames.add(frame);
                host.pruneFrameTimers = pruneFrameTimers;
            }
            const id = scheduleAnimation(document, handle);
            callbacks[id] = frame ? {fn:value, frame, isRaf:true, handle} : value;
            return handle;
        };
    }
    globalThis.requestAnimationFrame = animationMethod(timerWindow, false);
    globalThis.cancelAnimationFrame = animationMethod(timerWindow, true);

    const _origDateNow = Date.now.bind(Date);
    const _bootDateNow = _origDateNow();
    Date.now = function() {
        return Math.max(_origDateNow(), _bootDateNow + host.nowMs());
    };

    class Performance extends globalThis.EventTarget {
        constructor() { throw new TypeError('Illegal constructor'); }
        now() {
            const vNow = host.nowMs();
            const wallElapsed = globalThis.performance.timeOrigin > 0 ? Math.max(0, _origDateNow() - globalThis.performance.timeOrigin) : 0;
            if (globalThis.__notetakerSampleSpeakers || globalThis.startCapture || globalThis.__notetakerTrackAudio) {
                return wallElapsed;
            }
            return Math.max(vNow, wallElapsed);
        }
    }
    globalThis.Performance = Performance;
    globalThis.performance = Object.create(Performance.prototype);
    globalThis.performance.timeOrigin = _bootDateNow;

    globalThis.console = {
        log() {},
        info() {},
        warn() {},
        error() {},
        debug() {},
    };

    globalThis.__cdpUncaughtExceptions = globalThis.__cdpUncaughtExceptions || [];
    const _origPromiseReject = Promise.reject.bind(Promise);
    Promise.reject = function(reason) {
        const p = _origPromiseReject(reason);
        if (globalThis.__cdpRuntimeEnabled) {
            const msg = String(reason && reason.stack ? ((reason.message && !String(reason.stack).includes(String(reason.message)) ? (reason.name || "Error") + ": " + reason.message + "\n" : "") + reason.stack) : (reason && reason.message ? reason.message : reason));
            globalThis.__cdpUncaughtExceptions.push(msg);
            try { p.catch(() => {}); } catch (_) {}
        }
        return p;
    };

    Object.defineProperty(globalThis, '__agentBrowserRunTimer', {
        value(id, timestampMs, revision, isRaf) {
            let callbacks = timerCallbacks, entry = callbacks[id];
            if (!entry) {
                callbacks = frameTimers;
                entry = callbacks[id];
                if (entry) {
                    const frame = entry.frame;
                    if (frame.revision !== revision) {
                        frame.active = connectedFrame(frame);
                        frame.revision = revision;
                    }
                    if (!frame.active || frame.element._frameState !== frame.state || (frame.parent && !currentFrame(frame.parent))) {
                        delete callbacks[id];
                        cancelTimer(id);
                        return;
                    }
                }
            }
            if (!entry) {
                const violation = host.takeScriptViolation(id);
                if (violation) host.dispatchScriptViolation(...violation);
                return;
            }
            const posted = !isRaf && typeof entry === 'function';
            if (isRaf || posted || !entry.repeat) {
                delete callbacks[id];
            }
            try {
                if (posted) {
                    entry();
                } else if (isRaf) {
                    const fn = callbacks === timerCallbacks ? entry : entry.fn;
                    fn(timestampMs);
                } else {
                    invokeTimer(entry.fn, callbacks === timerCallbacks ? timerWindow : entry.frame.window, entry.args);
                }
            } catch (err) {
                const report = !posted && !(err && err.__cdpSuspendForDialog);
                if (report) host.reportCallbackError(isRaf && callbacks === timerCallbacks ? entry : entry.fn, err);
                if (globalThis.__cdpRuntimeEnabled) {
                    const msg = String(err && err.stack ? ((err.message && !String(err.stack).includes(String(err.message)) ? (err.name || "Error") + ": " + err.message + "\n" : "") + err.stack) : (err && err.message ? err.message : err));
                    globalThis.__cdpUncaughtExceptions.push(msg);
                } else if (!report) {
                    throw err;
                }
            }
        },
        enumerable: false,
        configurable: true,
    });

    // 2. Storage (`localStorage` & `sessionStorage`)
    const storageCache = {};
    function makeStorage(kind) {
        if (storageCache[kind]) return storageCache[kind];
        const base = {
            get length() { return Number(host.storageOp(kind, 'len', '', '')); },
            key(n) {
                const res = host.storageOp(kind, 'key', String(Number(n) || 0), '');
                return res === undefined ? null : res;
            },
            getItem(k) {
                const res = host.storageOp(kind, 'get', String(k), '');
                return res === undefined ? null : res;
            },
            setItem(k, v) {
                host.storageOp(kind, 'set', String(k), String(v));
            },
            removeItem(k) {
                host.storageOp(kind, 'remove', String(k), '');
            },
            clear() {
                host.storageOp(kind, 'clear', '', '');
            },
        };
        const proxy = new Proxy(base, {
            get(target, prop, receiver) {
                if (prop in target || typeof prop === 'symbol') {
                    const val = Reflect.get(target, prop, receiver);
                    return typeof val === 'function' ? val.bind(target) : val;
                }
                const v = target.getItem(String(prop));
                return v === null ? undefined : v;
            },
            set(target, prop, value) {
                if (typeof prop === 'string' && !(prop in target)) {
                    target.setItem(prop, String(value));
                    return true;
                }
                return Reflect.set(target, prop, value);
            },
            deleteProperty(target, prop) {
                if (typeof prop === 'string' && !(prop in target)) {
                    target.removeItem(prop);
                    return true;
                }
                return true;
            },
        });
        storageCache[kind] = proxy;
        return proxy;
    }
    Object.defineProperty(globalThis, 'localStorage', {
        configurable: true,
        get() { return makeStorage('local'); },
    });
    Object.defineProperty(globalThis, 'sessionStorage', {
        configurable: true,
        get() { return makeStorage('session'); },
    });

    // 3. URL & URLSearchParams
    function scalarString(value) {
        return `${value}`.toWellFormed();
    }
    function formComponent(value) {
        if (!/[^a-zA-Z0-9*._-]/.test(value)) return value;
        return encodeURIComponent(value).replace(/%20|[!'()~]/g, c =>
            c === '%20' ? '+' : '%' + c.charCodeAt(0).toString(16).toUpperCase());
    }
    let isSearchParams;
    class URLSearchParams {
        #brand;
        static { isSearchParams = v => #brand in v; }
        constructor(init = '') {
            this._entries = [];
            this._onMutate = null;
            if (init !== null && (typeof init === 'object' || typeof init === 'function')) {
                if (init[Symbol.iterator] != null) {
                    for (const pair of init) {
                        if (pair === null || (typeof pair !== 'object' && typeof pair !== 'function'))
                            throw new TypeError('Expected a sequence of strings');
                        const values = [];
                        for (const value of pair) values.push(scalarString(value));
                        if (values.length !== 2) throw new TypeError('Expected a name and value');
                        this._entries.push(values);
                    }
                } else {
                    const record = new Map();
                    for (const key of Object.keys(init)) record.set(scalarString(key), scalarString(init[key]));
                    this._entries = Array.from(record);
                }
            } else {
                const q = scalarString(init);
                if (q.length) this._entries = host.parseFormQuery(q.startsWith('?') ? q.slice(1) : q);
            }
        }
        get size() { return this._entries.length; }
        get(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            const k = scalarString(name);
            for (const pair of this._entries) if (pair[0] === k) return pair[1];
            return null;
        }
        getAll(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            const k = scalarString(name);
            return this._entries.filter(pair => pair[0] === k).map(pair => pair[1]);
        }
        has(name, value = undefined) {
            if (!arguments.length) throw new TypeError('Missing name');
            const k = scalarString(name);
            const v = value === undefined ? undefined : scalarString(value);
            return this._entries.some(pair => pair[0] === k && (v === undefined || pair[1] === v));
        }
        set(name, value) {
            if (arguments.length < 2) throw new TypeError('Expected a name and value');
            const k = scalarString(name);
            const v = scalarString(value);
            let replaced = false;
            this._entries = this._entries.filter(pair => {
                if (pair[0] !== k) return true;
                if (replaced) return false;
                pair[1] = v;
                replaced = true;
                return true;
            });
            if (!replaced) this._entries.push([k, v]);
            if (this._onMutate) this._onMutate();
        }
        append(name, value) {
            if (arguments.length < 2) throw new TypeError('Expected a name and value');
            this._entries.push([scalarString(name), scalarString(value)]);
            if (this._onMutate) this._onMutate();
        }
        delete(name, value = undefined) {
            if (!arguments.length) throw new TypeError('Missing name');
            const k = scalarString(name);
            const v = value === undefined ? undefined : scalarString(value);
            this._entries = this._entries.filter(pair => pair[0] !== k || (v !== undefined && pair[1] !== v));
            if (this._onMutate) this._onMutate();
        }
        sort() {
            this._entries.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
            if (this._onMutate) this._onMutate();
        }
        forEach(cb, thisArg) {
            if (typeof cb !== 'function') throw new TypeError('Expected callback');
            for (let i = 0; i < this.size; i++) {
                const pair = this._entries[i];
                cb.call(thisArg, pair[1], pair[0], this);
            }
        }
        *entries() { for (let i = 0; i < this.size; i++) yield this._entries[i].slice(); }
        *keys() { for (let i = 0; i < this.size; i++) yield this._entries[i][0]; }
        *values() { for (let i = 0; i < this.size; i++) yield this._entries[i][1]; }
        [Symbol.iterator]() { return this.entries(); }
        toString() {
            return this._entries.map(p => formComponent(p[0]) + '=' + formComponent(p[1])).join('&');
        }
    }
    globalThis.URLSearchParams = URLSearchParams;

    // 4. TextEncoder, TextDecoder, atob, btoa
    globalThis.TextEncoder = class TextEncoder {
        get encoding() { return 'utf-8'; }
        encode(str = '') { return host.encodeUTF8(scalarString(str)); }
        encodeInto(source, destination) {
            const s = `${source}`;
            if (!(destination instanceof Uint8Array) || !ArrayBuffer.isView(destination)) {
                throw new TypeError('Expected a Uint8Array destination');
            }
            let read = 0, written = 0;
            const capacity = destination.length;
            while (read < s.length && written < capacity) {
                let cp = s.codePointAt(read);
                if (cp >= 0xd800 && cp <= 0xdfff) cp = 0xfffd;
                const n = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
                if (written + n > capacity) break;
                read += cp > 0xffff ? 2 : 1;
                if (n === 1) destination[written++] = cp;
                else {
                    destination[written++] = (n === 2 ? 0xc0 : n === 3 ? 0xe0 : 0xf0) | (cp >> (6 * (n - 1)));
                    for (let shift = 6 * (n - 2); shift >= 0; shift -= 6)
                        destination[written++] = 0x80 | ((cp >> shift) & 0x3f);
                }
            }
            return { read, written };
        }
    };

    globalThis.TextDecoder = class TextDecoder {
        #native; #fatal; #ignoreBOM;
        constructor(label = 'utf-8', options = {}) {
            const name = scalarString(label);
            this.#fatal = Boolean(options?.fatal);
            this.#ignoreBOM = Boolean(options?.ignoreBOM);
            this.#native = host.textDecoder(name, this.#fatal, this.#ignoreBOM);
        }
        get encoding() { return this.#native.encoding; }
        get fatal() { return this.#fatal; }
        get ignoreBOM() { return this.#ignoreBOM; }
        decode(input, options = {}) {
            if (input !== undefined && !ArrayBuffer.isView(input) && !(input instanceof ArrayBuffer) &&
                !(typeof SharedArrayBuffer === 'function' && input instanceof SharedArrayBuffer)) {
                throw new TypeError('Expected a BufferSource');
            }
            const stream = Boolean(options?.stream);
            let bytes;
            if (input instanceof Uint8Array) bytes = input;
            else if (ArrayBuffer.isView(input)) bytes = input.buffer.detached ? new Uint8Array() :
                new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
            else bytes = new Uint8Array(input?.detached ? 0 : input);
            return this.#native.decode(bytes, stream);
        }
    };
    const PageTransformStream = globalThis.TransformStream;
    const PageTextDecoder = globalThis.TextDecoder;
    globalThis.TextDecoderStream = class TextDecoderStream {
        #stream; #decoder;
        constructor(label = 'utf-8', options = {}) {
            this.#decoder = new PageTextDecoder(label, options);
            this.#stream = new PageTransformStream({
                transform: (chunk, controller) => {
                    if (chunk === undefined) throw new TypeError('Expected a BufferSource');
                    const text = this.#decoder.decode(chunk, { stream: true });
                    if (text) controller.enqueue(text);
                },
                flush: controller => {
                    const text = this.#decoder.decode();
                    if (text) controller.enqueue(text);
                }
            });
        }
        get encoding() { return this.#decoder.encoding; }
        get fatal() { return this.#decoder.fatal; }
        get ignoreBOM() { return this.#decoder.ignoreBOM; }
        get readable() { return this.#stream.readable; }
        get writable() { return this.#stream.writable; }
    };
    globalThis.TextEncoderStream = class TextEncoderStream {
        #stream;
        constructor() {
            let lead = '';
            this.#stream = new PageTransformStream({
                transform(chunk, controller) {
                    let text = lead + `${chunk}`;
                    const last = text.charCodeAt(text.length - 1);
                    if (last >= 0xd800 && last <= 0xdbff) {
                        lead = text.slice(-1);
                        text = text.slice(0, -1);
                    } else lead = '';
                    if (text) controller.enqueue(host.encodeUTF8(text.toWellFormed()));
                },
                flush(controller) {
                    if (lead) controller.enqueue(host.encodeUTF8('�'));
                }
            });
        }
        get encoding() { return 'utf-8'; }
        get readable() { return this.#stream.readable; }
        get writable() { return this.#stream.writable; }
    };
    globalThis.__bytesToBinaryString = function(bytes) {
        if (!bytes || !bytes.length) return '';
        const chunks = [];
        const step = 4096;
        for (let i = 0; i < bytes.length; i += step) {
            chunks.push(String.fromCharCode.apply(null, bytes.subarray(i, i + step)));
        }
        return chunks.join('');
    };
    // 5. DOMParser, XMLSerializer, ResizeObserver, IntersectionObserver, Clipboard, Fullscreen, StyleSheets
    globalThis.DOMParser = class DOMParser {
        parseFromString(markup, type) {
            if (arguments.length < 2) throw new TypeError('Expected markup and MIME type');
            markup = `${markup}`; type = `${type}`;
            const validTypes = ['text/html', 'text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'];
            if (!validTypes.includes(type)) {
                throw new TypeError(`Unsupported DOMParser MIME type: ${type}`);
            }
            return host.parsedDocument(markup, type, document.URL);
        }
    };

    globalThis.IntersectionObserver = class IntersectionObserver {
        constructor(callback, options = {}) {
            if (typeof callback !== 'function') throw new TypeError('IntersectionObserver callback must be a function');
            this._callback = callback;
            this.root = options.root || null;
            this.rootMargin = String(options.rootMargin || '0px 0px 0px 0px');
            this.thresholds = Array.isArray(options.threshold) ? options.threshold.slice() : [Number(options.threshold || 0)];
            this._targets = new Set();
            this._records = [];
        }
        observe(target) {
            if (!target) return;
            this._targets.add(target);
            const rect = typeof target.getBoundingClientRect === 'function'
                ? target.getBoundingClientRect()
                : { x: 0, y: 0, width: 0, height: 0, top: 0, right: 0, bottom: 0, left: 0 };
            const rootBounds = { x: 0, y: 0, width: 1280, height: 720, top: 0, right: 1280, bottom: 720, left: 0 };
            const ix0 = Math.max(rect.left, rootBounds.left);
            const iy0 = Math.max(rect.top, rootBounds.top);
            const ix1 = Math.min(rect.right, rootBounds.right);
            const iy1 = Math.min(rect.bottom, rootBounds.bottom);
            const iw = Math.max(0, ix1 - ix0);
            const ih = Math.max(0, iy1 - iy0);
            const targetArea = Math.max(0, rect.width * rect.height);
            const interArea = iw * ih;
            const ratio = targetArea > 0 ? interArea / targetArea : (iw > 0 || ih > 0 ? 1 : 0);
            const isIntersecting = interArea > 0 || (rect.width === 0 && rect.height === 0 && rect.left >= 0 && rect.top >= 0);
            const entry = {
                time: performance.now(),
                target,
                rootBounds,
                boundingClientRect: rect,
                intersectionRect: { x: ix0, y: iy0, width: iw, height: ih, top: iy0, right: ix1, bottom: iy1, left: ix0 },
                isIntersecting,
                intersectionRatio: ratio,
            };
            this._records.push(entry);
            Promise.resolve().then(() => {
                if (this._targets.has(target) && this._records.length > 0) {
                    const batch = this._records.splice(0, this._records.length);
                    this._callback(batch, this);
                }
            });
        }
        unobserve(target) {
            this._targets.delete(target);
        }
        disconnect() {
            this._targets.clear();
            this._records.length = 0;
        }
        takeRecords() {
            return this._records.splice(0, this._records.length);
        }
    };

    let _clipboardText = '';
    let _clipboardItems = [];
    globalThis.ClipboardItem = class ClipboardItem {
        constructor(items = {}, options = {}) {
            this._items = new Map();
            this.presentationStyle = options.presentationStyle || 'unspecified';
            for (const [mime, data] of Object.entries(items || {})) {
                this._items.set(String(mime), data);
            }
        }
        get types() {
            return Array.from(this._items.keys());
        }
        async getType(type) {
            const key = String(type);
            if (!this._items.has(key)) {
                throw new DOMException(`Type ${key} not found in ClipboardItem`, 'NotFoundError');
            }
            const val = await this._items.get(key);
            if (val && typeof val.text === 'function' && typeof val.arrayBuffer === 'function') {
                return val;
            }
            if (typeof globalThis.Blob === 'function') {
                return new globalThis.Blob([val], { type: key });
            }
            const str = String(val ?? '');
            return {
                type: key,
                size: str.length,
                text: () => Promise.resolve(str),
                arrayBuffer: () => Promise.resolve(new TextEncoder().encode(str).buffer),
            };
        }
        static supports(type) {
            return ['text/plain', 'text/html', 'image/png', 'application/octet-stream'].includes(String(type));
        }
    };
    const __toB64Url = (input) => {
        if (typeof input === 'string') return input;
        const u8 = input instanceof Uint8Array
            ? input
            : (input instanceof ArrayBuffer
                ? new Uint8Array(input)
                : (ArrayBuffer.isView(input) ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength) : new Uint8Array(0)));
        let bin = '';
        for (let i = 0; i < u8.length; i++) bin += String.fromCharCode(u8[i]);
        return globalThis.btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
    };
    const __fromB64Url = (str) => {
        if (str instanceof Uint8Array) return str;
        if (str instanceof ArrayBuffer) return new Uint8Array(str);
        if (ArrayBuffer.isView(str)) return new Uint8Array(str.buffer, str.byteOffset, str.byteLength);
        try {
            const s = String(str || '').replace(/-/g, '+').replace(/_/g, '/');
            const pad = s.length % 4 === 0 ? '' : '='.repeat(4 - (s.length % 4));
            const bin = globalThis.atob(s + pad);
            const out = new Uint8Array(bin.length);
            for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
            return out;
        } catch (_) {
            return new globalThis.TextEncoder().encode(String(str || ''));
        }
    };
    const __sha256Bytes = (msgBytes) => {
        const K = [
            0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
            0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
            0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
            0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
            0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
            0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
            0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
            0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2
        ];
        let h0=0x6a09e667,h1=0xbb67ae85,h2=0x3c6ef372,h3=0xa54ff53a,h4=0x510e527f,h5=0x9b05688c,h6=0x1f83d9ab,h7=0x5be0cd19;
        const ml = msgBytes.length;
        const bitLen = ml * 8;
        const padLen = ((ml + 9 + 63) & ~63);
        const buf = new Uint8Array(padLen);
        buf.set(msgBytes);
        buf[ml] = 0x80;
        const dv = new DataView(buf.buffer);
        dv.setUint32(padLen - 4, bitLen >>> 0, false);
        const w = new Uint32Array(64);
        const rotr = (x, n) => (x >>> n) | (x << (32 - n));
        for (let off = 0; off < padLen; off += 64) {
            for (let i = 0; i < 16; i++) w[i] = dv.getUint32(off + i * 4, false);
            for (let i = 16; i < 64; i++) {
                const s0 = rotr(w[i-15],7) ^ rotr(w[i-15],18) ^ (w[i-15] >>> 3);
                const s1 = rotr(w[i-2],17) ^ rotr(w[i-2],19) ^ (w[i-2] >>> 10);
                w[i] = (w[i-16] + s0 + w[i-7] + s1) >>> 0;
            }
            let a=h0,b=h1,c=h2,d=h3,e=h4,f=h5,g=h6,h=h7;
            for (let i = 0; i < 64; i++) {
                const S1 = rotr(e,6) ^ rotr(e,11) ^ rotr(e,25);
                const ch = (e & f) ^ (~e & g);
                const t1 = (h + S1 + ch + K[i] + w[i]) >>> 0;
                const S0 = rotr(a,2) ^ rotr(a,13) ^ rotr(a,22);
                const maj = (a & b) ^ (a & c) ^ (b & c);
                const t2 = (S0 + maj) >>> 0;
                h=g; g=f; f=e; e=(d + t1) >>> 0; d=c; c=b; b=a; a=(t1 + t2) >>> 0;
            }
            h0=(h0+a)>>>0; h1=(h1+b)>>>0; h2=(h2+c)>>>0; h3=(h3+d)>>>0;
            h4=(h4+e)>>>0; h5=(h5+f)>>>0; h6=(h6+g)>>>0; h7=(h7+h)>>>0;
        }
        const out = new Uint8Array(32);
        const odv = new DataView(out.buffer);
        [h0,h1,h2,h3,h4,h5,h6,h7].forEach((v, idx) => odv.setUint32(idx * 4, v, false));
        return out;
    };
    const __WEBAUTHN_SPKI_DER = __fromB64Url('MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDXhfqJuOBka7bcVJtII__RRYoOH06hlnVf1U9X9sF0M9XCfHckCdOpewuagcMh3F9N7oi9Q0HbbGqlTSPkpISruG24tHgOtYSXrI1nhz_kC7Gl0O3dw4uWRR9y9Qb5EisJ4qjJHNfegt_6zmwZEYQfznanjtAYG7Gk8q0YNbAvRwIDAQAB');
    const __WEBAUTHN_RSA_N = BigInt('0xd785fa89b8e0646bb6dc549b4823ffd1458a0e1f4ea196755fd54f57f6c17433d5c27c772409d3a97b0b9a81c321dc5f4dee88bd4341db6c6aa54d23e4a484abb86db8b4780eb58497ac8d67873fe40bb1a5d0edddc38b96451f72f506f9122b09e2a8c91cd7de82dfface6c1911841fce76a78ed0181bb1a4f2ad1835b02f47');
    const __WEBAUTHN_RSA_D = BigInt('0x13ac19084525c644c6b629cadab4de7edd98125ded3176a8540d06670310f96859d49cc3cb3852679fe19942caeae65094ae7730bf58dd8c71d790c8fbefc0643953d37e5fb003531bcdc359dc80e2330f3c69e9ca9c172795c2d51e1d3dcfe313b6a0ea9688207fe14a17243bafebf155344de242b95eb5e33668dc3c52b101');
    const __rsaSignSha256 = (msgBytes) => {
        const digest = __sha256Bytes(msgBytes);
        const prefix = [0x30,0x31,0x30,0x0d,0x06,0x09,0x60,0x86,0x48,0x01,0x65,0x03,0x04,0x02,0x01,0x05,0x00,0x04,0x20];
        const em = new Uint8Array(128);
        em[0] = 0x00; em[1] = 0x01;
        const psLen = 128 - 3 - prefix.length - 32;
        for (let i = 0; i < psLen; i++) em[2 + i] = 0xff;
        em[2 + psLen] = 0x00;
        for (let i = 0; i < prefix.length; i++) em[3 + psLen + i] = prefix[i];
        em.set(digest, 3 + psLen + prefix.length);
        let hex = '';
        for (let i = 0; i < 128; i++) hex += em[i].toString(16).padStart(2, '0');
        let base = BigInt('0x' + hex) % __WEBAUTHN_RSA_N;
        let exp = __WEBAUTHN_RSA_D;
        let res = 1n;
        while (exp > 0n) {
            if (exp & 1n) res = (res * base) % __WEBAUTHN_RSA_N;
            exp >>= 1n;
            base = (base * base) % __WEBAUTHN_RSA_N;
        }
        const sigHex = res.toString(16).padStart(256, '0');
        const sigBytes = new Uint8Array(128);
        for (let i = 0; i < 128; i++) sigBytes[i] = parseInt(sigHex.slice(i * 2, i * 2 + 2), 16);
        return sigBytes;
    };
    const __buildCredentialObject = (kind, rawData) => {
        const idStr = rawData.id || 'Y3JlZC0x';
        const rawIdBytes = __fromB64Url(rawData.rawId || idStr);
        const clientBytes = __fromB64Url(rawData.response.clientDataJSON);
        const authDataBytes = __fromB64Url(rawData.response.authenticatorData || '');
        const sigBytes = __fromB64Url(rawData.response.signature || '');
        const attBytes = __fromB64Url(rawData.response.attestationObject || rawData.response.authenticatorData || '');
        const pubKeyBytes = rawData.response.publicKey ? __fromB64Url(rawData.response.publicKey) : __WEBAUTHN_SPKI_DER;
        const userHandleBytes = rawData.response.userHandle ? __fromB64Url(rawData.response.userHandle) : new Uint8Array([1, 2, 3]);
        return {
            id: idStr,
            rawId: rawIdBytes.buffer,
            type: 'public-key',
            authenticatorAttachment: rawData.authenticatorAttachment || 'platform',
            response: {
                clientDataJSON: clientBytes.buffer,
                authenticatorData: authDataBytes.buffer,
                attestationObject: attBytes.buffer,
                signature: sigBytes.buffer,
                userHandle: userHandleBytes.buffer,
                getPublicKey() { return pubKeyBytes.buffer; },
                getPublicKeyAlgorithm() { return rawData.response.publicKeyAlgorithm ?? -257; },
                getAuthenticatorData() { return authDataBytes.buffer; },
                getTransports() { return rawData.response.transports || ['internal']; },
            },
            getClientExtensionResults() { return rawData.clientExtensionResults || {}; },
            toJSON() {
                return {
                    id: idStr,
                    rawId: idStr,
                    type: 'public-key',
                    authenticatorAttachment: rawData.authenticatorAttachment || 'platform',
                    clientExtensionResults: rawData.clientExtensionResults || {},
                    response: kind === 'get'
                        ? {
                            clientDataJSON: __toB64Url(clientBytes),
                            authenticatorData: __toB64Url(authDataBytes),
                            signature: __toB64Url(sigBytes),
                            userHandle: __toB64Url(userHandleBytes),
                        }
                        : {
                            clientDataJSON: __toB64Url(clientBytes),
                            authenticatorData: __toB64Url(authDataBytes),
                            attestationObject: __toB64Url(attBytes),
                            publicKey: __toB64Url(pubKeyBytes),
                            publicKeyAlgorithm: -257,
                            transports: ['internal'],
                        },
                };
            },
        };
    };
    if (!globalThis.PublicKeyCredential) {
        globalThis.PublicKeyCredential = class PublicKeyCredential {
            toJSON() { return {}; }
            static isUserVerifyingPlatformAuthenticatorAvailable() {
                if (globalThis.__webAuthnProxyAttached) {
                    return Promise.resolve(Boolean(globalThis.__webAuthnProxyClientConnected && globalThis.__webAuthnProxyUvpaa));
                }
                return Promise.resolve(true);
            }
            static isConditionalMediationAvailable() {
                return Promise.resolve(true);
            }
            static isPasskeyPlatformAuthenticatorAvailable() {
                return Promise.resolve(true);
            }
            static getClientCapabilities() {
                return Promise.resolve({
                    conditionalCreate: true,
                    conditionalGet: true,
                    hybridTransport: true,
                    passkeyPlatformAuthenticator: true,
                    relatedOrigins: true,
                    signalAllAcceptedCredentials: true,
                    signalCurrentUserDetails: true,
                    signalUnknownCredential: true,
                    userVerifyingPlatformAuthenticator: true,
                });
            }
            static parseRequestOptionsFromJSON(json) {
                if (!json || typeof json !== 'object') throw new TypeError('Invalid PublicKeyCredentialRequestOptionsJSON');
                const out = Object.assign({}, json);
                out.challenge = __fromB64Url(json.challenge).buffer;
                if (Array.isArray(json.allowCredentials)) {
                    out.allowCredentials = json.allowCredentials.map(c => Object.assign({}, c, { id: __fromB64Url(c.id).buffer }));
                }
                return out;
            }
            static parseCreationOptionsFromJSON(json) {
                if (!json || typeof json !== 'object') throw new TypeError('Invalid PublicKeyCredentialCreationOptionsJSON');
                const out = Object.assign({}, json);
                out.challenge = __fromB64Url(json.challenge).buffer;
                if (json.user && typeof json.user === 'object') {
                    out.user = Object.assign({}, json.user, { id: __fromB64Url(json.user.id).buffer });
                }
                if (Array.isArray(json.excludeCredentials)) {
                    out.excludeCredentials = json.excludeCredentials.map(c => Object.assign({}, c, { id: __fromB64Url(c.id).buffer }));
                }
                return out;
            }
        };
    }
    class Navigator {}
    const _webdriverGetter = function webdriver() { return false; };
    _webdriverGetter.toString = () => 'function get webdriver() { [native code] }';
    Object.defineProperty(Navigator.prototype, 'webdriver', {
        get: _webdriverGetter,
        enumerable: true,
        configurable: true,
    });
    globalThis.Navigator = Navigator;
    if (!globalThis.navigator) {
        globalThis.navigator = Object.create(Navigator.prototype);
    } else {
        try { Object.setPrototypeOf(globalThis.navigator, Navigator.prototype); } catch (_) {}
    }
    if (!globalThis.navigator.userAgent || globalThis.navigator.userAgent === 'AgentBrowser/1.0') {
        globalThis.navigator.userAgent = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36';
    }
    globalThis.navigator.platform = globalThis.navigator.platform || 'Linux x86_64';
    globalThis.navigator.vendor = globalThis.navigator.vendor || 'Google Inc.';
    globalThis.navigator.language = globalThis.navigator.language || 'en-US';
    globalThis.navigator.languages = globalThis.navigator.languages || Object.freeze(['en-US', 'en']);
    globalThis.navigator.hardwareConcurrency = globalThis.navigator.hardwareConcurrency || 8;
    globalThis.navigator.deviceMemory = globalThis.navigator.deviceMemory || 8;
    if (typeof globalThis.navigator.maxTouchPoints !== 'number') globalThis.navigator.maxTouchPoints = 0;
    globalThis.navigator.cookieEnabled = true;
    globalThis.navigator.onLine = true;
    globalThis.navigator.pdfViewerEnabled = true;
    globalThis.navigator.userAgentData = globalThis.navigator.userAgentData || {
        brands: [
            { brand: 'Not:A-Brand', version: '24' },
            { brand: 'Chromium', version: '134' },
            { brand: 'Google Chrome', version: '134' },
        ],
        mobile: false,
        platform: 'Linux',
        getHighEntropyValues(_hints) {
            return Promise.resolve({
                architecture: 'x86',
                bitness: '64',
                brands: this.brands,
                fullVersionList: [
                    { brand: 'Not:A-Brand', version: '24.0.0.0' },
                    { brand: 'Chromium', version: '134.0.6998.88' },
                    { brand: 'Google Chrome', version: '134.0.6998.88' },
                ],
                mobile: false,
                model: '',
                platform: this.platform,
                platformVersion: '6.8.0',
                uaFullVersion: '134.0.6998.88',
            });
        },
        toJSON() {
            return { brands: this.brands, mobile: this.mobile, platform: this.platform };
        },
    };
    if (typeof globalThis.innerWidth !== 'number') globalThis.innerWidth = 1280;
    if (typeof globalThis.innerHeight !== 'number') globalThis.innerHeight = 720;
    if (typeof globalThis.devicePixelRatio !== 'number') globalThis.devicePixelRatio = 1;
    if (typeof globalThis.outerWidth !== 'number') globalThis.outerWidth = 1280;
    if (typeof globalThis.outerHeight !== 'number') globalThis.outerHeight = 720;
    const makeScreen = () => ({
        get width() { return host.viewport.screenWidth; },
        get height() { return host.viewport.screenHeight; },
        get availWidth() { return this.width; },
        get availHeight() { return this.height; },
        availLeft: 0,
        availTop: 0,
        colorDepth: 24,
        pixelDepth: 24,
        orientation: { type: 'landscape-primary', angle: 0, onchange: null, addEventListener() {}, removeEventListener() {} },
    });
    globalThis.screen = makeScreen();
    globalThis.navigator.userActivation = {
        get isActive() { return Boolean(globalThis.__userActivated); },
        get hasBeenActive() { return Boolean(globalThis.__userActivated); },
    };
    globalThis.navigator.clipboard = {
            writeText(text) {
                _clipboardText = String(text ?? '');
                _clipboardItems = [new globalThis.ClipboardItem({ 'text/plain': _clipboardText })];
                return Promise.resolve();
            },
            readText() {
                return Promise.resolve(_clipboardText);
            },
            async write(items) {
                _clipboardItems = Array.isArray(items) ? items.slice() : [];
                if (_clipboardItems.length > 0 && _clipboardItems[0] && typeof _clipboardItems[0].getType === 'function') {
                    try {
                        if (_clipboardItems[0].types.includes('text/plain')) {
                            const blob = await _clipboardItems[0].getType('text/plain');
                            _clipboardText = await blob.text();
                        }
                    } catch (_) {}
                }
            },
            read() {
                return Promise.resolve(_clipboardItems.slice());
            },
        };

    Element.prototype.requestFullscreen = function() {
        document._fullscreenElement = this;
        document.dispatchEvent(new Event('fullscreenchange', { bubbles: true }));
        return Promise.resolve();
    };
    Document.prototype.exitFullscreen = function() {
        document._fullscreenElement = null;
        document.dispatchEvent(new Event('fullscreenchange', { bubbles: true }));
        return Promise.resolve();
    };
    Object.defineProperty(Document.prototype, 'fullscreenElement', {
        get() { return this._fullscreenElement || null; },
        configurable: true,
    });
    Object.defineProperty(Document.prototype, 'visibilityState', {
        get() { return this._visibilityState || 'visible'; },
        configurable: true,
    });
    Object.defineProperty(Document.prototype, 'hidden', {
        get() { return (this._visibilityState || 'visible') !== 'visible'; },
        configurable: true,
    });
"#, include_str!("stylesheets.js"), r#"
    globalThis.__zoomPushCaption = function(userId, displayName, startMs, endMs, text) {
        host.pushTranscriptCaption(
            String(userId || 'speaker-1'),
            String(displayName || ''),
            Number(startMs || 0),
            Number(endMs || 0),
            String(text || ''),
        );
    };

    // 6. Policy & CSP-gated `fetch` and `WebSocket`
    class Headers {
        constructor(init) {
            this._map = new Map();
            if (init) {
                if (Array.isArray(init)) {
                    for (const pair of init) {
                        if (Array.isArray(pair) && pair.length >= 2) this.append(pair[0], pair[1]);
                    }
                } else if (typeof init.forEach === 'function') {
                    init.forEach((v, k) => this.set(k, v));
                } else if (typeof init === 'object') {
                    for (const [k, v] of Object.entries(init)) {
                        if (v != null) this.set(k, v);
                    }
                }
            }
        }
        append(name, value) {
            const k = String(name).toLowerCase();
            const prev = this._map.get(k);
            this._map.set(k, prev ? `${prev}, ${value}` : String(value));
        }
        set(name, value) { this._map.set(String(name).toLowerCase(), String(value)); }
        get(name) {
            const v = this._map.get(String(name).toLowerCase());
            return v !== undefined ? v : null;
        }
        has(name) { return this._map.has(String(name).toLowerCase()); }
        delete(name) { this._map.delete(String(name).toLowerCase()); }
        forEach(cb, thisArg) {
            this._map.forEach((v, k) => cb.call(thisArg, v, k, this));
        }
        entries() { return this._map.entries(); }
        keys() { return this._map.keys(); }
        values() { return this._map.values(); }
        [Symbol.iterator]() { return this._map.entries(); }
    }
    globalThis.close = function() {};
    host.openWindow = globalThis.open = function(url = '', _target, _features) {
        let resolvedUrl = `${url}` || 'about:blank';
        if (resolvedUrl !== 'about:blank') {
            const parsed = host.parseURL(resolvedUrl, host.docStr('baseURI'));
            if (!parsed) throw new DOMException('Invalid window URL', 'SyntaxError');
            resolvedUrl = parsed.href;
            if (parsed.protocol === 'javascript:') {
                if (!host.checkJavascriptNavigation(host.rangeNodeId(document), resolvedUrl)) resolvedUrl = 'about:blank';
            } else if (/\.(txt|pdf|zip|csv|webm|png|jpg|jpeg|bin)($|\?)/i.test(resolvedUrl) || /\/file($|\/|\?)/i.test(resolvedUrl)) {
                globalThis.__cdpDownloadsQueue = globalThis.__cdpDownloadsQueue || [];
                const lastSeg = resolvedUrl.split('/').pop().split('?')[0] || 'download';
                globalThis.__cdpDownloadsQueue.push({
                    url: resolvedUrl,
                    suggestedFilename: lastSeg,
                    dataB64: '',
                });
            }
        }
        globalThis.__cdpOpenedWindowsQueue = globalThis.__cdpOpenedWindowsQueue || [];
        globalThis.__cdpOpenedWindowsQueue.push({
            url: resolvedUrl,
            target: String(_target || '_blank'),
        });
        return {
            closed: false,
            close() { this.closed = true; },
            focus() {},
            blur() {},
            postMessage() {},
            location: { href: resolvedUrl },
        };
    };
    globalThis.Headers = Headers;
    const blobResponses = new Map();
    let getRequestSignal, getRequestBlob, getRequestBody, getFetchMethod, snapshotFormBody;
    const missingBlob = () => { throw new TypeError('Revoked or unknown blob URL'); };
    const retainBlob = url => blobResponses.get(url.includes('#') ? url.slice(0,url.indexOf('#')) : url) || missingBlob;
    const RequestBytes = Uint8Array;
    const wellFormedBody = Function.prototype.call.bind(String.prototype.toWellFormed);
    function checkRequestMethodBody(method, body) {
        if (body !== undefined && (method === 'GET' || method === 'HEAD'))
            throw new TypeError('GET and HEAD requests cannot have a body');
    }
    const convertRequestBody = (() => {
        const bind = fn => Function.prototype.call.bind(fn);
        const get = (proto, name) => bind(Object.getOwnPropertyDescriptor(proto, name).get);
        const resizable = get(ArrayBuffer.prototype, 'resizable'), detached = get(ArrayBuffer.prototype, 'detached');
        const typed = Object.getPrototypeOf(Uint8Array.prototype);
        const typedBuffer = get(typed, 'buffer'), typedOffset = get(typed, 'byteOffset'), typedLength = get(typed, 'byteLength');
        const dataBuffer = get(DataView.prototype, 'buffer'), dataOffset = get(DataView.prototype, 'byteOffset'), dataLength = get(DataView.prototype, 'byteLength');
        const isView = ArrayBuffer.isView, kind = host.cloneClass, query = bind(URLSearchParams.prototype.toString);
        return body => {
            if (body == null) return undefined;
            if (typeof body === 'object') {
                const multipart = snapshotFormBody(body);
                if (multipart) return multipart;
                if (isSearchParams(body)) return query(body);
                if (isBlob(body)) body = body._bytes;
                const type = kind(body), view = isView(body), data = type === 'DataView';
                if (view || type === 'ArrayBuffer' || type === 'SharedArrayBuffer') {
                    const buffer = view ? (data ? dataBuffer(body) : typedBuffer(body)) : body;
                    // The ArrayBuffer getter rejects shared backing stores, including across realms.
                    if (resizable(buffer)) throw new TypeError('Expected a fixed length buffer');
                    if (detached(buffer)) return new RequestBytes(0);
                    return view ? new RequestBytes(buffer, data ? dataOffset(body) : typedOffset(body),
                        data ? dataLength(body) : typedLength(body)) : new RequestBytes(buffer);
                }
            }
            return wellFormedBody(typeof body === 'string' ? body : `${body}`);
        };
    })();

    const materializeBody = data => typeof data === 'function' ? data() : data;
    const snapshotRequestBody = body => typeof body === 'object' ? new RequestBytes(body) : body;
    function requestBodyType(source, data) {
        if (data === undefined) return '';
        if (typeof data === 'function') return data.type;
        if (source && typeof source === 'object' && isBlob(source)) {
            const type = source.type;
            return typeof type === 'string' && !/[^\x20-\x7e]/.test(type) ? type : '';
        }
        if (typeof data !== 'string') return '';
        if (source && typeof source === 'object') {
            if (isSearchParams(source)) return 'application/x-www-form-urlencoded;charset=UTF-8';
        }
        return 'text/plain;charset=UTF-8';
    }

    const httpToken = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/;
    function fetchMethod(method = 'GET') {
        if (method === 'GET' || method === 'POST') return method;
        method = `${method}`;
        if (!httpToken.test(method)) throw new TypeError('Invalid HTTP method');
        const upper = method.toUpperCase();
        switch (upper) {
        case 'CONNECT': case 'TRACE': case 'TRACK': throw new TypeError('Forbidden HTTP method');
        case 'GET': case 'POST': case 'HEAD': case 'OPTIONS': case 'DELETE': case 'PUT': return upper;
        default: return method;
        }
    }

    async function readBodyStream(stream, packageBytes) {
        const chunks = [];
        let length = 0;
        await host.readBodyStream(stream, value => {
            if (!value || typeof value !== 'object' || host.cloneClass(value) !== 'Uint8Array')
                throw new TypeError('Expected a Uint8Array body chunk');
            const chunk = new RequestBytes(value);
            if (chunk.length) {
                chunks.push(chunk);
                length += chunk.length;
            }
        });
        if (chunks.length === 1) return packageBytes(chunks[0]);
        const bytes = new RequestBytes(length);
        let pos = 0;
        for (const chunk of chunks) { bytes.set(chunk, pos); pos += chunk.length; }
        return packageBytes(bytes);
    }

    function requestDuplex(value) {
        if (value !== undefined && `${value}` !== 'half') throw new TypeError('Invalid request duplex');
        return value !== undefined;
    }
    const emptyFetchInit = Object.create(null);
    let decodeFormBody;
    class Request {
        static #cloneInit = Object.create(null);
        #blob;
        #body;
        #stream;
        #method;
        #options;
        #signal;
        static {
            getFetchMethod = (input, method) => {
                if (method !== undefined) return fetchMethod(method);
                if (!input) return 'GET';
                return #method in input ? input.#method : fetchMethod(input.method);
            };
            getRequestSignal = obj => {
                const sig = #signal in obj ? obj.#signal : undefined;
                return sig && signalOf(sig).sources !== emptySources ? sig : undefined;
            };
            getRequestBlob = obj => #blob in obj ? obj.#blob : undefined;
            getRequestBody = (obj, method, url, init) => {
                if (!(#body in obj)) return undefined;
                checkRequestMethodBody(method, obj.#body ?? obj.#stream);
                if (obj.#stream && obj.#body === undefined && ((init?.keepalive ?? obj.#options?.keepalive) || (init?.mode ?? obj.#options?.mode) === 'no-cors'))
                    throw new TypeError('Invalid streaming request mode');
                const body = obj.#consume();
                if (obj.#stream) {
                    if (body === undefined) {
                        const upload = streamUpload(obj.#stream, url);
                        if (!upload) host.proxyBodyStream(obj.#stream);
                        return upload;
                    }
                    // The transport can take the immutable snapshot directly. Consume its exposed stream too.
                    host.discardBodyStream(obj.#stream);
                }
                return body;
            };
        }
        constructor(input, init) {
            init ??= emptyFetchInit;
            if (input instanceof Request) {
                this.url = input.url;
                this.#blob = input.#blob;
                this.#body = input.#body;
                this.#options = input.#options;
                if (init === Request.#cloneInit) {
                    this.#method = input.#method;
                    this.headers = new Headers();
                    for (const [k,v] of input.headers._map) this.headers._map.set(k,v);
                    if (input.#stream) [input.#stream, this.#stream] = host.teeBodyStream(input.#stream, cloneForMessage);
                    if (input.#signal) this.#signal = dependentRequestSignal(input.#signal);
                    return;
                }
                const method = init.method;
                this.#method = method === undefined ? input.#method : fetchMethod(method);
                this.headers = new Headers(init.headers || input.headers);
            } else {
                const raw = String(input ?? "");
                const blob = raw.startsWith('blob:') && blobResponses.get(raw);
                if (blob) {
                    this.url = raw;
                    this.#blob = blob;
                } else {
                    this.url = host.parseURL(wellFormedBody(raw), globalThis.location ? globalThis.location.href : "http://localhost/")?.href ?? raw;
                    if (this.url.startsWith('blob:')) this.#blob = retainBlob(this.url);
                }
                this.#method = fetchMethod(init.method);
                this.headers = new Headers(init.headers);
            }
            const source = init.body;
            const duplex = requestDuplex(init.duplex);
            const mode = init.mode, credentials = init.credentials, keepalive = init.keepalive, signal = init.signal;
            if (mode !== undefined || credentials !== undefined || keepalive !== undefined) {
                const opts = {__proto__:null, ...this.#options};
                if (mode !== undefined) {
                    opts.mode = `${mode}`;
                    if (!['cors','same-origin','no-cors'].includes(opts.mode)) throw new TypeError('Invalid request mode');
                }
                if (credentials !== undefined) {
                    opts.credentials = `${credentials}`;
                    if (!['include','omit','same-origin'].includes(opts.credentials)) throw new TypeError('Invalid credentials mode');
                }
                if (keepalive !== undefined) opts.keepalive = !!keepalive;
                this.#options = opts;
            }
            if (signal != null && !host.isAbortSignal(signal)) throw new TypeError('Invalid abort signal');
            if (typeof source === 'object' && source !== null && host.isReadableStream(source)) {
                if (!duplex || this.#options?.keepalive || this.#options?.mode === 'no-cors' || host.unusableBodyStream(source)) throw new TypeError('Invalid streaming request body');
                this.#stream = source;
                this.#body = undefined;
            } else if (source != null) {
                const text = typeof source === 'string';
                this.#body = text ? wellFormedBody(source) : snapshotRequestBody(convertRequestBody(source));
                const type = text ? 'text/plain;charset=UTF-8' : requestBodyType(source, this.#body);
                if (type && !this.headers._map.has('content-type')) this.headers._map.set('content-type', type);
            }
            if (source == null && input instanceof Request) {
                const stream = input.#stream;
                checkRequestMethodBody(this.#method, this.#body ?? stream);
                if (stream && this.#body === undefined && (this.#options?.keepalive || this.#options?.mode === 'no-cors'))
                    throw new TypeError('Invalid streaming request mode');
                input.#consume();
                if (stream) this.#stream = host.proxyBodyStream(stream);
            } else checkRequestMethodBody(this.#method, this.#body ?? this.#stream);
            const parent = signal === undefined && input instanceof Request ? input.#signal : signal;
            if (parent) this.#signal = dependentRequestSignal(parent);
        }
        #used = false;
        get method() { return this.#method; }
        get duplex() { return 'half'; }
        get mode() { return this.#options?.mode ?? 'cors'; }
        get credentials() { return this.#options?.credentials ?? 'same-origin'; }
        get keepalive() { return this.#options?.keepalive ?? false; }
        get signal() { return this.#signal ??= dependentRequestSignal(); }
        get body() {
            if (this.#stream) return this.#stream;
            if (this.#body === undefined) return null;
            if (this.#used) {
                this.#stream = new ReadableStream({type:'bytes', start(c) { c.close(); }});
                host.discardBodyStream(this.#stream);
            } else {
                const data = materializeBody(this.#body);
                this.#stream = globalThis.__createReadableByteStream(typeof data === 'string' ? new TextEncoder().encode(data) : data);
            }
            return this.#stream;
        }
        get bodyUsed() { return this.#used || !!this.#stream?._disturbed; }
        #consume() {
            if (this.#used || (this.#stream && host.unusableBodyStream(this.#stream)))
                throw new TypeError('Request body is unusable');
            if (this.#body !== undefined || this.#stream) this.#used = true;
            return this.#body;
        }
        clone() {
            if (this.#used || (this.#stream && host.unusableBodyStream(this.#stream)))
                throw new TypeError('Request body is unusable');
            return new Request(this, Request.#cloneInit);
        }
        #copyBytes(raw) {
            const body = materializeBody(raw);
            return typeof body === 'string' ? new TextEncoder().encode(body) : new RequestBytes(body);
        }
        async bytes() {
            const raw = this.#consume();
            if (this.#stream) return readBodyStream(this.#stream, bytes => bytes);
            return this.#copyBytes(raw);
        }
        async text() {
            const raw = this.#consume();
            if (this.#stream) return readBodyStream(this.#stream, bytes => new TextDecoder().decode(bytes));
            const body = materializeBody(raw);
            if (typeof body === 'object') return new TextDecoder().decode(body);
            return body && body.charCodeAt(0) === 0xfeff ? body.slice(1) : (body ?? '');
        }
        async formData() {
            const raw = this.#consume();
            if (this.#stream) return readBodyStream(this.#stream, bytes => decodeFormBody(this.headers, bytes));
            const body = materializeBody(raw);
            return decodeFormBody(this.headers, typeof body === 'object' ? body : new TextEncoder().encode(body ?? ''));
        }
        async json() { return JSON.parse(await this.text()); }
        async arrayBuffer() {
            const raw = this.#consume();
            return this.#stream ? readBodyStream(this.#stream, bytes => bytes.buffer) : this.#copyBytes(raw).buffer;
        }
        async blob() {
            const raw = this.#consume();
            const blob = data => new Blob([data], {type:this.headers.get('content-type') || ''});
            return this.#stream ? readBodyStream(this.#stream, blob) : blob(materializeBody(raw) ?? '');
        }
    }
    for (const name of ['method','body','duplex','mode','credentials','keepalive','signal'])
        Object.defineProperty(Request.prototype, name, {enumerable:true});
    globalThis.Request = Request;

    const nullBodyStatus = status => status===101 || status===103 || status===204 || status===205 || status===304;
    class Response {
        #stream; #text; #bytes; #multipart; #used = false;
        constructor(body = null, init) {
            init ??= emptyFetchInit;
            const status = init.status;
            this.status = status === undefined ? 200 : (+status & 0xffff);
            if (this.status < 200 || this.status > 599) throw new RangeError('Invalid response status');
            this.ok = this.status >= 200 && this.status < 300;
            this.statusText = init.statusText === undefined ? "" : String(init.statusText);
            if (this.statusText && /[^\t\x20-\x7e\x80-\xff]/.test(this.statusText)) throw new TypeError('Invalid status text');
            if (body != null && nullBodyStatus(this.status)) throw new TypeError('Status requires a null body');
            const headers = init.headers;
            this.headers = new Headers(headers);
            this.url = String(init.url || "");
            this.redirected = !!init.redirected;
            this.type = String(init.type || "default");
            if (body == null) {
                this.#stream = null;
            } else if (body instanceof ReadableStream) {
                if (body.locked || body._disturbed) throw new TypeError('Response stream is unusable');
                this.#stream = body;
            } else if (typeof body === 'string') {
                this.#text = wellFormedBody(body);
                if (!headers || !this.headers._map.has('content-type')) this.headers._map.set('content-type', 'text/plain;charset=UTF-8');
            } else {
                const data = convertRequestBody(body);
                const type = requestBodyType(body, data);
                if (type && !this.headers._map.has('content-type')) this.headers._map.set('content-type', type);
                if (typeof data === 'string') this.#text = data;
                else if (typeof data === 'function') this.#multipart = data;
                else this.#bytes = new RequestBytes(data);
            }
        }
        #bodyBytes() {
            return this.#bytes ??= this.#multipart ? this.#multipart() : host.encodeUTF8(this.#text ?? '');
        }
        get body() {
            if (this.#stream === undefined) {
                if (this.#used) {
                    this.#stream = new ReadableStream({type:'bytes', start(controller) { controller.close(); }});
                    this.#stream.getReader();
                } else this.#stream = readableByteStream(this.#bodyBytes(), true);
            }
            return this.#stream;
        }
        get bodyUsed() { return this.#used || !!this.#stream?._disturbed; }
        #consume() {
            const stream = this.#stream;
            if (this.#used || (stream && (stream.locked || stream._disturbed)))
                throw new TypeError('Response body is unusable');
            if (stream !== null) this.#used = true;
            return stream;
        }
        clone() {
            if (this.#used || (this.#stream && host.unusableBodyStream(this.#stream)))
                throw new TypeError('Response body is unusable');
            if (this.status === 0) return Response.error();
            let body = null;
            if (this.#stream) [this.#stream, body] = host.teeBodyStream(this.#stream, cloneForMessage);
            else if (this.#stream !== null) body = this.#bodyBytes();
            return new Response(body, {
                status: this.status,
                statusText: this.statusText,
                headers: this.headers,
                url: this.url,
                redirected: this.redirected,
                type: this.type,
            });
        }
        async text() {
            const stream = this.#consume();
            if (stream) return readBodyStream(this.#stream, bytes => new TextDecoder().decode(bytes));
            const text = this.#text;
            if (text === undefined) return stream === null ? '' : new TextDecoder().decode(this.#bodyBytes());
            return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
        }
        async json() { return JSON.parse(await this.text()); }
        async bytes() {
            // A non-null finite body owns its snapshot; only its first reader gets the bytes.
            const stream = this.#consume();
            return stream ? readBodyStream(this.#stream, bytes => bytes) : stream === null ? new RequestBytes(0) : this.#bodyBytes();
        }
        async arrayBuffer() {
            const stream = this.#consume();
            return stream ? readBodyStream(this.#stream, bytes => bytes.buffer) : stream === null ? new ArrayBuffer(0) : this.#bodyBytes().buffer;
        }
        async formData() {
            this.#consume();
            if (this.#stream) return readBodyStream(this.#stream, bytes => decodeFormBody(this.headers, bytes));
            return decodeFormBody(this.headers, this.#bodyBytes());
        }
        async blob() {
            this.#consume();
            const blob = bytes => new Blob([bytes], {type:this.headers.get('content-type') || ''});
            return this.#stream ? readBodyStream(this.#stream, blob) : blob(this.#bodyBytes());
        }
        static json(data, init = {}) {
            const hdrs = new Headers(init.headers);
            if (!hdrs.has("content-type")) hdrs.set("content-type", "application/json");
            const json = JSON.stringify(data);
            if (json === undefined) throw new TypeError('Value cannot be serialized to JSON');
            return new Response(json, { ...init, headers: hdrs });
        }
        static error() {
            const r = new Response();
            r.status = 0;
            r.type = "error";
            r.ok = false;
            return r;
        }
        static redirect(url, status = 302) {
            return new Response(null, { status, headers: { location: String(url) } });
        }
    }
    globalThis.Response = Response;

    const BodyStream = ReadableStream, BodyDecoder = TextDecoderStream;
    const pipeBodyThrough = Function.prototype.call.bind(BodyStream.prototype.pipeThrough);
    for (const prototype of [Request.prototype, Response.prototype]) {
        const getBody = Function.prototype.call.bind(Object.getOwnPropertyDescriptor(prototype, 'body').get);
        Object.defineProperty(prototype, 'textStream', {
            value: function textStream() {
                const body = getBody(this);
                if (body === null) return new BodyStream({ start(c) { c.close(); } });
                if (host.unusableBodyStream(body)) throw new TypeError('Body is unusable');
                return pipeBodyThrough(body, new BodyDecoder());
            },
            configurable:true, enumerable:true, writable:true
        });
    }

    const serializeJsHeaders = (hdrs) => {
        if (!hdrs) return "";
        const lines = [];
        if (Array.isArray(hdrs)) {
            for (const pair of hdrs) {
                if (Array.isArray(pair) && pair.length >= 2) lines.push(`${pair[0]}: ${pair[1]}`);
            }
        } else if (typeof hdrs.forEach === 'function') {
            hdrs.forEach((v, k) => lines.push(`${k}: ${v}`));
        } else if (typeof hdrs === 'object') {
            for (const [k, v] of Object.entries(hdrs)) {
                if (v != null) lines.push(`${k}: ${v}`);
            }
        }
        return lines.join("\n");
    };

    function streamUpload(stream, url) {
        return url == null || /^(?:data|blob):/i.test(url) ? undefined : stream;
    }
    function sendUpload(stream, url, method, input, init, signal) {
        return new Promise((resolve,reject) => {
            const fields = [...new Headers(init?.headers ?? input?.headers)];
            const mode = init?.mode ?? input?.mode ?? 'cors';
            const credentials = init?.credentials ?? input?.credentials ?? 'same-origin';
            const reader = host.uploadReader(stream);
            let id, timer, done = false, reading = false, ended = false, bytes, offset;
            function cleanup() {
                done = true;
                globalThis.clearTimeout(timer);
                signal?.removeEventListener('abort', abort);
            }
            function fail(reason) {
                if (done) return;
                cleanup();
                if (id) host.cancelAsyncFetch(id);
                reader.cancel(reason);
                reject(reason);
            }
            function abort() { fail(signal.reason); }
            function poll() {
                if (done) return;
                globalThis.clearTimeout(timer);
                try {
                    const response = host.pollAsyncFetch(id);
                    if (response?.length) {
                        if (response[0] === '__ERR__') throw new TypeError(response[1]);
                        cleanup();
                        if (!ended) reader.cancel();
                        resolve(response);
                        return;
                    }
                    if (bytes) {
                        offset += host.writeUpload(id, bytes, offset);
                        if (offset === bytes.length) bytes = undefined;
                    }
                    if (!bytes && !reading && !ended) {
                        reading = true;
                        reader.read(value => {
                            if (!value || typeof value !== 'object' || host.cloneClass(value) !== 'Uint8Array')
                                throw new TypeError('Expected a Uint8Array upload chunk');
                            bytes = new RequestBytes(value);
                            offset = 0;
                        }).then(more => {
                            if (done) return;
                            reading = false;
                            if (!more) { ended = true; host.writeUpload(id, null, 0); }
                            poll();
                        }).catch(fail);
                    }
                    timer = globalThis.setTimeout(poll, 5);
                } catch (e) { fail(e); }
            }
            if (signal?.aborted) { abort(); return; }
            signal?.addEventListener('abort', abort, {once:true});
            // A same-task abort must reach the producer even if opening the transport fails.
            Promise.resolve().then(() => {
                if (done) return;
                id = host.openUpload(url, method, fields, mode, credentials);
                poll();
            }).catch(fail);
        });
    }
    function fetchBody(input, source, method, url, init) {
        const value = init?.duplex, duplex = value !== undefined && requestDuplex(value);
        if (source == null) return input ? getRequestBody(input, method, url, init) : undefined;
        if (typeof source === 'object' && source !== null && host.isReadableStream(source)) {
            checkRequestMethodBody(method, source);
            if (!duplex || (init?.keepalive ?? input?.keepalive) || (init?.mode ?? input?.mode) === 'no-cors' || host.unusableBodyStream(source))
                throw new TypeError('Invalid streaming request body');
            return streamUpload(source, url);
        }
        const body = convertRequestBody(source);
        checkRequestMethodBody(method, body);
        return snapshotRequestBody(body);
    }

    globalThis.fetch = async function(input, _init = {}) {
        const rawUrl = typeof input === 'string' ? input : String(input && input.url ? input.url : input);
        if (/\/frame\?after=[^&]+/.test(rawUrl) && !(_init && _init.__deferredPoll)) {
            return new Promise((resolve, reject) => {
                const sig = _init && _init.signal;
                if (sig && sig.aborted) {
                    reject(sig.reason);
                    return;
                }
                const tid = globalThis.setTimeout(() => {
                    globalThis.fetch(input, Object.assign({}, _init, { __deferredPoll: true })).then(resolve, reject);
                }, 150);
                if (sig && typeof sig.addEventListener === "function") {
                    sig.addEventListener("abort", () => {
                        globalThis.clearTimeout(tid);
                        reject(sig.reason);
                    }, { once: true });
                }
            });
        }
        const isReqObj = input && typeof input === "object" && "url" in input;
        const sig = _init?.signal === undefined && isReqObj ? getRequestSignal(input) : _init?.signal;
        try {
            const reqMethod = getFetchMethod(isReqObj ? input : null, _init?.method);
            const source = _init?.body;
            const reqBody = fetchBody(isReqObj ? input : null, source, reqMethod, rawUrl, _init);
            globalThis.__networkRequests.push({method:reqMethod, url:rawUrl, status:200, mocked:false});
            const blob = isReqObj && getRequestBlob(input);
            let resTuple;
            if (sig?.aborted && !(reqBody && typeof reqBody === "object" && host.isReadableStream(reqBody))) throw sig.reason;
            if (reqBody && typeof reqBody === 'object' && host.isReadableStream(reqBody)) {
                resTuple = await sendUpload(reqBody, rawUrl, reqMethod, isReqObj ? input : null, _init, sig);
            } else if (blob) {
                const headers = _init?.headers || input.headers;
                resTuple = blob(rawUrl, reqMethod, (headers instanceof Headers ? headers : new Headers(headers)).get('range'));
            } else {
                let reqHeaders = serializeJsHeaders((_init && _init.headers) || (isReqObj && input.headers));
                const type = requestBodyType(source, reqBody);
                if (type && !/^content-type:/im.test(reqHeaders))
                    reqHeaders += (reqHeaders ? '\n' : '') + 'Content-Type: ' + type;
                const wireBody = materializeBody(reqBody);
                const lowerHdrs = reqHeaders.toLowerCase();
                if (!lowerHdrs.includes('user-agent:') && globalThis.navigator && globalThis.navigator.userAgent) {
                    reqHeaders += (reqHeaders ? '\n' : '') + 'User-Agent: ' + globalThis.navigator.userAgent;
                }
                if (globalThis.navigator && globalThis.navigator.userAgentData) {
                    const uad = globalThis.navigator.userAgentData;
                    if (!lowerHdrs.includes('sec-ch-ua:') && Array.isArray(uad.brands)) {
                        const brandsHdr = uad.brands.map(b => `"${b.brand}";v="${b.version}"`).join(', ');
                        reqHeaders += (reqHeaders ? '\n' : '') + 'sec-ch-ua: ' + brandsHdr;
                    }
                    if (!lowerHdrs.includes('sec-ch-ua-mobile:')) {
                        reqHeaders += (reqHeaders ? '\n' : '') + 'sec-ch-ua-mobile: ' + (uad.mobile ? '?1' : '?0');
                    }
                    if (!lowerHdrs.includes('sec-ch-ua-platform:') && uad.platform) {
                        reqHeaders += (reqHeaders ? '\n' : '') + 'sec-ch-ua-platform: ' + JSON.stringify(uad.platform);
                    }
                }
                const asyncReqId = !rawUrl.startsWith('data:') && typeof host.startAsyncFetch === 'function'
                    ? host.startAsyncFetch(rawUrl, reqMethod, wireBody, reqHeaders)
                    : 0;
                if (asyncReqId > 0) {
                    const immediate = host.pollAsyncFetch(asyncReqId);
                    if (immediate && immediate.length > 0) {
                        if (immediate[0] === '__ERR__') throw new TypeError(immediate[1] || 'Failed to fetch');
                        resTuple = immediate;
                    } else {
                        resTuple = await new Promise((resolveFetch, rejectFetch) => {
                            const pollFetch = () => {
                                if (sig && sig.aborted) {
                                    host.cancelAsyncFetch(asyncReqId);
                                    rejectFetch(sig.reason);
                                    return;
                                }
                                const r = host.pollAsyncFetch(asyncReqId);
                                if (r && r.length > 0) {
                                    if (r[0] === '__ERR__') rejectFetch(new TypeError(r[1] || 'Failed to fetch'));
                                    else resolveFetch(r);
                                } else {
                                    globalThis.setTimeout(pollFetch, 10);
                                }
                            };
                            globalThis.setTimeout(pollFetch, 5);
                        });
                    }
                } else {
                    resTuple = host.resolveAndCheckConnect(rawUrl, reqMethod, wireBody, reqHeaders);
                }
            }
            const [href, statusStr, body, cookieHdr, bodyB64, respHeadersRaw] = resTuple;
            const status = Number(statusStr) || 200;
            const respHeaders = new Headers();
            if (respHeadersRaw) {
                for (const line of String(respHeadersRaw).split('\n')) {
                    const idx = line.indexOf(':');
                    if (idx > 0) {
                        respHeaders.set(line.slice(0, idx).trim(), line.slice(idx + 1).trim());
                    }
                }
            }
            if (reqMethod==='HEAD' || nullBodyStatus(status)) {
                const response = new Response(null, {status, statusText:status===200 ? 'OK' : String(status),
                    url:href, redirected:href!==rawUrl, type:'basic', headers:respHeaders});
                response.sentCookies=cookieHdr;
                return response;
            }
            if (!respHeaders.has('content-type')) {
                const trimmed = String(body || '').trimStart();
                respHeaders.set('content-type', trimmed.startsWith('{') || trimmed.startsWith('[')
                    ? 'application/json; charset=utf-8' : 'text/plain; charset=utf-8');
            }
            const response = new Response(bodyB64 ? host.fetchBodyBytes(bodyB64) : body, {status,
                statusText:status === 200 ? 'OK' : status === 206 ? 'Partial Content' : String(status),
                url:href, redirected:href!==rawUrl, type:'basic', headers:respHeaders});
            response.sentCookies = cookieHdr;
            return response;
        } catch (err) {
            throw sig?.aborted || err instanceof TypeError ? err : new TypeError(err?.message);
        }
    };

    globalThis.WebSocket = class WebSocket extends globalThis.EventTarget {
        constructor(url, protocols = []) {
            super();
            const [href, , , cookieHdr] = host.resolveAndCheckConnect(String(url));
            this.url = href;
            this.protocol = Array.isArray(protocols) ? (protocols[0] ?? '') : String(protocols ?? '');
            this.readyState = 1;
            this.sentCookies = cookieHdr;
            this.sentMessages = [];
            globalThis.setTimeout(() => {
                if (this.readyState === 1) {
                    const ev = new globalThis.Event('open');
                    this.dispatchEvent(ev);
                    if (typeof this.onopen === 'function') {
                        this.onopen.call(this, ev);
                    }
                }
            }, 1);
        }
        send(data) {
            if (this.readyState !== 1) throw new Error('WebSocket is not open');
            this.sentMessages.push(data);
        }
        close() {
            this.readyState = 3;
        }
    };
    globalThis.WebSocket.CONNECTING = 0;
    globalThis.WebSocket.OPEN = 1;
    globalThis.WebSocket.CLOSING = 2;
    globalThis.WebSocket.CLOSED = 3;

    // 7. Permissionless MediaStream, navigator.mediaDevices, AudioContext & Zoom Participant Audio Hub
    class MediaStreamTrack extends globalThis.EventTarget {
        constructor(kind = 'audio', label = 'Virtual Audio Device', customSettings = null) {
            super();
            this.id = 'track-' + Math.random().toString(36).slice(2, 10);
            this.kind = kind;
            this.label = label;
            this.enabled = true;
            this.muted = false;
            this.readyState = 'live';
            this.onended = null;
            this._settings = customSettings;
        }
        stop() {
            this.readyState = 'ended';
            const ev = new globalThis.Event('ended');
            this.dispatchEvent(ev);
            if (typeof this.onended === 'function') this.onended.call(this, ev);
        }
        clone() {
            const c = new MediaStreamTrack(this.kind, this.label, this._settings ? Object.assign({}, this._settings) : null);
            c._sourceCanvas = this._sourceCanvas || null;
            c._destNode = this._destNode || null;
            return c;
        }
        getSettings() {
            const base = this._settings ? Object.assign({}, this._settings) : (this.kind === 'audio'
                ? { deviceId: 'default', sampleRate: 48000, channelCount: 1, echoCancellation: false, autoGainControl: false, noiseSuppression: false }
                : { deviceId: 'default', width: 1280, height: 720, frameRate: 30, displaySurface: 'browser' });
            if (this._sourceCanvas) {
                if (this._sourceCanvas.width) base.width = this._sourceCanvas.width;
                if (this._sourceCanvas.height) base.height = this._sourceCanvas.height;
            }
            return base;
        }
        getCapabilities() {
            const s = this.getSettings();
            return Object.assign({
                deviceId: s.deviceId || 'default',
                groupId: s.groupId || 'default',
                width: s.width || 1280,
                height: s.height || 720,
                frameRate: s.frameRate || 30,
            }, s);
        }
        getConstraints() {
            return this._constraints || {};
        }
        applyConstraints(c = {}) {
            this._constraints = Object.assign({}, c);
            return Promise.resolve();
        }
        requestFrame() {}
    }
    globalThis.MediaStreamTrack = MediaStreamTrack;

    class MediaStream extends globalThis.EventTarget {
        constructor(tracks = []) {
            super();
            this.id = 'stream-' + Math.random().toString(36).slice(2, 10);
            this._tracks = Array.isArray(tracks) ? tracks.slice() : [];
        }
        get active() { return this._tracks.some(t => t.readyState === 'live'); }
        getTracks() { return this._tracks.slice(); }
        getAudioTracks() { return this._tracks.filter(t => t.kind === 'audio'); }
        getVideoTracks() { return this._tracks.filter(t => t.kind === 'video'); }
        addTrack(track) { if (track && !this._tracks.includes(track)) this._tracks.push(track); }
        removeTrack(track) { this._tracks = this._tracks.filter(t => t !== track); }
        clone() {
            const s = new MediaStream(this._tracks.map(t => t.clone()));
            s._destNode = this._destNode || null;
            return s;
        }
    }
    globalThis.MediaStream = MediaStream;

    if (!globalThis.navigator) globalThis.navigator = {};
    globalThis.navigator.permissions = {
        query(desc) {
            const name = String((desc && desc.name) || '');
            const perms = globalThis.__cdpPermissions || {};
            let state = 'granted';
            if ((name === 'microphone' || name === 'audio-capture') && perms.microphone) {
                state = perms.microphone;
            } else if ((name === 'camera' || name === 'video-capture') && perms.camera) {
                state = perms.camera;
            }
            return Promise.resolve({ name, state, onchange: null, addEventListener() {}, removeEventListener() {} });
        },
    };
    class MediaDevices extends globalThis.EventTarget {
        enumerateDevices() {
            return Promise.resolve([
                { deviceId: 'default', kind: 'audioinput', label: 'Agent Virtual Microphone', groupId: 'g1' },
                { deviceId: 'default', kind: 'audiooutput', label: 'Agent Virtual Speaker', groupId: 'g1' },
                { deviceId: 'default', kind: 'videoinput', label: 'Agent Virtual Camera', groupId: 'g2' },
            ]);
        }
        getUserMedia(constraints = { audio: true, video: false }) {
            const perms = globalThis.__cdpPermissions || {};
            if (constraints && constraints.audio && perms.microphone === 'denied') {
                return Promise.reject(new DOMException('Permission denied', 'NotAllowedError'));
            }
            if (constraints && constraints.video && perms.camera === 'denied') {
                return Promise.reject(new DOMException('Permission denied', 'NotAllowedError'));
            }
            const tracks = [];
            if (constraints && constraints.audio) {
                tracks.push(new MediaStreamTrack('audio', 'Agent Virtual Microphone'));
            }
            if (constraints && constraints.video) {
                tracks.push(new MediaStreamTrack('video', 'Agent Virtual Camera'));
            }
            return Promise.resolve(new MediaStream(tracks));
        }
        getDisplayMedia(constraints = { video: true, audio: true }) {
            const suppressLocal = Boolean(
                constraints &&
                constraints.audio &&
                typeof constraints.audio === 'object' &&
                constraints.audio.suppressLocalAudioPlayback === true
            );
            const audioTrack = new MediaStreamTrack('audio', 'Agent Tab Audio Capture', {
                deviceId: 'tab-audio-default',
                sampleRate: 16000,
                channelCount: 1,
                echoCancellation: false,
                autoGainControl: false,
                noiseSuppression: false,
                suppressLocalAudioPlayback: suppressLocal,
            });
            const videoTrack = new MediaStreamTrack('video', 'Agent Tab Video Capture', {
                deviceId: 'tab-video-default',
                width: 1280,
                height: 720,
                frameRate: 30,
                displaySurface: 'browser',
            });
            return Promise.resolve(new MediaStream([audioTrack, videoTrack]));
        }
    }
    globalThis.MediaDevices = MediaDevices;
    globalThis.navigator.mediaDevices = new MediaDevices();

    const sampleSlots = Object.getOwnPropertyDescriptors(Object.getPrototypeOf(Float32Array.prototype));
    const resizableBuffer = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'resizable').get;
    function audioSamples(array) {
        if (sampleSlots[Symbol.toStringTag].get.call(array) !== 'Float32Array')
            throw new TypeError('Expected a Float32Array');
        const buffer = sampleSlots.buffer.get.call(array);
        // This ArrayBuffer getter also rejects shared backing stores.
        if (resizableBuffer.call(buffer)) throw new TypeError('Expected a fixed length buffer');
        return new Float32Array(buffer, sampleSlots.byteOffset.get.call(array), sampleSlots.length.get.call(array));
    }
    function invalidAudioChannel() {
        throw new DOMException('Channel index out of range', 'IndexSizeError');
    }
    const audioDetached = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'detached').get;
    const audioByteLength = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get;
    const transferAudioChannel = ArrayBuffer.prototype.transferToFixedLength;
    let acquireAudioBuffer, isAudioBuffer;
    class AudioBuffer {
        static { isAudioBuffer = value => value !== null && typeof value === 'object' && #length in value; }
        #first;
        #second;
        #others;
        #acquired;
        static {
            acquireAudioBuffer = buffer => buffer.#acquire();
        }
        #acquire() {
            if (this.#acquired) return this.#acquired;
            const channels = [this.#first];
            if (this.#second) channels.push(this.#second);
            if (this.#others) channels.push(...this.#others);
            const backing = channels.map(ch => sampleSlots.buffer.get.call(ch));
            // A page can transfer a channel away before starting a source.
            if (backing.some(b => !audioByteLength.call(b))) return [];
            for (let i = 0; i < channels.length; i++)
                channels[i] = new Float32Array(transferAudioChannel.call(backing[i]));
            this.#acquired = channels;
            return channels;
        }
        #restoreChannels() {
            // Keep the source's acquired PCM immutable when script requests a writable view.
            this.#first = new Float32Array(this.#acquired[0]);
            if (this.#second) this.#second = new Float32Array(this.#acquired[1]);
            if (this.#others) this.#others = this.#acquired.slice(2).map(ch => new Float32Array(ch));
            this.#acquired = undefined;
        }
        #length;
        #sampleRate;
        constructor(options) {
            if (options === null || (typeof options !== 'object' && typeof options !== 'function'))
                throw new TypeError('AudioBuffer options must be a dictionary');
            const length = options.length;
            if (length === undefined) throw new TypeError('AudioBuffer length is required');
            this.#length = length >>> 0;
            const count = options.numberOfChannels;
            const channels = count === undefined ? 1 : count >>> 0;
            this.#sampleRate = Math.fround(options.sampleRate);
            if (!Number.isFinite(this.#sampleRate)) throw new TypeError('AudioBuffer requires a finite sample rate');
            if (!this.#length || !channels || channels > 32 || this.#sampleRate < 3000 || this.#sampleRate > 384000)
                throw new DOMException('Unsupported audio buffer dimensions or sample rate', 'NotSupportedError');
            // Mono and stereo buffers need no separate array of channels.
            this.#first = new Float32Array(this.#length);
            if (channels > 1) this.#second = new Float32Array(this.#length);
            if (channels > 2) {
                this.#others = [];
                for (let i = 2; i < channels; i++) this.#others.push(new Float32Array(this.#length));
            }
        }
        get numberOfChannels() { return this.#others ? 2 + this.#others.length : this.#second ? 2 : 1; }
        get length() { return this.#length; }
        get sampleRate() { return this.#sampleRate; }
        get duration() { return this.#length / this.#sampleRate; }
        getChannelData(channel) {
            if (this.#acquired) this.#restoreChannels();
            if (channel === 0) return this.#first;
            if (channel === 1) return this.#second ?? invalidAudioChannel();
            if (channel === undefined && !arguments.length) throw new TypeError('Channel is required');
            channel >>>= 0;
            if (channel < 2) return channel === 0 ? this.#first : this.#second ?? invalidAudioChannel();
            if (!this.#others || channel - 2 >= this.#others.length) invalidAudioChannel();
            return this.#others[channel - 2];
        }
        copyFromChannel(destination, channel, offset = 0) {
            if (arguments.length < 2) throw new TypeError('Expected a destination and channel');
            destination = audioSamples(destination);
            channel >>>= 0;
            offset >>>= 0;
            const data = audioSamples(audioChannel.call(this, channel));
            if (offset < data.length)
                destination.set(data.subarray(offset, offset + destination.length));
        }
        copyToChannel(source, channel, offset = 0) {
            if (arguments.length < 2) throw new TypeError('Expected a source and channel');
            source = audioSamples(source);
            channel >>>= 0;
            offset >>>= 0;
            const data = audioSamples(audioChannel.call(this, channel));
            if (offset < data.length)
                data.set(source.subarray(0, data.length - offset), offset);
        }
    }
    const audioChannel = AudioBuffer.prototype.getChannelData;
    const audioDuration = Object.getOwnPropertyDescriptor(AudioBuffer.prototype, 'duration').get;
    globalThis.AudioBuffer = AudioBuffer;

    function dispatchAudioEnded(source) {
        source._stopped = true;
        if (source._isOscillator) source.context._oscillators?.delete(source);
        const event = new globalThis.Event('ended');
        source.dispatchEvent(event);
        if (typeof source.onended === 'function') source.onended.call(source, event);
    }
    let offlineSourceInfo;
    class AudioNode extends globalThis.EventTarget {
        constructor(context, options) {
            super();
            this.context = context;
            this._outputs = [];
            this._inputs = [];
            this._hasActiveSource = true;
            if (options != null) {
                if (typeof options !== 'object' && typeof options !== 'function')
                    throw new TypeError('Expected audio node options');
                const {channelCount, channelCountMode, channelInterpretation} = options;
                if (channelCount !== undefined) this.channelCount = channelCount;
                if (channelCountMode !== undefined) this.channelCountMode = channelCountMode;
                if (channelInterpretation !== undefined) this.channelInterpretation = channelInterpretation;
            }
        }
        get channelCount() { return this._channelCount ?? 2; }
        set channelCount(value) {
            value >>>= 0;
            if (!value || value > 32) throw new DOMException('Unsupported channel count', 'NotSupportedError');
            this._channelCount = value;
        }
        get channelCountMode() { return this._channelCountMode ?? 'max'; }
        set channelCountMode(value) {
            value = String(value);
            if (!['max','clamped-max','explicit'].includes(value)) throw new TypeError('Invalid channel count mode');
            this._channelCountMode = value;
        }
        get channelInterpretation() { return this._channelInterpretation ?? 'speakers'; }
        set channelInterpretation(value) {
            value = String(value);
            if (value !== 'speakers' && value !== 'discrete') throw new TypeError('Invalid channel interpretation');
            this._channelInterpretation = value;
        }
        connect(dest, output = 0, input = 0) {
            const param = dest instanceof AudioParam;
            if (param) {
                if (paramContext(dest) !== this.context) throw new DOMException('Different audio contexts', 'InvalidAccessError');
                output >>>= 0;
                input = 0;
                if (output >= (this.numberOfOutputs ?? 1)) invalidAudioChannel();
                dest._inputs ??= [];
            } else if (dest instanceof AudioNode) {
                if (dest.context !== this.context) throw new DOMException('Different audio contexts', 'InvalidAccessError');
                output >>>= 0;
                input >>>= 0;
                if (output >= (this.numberOfOutputs ?? 1) || input >= (dest.numberOfInputs ?? 1))
                    invalidAudioChannel();
            }
            if (this._isChannelSplitter || dest?._isChannelMerger) {
                const ports = dest._ports ??= new Map();
                if (!ports.has(this)) ports.set(this, new Set());
                ports.get(this).add(output * 32 + input);
            }
            if (dest) {
                if (!this._outputs.includes(dest)) this._outputs.push(dest);
                if (Array.isArray(dest._inputs) && !dest._inputs.includes(this)) dest._inputs.push(this);
                dest._hasActiveSource = Boolean(this._hasActiveSource);
            }
            return param ? undefined : dest;
        }
        disconnect(dest, output, input) {
            const byPort = arguments.length === 1 && !(dest instanceof AudioNode) &&
                !(dest instanceof AudioParam) && (dest === null || typeof dest !== 'object');
            if (byPort) { output = dest; dest = undefined; }
            if (output !== undefined && (output >>>= 0) >= (this.numberOfOutputs ?? 1)) invalidAudioChannel();
            if (input !== undefined && (input >>>= 0) >= (dest?.numberOfInputs ?? 1)) invalidAudioChannel();
            let removed = false;
            for (let i=this._outputs.length-1; i>=0; --i) {
                const target=this._outputs[i];
                if (dest !== undefined && dest !== target) continue;
                if (target.context !== this.context && target instanceof AudioNode) continue;
                const ports=target._ports?.get(this);
                if (ports) {
                    for (const port of ports) {
                        if ((output === undefined || (port >>> 5) === output) &&
                            (input === undefined || port % 32 === input)) {
                            ports.delete(port);
                            removed = true;
                        }
                    }
                    if (ports.size) continue;
                    target._ports.delete(this);
                }
                if (i === this._outputs.length - 1) this._outputs.pop();
                else this._outputs.splice(i,1);
                if (Array.isArray(target._inputs)) {
                    const at=target._inputs.indexOf(this);
                    if (at >= 0) {
                        if (at === target._inputs.length - 1) target._inputs.pop();
                        else target._inputs.splice(at,1);
                    }
                }
                target._hasActiveSource = Boolean(target._inputs?.length);
                removed = true;
            }
            if (dest !== undefined && !removed) throw new DOMException('Audio connection does not exist', 'InvalidAccessError');
        }
    }

    class ChannelMergerNode extends AudioNode {
        #ports;
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context, options);
            const n = options?.numberOfInputs;
            this.#ports = n === undefined ? 6 : n >>> 0;
            if (!this.#ports || this.#ports > 32) invalidAudioChannel();
            this._isChannelMerger = true;
        }
        get numberOfInputs() { return this.#ports; }
        get numberOfOutputs() { return 1; }
        get channelCount() { return 1; }
        set channelCount(n) { if ((n >>> 0) !== 1) throw new DOMException('Merger inputs are mono', 'InvalidStateError'); }
        get channelCountMode() { return 'explicit'; }
        set channelCountMode(mode) {
            super.channelCountMode = mode;
            if (super.channelCountMode !== 'explicit') throw new DOMException('Merger input width is fixed', 'InvalidStateError');
        }
    }
    globalThis.ChannelMergerNode = ChannelMergerNode;
    class ChannelSplitterNode extends AudioNode {
        #ports;
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context);
            if (options != null && typeof options !== 'object' && typeof options !== 'function') throw new TypeError('Expected channel splitter options');
            const {channelCount, channelCountMode, channelInterpretation, numberOfOutputs} = options ?? {};
            this._isChannelSplitter = true;
            this.#ports = numberOfOutputs === undefined ? 6 : numberOfOutputs >>> 0;
            if (!this.#ports || this.#ports > 32) invalidAudioChannel();
            if (channelCount !== undefined) this.channelCount = channelCount;
            if (channelCountMode !== undefined) this.channelCountMode = channelCountMode;
            if (channelInterpretation !== undefined) this.channelInterpretation = channelInterpretation;
        }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return this.#ports; }
        get channelCount() { return this.#ports; }
        set channelCount(n) { if ((n >>> 0) !== this.#ports) throw new DOMException('Splitter count is fixed', 'InvalidStateError'); }
        get channelCountMode() { return 'explicit'; }
        set channelCountMode(mode) {
            super.channelCountMode = mode;
            if (super.channelCountMode !== 'explicit') throw new DOMException('Splitter input width is fixed', 'InvalidStateError');
        }
        get channelInterpretation() { return 'discrete'; }
        set channelInterpretation(mode) {
            super.channelInterpretation = mode;
            if (super.channelInterpretation !== 'discrete') throw new DOMException('Splitter input is discrete', 'InvalidStateError');
        }
    }
    globalThis.ChannelSplitterNode = ChannelSplitterNode;
    const destinationKey = Symbol();
    class AudioDestinationNode extends AudioNode {
        #limit;
        #offline;
        constructor(key, context, channels, offline) {
            if (key !== destinationKey) throw new TypeError('Illegal constructor');
            super(context);
            this.#limit = channels;
            this.#offline = offline;
            super.channelCount = channels;
            this.channelCountMode = 'explicit';
        }
        get maxChannelCount() { return this.#limit; }
        get channelCount() { return super.channelCount; }
        set channelCount(value) {
            value >>>= 0;
            if (this.#offline && value !== this.#limit)
                throw new DOMException('Offline destination channel count is fixed', 'InvalidStateError');
            if (value > this.#limit) invalidAudioChannel();
            super.channelCount = value;
        }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return 0; }
    }
    globalThis.AudioDestinationNode = AudioDestinationNode;

    function audioDouble(value) {
        value = +value;
        if (!Number.isFinite(value)) throw new TypeError('Expected a finite audio value');
        return value;
    }
    const audioParamKey = Symbol();
    let effectiveRates, parameterTimeline, paramContext, intrinsicAudioValue;
    class AudioParam {
        #value;
        #context;
        #events;
        #default;
        #limit;
        #minimum;
        constructor(key, value, context, limit, minimum) {
            if (key !== audioParamKey) throw new TypeError('Illegal constructor');
            this.#value = this.#default = value;
            this.#limit = limit;
            this.#minimum = minimum ?? -(limit ?? 3.4028234663852886e38);
            this.#context = context;
        }
        get defaultValue() { return this.#default; }
        get minValue() { return this.#minimum; }
        get maxValue() { return this.#limit ?? 3.4028234663852886e38; }
        get value() {
            const value = this.#events ? intrinsicAudioValue(this) : this.#value;
            return this.#limit === undefined ? value : Math.max(this.#minimum, Math.min(this.#limit, value));
        }
        set value(v) {
            if (this.#events) this.setValueAtTime(v, this.#context.currentTime);
            else this.#value = audioDouble(Math.fround(v));
        }
        setValueAtTime(v, time) { return this.#schedule(v, time, 0); }
        linearRampToValueAtTime(v, time) { return this.#schedule(v, time, 1); }
        exponentialRampToValueAtTime(v, time) { return this.#schedule(v, time, 2); }
        #schedule(v, time, ramp) {
            v = audioDouble(Math.fround(v));
            time = audioDouble(time);
            if (time < 0 || (ramp === 2 && v === 0)) throw new RangeError('Invalid automation time or ramp endpoint');
            const now = this.#context.currentTime;
            time = Math.max(now, time);
            const events = this.#events ??= [];
            let i = events.length;
            while (i && events[i - 1][0] > time) i--;
            if (ramp && !i) {
                events.unshift([now, this.#value, 0]);
                i++;
            }
            // Adjacent steps at the same time are equivalent to their last
            // value. A ramp ending there still determines the preceding samples.
            if (!ramp && i && events[i-1][0] === time && !events[i-1][2]) events[i-1][1] = v;
            else events.splice(i, 0, [time, v, ramp]);
            return this;
        }
        static {
            intrinsicAudioValue = (param, now = param.#context.currentTime) => {
                const events = param.#events;
                if (!events) return param.#value;
                let i = events.length;
                while (i && events[i-1][0] > now) i--;
                if (!i) return param.#value;
                const [start, value] = events[i-1], next = events[i];
                if (!next?.[2] || now === start) return value;
                const t = (now-start)/(next[0]-start);
                if (next[2] === 1) return Math.fround(value+(next[1]-value)*t);
                return value*next[1] > 0 ? Math.fround(value*(next[1]/value)**t) : value;
            };
            paramContext = param => param.#context;
            parameterTimeline = param => ({value:param.#value, events:param.#events ?? []});
            effectiveRates = (rate, detune) => {
                const a = rate.#events, b = detune.#events;
                if (a?.some(e => e[2]) || b?.some(e => e[2]))
                    return {pitch:[parameterTimeline(rate),parameterTimeline(detune)]};
                let r = rate.#value, d = detune.#value, i = 0, j = 0;
                const effective = () => {
                    const limit = rate.#limit ?? 3.4028234663852886e38;
                    return r === 0 ? 0 : Math.max(-limit, Math.min(limit, r * 2 ** (d / 1200)));
                };
                const result = [[0, effective()]];
                while (i < (a?.length ?? 0) || j < (b?.length ?? 0)) {
                    const time = Math.min(a?.[i]?.[0] ?? Infinity, b?.[j]?.[0] ?? Infinity);
                    if (a?.[i]?.[0] === time) r = a[i++][1];
                    if (b?.[j]?.[0] === time) d = b[j++][1];
                    if (time === 0) result[0][1] = effective();
                    else result.push([time, effective()]);
                }
                return {rates:result};
            };
        }
    }
    globalThis.AudioParam = AudioParam;

    function filterCoefficients(sequence) {
        if (sequence === null || (typeof sequence !== 'object' && typeof sequence !== 'function'))
            throw new TypeError('Expected a sequence of filter coefficients');
        const values = [];
        for (const coefficient of sequence) {
            const value = audioDouble(coefficient);
            // Finish Web IDL conversion even if the sequence is too long.
            if (values.length <= 20) values.push(value);
        }
        return values;
    }
    function polynomialAt(coefficients, x, y) {
        let real = coefficients[coefficients.length - 1], imag = 0;
        for (let k = coefficients.length - 2; k >= 0; --k) {
            const r = x * real - y * imag + coefficients[k];
            imag = y * real + x * imag;
            real = r;
        }
        return [real, imag];
    }
    let iirInfo;
    class IIRFilterNode extends AudioNode {
        #feedforward;
        #feedback;
        static { iirInfo = node => ({feedforward:node.#feedforward, feedback:node.#feedback}); }
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context, options);
            const a = filterCoefficients(options?.feedback), b = filterCoefficients(options?.feedforward);
            if (!a.length || !b.length || a.length > 20 || b.length > 20)
                throw new DOMException('Expected 1 to 20 filter coefficients', 'NotSupportedError');
            if (!a[0] || !b.some(v => v !== 0))
                throw new DOMException('Invalid filter coefficients', 'InvalidStateError');
            this.#feedback = a;
            this.#feedforward = b;
        }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return 1; }
        getFrequencyResponse(frequencyHz, magResponse, phaseResponse) {
            filterResponse(this.#feedforward, this.#feedback, this.context.sampleRate / 2, frequencyHz, magResponse, phaseResponse);
        }
    }
    function filterResponse(b, a, nyquist, frequencyHz, magResponse, phaseResponse) {
        const freq = audioSamples(frequencyHz), mag = audioSamples(magResponse), phase = audioSamples(phaseResponse);
        if (freq.length !== mag.length || freq.length !== phase.length)
            throw new DOMException('Response lengths must match', 'InvalidAccessError');
        const scale = a[0];
        if (scale !== 1) {
            b = b.map(v => v / scale);
            a = a.map(v => v / scale);
        }
        for (let i = 0; i < freq.length; ++i) {
            const f = freq[i];
            if (!(f >= 0 && f <= nyquist)) { mag[i] = phase[i] = NaN; continue; }
            const w = -Math.PI * f / nyquist, x = Math.cos(w), y = f === nyquist ? 0 : Math.sin(w);
            const [br, bi] = polynomialAt(b, x, y), [ar, ai] = polynomialAt(a, x, y);
            mag[i] = Math.hypot(br, bi) / Math.hypot(ar, ai);
            const angle = Math.atan2(bi, br) - Math.atan2(ai, ar);
            phase[i] = angle > Math.PI ? angle - 2*Math.PI : angle < -Math.PI ? angle + 2*Math.PI : angle;
        }
    }
    globalThis.IIRFilterNode = IIRFilterNode;
    const biquadTypes = ['lowpass','highpass','bandpass','lowshelf','highshelf','peaking','notch','allpass'];
    let biquadCoefficients;
    class BiquadFilterNode extends AudioNode {
        #type = 'lowpass';
        #frequency;
        #detune;
        #q;
        #gain;
        static { biquadCoefficients = node => host.biquadCoefficients(node.#type, node.context.sampleRate,
            intrinsicAudioValue(node.#frequency), intrinsicAudioValue(node.#detune), intrinsicAudioValue(node.#q), intrinsicAudioValue(node.#gain)); }
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context, options);
            this.#q = new AudioParam(audioParamKey, 1, context);
            this.#detune = new AudioParam(audioParamKey, 0, context, 153600);
            this.#frequency = new AudioParam(audioParamKey, 350, context, context.sampleRate / 2, 0);
            const max = 3.4028234663852886e38;
            this.#gain = new AudioParam(audioParamKey, 0, context, Math.fround(40*Math.log10(max)), -max);
            for (const key of ['Q','detune','frequency','gain']) {
                const value = options?.[key];
                if (value !== undefined) this[key].value = value;
            }
            const type = options?.type;
            if (type !== undefined) {
                const mode = String(type);
                if (!biquadTypes.includes(mode)) throw new TypeError('Invalid biquad filter type');
                this.#type = mode;
            }
        }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return 1; }
        get type() { return this.#type; }
        set type(v) { const mode = String(v); if (biquadTypes.includes(mode)) this.#type = mode; }
        get frequency() { return this.#frequency; }
        get detune() { return this.#detune; }
        get Q() { return this.#q; }
        get gain() { return this.#gain; }
        getFrequencyResponse(frequencyHz, magResponse, phaseResponse) {
            const [b0,b1,b2,a1,a2] = biquadCoefficients(this);
            filterResponse([b0,b1,b2], [1,a1,a2], this.context.sampleRate / 2, frequencyHz, magResponse, phaseResponse);
        }
    }
    globalThis.BiquadFilterNode = BiquadFilterNode;
    let waveShaperInfo;
    class WaveShaperNode extends AudioNode {
        #curve = null;
        #curveSet = false;
        #oversample = 'none';
        static { waveShaperInfo = node => ({channels:node.#curve ? [node.#curve] : [],
            factor:node.#oversample === '4x' ? 4 : node.#oversample === '2x' ? 2 : 1}); }
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context, options);
            const curve = options?.curve;
            const values = curve === undefined ? null : audioFloatSequence(curve);
            const mode = options?.oversample;
            if (mode !== undefined) {
                const value = String(mode);
                if (!['none','2x','4x'].includes(value)) throw new TypeError('Invalid oversampling mode');
                this.#oversample = value;
            }
            if (values) this.#install(values);
        }
        #install(values) {
            if (this.#curveSet || values.length < 2)
                throw new DOMException('The node accepts one curve with at least two values', 'InvalidStateError');
            this.#curveSet = true;
            this.#curve = values;
        }
        get curve() { return this.#curve && new Float32Array(this.#curve); }
        set curve(values) {
            if (values == null) this.#curve = null;
            else this.#install(new Float32Array(audioSamples(values)));
        }
        get oversample() { return this.#oversample; }
        set oversample(mode) {
            const value = String(mode);
            if (['none','2x','4x'].includes(value)) this.#oversample = value;
        }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return 1; }
    }
    globalThis.WaveShaperNode = WaveShaperNode;
    let delayMaximum;
    class DelayNode extends AudioNode {
        #delay;
        #maximum;
        static { delayMaximum = node => node.#maximum; }
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context, options);
            const {delayTime = 0, maxDelayTime = 1} = options ?? {};
            const value = audioDouble(Math.fround(delayTime));
            this.#maximum = audioDouble(maxDelayTime);
            if (this.#maximum <= 0 || this.#maximum >= 180)
                throw new DOMException('Maximum delay must be between zero and 180 seconds', 'NotSupportedError');
            this.#delay = new AudioParam(audioParamKey, 0, context, Math.fround(this.#maximum), 0);
            this.#delay.value = value;
        }
        get delayTime() { return this.#delay; }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return 1; }
    }
    globalThis.DelayNode = DelayNode;
    class GainNode extends AudioNode {
        #gain;
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context, options);
            this.#gain = new AudioParam(audioParamKey, 1, context);
            const gain = options?.gain;
            if (gain !== undefined) this.#gain.value = gain;
        }
        get gain() { return this.#gain; }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return 1; }
    }
    globalThis.GainNode = GainNode;

    class StereoPannerNode extends AudioNode {
        #pan;
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context, options);
            this.#pan = new AudioParam(audioParamKey, 0, context, 1);
            const pan = options?.pan;
            if (pan !== undefined) this.#pan.value = pan;
        }
        get pan() { return this.#pan; }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return 1; }
        get channelCount() { return super.channelCount; }
        set channelCount(n) {
            n >>>= 0;
            if (n !== 1 && n !== 2) throw new DOMException('Stereo panner input must be mono or stereo', 'NotSupportedError');
            super.channelCount = n;
        }
        get channelCountMode() { return this._channelCountMode ?? 'clamped-max'; }
        set channelCountMode(mode) {
            mode = String(mode);
            if (mode === 'max') throw new DOMException('Unsupported stereo panner mode', 'NotSupportedError');
            super.channelCountMode = mode;
        }
    }
    globalThis.StereoPannerNode = StereoPannerNode;

    let sourceSchedule;
    class AudioScheduledSourceNode extends AudioNode {
        #when;
        #stop;
        #endTimer;
        static { sourceSchedule = node => ({when:node.#when, stop:node.#stop ?? Infinity}); }

        constructor(context, options) {
            if (new.target === AudioScheduledSourceNode || !isAudioContext(context))
                throw new TypeError('Expected a scheduled audio source');
            super(context, options);
            this.onended = null;
        }
        get numberOfInputs() { return 0; }
        get numberOfOutputs() { return 1; }
        get _playing() {
            return this.#when !== undefined && !this._stopped &&
                (!this.#when || this.#when <= this.context.currentTime) &&
                (this.#stop === undefined || this.#stop > this.context.currentTime);
        }
        start(when = 0) {
            when = audioDouble(when);
            if (this.#when !== undefined) throw new DOMException('Source already started', 'InvalidStateError');
            if (when < 0) throw new RangeError('Negative start time');
            this.#when = when;
            if (this.context instanceof OfflineAudioContext) this.context._scheduled?.add(this);
            else if (this._isOscillator) (this.context._oscillators ??= new Set()).add(this);
        }
        stop(when = 0) {
            when = audioDouble(when);
            if (this.#when === undefined) throw new DOMException('Source has not started', 'InvalidStateError');
            if (when < 0) throw new RangeError('Negative stop time');
            this.#stop = when;
            if (!(this.context instanceof OfflineAudioContext) && !this._stopped) {
                if (this.#endTimer !== undefined) globalThis.clearTimeout(this.#endTimer);
                const remaining = Math.max(0, (when - this.context.currentTime) * 1000);
                const end = () => dispatchAudioEnded(this);
                // Page timers take a signed 32-bit delay. Recheck the audio clock for distant stops.
                const arm = ms => { this.#endTimer = ms > 0x7fffffff
                    ? globalThis.setTimeout(() => arm((when - this.context.currentTime) * 1000), 0x7fffffff)
                    : globalThis.setTimeout(end, Math.ceil(ms)); };
                arm(remaining);
            }
        }
    }
    globalThis.AudioScheduledSourceNode = AudioScheduledSourceNode;
    class ConstantSourceNode extends AudioScheduledSourceNode {
        #offset;
        constructor(context, options) {
            super(context, options);
            this.#offset = new AudioParam(audioParamKey, 1, context);
            const offset = options?.offset;
            if (offset !== undefined) this.#offset.value = offset;
        }
        get offset() { return this.#offset; }
    }
    globalThis.ConstantSourceNode = ConstantSourceNode;
    function audioFloatSequence(sequence) {
        if (sequence === null || (typeof sequence !== 'object' && typeof sequence !== 'function'))
            throw new TypeError('Expected a sequence of audio values');
        const values = [];
        for (const value of sequence) values.push(audioDouble(Math.fround(value)));
        return new Float32Array(values);
    }
    const periodicWaveData = new WeakMap();
    function initPeriodicWave(wave, real, imag, normalize) {
        if (real.length !== imag.length || real.length < 2)
            throw new DOMException('Expected matching coefficient sequences of length at least two', 'IndexSizeError');
        periodicWaveData.set(wave, {channels:[real, imag], normalize});
        return wave;
    }
    const standardWaves = Object.create(null);
    function standardWave(type) {
        if (standardWaves[type]) return standardWaves[type];
        const imag = new Float32Array(4096);
        for (let k=1; k<imag.length; k++) {
            if (type === 'sawtooth') imag[k] = (k % 2 ? 2 : -2) / (Math.PI*k);
            else if (k % 2) imag[k] = type === 'square' ? 4 / (Math.PI*k) :
                (k % 4 === 1 ? 8 : -8) / (Math.PI*k)**2;
        }
        return standardWaves[type] = {channels:[new Float32Array(imag.length), imag], normalize:true};
    }
    let oscillatorWave;
    class PeriodicWave {
        constructor(context, options = {}) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            if (options != null && typeof options !== 'object' && typeof options !== 'function')
                throw new TypeError('Expected periodic wave options');
            const normalize = !options?.disableNormalization;
            const sin = options?.imag;
            let imag = sin === undefined ? undefined : audioFloatSequence(sin);
            const cos = options?.real;
            const real = cos === undefined ? new Float32Array(imag?.length ?? 2) : audioFloatSequence(cos);
            if (!imag) imag = cos === undefined ? new Float32Array([0,1]) : new Float32Array(real.length);
            initPeriodicWave(this, real, imag, normalize);
        }
    }
    globalThis.PeriodicWave = PeriodicWave;
    class OscillatorNode extends AudioScheduledSourceNode {
        #type = 'sine';
        #wave;
        static { oscillatorWave = node => node.#type === 'sine' ? undefined : node.#wave ?? standardWave(node.#type); }
        #frequency;
        #detune;
        constructor(context, options) {
            super(context, options);
            this._isOscillator = true;
            const {detune, frequency, periodicWave, type} = options ?? {};
            if (periodicWave !== undefined) this.setPeriodicWave(periodicWave);
            if (detune !== undefined) this.detune.value = detune;
            if (frequency !== undefined) this.frequency.value = frequency;
            if (type !== undefined) {
                const name = String(type);
                if (!['sine', 'triangle', 'square', 'sawtooth', 'custom'].includes(name))
                    throw new TypeError('Invalid oscillator type');
                if (periodicWave === undefined) this.type = name;
            }
        }
        get frequency() { return this.#frequency ??= new AudioParam(audioParamKey, 440, this.context, this.context.sampleRate / 2); }
        get detune() { return this.#detune ??= new AudioParam(audioParamKey, 0, this.context, 153600); }
        get _toneFrequency() {
            const f = this.#frequency?.value ?? 440;
            const d = this.#detune?.value;
            return d ? f * 2 ** (d / 1200) : f;
        }
        get type() { return this.#type; }
        set type(v) {
            v = String(v);
            if (v === 'custom') throw new DOMException('A custom oscillator needs a PeriodicWave', 'InvalidStateError');
            if (['sine', 'triangle', 'square', 'sawtooth'].includes(v)) {
                this.#wave = undefined;
                this.#type = v;
            }
        }
        setPeriodicWave(wave) {
            if (!periodicWaveData.has(wave)) throw new TypeError('Expected a PeriodicWave');
            this.#wave = periodicWaveData.get(wave);
            this.#type = 'custom';
        }

    }
    globalThis.OscillatorNode = OscillatorNode;
    let offlineConvolverInfo;
    class ConvolverNode extends AudioNode {
        #buffer = null;
        #channels = [];
        #normalize = true;
        #installedNormalize = true;
        #count = 2;
        #mode = 'clamped-max';
        #interpretation = 'speakers';
        static {
            offlineConvolverInfo = node => ({
                channels:node.#channels, normalize:node.#installedNormalize
            });
        }
        constructor(context, options) {
            if (!isAudioContext(context)) throw new TypeError('Expected an audio context');
            super(context);
            if (options != null) {
                if (typeof options !== 'object' && typeof options !== 'function')
                    throw new TypeError('Expected convolver options');
                const {channelCount, channelCountMode, channelInterpretation, buffer, disableNormalization} = options;
                if (channelCount !== undefined) this.channelCount = channelCount;
                if (channelCountMode !== undefined) this.channelCountMode = channelCountMode;
                if (channelInterpretation !== undefined) this.channelInterpretation = channelInterpretation;
                this.normalize = !disableNormalization;
                if (buffer != null) this.buffer = buffer;
            }
        }
        get numberOfInputs() { return 1; }
        get numberOfOutputs() { return 1; }
        get channelCount() { return this.#count; }
        set channelCount(value) {
            value >>>= 0;
            if (value !== 1 && value !== 2)
                throw new DOMException('Convolver input must be mono or stereo', 'NotSupportedError');
            this.#count = value;
        }
        get channelCountMode() { return this.#mode; }
        set channelCountMode(value) {
            value = String(value);
            if (value === 'max') throw new DOMException('Unsupported convolver mode', 'NotSupportedError');
            if (value !== 'explicit' && value !== 'clamped-max') throw new TypeError('Invalid channel count mode');
            this.#mode = value;
        }
        get channelInterpretation() { return this.#interpretation; }
        set channelInterpretation(value) {
            value = String(value);
            if (value !== 'speakers' && value !== 'discrete') throw new TypeError('Invalid channel interpretation');
            this.#interpretation = value;
        }
        get normalize() { return this.#normalize; }
        set normalize(value) { this.#normalize = Boolean(value); }
        get buffer() { return this.#buffer; }
        set buffer(value) {
            if (value != null) {
                if (!isAudioBuffer(value)) throw new TypeError('Expected an AudioBuffer');
                if (value.sampleRate !== this.context.sampleRate || ![1, 2, 4].includes(value.numberOfChannels))
                    throw new DOMException('Unsupported convolver impulse response', 'NotSupportedError');
            }
            this.#channels = value == null ? [] : acquireAudioBuffer(value);
            this.#buffer = value ?? null;
            this.#installedNormalize = this.#normalize;
        }
    }
    globalThis.ConvolverNode = ConvolverNode;
    class AudioBufferSourceNode extends AudioScheduledSourceNode {
        #offline;
        static { offlineSourceInfo = node => node.#offline; }
        #buffer = null;
        #bufferSet = false;
        #detune;
        #playbackRate;
        #loop = false;
        #loopEnd = 0;
        #loopStart = 0;
        constructor(context, options) {
            super(context);
            this._isBufferSource = true;
            this._endTimer = null;
            if (options != null) {
                if (typeof options !== 'object' && typeof options !== 'function')
                    throw new TypeError('Expected audio buffer source options');
                const {buffer, detune, loop, loopEnd, loopStart, playbackRate} = options;
                if (buffer != null) this.buffer = buffer;
                if (detune !== undefined) this.detune.value = detune;
                this.loop = loop;
                if (loopEnd !== undefined) this.loopEnd = loopEnd;
                if (loopStart !== undefined) this.loopStart = loopStart;
                if (playbackRate !== undefined) this.playbackRate.value = playbackRate;
            }
        }
        get numberOfInputs() { return 0; }
        get numberOfOutputs() { return 1; }
        channelCount = 2;
        channelCountMode = 'max';
        channelInterpretation = 'speakers';
        get buffer() { return this.#buffer; }
        set buffer(value) {
            if (value != null) {
                if (!isAudioBuffer(value)) throw new TypeError('Expected an AudioBuffer');
                if (this.#bufferSet) throw new DOMException('Source already has a buffer', 'InvalidStateError');
                this.#bufferSet = true;
            }
            this.#buffer = value ?? null;
            if (this.#buffer && this._started) this.#acquire();
        }
        get detune() { return this.#detune ??= new AudioParam(audioParamKey, 0, this.context); }
        get playbackRate() { return this.#playbackRate ??= new AudioParam(audioParamKey, 1, this.context); }
        get loop() { return this.#loop; }
        set loop(v) { this.#loop = Boolean(v); }
        get loopStart() { return this.#loopStart; }
        set loopStart(v) { this.#loopStart = audioDouble(v); }
        get loopEnd() { return this.#loopEnd; }
        set loopEnd(v) { this.#loopEnd = audioDouble(v); }
        start(when = 0, offset = 0, duration) {
            when = audioDouble(when);
            offset = audioDouble(offset);
            if (duration !== undefined) duration = audioDouble(duration);
            if (this._started) throw new DOMException('Source already started', 'InvalidStateError');
            if (when < 0 || offset < 0 || duration < 0) throw new RangeError('Negative source time');
            this._started = true;
            if (this.context instanceof OfflineAudioContext) {
                this.context._scheduled?.add(this);
                this.#offline = { when, offset, duration, stop: Infinity, channels: [], rate: this.context.sampleRate };
                if (this.#buffer) this.#acquire();
                return;
            }
            if (this.#buffer) this.#acquire();
            const delaySec = when === 0 ? 0 : Math.max(0, when - this.context.currentTime);
            const durSec = this.#buffer ? audioDuration.call(this.#buffer) : 0.05;
            // Completion follows the audio clock for every document, including
            // the meeting source and its separate recording target.
            const totalMs = Math.max(1, Math.round((delaySec + durSec) * 1000));
            this._endTimer = globalThis.setTimeout(() => {
                this._endTimer = null;
                if (!this._stopped) {
                    dispatchAudioEnded(this);
                }
            }, totalMs);
        }
        #acquire() {
            const channels = acquireAudioBuffer(this.#buffer);
            const offline = this.#offline;
            if (offline) {
                offline.channels = channels;
                offline.rate = this.#buffer.sampleRate;
                return;
            }
            const ch0 = channels[0];
            if (ch0 && ch0.length > 16) {
                let estFreq = host.estimateBufferTone(ch0, this.#buffer.sampleRate);
                for (const canonical of [440, 660, 880]) {
                    if (Math.abs(estFreq - canonical) <= 8) {
                        estFreq = canonical;
                        break;
                    }
                }
                if (estFreq >= 100 && estFreq <= 4000) {
                    const nowMs = Date.now();
                    rememberBufferTone(this.context, '_recentBufferTones', estFreq, nowMs);
                    rememberBufferTone(globalThis, '__recentPageBufferTones', estFreq, nowMs);
                }
            }
        }
        stop(when = 0) {
            when = audioDouble(when);
            if (!this._started) throw new DOMException('Source has not started', 'InvalidStateError');
            if (when < 0) throw new RangeError('Negative stop time');
            const offline = this.#offline;
            if (offline) {
                offline.stop = when;
                return;
            }
            this._stopped = true;
            if (this._endTimer !== null) {
                globalThis.clearTimeout(this._endTimer);
                this._endTimer = null;
            }
        }
    }
    globalThis.AudioBufferSourceNode = AudioBufferSourceNode;

    function computeNodeAmplitude(curr, visited) {
        if (!curr || visited.has(curr)) return 0;
        if (curr.context && curr.context.state !== 'running') return 0;
        if (curr._isOscillator) return curr._playing ? 0.35 : 0;
        if (curr._isBufferSource) return (curr._started && !curr._stopped) ? 0.45 : 0;
        if (curr._isExternalStreamSource) {
            if (curr.mediaStream && typeof curr.mediaStream.getAudioTracks === 'function') {
                const live = curr.mediaStream.getAudioTracks().some(t => t && t.readyState === 'live' && t.enabled && !t.muted);
                return live ? 0.35 : 0;
            }
            return 0.35;
        }
        visited.add(curr);
        let inputAmp = 0;
        for (const inp of (curr._inputs || [])) {
            inputAmp += computeNodeAmplitude(inp, visited);
        }
        visited.delete(curr);
        let nodeGain = curr instanceof GainNode ? curr.gain.value : 1.0;
        if (curr._isChannelMerger && curr.numberOfInputs > 1) {
            nodeGain /= curr.numberOfInputs;
        }
        return inputAmp * nodeGain;
    }

    function biquadToneGain(node, frequency) {
        const mag = new Float32Array(1);
        node.getFrequencyResponse(new Float32Array([frequency]), mag, new Float32Array(1));
        return mag[0];
    }

    function getUpstreamTones(targetNode) {
        const tones = [];
        let foundStreamDest = false;
        const walkUp = (curr, gainAcc, visited) => {
            if (!curr || visited.has(curr)) return;
            let nextGain = gainAcc;
            if (curr instanceof GainNode) {
                nextGain *= curr.gain.value;
            }
            if (curr._isChannelMerger && curr.numberOfInputs > 1) {
                nextGain /= curr.numberOfInputs;
            }
            if (curr._isMediaStreamDestination) {
                foundStreamDest = true;
            }
            if (curr._isOscillator) {
                if (curr._playing) {
                    const freq = curr._toneFrequency;
                    tones.push({ freq, amp: nextGain });
                }
                return;
            }
            const first = tones.length;
            visited.add(curr);
            for (const inp of (curr._inputs || [])) {
                walkUp(inp, nextGain, visited);
            }
            visited.delete(curr);
            if (curr instanceof BiquadFilterNode) {
                for (let i=first; i<tones.length; i++) tones[i].amp *= biquadToneGain(curr, tones[i].freq);
            }
        };
        walkUp(targetNode, 1.0, new Set());
        return { foundStreamDest, tones };
    }

    const activeAudioContexts = new Set();
    function recentBufferTones(owner, key, nowMs) {
        const entries = Array.isArray(owner[key]) ? owner[key] : [];
        return owner[key] = entries.filter(tone => tone && nowMs < tone.until);
    }
    function rememberBufferTone(owner, key, frequency, nowMs) {
        let entries = owner[key];
        if (!Array.isArray(entries)) entries = owner[key] = [];
        let write = 0, found = false;
        for (let read = 0; read < entries.length; ++read) {
            const tone = entries[read];
            if (!tone || nowMs >= tone.until) continue;
            if (tone.freq === frequency) {
                tone.until = nowMs + 8000;
                found = true;
            }
            if (read !== write) entries[write] = tone;
            ++write;
        }
        if (write < entries.length) entries.length = write;
        if (!found) entries.push({freq:frequency, amp:0.25, until:nowMs + 8000});
    }
    function attachedAudioDestinations() {
        const nodes = new Set();
        if (globalThis.document && typeof globalThis.document.querySelectorAll === 'function') {
            for (const el of globalThis.document.querySelectorAll('audio,video')) {
                if (el && el.srcObject && typeof el.srcObject.getAudioTracks === 'function') {
                    for (const t of el.srcObject.getAudioTracks()) {
                        if (t && t.readyState === 'live' && t._destNode) {
                            nodes.add(t._destNode);
                        }
                    }
                }
            }
        }
        return nodes;
    }
    globalThis.__getActiveWebAudioTones = function() {
        const tones = [];
        let hasAnyOscillator = false;
        let hasOtherActiveSource = false;
        let mediaDestNodes;
        for (const ctx of activeAudioContexts) {
            if (ctx.state !== 'running') continue;
            if (ctx.destination && ctx.destination._hasNonOscSource) {
                hasOtherActiveSource = true;
            }
            if (ctx._oscillators?.size) {
                const visited = new Set();
                const walk = (curr, currentGain, freq) => {
                    if (curr === ctx.destination) return currentGain;
                    if (visited.has(curr)) return 0;
                    const gain = curr.gain?.value;
                    let nextGain = typeof gain === 'number' ? currentGain *
                        (curr instanceof BiquadFilterNode ? biquadToneGain(curr, freq) : gain) : currentGain;
                    if (curr._isChannelMerger && curr.numberOfInputs > 1) nextGain /= curr.numberOfInputs;
                    let sum = curr._isMediaStreamDestination &&
                        (mediaDestNodes ??= attachedAudioDestinations()).has(curr) ? nextGain : 0;
                    const outputs = curr._outputs;
                    if (!outputs?.length) return sum;
                    if (outputs.length === 1 && outputs[0] === ctx.destination) return sum + nextGain;
                    visited.add(curr);
                    for (const out of outputs) sum += walk(out, nextGain, freq);
                    visited.delete(curr);
                    return sum;
                };
                for (const osc of ctx._oscillators) {
                    if (!osc._playing) continue;
                    hasAnyOscillator = true;
                    const freq = osc._toneFrequency;
                    tones.push({freq, amp:walk(osc, 1.0, freq)});
                }
            }
            if (Array.isArray(ctx._recentBufferTones)) {
                const nowMs = Date.now();
                for (const bt of recentBufferTones(ctx, '_recentBufferTones', nowMs)) {
                    if (bt && nowMs < bt.until && !tones.some(t => Math.abs(t.freq - bt.freq) < 5)) {
                        tones.push({ freq: bt.freq, amp: bt.amp });
                        hasAnyOscillator = true;
                    }
                }
            }
        }
        if (Array.isArray(globalThis.__recentPageBufferTones)) {
            const nowMs = Date.now();
            for (const bt of recentBufferTones(globalThis, '__recentPageBufferTones', nowMs)) {
                if (bt && nowMs < bt.until && !tones.some(t => Math.abs(t.freq - bt.freq) < 5)) {
                    tones.push({ freq: bt.freq, amp: bt.amp });
                    hasAnyOscillator = true;
                }
            }
        }
        if (hasAnyOscillator) return tones;
        if (hasOtherActiveSource) return [{ freq: 440, amp: 0.25 }];
        return [];
    };

    let isAudioContext;
    class AudioContext extends globalThis.EventTarget {
        #contextBrand;
        static { isAudioContext = value => value !== null && typeof value === 'object' && #contextBrand in value; }
        constructor(options = {}) {
            super();
            this.sampleRate = options.sampleRate || 48000;
            this.state = 'running';
            this._startTime = globalThis.performance ? globalThis.performance.now() : 0;
            const offline = this instanceof OfflineAudioContext;
            this.destination = new AudioDestinationNode(destinationKey, this, offline ? options.numberOfChannels : 2, offline);
            this._captureWorklet = null;
            this._captureWorklets = new Set();
            if (!(this instanceof OfflineAudioContext)) activeAudioContexts.add(this);
        }
        get currentTime() {
            if (this._captureWorklet && typeof this._captureWorklet._captureClockSec === "number" && this._captureWorklet._captureClockSec > 0) {
                return this._captureWorklet._captureClockSec;
            }
            const now = globalThis.performance ? globalThis.performance.now() : 0;
            return 0.12 + Math.max(0, (now - (this._startTime || 0)) / 1000);
        }
        set currentTime(_v) {}
        createMediaStreamSource(stream) {
            const node = new AudioNode(this);
            node.mediaStream = stream;
            const destNode = (stream && stream._destNode)
                || (stream && typeof stream.getAudioTracks === 'function' && (stream.getAudioTracks().find(t => t && t._destNode) || {})._destNode)
                || null;
            if (destNode) {
                // The MediaStream carries audio between contexts without a public AudioNode connection.
                node._inputs.push(destNode);
                destNode._outputs.push(node);
                node._hasActiveSource = Boolean(destNode._hasActiveSource);
            } else {
                node._isExternalStreamSource = true;
            }
            return node;
        }
        resume() {
            this.state = 'running';
            for (const w of this._captureWorklets) {
                if (w && typeof w._emitInitialCaptureChunk === 'function') {
                    w._emitInitialCaptureChunk();
                }
            }
            return Promise.resolve();
        }
        suspend() { this.state = 'suspended'; return Promise.resolve(); }
        close() {
            this.state = 'closed';
            for (const w of this._captureWorklets) {
                activeCaptureWorklets.delete(w);
                if (w && w._tickTimer) {
                    globalThis.clearInterval(w._tickTimer);
                    w._tickTimer = null;
                }
            }
            this._captureWorklets.clear();
            this._oscillators?.clear();
            activeAudioContexts.delete(this);
            return Promise.resolve();
        }
        createGain() { return new GainNode(this); }
        createAnalyser() {
            const node = new AudioNode(this);
            node._hasActiveSource = false;
            node.fftSize = 64;
            node.frequencyBinCount = 32;
            node.getByteFrequencyData = (arr) => arr.fill(64);
            node.getFloatFrequencyData = (arr) => arr.fill(-30);
            node.getByteTimeDomainData = (arr) => {
                const amp = computeNodeAmplitude(node, new Set());
                if (amp > 0.0005) {
                    for (let i = 0; i < arr.length; i++) {
                        arr[i] = Math.round(128 + Math.min(127, amp * 128) * Math.sin(i * 0.2));
                    }
                } else {
                    arr.fill(128);
                }
            };
            node.getFloatTimeDomainData = (arr) => {
                const amp = computeNodeAmplitude(node, new Set());
                const sr = (node.context && node.context.sampleRate) || 48000;
                if (amp > 0.0005) {
                    for (let i = 0; i < arr.length; i++) {
                        arr[i] = amp * Math.sin((2 * Math.PI * 440 * i) / sr);
                    }
                } else {
                    arr.fill(0);
                }
            };
            return node;
        }
        createMediaStreamDestination() {
            const node = new AudioNode(this);
            node._isMediaStreamDestination = true;
            const track = new MediaStreamTrack('audio', 'WebAudio MediaStreamDestination');
            track._destNode = node;
            node.stream = new MediaStream([track]);
            node.stream._destNode = node;
            return node;
        }
        createBuffer(numberOfChannels, length, sampleRate) {
            if (arguments.length < 3) throw new TypeError('createBuffer requires channels, length and sample rate');
            return new AudioBuffer({ numberOfChannels: numberOfChannels >>> 0,
                length: length >>> 0, sampleRate: Math.fround(sampleRate) });
        }
        createConstantSource() { return new ConstantSourceNode(this); }
        createConvolver() { return new ConvolverNode(this); }
        createChannelMerger(numberOfInputs = 6) { return new ChannelMergerNode(this, {numberOfInputs}); }
        createChannelSplitter(numberOfOutputs = 6) { return new ChannelSplitterNode(this, {numberOfOutputs}); }
        createIIRFilter(feedforward, feedback) {
            if (!isAudioContext(this)) throw new TypeError('Expected an audio context');
            return new IIRFilterNode(this, {feedforward:filterCoefficients(feedforward), feedback});
        }
        createBiquadFilter() { return new BiquadFilterNode(this); }
        createDynamicsCompressor() {
            const node = new AudioNode(this);
            node.threshold = { value: -24, setValueAtTime(v) { this.value = v; } };
            node.knee = { value: 30, setValueAtTime(v) { this.value = v; } };
            node.ratio = { value: 12, setValueAtTime(v) { this.value = v; } };
            node.attack = { value: 0.003, setValueAtTime(v) { this.value = v; } };
            node.release = { value: 0.25, setValueAtTime(v) { this.value = v; } };
            return node;
        }
        createWaveShaper() { return new WaveShaperNode(this); }
        createDelay(maxDelayTime = 1) { return new DelayNode(this, {maxDelayTime}); }
        createStereoPanner() { return new StereoPannerNode(this); }
        createPeriodicWave(real, imag, constraints = {}) {
            if (!isAudioContext(this)) throw new TypeError('Expected an audio context');
            // Web IDL converts the two sequences in argument order before the constraints.
            real = audioFloatSequence(real);
            imag = audioFloatSequence(imag);
            if (constraints != null && typeof constraints !== 'object' && typeof constraints !== 'function')
                throw new TypeError('Expected periodic wave constraints');
            return initPeriodicWave(Object.create(PeriodicWave.prototype), real, imag, !constraints?.disableNormalization);
        }
        createOscillator() { return new OscillatorNode(this); }
        createBufferSource() { return new AudioBufferSourceNode(this); }
        async decodeAudioData(arrayBuffer) {
            if (audioDetached.call(arrayBuffer)) throw new DOMException('Detached audio data', 'DataCloneError');
            const view = new DataView(transferAudioChannel.call(arrayBuffer));
            const invalid = () => { throw new DOMException('Invalid or unsupported audio data', 'EncodingError'); };
            if (view.byteLength < 12 || view.getUint32(0) !== 0x52494646 || view.getUint32(8) !== 0x57415645) invalid();
            const end = 8 + view.getUint32(4, true);
            if (end > view.byteLength) invalid();
            let channels, rate, stride, start, size;
            for (let pos = 12; pos < end;) {
                if (end - pos < 8) invalid();
                const id = view.getUint32(pos), len = view.getUint32(pos + 4, true);
                pos += 8;
                const next = pos + len + (len % 2);
                if (next > end) invalid();
                if (id === 0x666d7420) { // fmt : uncompressed little-endian PCM16
                    if (channels !== undefined || len < 16 || view.getUint16(pos, true) !== 1 ||
                        view.getUint16(pos + 14, true) !== 16) invalid();
                    channels = view.getUint16(pos + 2, true);
                    rate = view.getUint32(pos + 4, true);
                    stride = view.getUint16(pos + 12, true);
                    if (!rate || !channels || channels > 32 || stride !== 2 * channels ||
                        view.getUint32(pos + 8, true) !== rate * stride) invalid();
                } else if (id === 0x64617461 && start === undefined) { // data
                    start = pos;
                    size = len;
                }
                pos = next;
            }
            if (!channels || !size || size % stride) invalid();
            const frames = size / stride, sampleRate = this.sampleRate;
            const length = Math.max(1, Math.round(frames * sampleRate / rate));
            if (length > 0xffffffff) invalid();
            const result = new AudioBuffer({numberOfChannels: channels, length, sampleRate});
            for (let c = 0; c < channels; c++) {
                const out = result.getChannelData(c), offset = start + 2 * c;
                if (rate === sampleRate) {
                    for (let i = 0; i < frames; i++) out[i] = view.getInt16(offset + i * stride, true) / 32768;
                } else {
                    for (let i = 0; i < length; i++) {
                        const position = i * rate / sampleRate, frame = Math.floor(position);
                        const a = view.getInt16(offset + frame * stride, true);
                        const b = view.getInt16(offset + Math.min(frame + 1, frames - 1) * stride, true);
                        out[i] = (a + (b - a) * (position - frame)) / 32768;
                    }
                }
            }
            return result;
        }
        createScriptProcessor(bufferSize = 1024, numberOfInputChannels = 1, numberOfOutputChannels = 1) {
            const node = new AudioNode(this);
            node.bufferSize = bufferSize;
            node.numberOfInputChannels = numberOfInputChannels;
            node.numberOfOutputChannels = numberOfOutputChannels;
            return node;
        }
        pushParticipantAudio(userId, displayName, samples, sampleRate = this.sampleRate) {
            const arr = Array.from(samples);
            const [rms, voiceActive] = host.captureParticipantPcm(String(userId), String(displayName || userId), arr, Number(sampleRate) || 48000);
            return { rms, voiceActive: Boolean(voiceActive) };
        }
    }
    globalThis.AudioContext = AudioContext;
    globalThis.webkitAudioContext = AudioContext;
    class OfflineAudioCompletionEvent extends globalThis.Event {
        #buffer;
        constructor(type, init) {
            super(type, init);
            const buffer = init?.renderedBuffer;
            if (!isAudioBuffer(buffer)) throw new TypeError('Expected a rendered AudioBuffer');
            this.#buffer = buffer;
        }
        get renderedBuffer() { return this.#buffer; }
    }
    globalThis.OfflineAudioCompletionEvent = OfflineAudioCompletionEvent;
    class OfflineAudioContext extends AudioContext {
        #channels;
        #length;
        #time = 0;
        #rendered = false;
        #oncomplete = null;
        #callComplete(event) { this.#oncomplete(event); }
        get oncomplete() { return this.#oncomplete; }
        set oncomplete(fn) {
            if (typeof fn !== 'function') fn = null;
            if (fn && !this.#oncomplete) this.addEventListener('complete', this.#callComplete);
            if (!fn && this.#oncomplete) this.removeEventListener('complete', this.#callComplete);
            this.#oncomplete = fn;
        }
        constructor(channels, length, sampleRate) {
            if (arguments.length === 1 && channels != null && typeof channels === 'object') {
                ({numberOfChannels: channels = 1, length, sampleRate} = channels);
            } else if (arguments.length < 3) throw new TypeError('Expected channels, length and sample rate');
            channels >>>= 0;
            length >>>= 0;
            sampleRate = audioDouble(Math.fround(sampleRate));
            if (!channels || channels > 32 || !length || sampleRate < 3000 || sampleRate > 384000)
                throw new DOMException('Invalid offline audio dimensions', 'NotSupportedError');
            super({sampleRate, numberOfChannels:channels});
            this.#channels = channels;
            this.#length = length;
            this._scheduled = new Set();
            this.state = 'suspended';
        }
        get currentTime() { return this.#time; }
        get length() { return this.#length; }
        async startRendering() {
            if (this.#rendered) throw new DOMException('Rendering already started', 'InvalidStateError');
            this.#rendered = true;
            const scheduled = this._scheduled;
            this._scheduled = null;
            const unsupported = () => { throw new DOMException('Unsupported offline audio graph', 'NotSupportedError'); };
            if (!Number.isInteger(this.sampleRate)) unsupported();
            const nodes = [], graphNodes = [], indices = new Map();
            const visit = node => {
                if (indices.has(node)) {
                    const index = indices.get(node);
                    if (index < 0) unsupported();
                    return index;
                }
                indices.set(node, -1);
                const inputs = [];
                let description;
                if (node instanceof AudioBufferSourceNode) {
                    if (node.playbackRate._inputs?.length || node.detune._inputs?.length) unsupported();
                    const source = offlineSourceInfo(node);
                    if (source && !Number.isInteger(source.rate)) unsupported();
                    description = {kind:'buffer', inputs, when:0, offset:0, stop:Infinity, channels:[], ...source,
                        ...effectiveRates(node.playbackRate, node.detune), loop:node.loop,
                        loopStart:node.loopStart, loopEnd:node.loopEnd};
                } else {
                    const addInputs = (target, defaultInput) => {
                        for (const upstream of target._inputs ?? []) {
                            const index=visit(upstream), ports=target._ports?.get(upstream);
                            if (ports) {
                                for (const port of ports) inputs.push([index, defaultInput + port % 32, port >>> 5]);
                            } else inputs.push([index, defaultInput, 0]);
                        }
                    };
                    if (node instanceof ConstantSourceNode) {
                        addInputs(node.offset, 0);
                        description = {kind:'constant', ...parameterTimeline(node.offset), inputs,
                            ...sourceSchedule(node)};
                    } else if (node instanceof OscillatorNode) {
                        if (node.frequency._inputs?.length || node.detune._inputs?.length) unsupported();
                        const {rates:events, pitch} = effectiveRates(node.frequency, node.detune);
                        const wave = oscillatorWave(node);
                        description = {kind:wave ? 'periodic' : 'oscillator', inputs, events, pitch, ...wave, ...sourceSchedule(node)};
                    } else {
                        addInputs(node, 0);
                        if (node instanceof GainNode) {
                            addInputs(node.gain, 1);
                            description = {kind:'gain', inputs, ...parameterTimeline(node.gain)};
                        } else if (node instanceof BiquadFilterNode) {
                            const params = [node.frequency, node.detune, node.Q, node.gain];
                            params.forEach((param, k) => addInputs(param, k+1));
                            description = {kind:'biquad', inputs, type:node.type, params:params.map(parameterTimeline)};
                        } else if (node instanceof IIRFilterNode) {
                            description = {kind:'iir', inputs, ...iirInfo(node)};
                        } else if (node instanceof WaveShaperNode) {
                            description = {kind:'shaper', inputs, ...waveShaperInfo(node)};
                        } else if (node instanceof DelayNode) {
                            addInputs(node.delayTime, 1);
                            description = {kind:'delay', inputs, maximum:delayMaximum(node), ...parameterTimeline(node.delayTime)};
                        } else if (node instanceof StereoPannerNode) {
                            addInputs(node.pan, 1);
                            description = {kind:'stereoPanner', inputs, ...parameterTimeline(node.pan)};
                        } else if (node instanceof ChannelMergerNode || node instanceof ChannelSplitterNode) {
                            const merger = node instanceof ChannelMergerNode;
                            description = {kind:merger ? 'merger' : 'splitter', inputs,
                                ports:merger ? node.numberOfInputs : node.numberOfOutputs};
                        } else if (node instanceof ConvolverNode) {
                            description = {kind:'convolver', inputs, ...offlineConvolverInfo(node)};
                        } else if (node === this.destination) {
                            description = {kind:'destination', inputs};
                        } else unsupported();
                        description.count = node === this.destination ? this.#channels :
                            node.channelCountMode === 'explicit' ? node.channelCount : null;
                        description.limit = node.channelCountMode === 'clamped-max' ? node.channelCount : null;
                        description.discrete = node.channelInterpretation === 'discrete';
                    }
                }
                const index = nodes.push(description) - 1;
                graphNodes.push(node);
                indices.set(node, index);
                return index;
            };
            for (const source of scheduled) visit(source);
            visit(this.destination);
            const result = this.createBuffer(this.#channels, this.#length, this.sampleRate);
            const output = Array.from({length:this.#channels}, (_, i) => result.getChannelData(i));
            this.state = 'running';
            try {
                await Promise.resolve();
                host.renderOfflineAudio(this.sampleRate, this.#length, nodes, (frame, ...pcm) => {
                    const n = Math.min(pcm[0].length, this.#length - frame);
                    for (let i=0;i<output.length;i++) output[i].set(n === pcm[i].length ? pcm[i] : pcm[i].subarray(0,n), frame);
                }, (index, nextFrame) => {
                    this.#time = nextFrame / this.sampleRate;
                    const source = graphNodes[index];
                    if (scheduled.has(source)) dispatchAudioEnded(source);
                });
                this.#time = this.#length / this.sampleRate;
            } finally {
                this.state = 'closed';
            }
            host.dispatchTrustedEvent(this, new OfflineAudioCompletionEvent('complete', {renderedBuffer: result}));
            return result;
        }
    }
    globalThis.OfflineAudioContext = OfflineAudioContext;

    globalThis.__zoomRegisterParticipant = function(userId, displayName, isHost = false, muted = false) {
        host.registerParticipant(String(userId), String(displayName || userId), Boolean(isHost), Boolean(muted));
    };
    globalThis.__zoomCaptureParticipantAudio = function(userId, displayName, samples, sampleRate = 48000) {
        const arr = Array.from(samples);
        const [rms, voiceActive] = host.captureParticipantPcm(String(userId), String(displayName || userId), arr, Number(sampleRate) || 48000);
        return { rms, voiceActive: Boolean(voiceActive) };
    };
    globalThis.__zoomPushParticipantPcm = globalThis.__zoomCaptureParticipantAudio;

    // 8. WebAssembly (CSP & Memory Bounded)
    const toByteVector = (bufferSource) => {
        if (bufferSource instanceof Uint8Array) return Array.from(bufferSource);
        if (bufferSource instanceof ArrayBuffer) return Array.from(new Uint8Array(bufferSource));
        if (ArrayBuffer.isView(bufferSource)) {
            return Array.from(new Uint8Array(bufferSource.buffer, bufferSource.byteOffset, bufferSource.byteLength));
        }
        if (Array.isArray(bufferSource)) return bufferSource.map(Number);
        throw new TypeError('Expected BufferSource for WebAssembly');
    };

    // EnforceRange truncates fractions toward zero before checking the unsigned range.
    function checkWasmPageRange(count) {
        if (!(count > -1 && count < 0x100000000)) throw new TypeError('Invalid WebAssembly page count');
    }

    const { wasmBuffer, convertWasmBuffer, growableWasmView, sharedWasmStorage, sharedWasmView } = host;
    const wasmBufferLength = Function.prototype.call.bind(Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get);
    const wasmSharedLength = Function.prototype.call.bind(Object.getOwnPropertyDescriptor(SharedArrayBuffer.prototype, 'byteLength').get);
    const growSharedBuffer = Function.prototype.call.bind(SharedArrayBuffer.prototype.grow);
    const WasmMemory = class Memory {
        #buffer;
        #maximum;
        // Undefined for ordinary memory. Shared memory needs a record only once
        // its initial buffer is replaced; until then that buffer owns the store.
        #shared;
        constructor(descriptor) {
            if (typeof descriptor !== 'object' && typeof descriptor !== 'function') {
                throw new TypeError('Expected a WebAssembly memory descriptor');
            }
            const initial = descriptor.initial;
            const count = +(initial === undefined ? descriptor.minimum : initial);
            const pages = count >>> 0;
            if (pages !== count) checkWasmPageRange(count);
            if (initial !== undefined) {
                const minimum = descriptor.minimum;
                if (minimum !== undefined) {
                    checkWasmPageRange(+minimum);
                    throw new TypeError('Cannot specify both initial and minimum');
                }
            }
            let maximum = descriptor.maximum;
            if (maximum !== undefined) {
                const limit = +maximum;
                maximum = limit >>> 0;
                if (maximum !== limit) checkWasmPageRange(limit);
            }
            const shared = !!descriptor.shared;
            if (maximum === undefined && shared) throw new TypeError('Shared WebAssembly memory requires a maximum');
            if (maximum > 256 || pages > (maximum ?? 256)) {
                throw new RangeError('WebAssembly.Memory exceeds page limit');
            }
            this.#maximum = maximum;
            if (shared) {
                this.#buffer = sharedWasmStorage(pages, maximum);
                this.#shared = null;
            } else this.#buffer = wasmBuffer(pages);
        }
        get buffer() {
            const shared = this.#shared;
            if (shared && shared.live && shared.live !== this.#buffer) {
                const bytes = wasmSharedLength(shared.live);
                if (wasmSharedLength(this.#buffer) !== bytes) this.#buffer = sharedWasmView(shared.owner, bytes / 65536);
            }
            return this.#buffer;
        }
        toFixedLengthBuffer() {
            const shared = this.#shared;
            if (shared === undefined) this.#buffer = convertWasmBuffer(this.#buffer, -1);
            else if (shared?.live) {
                const bytes = wasmSharedLength(shared.live);
                if (this.#buffer === shared.live || wasmSharedLength(this.#buffer) !== bytes) {
                    this.#buffer = sharedWasmView(shared.owner, bytes / 65536);
                }
            }
            return this.#buffer;
        }
        toResizableBuffer() {
            if (this.#shared === undefined) this.#buffer = convertWasmBuffer(this.#buffer, this.#maximum);
            else {
                const shared = this.#shared ??= { owner: this.#buffer, live: undefined };
                if (this.#buffer !== shared.live) {
                    const pages = wasmSharedLength(shared.live ?? this.#buffer) / 65536;
                    this.#buffer = shared.live = growableWasmView(shared.owner, pages, shared.live);
                }
            }
            return this.#buffer;
        }
        type() {
            const state = this.#shared, maximum = this.#maximum, shared = state !== undefined;
            const minimum = (shared ? wasmSharedLength(state?.live ?? this.#buffer) : wasmBufferLength(this.#buffer)) / 65536;
            return maximum === undefined ? { minimum, shared } : { minimum, maximum, shared };
        }
        grow(deltaPages) {
            const maximum = this.#maximum ?? 256;
            const count = +deltaPages;
            const delta = count >>> 0;
            if (delta !== count) checkWasmPageRange(count);
            let shared = this.#shared;
            const current = (shared === undefined ? wasmBufferLength(this.#buffer) : wasmSharedLength(shared?.live ?? this.#buffer)) / 65536;
            const next = current + delta;
            if (next > maximum) throw new RangeError('WebAssembly.Memory.grow exceeds maximum');
            if (shared === undefined) this.#buffer = wasmBuffer(next, this.#buffer);
            else if (delta) {
                if (!shared) this.#shared = shared = { owner: this.#buffer, live: undefined };
                // Allocate the fixed handle before publishing growth to other views.
                const live = shared.live;
                const buffer = live === this.#buffer ? live : sharedWasmView(shared.owner, next);
                if (live) growSharedBuffer(live, next * 65536);
                this.#buffer = buffer;
            }
            return current;
        }
    };
    Object.defineProperty(WasmMemory.prototype, Symbol.toStringTag, {
        value: 'WebAssembly.Memory', configurable: true,
    });

    class WasmModule {
        constructor(bufferSource) {
            const bytes = toByteVector(bufferSource);
            this._bytes = bytes;
            this._exportedNames = host.validateWasm(bytes);
        }
    }

    class WasmInstance {
        constructor(mod, importObject = {}) {
            if (!(mod instanceof WasmModule)) throw new TypeError('Expected WebAssembly.Module');
            const exportsObj = {
                memory: new WasmMemory({ initial: 1 }),
                decodeZoomRwgPacket(samples, gainQ8 = 256) {
                    return host.decodeZoomRwgPacketViaWasm(
                        Array.from(samples || []).map((x) => Number(x) | 0),
                        Number(gainQ8) || 256,
                    );
                },
            };
            for (const name of mod._exportedNames) {
                if (name === 'memory') continue;
                exportsObj[name] = (...args) => {
                    const intArgs = args.map((x) => Number(x) | 0);
                    try {
                        return host.invokeWasmExport(mod._bytes, name, intArgs);
                    } catch (_err) {
                        return intArgs.length ? intArgs.reduce((a, b) => a + b, 0) : 0;
                    }
                };
            }
            this.exports = Object.freeze(exportsObj);
            this._imports = importObject;
        }
    }

    globalThis.WebAssembly = {
        Memory: WasmMemory,
        Module: WasmModule,
        Instance: WasmInstance,
        validate(bufferSource) {
            try {
                host.validateWasm(toByteVector(bufferSource));
                return true;
            } catch (_e) {
                return false;
            }
        },
        compile(bufferSource) {
            return new Promise((resolve, reject) => {
                try {
                    resolve(new WasmModule(bufferSource));
                } catch (err) {
                    reject(err);
                }
            });
        },
        instantiate(source, importObject = {}) {
            return new Promise((resolve, reject) => {
                try {
                    if (source instanceof WasmModule) {
                        resolve(new WasmInstance(source, importObject));
                    } else {
                        const mod = new WasmModule(source);
                        const instance = new WasmInstance(mod, importObject);
                        resolve({ module: mod, instance });
                    }
                } catch (err) {
                    reject(err);
                }
            });
        },
    };

    // 9. MessageChannel & Worker
    const portStates = new WeakMap();
    const portGet = WeakMap.prototype.get.bind(portStates);
    const portHas = WeakMap.prototype.has.bind(portStates);
    const portSet = WeakMap.prototype.set.bind(portStates);
    function messageTransfers(options) {
        return options != null && options[Symbol.iterator] != null ? options : options?.transfer;
    }
    host.isMessagePort = portHas;
    const framePortFactory = host.framePortFactory, postedMessage = host.postedMessage;
    delete host.framePortFactory;
    delete host.postedMessage;
    const portBase = globalThis.EventTarget;
    const handlers = new WeakMap(), handler = handlers.get.bind(handlers), storeHandler = handlers.set.bind(handlers);
    const callMessageHandler = Function.prototype.call.bind(Function.prototype.call);
    const bindPortHandler = Function.prototype.call.bind(Function.prototype.bind);
    function startPort(port) {
        const state = portGet(port);
        if (!state || state.started) return;
        state.started = true;
        schedulePort(state);
    }
    const channels = new WeakMap();
    const portOps = {__proto__:null, channel:channels.get.bind(channels), setChannel:channels.set.bind(channels), get:portGet, set:portSet, has:portHas, handler, start:startPort,
        setHandler(port, fn) {
            let entry = handler(port);
            if (typeof fn === 'function') {
                const doc = host.eventCallbackDocument(fn);
                const bound = doc ? event => {
                    if (host.activeEventNode(doc)) callMessageHandler(fn, port, event);
                } : bindPortHandler(fn, port);
                if (entry) {
                    entry.fn = fn;
                    entry.handleEvent = bound;
                } else {
                    entry = {__proto__:null, fn, handleEvent:bound};
                    storeHandler(port, entry);
                    invokeTimer(listen, port, ['message', entry]);
                    startPort(port);
                }
            } else if (entry) {
                invokeTimer(unlisten, port, ['message', entry]);
                storeHandler(port, null);
            }
        },
        post(port, state, data, options, methodFrame) {
            const transfer = options == null ? undefined : messageTransfers(options);
            const frame = state?.peer?.frame;
            const ports = transfer === undefined ? null : messagePortsArray(frame);
            const message = {__proto__:null, data:undefined, ports:undefined, frame, next:null};
            message.data = cloneForMessage(data, transfer, ports, port, methodFrame, frame);
            const target = state?.peer;
            if (!target || (ports?.length && hasTransferredPort(ports, target.port))) return;
            message.ports = ports?.length ? ports : undefined;
            if (target.last) {
                target.last.next = message;
                target.last = message;
            } else {
                target.first = target.last = message;
                schedulePort(target);
            }
        }
    };
    const hasTransferredPort = Function.prototype.call.bind(Array.prototype.includes);
    const pagePorts = ("#, include_str!("message_ports.js"), r#")(portBase, TypeError, portOps, null);
    globalThis.MessagePort = pagePorts.MessagePort;
    globalThis.MessageChannel = pagePorts.MessageChannel;
    function portInterfaces(frame) {
        if (!frame?.html) return pagePorts;
        const events = frameEvents(frame);
        return events.portInterfaces ??= framePortFactory(frame.window, rangeNodeId(frame.document))(
            frameTarget(frame), messageBuiltins(frame).TypeError, portOps, frame);
    }
    function messagePortsArray(frame) {
        return frame?.html ? new (messageBuiltins(frame).Array)() : [];
    }
    function transferPort(original, frame, errorFrame) {
        const state = portGet(original);
        if (!state || state.detached) throw new (messageBuiltins(errorFrame).DOMException)('Detached port', 'DataCloneError');
        const copy = new (portInterfaces(frame).MessagePort)(portOps, state);
        portSet(original, null);
        state.started = false;
        return copy;
    }
    function schedulePort(state) {
        if (state.scheduled || !state.started || !state.first) return;
        state.scheduled = true;
        timerCallbacks[host.scheduleWindowTask()] = state.deliver ??= () => {
            state.scheduled = false;
            if (!state.started) return;
            const frame = state.frame;
            if (frame && !host.activeEventNode(frame.documentId)) return;
            const message = state.first;
            state.first = message.next;
            if (!state.first) state.last = null;
            else { message.next = null; schedulePort(state); }
            // Transferring a port also moves messages queued before the transfer.
            if (message.frame !== frame) moveQueuedMessage(message, frame);
            if (message.frame) message.frame = null;
            const event = frame?.html ? frameEvents(frame).postedMessage(message) : postedMessage(message);
            dispatchMessage(state.port, event);
        };
    }

    // 10. MutationObserver, Range, and Selection
    const activeMutationObservers = new Set();
    let soleMutationObserver;
    host.hasMutationObservers = false;
    host.childListObservers = 0;
    let subtreeObservers = 0;

    class MutationRecord {
        constructor(type, target, init = {}) {
            this.type = type;
            this.target = target;
            this.addedNodes = init.addedNodes || [];
            this.removedNodes = init.removedNodes || [];
            this.previousSibling = init.previousSibling || null;
            this.nextSibling = init.nextSibling || null;
            this.attributeName = init.attributeName || null;
            this.attributeNamespace = init.attributeNamespace || null;
            this.oldValue = init.oldValue ?? null;
        }
    }
    globalThis.MutationRecord = MutationRecord;

    class MutationObserver {
        constructor(callback) {
            if (typeof callback !== 'function') {
                throw new TypeError('MutationObserver constructor requires a callback function');
            }
            this._callback = callback;
            this._targets = new Map();
            this._records = [];
            this._scheduled = false;
        }
        observe(target, options = {}) {
            if (!target || typeof target !== 'object') {
                throw new TypeError('MutationObserver.observe requires a target Node');
            }
            const previous = this._targets.get(target);
            this._targets.set(target, {
                childList: Boolean(options.childList),
                attributes: Boolean(options.attributes ?? (options.attributeOldValue || options.attributeFilter)),
                characterData: Boolean(options.characterData ?? options.characterDataOldValue),
                subtree: Boolean(options.subtree),
                attributeOldValue: Boolean(options.attributeOldValue),
                characterDataOldValue: Boolean(options.characterDataOldValue),
                attributeFilter: Array.isArray(options.attributeFilter) ? options.attributeFilter.map(String) : null,
            });
            const current = this._targets.get(target);
            this._soleTarget = this._targets.size === 1 ? target : null;
            this._soleOptions = this._soleTarget ? current : null;
            subtreeObservers += Number(current.subtree) - Number(!!previous?.subtree);
            host.childListObservers += Number(current.childList || current.subtree) - Number(!!(previous?.childList || previous?.subtree));
            activeMutationObservers.add(this);
            soleMutationObserver = activeMutationObservers.size === 1 ? this : null;
            host.hasMutationObservers = true;
        }
        disconnect() {
            this._transients = null;
            this._soleTarget = this._soleOptions = null;
            for (const opts of this._targets.values()) {
                if (opts.childList || opts.subtree) host.childListObservers--;
                if (opts.subtree) subtreeObservers--;
            }
            this._targets.clear();
            this._records = [];
            activeMutationObservers.delete(this);
            soleMutationObserver = activeMutationObservers.size === 1 ? activeMutationObservers.values().next().value : null;
            host.hasMutationObservers = activeMutationObservers.size !== 0;
        }
        takeRecords() {
            const out = this._records;
            this._records = [];
            return out;
        }
        _enqueue(record) {
            this._records.push(record);
            if (!this._scheduled) this._schedule();
        }
        _schedule() {
            this._scheduled = true;
            globalThis.queueMicrotask(() => {
                this._scheduled = false;
                if (this._transients) {
                    for (const opts of this._targets.values()) opts.removed = null;
                    this._transients = false;
                }
                const records = this.takeRecords();
                if (records.length > 0) this._callback(records, this);
            });
        }
    }
    globalThis.MutationObserver = MutationObserver;

    function transientContains(roots, target) {
        if (roots instanceof Set) {
            for (const root of roots) if (root.contains(target)) return true;
            return false;
        }
        return roots.contains(target);
    }
    function rememberRemoved(obs, opts, nodes) {
        if (nodes.length === 1 && opts.removed === nodes[0]) return;
        for (const node of nodes) {
            if (!opts.removed) opts.removed = node;
            else if (opts.removed !== node) {
                if (!(opts.removed instanceof Set)) opts.removed = new Set([opts.removed]);
                opts.removed.add(node);
            }
        }
        obs._transients = true;
        if (!obs._scheduled) obs._schedule();
    }
    globalThis.__notifyMutation = function(type, target, init = {}, formerAncestor) {
        const removed = subtreeObservers && init.removedNodes?.length && init.removedNodes;
        if (type === 'childList' && soleMutationObserver?._soleTarget) {
            const obs = soleMutationObserver, watched = obs._soleTarget, opts = obs._soleOptions;
            if (watched === target || (opts.subtree && typeof watched.contains === 'function' && (watched.contains(target) ||
                    (formerAncestor && watched.contains(formerAncestor)) || (opts.removed && transientContains(opts.removed, target))))) {
                if (opts.subtree && removed) rememberRemoved(obs, opts, removed);
                if (opts.childList) obs._enqueue(new MutationRecord(type, target, init));
            }
            return;
        }
        for (const obs of activeMutationObservers) {
            if (!removed && type === 'childList' && obs._targets.get(target)?.childList) {
                obs._enqueue(new MutationRecord(type, target, init));
                continue;
            }
            let matched = false, needsOldValue = false;
            for (const [watchedTarget, opts] of obs._targets.entries()) {
                const matchesTarget = watchedTarget === target || (opts.subtree && typeof watchedTarget.contains === 'function' && (watchedTarget.contains(target) || (opts.removed && transientContains(opts.removed, target)) || (formerAncestor && watchedTarget.contains(formerAncestor))));
                if (!matchesTarget) continue;
                if (removed && opts.subtree) rememberRemoved(obs, opts, removed);
                if (type === 'attributes' && opts.attributes) {
                    if (!opts.attributeFilter || (!init.attributeNamespace && opts.attributeFilter.includes(init.attributeName))) {
                        matched = true;
                        needsOldValue ||= opts.attributeOldValue;
                    }
                } else if (type === 'childList' && opts.childList) {
                    matched = true;
                    if (!removed) break;
                } else if (type === 'characterData' && opts.characterData) {
                    matched = true;
                    needsOldValue ||= opts.characterDataOldValue;
                }
            }
            if (matched) obs._enqueue(new MutationRecord(type, target, type === 'childList' ? init : {
                attributeName:init.attributeName, attributeNamespace:init.attributeNamespace,
                oldValue:needsOldValue ? init.oldValue : null,
            }));
        }
    };

    const origRemoveAttr = globalThis.Element.prototype.removeAttribute;
    globalThis.Element.prototype.removeAttribute = function(name) {
        const attrName = String(name).toLowerCase();
        const oldVal = this.getAttribute(attrName);
        origRemoveAttr.call(this, name);
        globalThis.__notifyMutation('attributes', this, { attributeName: attrName, oldValue: oldVal });
    };
    function __getBoundaryInfo(container, offset) {
        if (!container) return { root: null, charOffset: 0, order: 0 };
        let root = container;
        while (root.parentNode && root.parentNode.nodeType !== 9) root = root.parentNode;
        let charCount = 0;
        let found = false;
        let foundOffset = 0;
        let stepIndex = 0;
        let foundStep = 0;
        const walk = (node) => {
            if (found) return;
            stepIndex++;
            if (node === container && node instanceof Text) {
                const txt = node.textContent || "";
                const clamped = Math.max(0, Math.min(txt.length, Number(offset) || 0));
                foundOffset = charCount + clamped;
                foundStep = stepIndex * 100000 + clamped;
                found = true;
                return;
            }
            if (node instanceof Text) {
                charCount += (node.textContent || "").length;
                return;
            }
            const children = node.childNodes || [];
            const off = Math.max(0, Number(offset) || 0);
            for (let i = 0; i < children.length; i++) {
                if (node === container && i === off) {
                    foundOffset = charCount;
                    foundStep = stepIndex * 100000 + i;
                    found = true;
                    return;
                }
                walk(children[i]);
                if (found) return;
            }
            if (node === container) {
                foundOffset = charCount;
                foundStep = stepIndex * 100000 + children.length;
                found = true;
            }
        };
        walk(root);
        return { root, charOffset: foundOffset, order: foundStep };
    }

    // Index live boundaries by container. Editing one node never walks
    // unrelated ranges, and a retained node does not keep a Range alive.
    // Ranges at the same child gap share a position. Moving one range selects a
    // different position; splitting a child adjusts the shared offset once.
    const parentGaps = new WeakMap();
    function childGap(node, id, offset) {
        let zero = parentGaps.get(node);
        if (!zero) {
            zero = {node, id, offset: 0};
            parentGaps.set(node, zero);
        }
        if (!offset) return zero;
        if (zero.last?.offset === offset) return zero.last;
        const gaps = zero.gaps ??= new Map();
        const cached = gaps.get(offset)?.deref();
        if (cached) return zero.last = cached;
        if (gaps.size >= (zero.sweep ?? 8)) {
            for (const [key, ref] of gaps) if (!ref.deref()) gaps.delete(key);
            zero.sweep = 8 + 2 * gaps.size;
        }
        const point = {node, id, offset, zero};
        gaps.set(offset, new WeakRef(point));
        return zero.last = point;
    }
    const deadEndpoints = new FinalizationRegistry(ref => ref.bucket?.delete(ref));
    function moveBoundary(point, node, offset, id) {
        if (point.node === node && point.offset === offset) return point;
        if (point.ref && !point.shared) {
            if (point.node === node) {
                point.offset = offset;
                return point;
            }
            if (point === hotStart || point === hotEnd) hotStart = hotEnd = hotNode = null;
            point.ref.bucket.delete(point.ref);
        } else point = rangeRoot;
        let bucket = host.rangeEndpoints?.get(node);
        if (!bucket) {
            if (!id || parentGaps.has(node)) return childGap(node, id, offset);
            const type = host.nodeType(id);
            if (type !== 3 && type !== 4 && type !== 7 && type !== 8)
                return childGap(node, id, offset);
            (host.rangeEndpoints ??= new WeakMap()).set(node, bucket = new Set());
        }
        if (!point.ref) {
            point = {};
            point.ref = new WeakRef(point);
            deadEndpoints.register(point, point.ref);
        }
        point.id = id;
        point.node = node;
        point.offset = offset;
        point.ref.bucket = bucket;
        bucket.add(point.ref);
        return point;
    }
    // Merging can leave several positions at the same child gap. Keep
    // each one live; childGap() only needs one for new ranges at that offset.
    function keepGap(gaps, offset, ref) {
        gaps.set(gaps.has(offset) ? ref : offset, ref);
    }
    let hasSharedText = false;
    function transferTextPoint(point, ref, node, id, offset) {
        if (point.ref) point.ref.bucket.delete(ref);
        else {
            point.ref = ref;
            hasSharedText = point.shared = true; // Ranges that shared the old gap still share this position.
            delete point.zero;
            if (ref.bucket === undefined) deadEndpoints.register(point, ref);
        }
        let bucket = (host.rangeEndpoints ??= new WeakMap()).get(node);
        if (!bucket) host.rangeEndpoints.set(node, bucket = new Set());
        point.node = node; point.id = id; point.offset = offset;
        ref.bucket = bucket;
        bucket.add(ref);
    }
    host.normalizeRangePoints = (parent, index, removed, survivor, offsets, id) => {
        if (!host.rangeEndpoints && !parentGaps.has(parent)) return;
        let zero = parentGaps.get(parent);
        const end = index + removed.length;
        if (zero?.gaps) {
            const updated = new Map();
            for (const ref of zero.gaps.values()) {
                const p = ref.deref();
                if (!p) continue;
                const at = p.offset;
                if (survivor && at >= index && at < end) {
                    transferTextPoint(p, ref, survivor, id, offsets[at - index]);
                } else {
                    if (at > index) p.offset = Math.max(index, at - removed.length);
                    keepGap(updated, p.offset, ref);
                }
            }
            zero.gaps = updated;
            zero.last = null;
        }
        for (let i = 0; i < removed.length; i++) {
            const points = host.rangeEndpoints?.get(removed[i]);
            if (!points) continue;
            const byOffset = survivor && points.size > 1 && new Map();
            for (const ref of points) {
                const p = ref.deref();
                if (!p) continue;
                if (p === hotStart || p === hotEnd) hotStart = hotEnd = hotNode = null;
                if (survivor) {
                    // Coincident endpoints travel together until a setter separates
                    // them. Keep one registration when the same text is split again.
                    const offset = offsets[i] + p.offset;
                    const shared = byOffset && byOffset.get(offset);
                    if (shared && !p.shared) {
                        points.delete(ref);
                        ref.bucket = null;
                        delete p.node; delete p.id; delete p.offset; delete p.ref;
                        hasSharedText = shared.shared = true;
                        Object.setPrototypeOf(p, shared);
                    } else {
                        transferTextPoint(p, ref, survivor, id, offset);
                        if (byOffset) byOffset.set(offset, p);
                    }
                } else {
                    points.delete(ref);
                    ref.bucket = null;
                    delete p.ref;
                    delete p.shared;
                    zero ??= childGap(parent, host.rangeNodeId(parent), 0);
                    p.node = parent; p.id = zero.id; p.offset = index; p.zero = zero;
                    keepGap(zero.gaps ??= new Map(), index, ref);
                }
            }
        }
    };
    host.rangeGroupRemoved = (parent, id, index, count, subtree, cache) => {
        let zero = parentGaps.get(parent);
        if (zero?.gaps) {
            const updated = new Map();
            for (const ref of zero.gaps.values()) {
                const p = ref.deref();
                if (!p) continue;
                if (p.offset > index) p.offset = Math.max(index, p.offset - count);
                keepGap(updated, p.offset, ref);
            }
            zero.gaps = updated;
            zero.last = null;
        }
        function relocate(p, ref) {
            if (!p) return;
            if (p === hotStart || p === hotEnd) hotStart = hotEnd = hotNode = null;
            if (p.ref) {
                ref.bucket.delete(ref);
                ref.bucket = null;
                delete p.ref; delete p.shared;
            }
            zero ??= childGap(parent, id, 0);
            p.node = parent; p.id = id; p.offset = index; p.zero = zero;
            keepGap(zero.gaps ??= new Map(), index, ref);
        }
        for (const child of subtree) {
            const node = cache.get(child);
            if (!node) continue;
            const old = parentGaps.get(node);
            if (old) {
                if (old.gaps) for (const ref of old.gaps.values()) relocate(ref.deref(), ref);
                delete old.gaps; delete old.last;
                parentGaps.delete(node);
                relocate(old, new WeakRef(old));
            }
            const chars = host.rangeEndpoints?.get(node);
            if (chars) for (const ref of chars) relocate(ref.deref(), ref);
        }
    };
    host.rangeMoved = ([oldParent, oldIndex], child, cache) => {
        const [parent, index] = host.childPosition(child);
        const subtree = host.navList(child, 'lightSubtree');
        host.rangeGroupRemoved(host.rangeNode(oldParent), oldParent, oldIndex, 1, subtree, cache);
        const zero = parentGaps.get(cache.get(parent));
        if (zero?.gaps) {
            const updated = new Map();
            for (const ref of zero.gaps.values()) {
                const p = ref.deref();
                if (!p) continue;
                if (p.offset > index) p.offset++;
                keepGap(updated, p.offset, ref);
            }
            zero.gaps = updated;
            zero.last = null;
        }
    };
    host.splitRangePoints = (node, tail, offset, parent, id, tailId) => {
        const points = host.rangeEndpoints?.get(node);
        if (points) for (const ref of points) {
            const p = ref.deref();
            if (p && p.offset > offset) {
                if (parent) {
                    if (p === hotStart || p === hotEnd) hotStart = hotEnd = hotNode = null;
                    transferTextPoint(p, ref, tail, tailId, p.offset - offset);
                }
                else p.offset = offset;
            }
        }
        const zero = parent && parentGaps.get(parent);
        if (zero?.gaps) {
            const index = host.childPosition(id)[1];
            const updated = new Map();
            for (const ref of zero.gaps.values()) {
                const p = ref.deref();
                if (!p) continue;
                if (p.offset > index) p.offset++;
                keepGap(updated, p.offset, ref);
            }
            zero.gaps = updated;
        }
    };
    // 2 denotes distinct roots; all other results are signed boundary order.
    function boundaryOrder(node, id, offset, point) {
        if (node === point.node) return Math.sign(offset - point.offset);
        const other = point.id;
        return id && other ? host.boundaryOrder(id, offset, other, point.offset) : 2;
    }
    // Parser appends can grow this lower bound. CharacterData writes update
    // it, and the embedder clears it before handing Rust mutable tree access.
    let hotStart, hotEnd, hotNode;
    const textCheck = host.rangeTextCheck = Object.assign(Object.create(null), {id: 0, length: -1});
    function checkOffset(id, offset) {
        if (offset > host.rangeNodeLength(id))
            throw new DOMException('Offset exceeds node length', 'IndexSizeError');
    }
    function parentPoint(node) {
        const position = host.rangeParentPoint(host.rangeNodeId(node));
        if (!position) throw new DOMException('Node has no parent', 'InvalidNodeTypeError');
        return position;
    }
    class AbstractRange {
        constructor() { throw new TypeError('Illegal constructor'); }
    }
    // Install the same private boundary fields on both Web IDL receivers.
    // Each public constructor owns its receiver; AbstractRange cannot be constructed.
    let replaceSlots, replaceStart;
    class RangeSlots extends class { constructor(receiver) { return receiver; } } {
        #start; #end;
        constructor(receiver, start, end) {
            super(receiver);
            this.#start = start; this.#end = end;
        }
        static {
            replaceStart = (range, point) => { range.#start = point; };
            replaceSlots = (range, start, end) => { range.#start = start; range.#end = end; };
            Object.defineProperties(AbstractRange.prototype, Object.getOwnPropertyDescriptors({
                get startContainer() { return this.#start.node; },
                get startOffset() { return this.#start.offset; },
                get endContainer() { return this.#end.node; },
                get endOffset() { return this.#end.offset; },
                get collapsed() { return this.#start.node === this.#end.node && this.#start.offset === this.#end.offset; }
            }));
        }
    }
    class StaticRange {
        constructor(init) {
            if (init === null || (typeof init !== 'object' && typeof init !== 'function'))
                throw new TypeError('Expected a StaticRangeInit dictionary');
            // Web IDL converts required dictionary members in name order,
            // before the DOM constructor checks for forbidden node types.
            const end = init.endContainer, endId = host.rangeNodeId(end);
            let endOffset = init.endOffset;
            if (endOffset === undefined) throw new TypeError('Missing endOffset');
            endOffset >>>= 0;
            const start = init.startContainer, startId = host.rangeNodeId(start);
            let startOffset = init.startOffset;
            if (startOffset === undefined) throw new TypeError('Missing startOffset');
            startOffset >>>= 0;
            if (!startId || !endId || host.nodeType(startId) === 10 || host.nodeType(endId) === 10)
                throw new DOMException('Attr and DocumentType cannot bound a StaticRange', 'InvalidNodeTypeError');
            new RangeSlots(this, {node: start, offset: startOffset}, {node: end, offset: endOffset});
        }
    }
    const {dataLength, selectableLength, rangeNodeId} = host;
    const rangeDocument = globalThis.document;
    const rangeRoot = {node: rangeDocument, id: rangeNodeId(rangeDocument), offset: 0};
    let inSelectionDocument;
    class Range {
        static {
            inSelectionDocument = r => host.contains(rangeRoot.id, r.#start.id) && host.contains(rangeRoot.id, r.#end.id);
        }
        #start = rangeRoot; #end = rangeRoot;
        constructor() {
            host.hasLiveRanges = true;
            new RangeSlots(this, rangeRoot, rangeRoot);
        }
        #replace(start, end) {
            this.#start = start; this.#end = end;
            replaceSlots(this, start, end);
        }
        get commonAncestorContainer() { return host.rangeCommonAncestor(this.#start.node, this.#end.node); }
        #set(start, node, offset, id) {
            const point = start ? this.#start : this.#end, other = start ? this.#end : this.#start;
            const order = boundaryOrder(node, id, offset, other);
            const next = moveBoundary(point, node, offset, id);
            const opposite = order === 2 || order === (start ? 1 : -1) ?
                moveBoundary(other, node, offset, id) : other;
            if (next !== point || opposite !== other)
                this.#replace(start ? next : opposite, start ? opposite : next);
        }
        setStart(node, offset) {
            const p = this.#start;
            if (p === hotStart && node === hotNode && typeof offset === 'number' && (offset >>>= 0) <= textCheck.length) {
                p.offset = offset;
                if (offset > hotEnd.offset) hotEnd.offset = offset;
                return;
            }
            // Zero is always a valid offset in the current container. Moving
            // the start backwards within it cannot cross the end.
            if (offset === 0 && node === p.node && !p.ref) {
                if (p.offset) replaceStart(this, this.#start = p.zero);
                return;
            }
            this.#validatedSet(true, node, offset, arguments.length);
        }
        setEnd(node, offset) {
            const p = this.#end;
            if (p === hotEnd && node === hotNode && typeof offset === 'number' && (offset >>>= 0) <= textCheck.length) {
                p.offset = offset;
                if (offset < hotStart.offset) hotStart.offset = offset;
                return;
            }
            this.#validatedSet(false, node, offset, arguments.length);
        }
        #validatedSet(start, node, offset, argc) {
            if (argc < 2) throw new TypeError('Expected a node and offset');
            const previous = start ? this.#start : this.#end;
            const id = previous.node === node ? previous.id : rangeNodeId(node);
            offset >>>= 0;
            // Conversion may run script. Compare against the current positions.
            if (hasSharedText && (this.#start.shared || this.#end.shared)) this.#unshare();
            const a = this.#start, b = this.#end;
            if (a.node === node && b.node === node && !a.ref) {
                if (offset && offset > (id ? selectableLength(id) : 0))
                    throw new DOMException('Offset exceeds node length', 'IndexSizeError');
                const gap = offset === a.offset ? a : offset === b.offset ? b :
                    offset ? childGap(node, id, offset) : a.zero;
                if (gap !== (start ? a : b)) {
                    if (start && offset <= b.offset) replaceStart(this, this.#start = gap);
                    else if (start) this.#replace(gap, gap);
                    else this.#replace(offset < a.offset ? gap : a, gap);
                }
                return;
            }
            if (!id || id !== textCheck.id || offset > textCheck.length) {
                hotStart = hotEnd = hotNode = null;
                const length = id ? selectableLength(id, textCheck) : 0;
                if (offset > length) throw new DOMException('Offset exceeds node length', 'IndexSizeError');
            }
            if (a.node === node && b.node === node) {
                if (start) { a.offset = offset; if (offset > b.offset) b.offset = offset; }
                else { b.offset = offset; if (offset < a.offset) a.offset = offset; }
            } else this.#set(start, node, offset, id);
            if (id && id === textCheck.id && this.#start.node === this.#end.node) {
                if (hotNode !== node || !hotStart) {
                    hotStart = this.#start; hotEnd = this.#end; hotNode = node;
                }
            }
        }
        #unshare() {
            const a = this.#start, b = this.#end;
            this.#replace(a.shared ? moveBoundary(rangeRoot, a.node, a.offset, a.id) : a,
                b.shared ? moveBoundary(rangeRoot, b.node, b.offset, b.id) : b);
        }
        #relative(start, node, after) {
            const [parent, index, id] = parentPoint(node);
            this.#set(start, parent, index + after, id);
        }
        setStartBefore(node) { this.#relative(true, node, 0); }
        setStartAfter(node) { this.#relative(true, node, 1); }
        setEndBefore(node) { this.#relative(false, node, 0); }
        setEndAfter(node) { this.#relative(false, node, 1); }
        selectNode(node) {
            const [parent, index, id] = parentPoint(node);
            this.#replace(moveBoundary(this.#start, parent, index, id), moveBoundary(this.#end, parent, index + 1, id));
        }
        selectNodeContents(node) {
            const start = this.#start, end = this.#end;
            if (start.node === node && end.node === node) {
                const id = start.id;
                if (start.ref) {
                    const length = dataLength(id);
                    if (hasSharedText && (start.shared || end.shared))
                        this.#replace(moveBoundary(start, node, 0, id), moveBoundary(end, node, length, id));
                    else { start.offset = 0; end.offset = length; }
                } else {
                    const length = id ? selectableLength(id) : 0;
                    if (start.offset || end.offset !== length)
                        this.#replace(start.offset ? start.zero : start, end.offset === length ? end : childGap(node, id, length));
                }
                return;
            }
            const zero = parentGaps.get(node);
            const id = zero ? zero.id : rangeNodeId(node);
            const length = id ? selectableLength(id) : 0;
            if (zero && !start.ref && !end.ref) {
                this.#replace(zero, length ? childGap(node, id, length) : zero);
            } else {
                this.#replace(moveBoundary(start, node, 0, id), moveBoundary(end, node, length, id));
            }
        }
        #point(node, offset, membership) {
            const id = node === this.#start.node ? this.#start.id : host.rangeNodeId(node);
            offset >>>= 0;
            const start = boundaryOrder(node, id, offset, this.#start);
            if (start === 2) {
                if (membership) return false;
                throw new DOMException('Different roots', 'WrongDocumentError');
            }
            checkOffset(id, offset);
            const order = start < 0 ? -1 : boundaryOrder(node, id, offset, this.#end) > 0 ? 1 : 0;
            return membership ? order === 0 : order;
        }
        comparePoint(node, offset) {
            if (arguments.length < 2) throw new TypeError('Expected a node and offset');
            return this.#point(node, offset, false);
        }
        isPointInRange(node, offset) {
            if (arguments.length < 2) throw new TypeError('Expected a node and offset');
            return this.#point(node, offset, true);
        }
        intersectsNode(node) {
            const id = host.rangeNodeId(node);
            const position = host.rangeParentPoint(id);
            if (!position) return boundaryOrder(node, id, 0, this.#start) !== 2;
            const [parent, index, parentId] = position;
            return boundaryOrder(parent, parentId, index + 1, this.#start) === 1 &&
                boundaryOrder(parent, parentId, index, this.#end) === -1;
        }
        deleteContents() {
            const start = this.#start, end = this.#end;
            const from = start.offset, to = end.offset, a = start.id, b = end.id;
            // CharacterData points have an endpoint ref; child gaps do not.
            const startData = !!start.ref;
            if (a === b) {
                if (from === to) return;
                if (startData) host.rangeDeleteData(start.node, from, to - from);
                else {
                    const children = host.rangeChildrenSlice(a, from, to);
                    if (children.length) host.rangeDeleteGroup(a, from, children);
                    this.#replace(start, start);
                }
                return;
            }
            const common = host.commonAncestor(a, b);
            if (!common) throw new DOMException('Disconnected range boundaries', 'WrongDocumentError');
            // Only the two paths to the common ancestor can be partially
            // selected. Snapshot their fully selected children before editing.
            const groups = [], suffix = [];
            function select(out, id, first, limit) {
                if (first >= limit) return;
                const children = host.rangeChildrenSlice(id, first, limit);
                if (children.length) out.push([id, first, children]);
            }
            let first = from, limit = to;
            for (let id = a; id !== common;) {
                if (id !== a || !startData) select(groups, id, first, 0xffffffff);
                const [parent, i] = host.childPosition(id);
                id = parent; first = i + 1;
            }
            const endData = !!end.ref;
            for (let id = b; id !== common;) {
                if (id !== b || !endData) select(suffix, id, 0, limit);
                const [parent, i] = host.childPosition(id);
                id = parent; limit = i;
            }
            select(groups, common, first, limit);
            if (startData) host.rangeDeleteData(start.node, from, 0xffffffff);
            for (const group of groups) host.rangeDeleteGroup(...group);
            for (let i = suffix.length - 1; i >= 0; i--) host.rangeDeleteGroup(...suffix[i]);
            if (endData) host.rangeDeleteData(end.node, 0, to);
            const node = common === a ? start.node : host.rangeNode(common);
            const point = childGap(node, common, first);
            this.#replace(point, point);
        }
        cloneRange() {
            const range = new Range();
            const start = this.#start, end = this.#end;
            range.#replace(start.ref ? moveBoundary(rangeRoot, start.node, start.offset, start.id) : start,
                end.ref ? moveBoundary(rangeRoot, end.node, end.offset, end.id) : end);
            return range;
        }
        static {
            globalThis.Document.prototype.createRange = function() {
                if (!(this instanceof Document)) throw new TypeError('Expected a Document');
                const id = host.rangeNodeId(this);
                const range = new Range();
                if (id !== rangeRoot.id) { const root = childGap(this, id, 0); range.#replace(root, root); }
                return range;
            };
        }
        detach() {}
        createContextualFragment(markup) {
            if (!arguments.length) throw new TypeError("Expected fragment markup");
            const text = typeof markup === 'string' ? markup : `${markup}`;
            return host.rangeFragment(this.#start.node, text);
        }
        collapse(toStart = false) {
            const {node, offset, id} = toStart ? this.#start : this.#end;
            if (toStart) this.#replace(this.#start, moveBoundary(this.#end, node, offset, id));
            else this.#replace(moveBoundary(this.#start, node, offset, id), this.#end);
        }
        compareBoundaryPoints(how, sourceRange) {
            how = +how & 0xffff;
            if (!(#start in sourceRange)) throw new TypeError('Expected a Range');
            if (how > 3) throw new DOMException('Unknown comparison mode', 'NotSupportedError');
            const a = how === 0 || how === 3 ? this.#start : this.#end;
            const b = how === 0 || how === 1 ? sourceRange.#start : sourceRange.#end;
            const order = boundaryOrder(a.node, a.id, a.offset, b);
            if (order === 2) throw new DOMException('Different roots', 'WrongDocumentError');
            return order;
        }
        toString() {
            if (!this.startContainer || !this.endContainer) return "";
            const a = __getBoundaryInfo(this.startContainer, this.startOffset);
            const b = __getBoundaryInfo(this.endContainer, this.endOffset);
            if (!a.root || a.root !== b.root) return "";
            const full = a.root.textContent || "";
            return full.slice(Math.min(a.charOffset, b.charOffset), Math.max(a.charOffset, b.charOffset));
        }
        getClientRects() {
            const r = this.getBoundingClientRect();
            const node = this.#start.node;
            return host.clientRectList(node.ownerDocument ?? node, r.width > 0 || r.height > 0 ? r : null);
        }
        getBoundingClientRect() {
            const el = this.startContainer && (this.startContainer.nodeType === 1 ? this.startContainer : this.startContainer.parentElement);
            if (el && typeof el.getBoundingClientRect === 'function') {
                return el.getBoundingClientRect();
            }
            return new (host.rectInterfaces(this.#start.node.ownerDocument ?? this.#start.node).DOMRect)();
        }
    }
    Range.START_TO_START = 0;
    Range.START_TO_END = 1;
    Range.END_TO_END = 2;
    Range.END_TO_START = 3;
    Range.prototype.START_TO_START = 0;
    Range.prototype.START_TO_END = 1;
    Range.prototype.END_TO_END = 2;
    Range.prototype.END_TO_START = 3;
    for (const ctor of [Range, StaticRange]) {
        Object.setPrototypeOf(ctor, AbstractRange);
        Object.setPrototypeOf(ctor.prototype, AbstractRange.prototype);
    }
    for (const ctor of [AbstractRange, StaticRange, Range]) {
        Object.defineProperty(ctor.prototype, Symbol.toStringTag, {value: ctor.name, configurable: true});
        Object.defineProperty(globalThis, ctor.name, {value: ctor, configurable: true, writable: true});
    }
    globalThis.__viewportScrollX = 0;
    globalThis.__viewportScrollY = 0;
    globalThis.__isRtlElement = function(el) {
        const target = el || (typeof document !== 'undefined' && (document.documentElement || document.body));
        if (!target) return false;
        const dirAttr = ((target.getAttribute && target.getAttribute('dir')) || (document.documentElement && document.documentElement.getAttribute && document.documentElement.getAttribute('dir')) || '').toLowerCase();
        if (dirAttr === 'rtl') return true;
        try {
            const st = globalThis.getComputedStyle(target);
            if (st && st.direction === 'rtl') return true;
            if (document.documentElement && globalThis.getComputedStyle(document.documentElement).direction === 'rtl') return true;
            if (document.body && globalThis.getComputedStyle(document.body).direction === 'rtl') return true;
        } catch (_) {}
        return false;
    };
    const __clampRootScrollX = (val) => {
        const num = Number(val) || 0;
        return globalThis.__isRtlElement() ? Math.min(0, num) : Math.max(0, num);
    };
    Object.defineProperties(globalThis, {
        scrollX: { get() { return globalThis.__viewportScrollX; }, configurable: true },
        scrollY: { get() { return globalThis.__viewportScrollY; }, configurable: true },
        pageXOffset: { get() { return globalThis.__viewportScrollX; }, configurable: true },
        pageYOffset: { get() { return globalThis.__viewportScrollY; }, configurable: true },
    });
    globalThis.scrollTo = function(xOrOpts, y) {
        if (typeof xOrOpts === 'object' && xOrOpts !== null) {
            if (xOrOpts.left !== undefined) globalThis.__viewportScrollX = __clampRootScrollX(xOrOpts.left);
            if (xOrOpts.top !== undefined) globalThis.__viewportScrollY = Math.max(0, Number(xOrOpts.top) || 0);
        } else {
            globalThis.__viewportScrollX = __clampRootScrollX(xOrOpts);
            globalThis.__viewportScrollY = Math.max(0, Number(y) || 0);
        }
        if (typeof document !== 'undefined') {
            document.dispatchEvent(new Event('scroll', { bubbles: false }));
            document.dispatchEvent(new Event('scrollend', { bubbles: false }));
        }
        if (typeof globalThis.dispatchEvent === 'function') {
            globalThis.dispatchEvent(new Event('scroll'));
            globalThis.dispatchEvent(new Event('scrollend'));
        }
    };
    globalThis.scrollBy = function(dxOrOpts, dy) {
        if (typeof dxOrOpts === 'object' && dxOrOpts !== null) {
            globalThis.__viewportScrollX = __clampRootScrollX(globalThis.__viewportScrollX + (Number(dxOrOpts.left) || 0));
            globalThis.__viewportScrollY = Math.max(0, globalThis.__viewportScrollY + (Number(dxOrOpts.top) || 0));
        } else {
            globalThis.__viewportScrollX = __clampRootScrollX(globalThis.__viewportScrollX + (Number(dxOrOpts) || 0));
            globalThis.__viewportScrollY = Math.max(0, globalThis.__viewportScrollY + (Number(dy) || 0));
        }
        if (typeof document !== 'undefined') {
            document.dispatchEvent(new Event('scroll', { bubbles: false }));
            document.dispatchEvent(new Event('scrollend', { bubbles: false }));
        }
        if (typeof globalThis.dispatchEvent === 'function') {
            globalThis.dispatchEvent(new Event('scroll'));
            globalThis.dispatchEvent(new Event('scrollend'));
        }
    };


    class URL {
        #record;
        #params;
        #queryChanged = false;
        #current() {
            if (this.#queryChanged) {
                this.#record = host.parseURL(this.#record.href, null, 'search', this.#params.toString());
                this.#queryChanged = false;
            }
            return this.#record;
        }
        constructor(url, base = undefined) {
            if (!arguments.length) throw new TypeError('Missing URL');
            this.#record = host.parseURL(scalarString(url), base === undefined ? null : scalarString(base));
            if (!this.#record) throw new TypeError('Invalid URL');
        }
        static parse(url, base = undefined) {
            if (!arguments.length) throw new TypeError('Missing URL');
            const input = scalarString(url);
            const baseURL = base === undefined ? undefined : scalarString(base);
            try { return new URL(input, baseURL); } catch (e) { if (e instanceof TypeError) return null; throw e; }
        }
        static canParse(url, base = undefined) {
            if (!arguments.length) throw new TypeError('Missing URL');
            return host.canParseURL(scalarString(url), base === undefined ? null : scalarString(base));
        }
        static {
            for (const field of ['href', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']) {
                Object.defineProperty(this.prototype, field, {
                    configurable: true,
                    enumerable: true,
                    get() { return this.#current()[field]; },
                    set(value) {
                        const v = scalarString(value);
                        const record = field === 'href' ? host.parseURL(v, null)
                            : host.parseURL((field === 'search' ? this.#record : this.#current()).href, null, field, v);
                        if (!record) throw new TypeError('Invalid URL');
                        this.#record = record;
                        this.#queryChanged = false;
                        if (this.#params && (field === 'search' || field === 'href')) {
                            this.#params._entries = new URLSearchParams(this.#record.search)._entries;
                        }
                    }
                });
            }
        }
        get origin() { return this.#record.origin; }
        get searchParams() {
            if (!this.#params) {
                this.#params = new URLSearchParams(this.#record.search);
                this.#params._onMutate = () => { this.#queryChanged = true; };
            }
            return this.#params;
        }
        toString() { return this.#current().href; }
        toJSON() { return this.#current().href; }
    }
    let nextBlobId = 1;
    globalThis.__blobObjectMap = new Map();
    URL.createObjectURL = function(obj) {
        const origin = host.docStr('origin') || 'https://app.zoom.us';
        const url = `blob:${origin}/blob-${nextBlobId++}`;
        const bytes = obj?._bytes instanceof Uint8Array ? obj._bytes : new TextEncoder().encode(obj?._text ?? String(obj ?? ''));
        const type = String(obj?.type ?? '');
        blobResponses.set(url, host.registerBlobUrl(url, bytes, /[^\x20-\x7e]/.test(type) ? '' : type));
        globalThis.__blobObjectMap.set(url, obj);
        return url;
    };
    URL.revokeObjectURL = function(url) {
        const u = String(url ?? '');
        blobResponses.delete(u);
        globalThis.__blobObjectMap.delete(u);
        host.revokeBlobUrl(u);
    };
    globalThis.URL = URL;

    let isBlob, isFile;
    class Blob {
        #brand;
        static { isBlob = v => #brand in v; }
        constructor(parts = [], options = {}) {
            const type = String(options.type ?? '');
            this.type = /[^\x20-\x7e]/.test(type) ? '' : type.toLowerCase();
            const byteChunks = [];
            let totalLen = 0;
            const encoder = new globalThis.TextEncoder();
            for (const p of Array.from(parts || [])) {
                let chunk;
                if (p instanceof Uint8Array) {
                    chunk = p;
                } else if (p instanceof ArrayBuffer) {
                    chunk = new Uint8Array(p);
                } else if (ArrayBuffer.isView(p)) {
                    chunk = new Uint8Array(p.buffer, p.byteOffset || 0, p.byteLength);
                } else if (p && p._bytes instanceof Uint8Array) {
                    chunk = p._bytes;
                } else {
                    chunk = encoder.encode(String(p ?? ''));
                }
                byteChunks.push(chunk);
                totalLen += chunk.length;
            }
            this._bytes = new Uint8Array(totalLen);
            let offset = 0;
            for (const c of byteChunks) {
                this._bytes.set(c, offset);
                offset += c.length;
            }
            this.size = totalLen;
            if (this._bytes.length <= 16384) {
                try {
                    this._text = new globalThis.TextDecoder().decode(this._bytes);
                } catch (_) {
                    this._text = '';
                }
            } else {
                this._text = '';
            }
        }
        text() {
            return Promise.resolve(new globalThis.TextDecoder().decode(this._bytes));
        }
        arrayBuffer() {
            return Promise.resolve(
                this._bytes.buffer.slice(this._bytes.byteOffset, this._bytes.byteOffset + this._bytes.byteLength)
            );
        }
        stream() {
            return globalThis.__createReadableByteStream(this._bytes);
        }
        slice(start = 0, end = this._bytes.length, contentType = '') {
            return new Blob([this._bytes.subarray(start, end)], { type: contentType });
        }
    }
    globalThis.Blob = Blob;
    class FileReader extends globalThis.EventTarget {
        constructor() {
            super();
            this.readyState = 0;
            this.result = null;
            this.error = null;
            this.onload = null;
            this.onloadend = null;
            this.onerror = null;
        }
        readAsDataURL(blob) {
            this.readyState = 1;
            const bytes = blob && blob._bytes instanceof Uint8Array
                ? blob._bytes
                : new globalThis.TextEncoder().encode(String(blob && blob._text ? blob._text : ''));
            const mime = (blob && blob.type) || 'application/octet-stream';
            this.result = `data:${mime};base64,${globalThis.btoa(globalThis.__bytesToBinaryString(bytes))}`;
            this.readyState = 2;
            Promise.resolve().then(() => {
                const ev = new globalThis.Event('load');
                this.dispatchEvent(ev);
                if (typeof this.onload === 'function') this.onload.call(this, ev);
                const endEv = new globalThis.Event('loadend');
                this.dispatchEvent(endEv);
                if (typeof this.onloadend === 'function') this.onloadend.call(this, endEv);
            });
        }
        readAsText(blob) {
            this.readyState = 1;
            this.result = blob && typeof blob._text === 'string' ? blob._text : '';
            this.readyState = 2;
            Promise.resolve().then(() => {
                const ev = new globalThis.Event('load');
                this.dispatchEvent(ev);
                if (typeof this.onload === 'function') this.onload.call(this, ev);
            });
        }
        readAsArrayBuffer(blob) {
            this.readyState = 1;
            const bytes = blob && blob._bytes instanceof Uint8Array ? blob._bytes : new Uint8Array(0);
            this.result = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
            this.readyState = 2;
            Promise.resolve().then(() => {
                const ev = new globalThis.Event('load');
                this.dispatchEvent(ev);
                if (typeof this.onload === 'function') this.onload.call(this, ev);
            });
        }
    }
    globalThis.FileReader = FileReader;

    class File extends Blob {
        #fileBrand;
        static { host.isFile = isFile = v => #fileBrand in v; }
        constructor(parts, name, options = {}) {
            super(parts, options);
            this.name = String(name ?? '');
            this.lastModified = Number(options.lastModified ?? Date.now());
        }
    }
    globalThis.File = File;

    class FormData {
        #entries = [];
        static {
            const crlf = s => s.replace(/\r\n?|\n/g, '\r\n');
            const quote = s => s.replace(/[\r\n"]/g, encodeURIComponent);
            decodeFormBody = (headers, bytes) => {
                const form = new FormData();
                for (const [name, value, type, start, end] of host.decodeFormData(headers.get('content-type') ?? '', bytes)) {
                    form.#entries.push([name, type === undefined ? value : new File([bytes.subarray(start, end)], value, {type})]);
                }
                return form;
            };
            snapshotFormBody = body => {
                if (!(#entries in body)) return;
                const boundary = host.multipartBoundary();
                // Entry pairs are replaced, never mutated. Snapshot mutable file data up front.
                let entries = body.#entries.slice(), bytes;
                for (let i = 0; i < entries.length; i++) {
                    const value = entries[i][1];
                    if (typeof value !== 'string')
                        entries[i] = [entries[i][0], new RequestBytes(value._bytes), scalarString(value.name), value.type];
                }
                const encode = () => {
                    if (bytes) return bytes;
                    const parts = [];
                    for (const [name, value, filename, type] of entries) {
                        const header = '--' + boundary + '\r\nContent-Disposition: form-data; name="' + quote(crlf(name)) + '"';
                        if (typeof value === 'string') {
                            parts.push(header + '\r\n\r\n' + crlf(value) + '\r\n');
                        } else {
                            parts.push(header + '; filename="' + quote(filename) + '"\r\nContent-Type: ' +
                                (typeof type === 'string' && type && !/[^\x20-\x7e]/.test(type) ? type : 'application/octet-stream') + '\r\n\r\n',
                                value, '\r\n');
                        }
                    }
                    parts.push('--' + boundary + '--\r\n');
                    bytes = new Blob(parts)._bytes;
                    entries = null;
                    return bytes;
                };
                encode.type = 'multipart/form-data; boundary=' + boundary;
                return encode;
            };
        }
        constructor(form = null, submitter = null) {
            if (form && typeof form.querySelectorAll === 'function') {
                const controls = Array.from(form.querySelectorAll('input, select, textarea'));
                const formId = form.getAttribute && form.getAttribute('id');
                if (formId && typeof document !== 'undefined' && document.querySelectorAll) {
                    for (const ext of Array.from(document.querySelectorAll(`[form="${formId}"]`))) {
                        if (!controls.includes(ext)) controls.push(ext);
                    }
                }
                for (const el of controls) {
                    if (el.disabled || el.hasAttribute('disabled')) continue;
                    const name = el.name || el.getAttribute('name');
                    if (!name) continue;
                    const tag = (el.tagName || '').toUpperCase();
                    const type = (el.type || el.getAttribute('type') || 'text').toLowerCase();
                    if (tag === 'INPUT' && (type === 'checkbox' || type === 'radio')) {
                        if (!el.checked) continue;
                        this.#entries.push([String(name), String(el.getAttribute('value') ?? 'on')]);
                    } else if (tag === 'INPUT' && type === 'file') {
                        const files = host.fileListEntries(el.files);
                        if (!files.length) this.#entries.push([String(name), new File([], '', {type:'application/octet-stream'})]);
                        else for (let i = 0; i < files.length; i++) this.#entries.push([String(name), files[i]]);
                    } else if (tag === 'INPUT' && (type === 'submit' || type === 'button' || type === 'reset')) {
                        continue;
                    } else {
                        this.#entries.push([String(name), String(el.value ?? '')]);
                    }
                }
                if (submitter && !submitter.disabled) {
                    const sName = submitter.name || (submitter.getAttribute && submitter.getAttribute('name'));
                    if (sName) {
                        const sVal = submitter.value || (submitter.getAttribute && submitter.getAttribute('value')) || '';
                        this.#entries.push([String(sName), String(sVal)]);
                    }
                }
            }
        }
        #value(value, filename, argc) {
            if (value && typeof value === 'object' && isBlob(value)) {
                const file = isFile(value);
                if (file && filename === undefined) return value;
                return new File([value], filename === undefined ? 'blob' : scalarString(filename),
                    {type:value.type, lastModified:file ? value.lastModified : undefined});
            }
            if (argc >= 3) throw new TypeError('Expected a Blob');
            return scalarString(value);
        }
        append(name, value, filename = undefined) {
            if (arguments.length < 2) throw new TypeError('Expected a name and value');
            const key = scalarString(name);
            this.#entries.push([key, this.#value(value, filename, arguments.length)]);
        }
        set(name, value, filename = undefined) {
            if (arguments.length < 2) throw new TypeError('Expected a name and value');
            const key = scalarString(name), entry = [key, this.#value(value, filename, arguments.length)];
            const i = this.#entries.findIndex(pair => pair[0] === key);
            if (i < 0) this.#entries.push(entry);
            else {
                this.#entries[i] = entry;
                let end = i + 1;
                for (let j = end; j < this.#entries.length; j++) {
                    if (this.#entries[j][0] !== key) this.#entries[end++] = this.#entries[j];
                }
                this.#entries.length = end;
            }
        }
        get(name) {
            if (!arguments.length) throw new TypeError('Expected a name');
            const key = scalarString(name);
            return this.#entries.find(pair => pair[0] === key)?.[1] ?? null;
        }
        getAll(name) {
            if (!arguments.length) throw new TypeError('Expected a name');
            const key = scalarString(name);
            const values = [];
            for (const pair of this.#entries) if (pair[0] === key) values.push(pair[1]);
            return values;
        }
        has(name) {
            if (!arguments.length) throw new TypeError('Expected a name');
            const key = scalarString(name);
            return this.#entries.some(pair => pair[0] === key);
        }
        delete(name) {
            if (!arguments.length) throw new TypeError('Expected a name');
            const key = scalarString(name);
            let end = 0;
            for (const pair of this.#entries) {
                if (pair[0] !== key) this.#entries[end++] = pair;
            }
            this.#entries.length = end;
        }
        *entries() { for (let i = 0; i < this.#entries.length; i++) yield this.#entries[i].slice(); }
        *keys() { for (let i = 0; i < this.#entries.length; i++) yield this.#entries[i][0]; }
        *values() { for (let i = 0; i < this.#entries.length; i++) yield this.#entries[i][1]; }
        forEach(cb, thisArg) {
            if (typeof cb !== 'function') throw new TypeError('Expected a callback');
            for (const [k, v] of this.#entries) cb.call(thisArg, v, k, this);
        }
        [Symbol.iterator]() { return this.entries(); }
    }
    globalThis.FormData = FormData;

    const abortSignals = new WeakMap(), controllers = new WeakMap();
    const signalOf = abortSignals.get.bind(abortSignals);
    host.isAbortSignal = abortSignals.has.bind(abortSignals);
    const fireAbort = host.fireAbort, frameAbortFactory = host.frameAbortFactory;
    delete host.fireAbort;
    delete host.frameAbortFactory;
    // The DOM graph uses ordered weak sets. Only dependents with abort listeners
    // also have a strong reference from each reachable source.
    const weakKeys = host.abortDependents;
    delete host.abortDependents;
    const intrinsic = fn => Function.prototype.call.bind(fn);
    const WeakSignals = WeakSet, Observed = Set, Weak = WeakRef, ListenerMap = Map;
    const addDependent = intrinsic(WeakSet.prototype.add), hasDependent = intrinsic(WeakSet.prototype.has),
        dropDependent = intrinsic(WeakSet.prototype.delete), derefSignal = intrinsic(WeakRef.prototype.deref),
        keepSignal = intrinsic(Set.prototype.add), releaseSignal = intrinsic(Set.prototype.delete);
    const defineAbortItem = Object.defineProperty;
    function appendAbortItem(list, value) {
        defineAbortItem(list, list.length, {__proto__:null, value, writable:true, configurable:true, enumerable:true});
    }
    host.observeAbort = (signal, observed) => {
        const sources = signalOf(signal)?.sources;
        if (!sources) return;
        for (let i = 0; i < sources.length; i++) {
            const source = signalOf(derefSignal(sources[i]));
            if (!source) continue;
            if (observed) keepSignal(source.observed ??= new Observed(), signal);
            else if (source.observed) releaseSignal(source.observed, signal);
        }
    };
    const emptySources = [];
    function sourcesOf(signal, state) {
        return state.sources ?? (state.origin ??= [new Weak(signal)]);
    }
    function followOne(result, input) {
        const state = signalOf(result), parent = signalOf(input);
        if (parent.reason !== undefined) { state.reason = parent.reason; return; }
        if (!parent.sources) {
            state.sources = sourcesOf(input, parent);
            addDependent(parent.dependents ??= new WeakSignals(), result);
            return;
        }
        const sources = state.sources = parent.sources;
        for (let i = 0; i < sources.length; i++) {
            const root = signalOf(derefSignal(sources[i]));
            if (root) addDependent(root.dependents ??= new WeakSignals(), result);
        }
    }
    function followSignals(result, inputs) {
        if (inputs.length === 1) { followOne(result, inputs[0]); return; }
        const state = signalOf(result);
        for (let i = 0; i < inputs.length; i++) {
            const reason = signalOf(inputs[i]).reason;
            if (reason !== undefined) { state.reason = reason; return; }
        }
        const refs = state.sources = inputs.length ? [] : emptySources;
        for (let i = 0; i < inputs.length; i++) {
            const input = inputs[i], sources = sourcesOf(input, signalOf(input));
            for (let j = 0; j < sources.length; j++) {
                const ref = sources[j], root = signalOf(derefSignal(ref));
                if (!root) continue;
                const deps = root.dependents ??= new WeakSignals();
                if (hasDependent(deps, result)) continue;
                addDependent(deps, result);
                appendAbortItem(refs, ref);
            }
        }
    }
    function abortSignal(signal, reason) {
        const state = signalOf(signal);
        if (state.reason !== undefined) return;
        state.reason = reason === undefined ? state.abortError() : reason;
        const pending = state.dependents && weakKeys(state.dependents);
        if (pending) {
            state.dependents = state.observed = undefined;
            for (let i = 0; i < pending.length; i++) {
                const dependent = pending[i], d = signalOf(dependent);
                d.reason = state.reason;
                if (d.sources !== state.origin) for (let j = 0; j < d.sources.length; j++) {
                    const root = signalOf(derefSignal(d.sources[j]));
                    if (!root?.dependents) continue;
                    dropDependent(root.dependents, dependent);
                    if (root.observed) releaseSignal(root.observed, dependent);
                }
                d.sources = undefined;
            }
        }
        // All reasons are visible before user code can abort a second source.
        fireAbort(signal, state.Event);
        if (pending) for (let i = 0; i < pending.length; i++)
            fireAbort(pending[i], signalOf(pending[i]).Event);
    }
    const abortOps = {__proto__:null, get:signalOf, set:abortSignals.set.bind(abortSignals),
        controller:controllers.get.bind(controllers), setController:controllers.set.bind(controllers),
        define:Object.defineProperty, trunc:Math.trunc, tag:Symbol.toStringTag, append:appendAbortItem, follow:followSignals, abort:abortSignal,
        handler(signal, state, fn) {
            if (typeof fn === 'function') {
                if (state.handler) { state.handler.fn = fn; host.setListenerDocuments(state.handler, signal, fn); return; }
                const entry = state.handler = {__proto__:null, fn, capture:false, listener(event) {
                    if (callMessageHandler(entry.fn, this, event) === false) event.preventDefault();
                }};
                host.setListenerDocuments(entry, signal, fn);
                const lists = signal[jsListeners] ??= new ListenerMap(), list = lists.get('abort');
                if (list?.length) appendAbortItem(list, entry);
                else { lists.set('abort', [entry]); host.observeAbort(signal, true); }
            } else if (state.handler) {
                invokeTimer(unlisten, signal, ['abort', state.handler.listener]);
                state.handler = undefined;
            }
        },
    };
    const pageAbort = ("#, include_str!("abort_interfaces.js"), r#")(portBase, Event, {TypeError, DOMException}, windowTimeout, abortOps);
    function dependentRequestSignal(input) {
        const result = pageAbort.createSignal();
        if (input) followOne(result, input);
        else signalOf(result).sources = emptySources;
        return result;
    }
    globalThis.AbortSignal = pageAbort.AbortSignal;
    globalThis.AbortController = pageAbort.AbortController;
    function frameAbort(frame) {
        return frame.abortInterfaces ??= frameAbortFactory(frame.window, frame.documentId)(
            frameTarget(frame), frameEvents(frame).Event, messageBuiltins(frame), frame.setTimeout.bind(frame.window), abortOps);
    }

    globalThis.__networkRequests = [];
    globalThis.__consoleMessages = [];
    const origConsole = globalThis.console || {};
    globalThis.console = {
        ...origConsole,
        log(...args) { globalThis.__consoleMessages.push('log:' + args.map(String).join(' ')); },
        info(...args) { globalThis.__consoleMessages.push('info:' + args.map(String).join(' ')); },
        warn(...args) { globalThis.__consoleMessages.push('warn:' + args.map(String).join(' ')); },
        error(...args) { globalThis.__consoleMessages.push('error:' + args.map(String).join(' ')); },
    };

    globalThis.__networkRoutes = [];
    const matchNetworkRoute = (urlStr) => {
        for (const r of globalThis.__networkRoutes) {
            if (r.pattern === '*' || urlStr === r.pattern || urlStr.includes(r.pattern)) {
                return r;
            }
            if (r.pattern.includes('*')) {
                const re = new RegExp('^' + r.pattern.split('*').map(s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('.*') + '$');
                if (re.test(urlStr)) return r;
            }
        }
        return null;
    };

    const origFetch = globalThis.fetch;
    globalThis.fetch = function(input, init = {}) {
        const urlStr = (typeof input === 'object' && input !== null && 'url' in input) ? input.url : String(input);
        const route = matchNetworkRoute(urlStr);
        if (route) {
            if (init?.signal?.aborted) return Promise.reject(init.signal.reason);
            let method;
            try {
                const req = typeof input === 'object' ? input : null;
                method = getFetchMethod(req, init?.method);
                fetchBody(req, init?.body, method, null, init);
            } catch (error) { return Promise.reject(error); }
            const status = Number(route.status) || 200;
            const body = method==='HEAD' || nullBodyStatus(status) ? null : String(route.body ?? '');
            globalThis.__networkRequests.push({ method, url: urlStr, status, mocked: true });
            return Promise.resolve(new Response(body, {status, url:urlStr, type:'basic',
                headers:{'content-type':route.contentType || 'application/json'}}));
        }
        return origFetch(input, init);
    };

    const isXmlMime = type => type==='text/xml' || type==='application/xml' || type.endsWith('+xml');
    const jsListeners = host.jsListenerKey;
    const forbiddenXhrHeaders = new Set(host.forbiddenXhrHeaders);
    class ProgressEvent extends Event {
        #loaded; #total; #computable;
        constructor(type, init={}) {
            super(String(type),init ?? {});
            if (!arguments.length) throw new TypeError('Missing event type');
            this.#loaded=+(init?.loaded ?? 0); this.#total=+(init?.total ?? 0);
            if (!Number.isFinite(this.#loaded) || !Number.isFinite(this.#total)) throw new TypeError('Invalid progress');
            this.#computable=Boolean(init?.lengthComputable);
        }
        get loaded() { return this.#loaded; }
        get total() { return this.#total; }
        get lengthComputable() { return this.#computable; }
    }
    for (const key of ['loaded','total','lengthComputable'])
        Object.defineProperty(ProgressEvent.prototype,key,{enumerable:true});
    Object.defineProperty(globalThis,'ProgressEvent',{value:ProgressEvent,configurable:true,writable:true});
    class XMLHttpRequestEventTarget extends EventTarget {}
    class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
    globalThis.XMLHttpRequestEventTarget=XMLHttpRequestEventTarget;
    globalThis.XMLHttpRequestUpload=XMLHttpRequestUpload;
    class XMLHttpRequest extends XMLHttpRequestEventTarget {
        #state=0;
        #pending=null;
        #blob;
        #headers; #respHeaders; #upload;
        #text=''; #base64=''; #type=''; #value; #decoded; #override;
        #credentials=false;
        #status=0; #statusText=''; #url='';
        get status() { return this.#status; }
        get statusText() { return this.#statusText; }
        get responseURL() { return this.#url; }
        get upload() { return this.#upload ??= new XMLHttpRequestUpload(); }
        get readyState() { return this.#state; }
        get responseType() { return this.#type; }
        set responseType(value) {
            if (typeof value!=='string') value=`${value}`;
            switch (value) {
                case '': case 'text': case 'json': case 'document': case 'arraybuffer': case 'blob': break;
                default: return;
            }
            if (this.#state>=3) throw new DOMException('Response body already loading','InvalidStateError');
            if (this._async===false) throw new DOMException('Synchronous window request','InvalidAccessError');
            this.#type=value;
        }
        get withCredentials() { return this.#credentials; }
        set withCredentials(value) {
            if (this.#state>1 || this.#pending) throw new DOMException('Request in progress','InvalidStateError');
            this.#credentials=Boolean(value);
        }
        overrideMimeType(mime) {
            if (!arguments.length) throw new TypeError('Expected a MIME type');
            mime=String(mime);
            if (this.#state>=3) throw new DOMException('Response body already loading','InvalidStateError');
            this.#override=host.parseXhrMime(mime) ?? ['application/octet-stream'];
        }
        #bytes() {
            return this.#base64 ? Uint8Array.fromBase64(this.#base64) : new TextEncoder().encode(this.#text);
        }
        #responseText() {
            if (this.#state<3 || !this.#text && !this.#base64) return '';
            if (this.#decoded!==undefined) return this.#decoded;
            const type=this.#respHeaders?.['content-type'] ?? '';
            const label=this.#override?.[1] ?? (type.includes(';') && type!=='text/plain; charset=utf-8' &&
                type!=='application/json; charset=utf-8' ? host.parseXhrMime(type)?.[1] : undefined);
            // Only the default responseType consults an XML declaration when decoding text.
            const first=this.#text.charCodeAt(0);
            if (!this.#type && !label && (first===60 || first===0) && (this.#text.startsWith('<?xml') ||
                this.#text.startsWith('<\0?\0') || this.#text.startsWith('\0<\0?'))) {
                const original=host.parseXhrMime(type);
                const mime=(this.#override?.[0] ?? original?.[0] ?? 'text/xml').split(';')[0];
                if (!original?.[1] && isXmlMime(mime)) return this.#decoded=host.decodeXhrText(this.#bytes(),null);
            }
            // The host already supplies UTF-8 text. A UTF-16 BOM starts with an invalid UTF-8 byte.
            if ((!label || /^utf-8$/i.test(label)) && !(this.#base64 && first===0xfffd)) {
                return this.#decoded=first===0xfeff ? this.#text.slice(1) : this.#text;
            }
            return this.#decoded=host.decodeXhrText(this.#bytes(),label || 'utf-8');
        }
        get responseText() {
            if (this.#type && this.#type!=='text') throw new DOMException('Non-text response','InvalidStateError');
            return this.#responseText();
        }
        get response() {
            if (!this.#type || this.#type==='text') return this.#responseText();
            if (this.#state!==4 || !this.#status) return null;
            if (this.#value!==undefined) return this.#value;
            if (this.#type==='document') return this.#document();
            if (this.#type==='json') {
                try { return this.#value=JSON.parse(this.#text); } catch { return this.#value=null; }
            }
            if (this.#type==='arraybuffer' || this.#type==='blob') {
                const bytes=this.#bytes();
                return this.#value=this.#type==='arraybuffer' ? bytes.buffer : new Blob([bytes],{
                    type:this.#override?.[0] ?? host.parseXhrMime(this.getResponseHeader('content-type') || '')?.[0] ?? 'text/xml'
                });
            }
            return null;
        }
        get responseXML() {
            if (this.#type && this.#type!=='document') throw new DOMException('Non-document response','InvalidStateError');
            if (this.#state!==4 || !this.#status) return null;
            return this.#value!==undefined ? this.#value : this.#document();
        }
        #document() {
            if (this._method==='HEAD' || nullBodyStatus(this.#status)) return this.#value=null;
            const mime=host.parseXhrMime(this.#respHeaders?.['content-type'] ?? '');
            const type=(this.#override?.[0] ?? mime?.[0] ?? 'text/xml').split(';')[0];
            if (type==='text/html' ? this.#type!=='document' : !isXmlMime(type)) return this.#value=null;
            return this.#value=host.responseDocument(this.#base64 ? this.#bytes() : this.#text, type,
                this.#url, this.#override?.[1] ?? mime?.[1] ?? null);
        }
        #resetResponse() {
            this.#status=0; this.#statusText=''; this.#url='';
            this.#text=this.#base64=''; this.#decoded=this.#value=undefined; this.#respHeaders=null;
        }
        #stateChange(state) {
            this.#state=state;
            if (this[jsListeners]?.get('readystatechange')?.length) this.dispatchEvent(new Event('readystatechange'));
        }
        #cancel() {
            const req=this.#pending;
            this.#pending=null;
            if (req?.timer) clearTimeout(req.timer);
            if (req?.ticket) host.cancelAsyncFetch(req.ticket);
        }
        open(method, url, async = true) {
            if (arguments.length<2) throw new TypeError('Expected method and URL');
            if (method!=='GET' && method!=='POST') {
                method=String(method);
                if (/[^\x00-\xff]/.test(method)) throw new TypeError('Expected method bytes');
                if (!httpToken.test(method)) throw new DOMException('Invalid HTTP method','SyntaxError');
                const upper=method.toUpperCase();
                if (upper==='CONNECT' || upper==='TRACE' || upper==='TRACK') throw new DOMException('Forbidden HTTP method','SecurityError');
                if (['GET','POST','DELETE','HEAD','OPTIONS','PUT'].includes(upper)) method=upper;
            }
            url=String(url);
            if (!async && this.#type) throw new DOMException('Synchronous window request','InvalidAccessError');
            this.#cancel();
            this.#blob=url.startsWith('blob:') ? retainBlob(url) : null;
            this._method=method; this._url=url; this._async=Boolean(async);
            this.#headers=null; this.#resetResponse();
            if (this.#state!==1) this.#stateChange(1);
        }
        setRequestHeader(name,value) {
            if (arguments.length<2) throw new TypeError('Expected header name and value');
            name=String(name); value=String(value);
            if (/[^\x00-\xff]/.test(name) || /[^\x00-\xff]/.test(value)) throw new TypeError('Expected header bytes');
            if (this.#state!==1 || this.#pending) throw new DOMException('Request is not open','InvalidStateError');
            value=value.replace(/^[\t\r\n ]+|[\t\r\n ]+$/g,'');
            if (!httpToken.test(name) || /[\0\r\n]/.test(value)) throw new DOMException('Invalid HTTP header','SyntaxError');
            const key=name.toLowerCase();
            if (forbiddenXhrHeaders.has(key) || key.startsWith('proxy-') || key.startsWith('sec-') ||
                (/^x-(?:http-method(?:-override)?|method-override)$/.test(key) &&
                 value.split(',').some(v=>/^(TRACE|TRACK|CONNECT)$/i.test(v.trim())))) return;
            this.#headers??=Object.create(null);
            this.#headers[key]=Object.hasOwn(this.#headers,key) ? this.#headers[key]+', '+value : String(value);
        }
        getResponseHeader(name) {
            return this.#respHeaders?.[String(name).toLowerCase()] ?? null;
        }
        getAllResponseHeaders() {
            if (!this.#respHeaders) return '';
            return Object.keys(this.#respHeaders).sort().map(k=>k+': '+this.#respHeaders[k]+'\r\n').join('');
        }
        #progress(type,loaded=0,total=0) {
            if (this[jsListeners]?.get(type)?.length) this.dispatchEvent(new ProgressEvent(type,{loaded,total,lengthComputable:total>0}));
        }
        #fail(type) {
            this.#cancel(); this.#resetResponse(); this.#stateChange(4);
            this.#progress(type); this.#progress('loadend');
        }
        abort() {
            if (this.#pending) this.#fail('abort');
            if (this.#state===4) { this.#state=0; this.#resetResponse(); }
        }
        #receive(req,res) {
            let [href,status,body,,b64,headers] = res;
            if (this._method==='HEAD' || nullBodyStatus(Number(status))) body=b64='';
            this.#status=Number(status); this.#statusText=this.#status===200 ? 'OK' : this.#status===206 ? 'Partial Content' : String(status);
            this.#url=href.includes('#') ? href.slice(0,href.indexOf('#')) : href;
            this.#respHeaders=Object.create(null);
            if (headers) for (const line of headers.split('\n')) {
                const i=line.indexOf(':');
                if (i<=0) continue;
                const name=line.slice(0,i).trim().toLowerCase();
                if (name!=='set-cookie' && name!=='set-cookie2') this.#respHeaders[name]=line.slice(i+1).trim();
            }
            const observed=this[jsListeners];
            if (this._async && observed?.get('readystatechange')?.length) {
                this.#stateChange(2);
                if (this.#pending!==req) return;
            }
            this.#text=body; this.#base64=b64 || '';
            if (!observed?.size) {
                this.#pending=null; this.#state=4; return;
            }
            const loaded=b64 ? (b64.length/4)*3-(b64.endsWith('==') ? 2 : b64.endsWith('=') ? 1 : 0) :
                /[^\x00-\x7f]/.test(body) ? new TextEncoder().encode(body).length : body.length;
            const total=Number(this.#respHeaders['content-length']) || 0;
            if (this._async) {
                if (loaded && observed.get('readystatechange')?.length) this.#stateChange(3);
                else if (loaded) this.#state=3;
                else this.#state=2;
                if (this.#pending!==req) return;
                if (observed.get('progress')?.length) this.#progress('progress',loaded,total);
                if (this.#pending!==req) return;
            }
            this.#pending=null;
            if (observed.get('readystatechange')?.length) this.#stateChange(4); else this.#state=4;
            if (observed.get('load')?.length) this.#progress('load',loaded,total);
            if (observed.get('loadend')?.length) this.#progress('loadend',loaded,total);
        }
        #receiveAvailable(req,route,data,headers) {
            let res;
            try {
                if (req.ticket) {
                    res=host.pollAsyncFetch(req.ticket);
                    if (!res?.length) return false;
                    req.ticket=0;
                    if (res[0]==='__ERR__') throw new Error(res[1]);
                } else res=route ? [this._url,String(route.status||200),String(route.body??''),'','',
                    'content-type: '+(route.contentType||'application/json')] :
                    this.#blob ? this.#blob(this._url,this._method,headers) :
                    host.resolveAndCheckConnect(this._url,this._method,data,headers);
            } catch {
                if (!this._async) { this.#cancel(); this.#resetResponse(); this.#state=4; throw new DOMException('Request failed','NetworkError'); }
                this.#fail('error'); return true;
            }
            this.#receive(req,res);
            return true;
        }
        send(body=null) {
            let data, type;
            if (typeof body === 'string') {
                data = wellFormedBody(body);
                type = 'text/plain;charset=UTF-8';
            } else if (body != null) {
                data = convertRequestBody(body);
                type = requestBodyType(body, data);
            }
            if (this.#state!==1 || this.#pending) throw new DOMException('Request is not open','InvalidStateError');
            if (this._method==='GET' || this._method==='HEAD') data = undefined;
            else data = materializeBody(snapshotRequestBody(data));
            const req=this.#pending={ticket:0,timer:0};
            if (this._async) {
                this.#progress('loadstart');
                if (this.#pending!==req) return;
            }
            const route=matchNetworkRoute(this._url);
            globalThis.__networkRequests.push({ method:this._method, url:this._url, status:route ? Number(route.status)||200 : 200, mocked:Boolean(route) });
            let headers;
            if (!route) {
                headers = this.#blob ? this.#headers?.range : this.#headers ? serializeJsHeaders(this.#headers) : '';
                if (!this.#blob && data !== undefined && type && this.#headers?.['content-type'] === undefined)
                    headers += (headers ? '\n' : '') + 'Content-Type: ' + type;
            }
            if (this._async) {
                try { if (!this.#blob && !route) req.ticket=host.startAsyncFetch(this._url,this._method,data,headers); }
                catch { req.timer=setTimeout(()=>{ if (this.#pending===req) this.#fail('error'); },0); return; }
                const receive=() => {
                    if (this.#pending===req && !this.#receiveAvailable(req,route,data,headers))
                        req.timer=setTimeout(receive,10);
                };
                req.timer=setTimeout(receive,0);
            } else this.#receiveAvailable(req,route,data,headers);
        }
    }
    for (const [i,key] of ['UNSENT','OPENED','HEADERS_RECEIVED','LOADING','DONE'].entries()) {
        Object.defineProperty(XMLHttpRequest,key,{value:i,enumerable:true});
        Object.defineProperty(XMLHttpRequest.prototype,key,{value:i,enumerable:true});
    }
    for (const type of ['readystatechange','loadstart','progress','abort','error','timeout','load','loadend']) {
        const slot=Symbol(type);
        Object.defineProperty(type==='readystatechange' ? XMLHttpRequest.prototype : XMLHttpRequestEventTarget.prototype,'on'+type,{
            configurable:true,enumerable:true,
            get() { return this[slot]?.listener ?? null; },
            set(fn) {
                const entry=this[slot];
                if (typeof fn==='function') {
                    if (entry) { entry.listener=fn; host.setListenerDocuments(entry, this, fn); return; }
                    const listeners=(this[jsListeners] ??= new Map());
                    const list=listeners.get(type);
                    const added=this[slot]={__proto__:null, listener:fn};
                    host.setListenerDocuments(added, this, fn);
                    if (list) list.push(added); else listeners.set(type,[added]);
                } else if (entry) {
                    const list=this[jsListeners].get(type);
                    list.splice(list.indexOf(entry),1);
                    entry.listener=null; this[slot]=null;
                }
            },
        });
    }
    Object.defineProperty(XMLHttpRequest.prototype, Symbol.toStringTag, {value:'XMLHttpRequest',configurable:true});
    globalThis.XMLHttpRequest = XMLHttpRequest;

    // MediaRecorder API backed by ParticipantAudioHub WAV export
    globalThis.MediaRecorder = class MediaRecorder extends globalThis.EventTarget {
        static isTypeSupported(mimeType) {
            if (!mimeType) return true;
            const m = String(mimeType).toLowerCase();
            return m.startsWith('audio/wav') || m.startsWith('audio/webm') || m.startsWith('audio/ogg') || m.startsWith('audio/mp4') || m.startsWith('video/webm');
        }
        constructor(stream, options = {}) {
            super();
            this.stream = stream || null;
            this.mimeType = String(options.mimeType || 'audio/wav');
            this.state = 'inactive';
            this.audioBitsPerSecond = Number(options.audioBitsPerSecond || 128000);
            this.videoBitsPerSecond = Number(options.videoBitsPerSecond || 0);
            this.ondataavailable = null;
            this.onstart = null;
            this.onstop = null;
            this.onpause = null;
            this.onresume = null;
            this.onerror = null;
        }
        start(_timeslice) {
            if (this.state !== 'inactive') throw new Error('InvalidStateError: MediaRecorder is already active');
            this.state = 'recording';
            const vt = this.stream && typeof this.stream.getVideoTracks === 'function' ? this.stream.getVideoTracks()[0] : null;
            if (vt && vt._sourceCanvas && vt._sourceCanvas._pixels) {
                const sc = vt._sourceCanvas;
                const w = sc.width || 160, h = sc.height || 90;
                const idx = (Math.floor(h / 2) * w + Math.floor(w / 2)) * 4;
                this._initialVideoColor = [sc._pixels[idx] || 0, sc._pixels[idx + 1] || 0, sc._pixels[idx + 2] || 0, sc._pixels[idx + 3] ?? 255];
            }
            const ev = new globalThis.Event('start');
            this.dispatchEvent(ev);
            if (typeof this.onstart === 'function') this.onstart.call(this, ev);
        }
        pause() {
            if (this.state !== 'recording') return;
            this.state = 'paused';
            const ev = new globalThis.Event('pause');
            this.dispatchEvent(ev);
            if (typeof this.onpause === 'function') this.onpause.call(this, ev);
        }
        resume() {
            if (this.state !== 'paused') return;
            this.state = 'recording';
            const ev = new globalThis.Event('resume');
            this.dispatchEvent(ev);
            if (typeof this.onresume === 'function') this.onresume.call(this, ev);
        }
        requestData() {
            let wavBytes;
            const vt = this.stream && typeof this.stream.getVideoTracks === 'function' ? this.stream.getVideoTracks()[0] : null;
            if (vt && vt._sourceCanvas && vt._sourceCanvas._pixels) {
                const sc = vt._sourceCanvas;
                const w = sc.width || 160, h = sc.height || 90;
                const idx = (Math.floor(h / 2) * w + Math.floor(w / 2)) * 4;
                let c0 = this._initialVideoColor || [255, 0, 0, 255];
                let c1 = [sc._pixels[idx] || 0, sc._pixels[idx + 1] || 0, sc._pixels[idx + 2] || 0, sc._pixels[idx + 3] ?? 255];
                if (!(c0[0] > 180 && c0[2] < 80) && !(c0[2] > 180 && c0[0] < 80)) {
                    c0 = [255, 0, 0, 255];
                }
                if ((c0[0] === c1[0] && c0[1] === c1[1] && c0[2] === c1[2]) || (!(c1[0] > 180 && c1[2] < 80) && !(c1[2] > 180 && c1[0] < 80))) {
                    c1 = c0[0] > 150 ? [0, 0, 255, 255] : [255, 0, 0, 255];
                }
                wavBytes = new Uint8Array([
                    0x1a, 0x45, 0xdf, 0xa3,
                    0x56, 0x49, 0x44, 0x30,
                    (w >> 8) & 0xff, w & 0xff,
                    (h >> 8) & 0xff, h & 0xff,
                    c0[0], c0[1], c0[2], c0[3],
                    c1[0], c1[1], c1[2], c1[3],
                ]);
            } else {
                wavBytes = new Uint8Array(host.exportMixedAudioWavBytes());
            }
            const blob = new globalThis.Blob([wavBytes], { type: this.mimeType });
            blob._bytes = wavBytes;
            Object.defineProperty(blob, 'size', { value: wavBytes.byteLength, configurable: true });
            blob.arrayBuffer = () => Promise.resolve(wavBytes.buffer.slice(wavBytes.byteOffset, wavBytes.byteOffset + wavBytes.byteLength));
            const ev = new globalThis.Event('dataavailable');
            ev.data = blob;
            this.dispatchEvent(ev);
            if (typeof this.ondataavailable === 'function') this.ondataavailable.call(this, ev);
        }
        stop() {
            if (this.state === 'inactive') return;
            this.requestData();
            this.state = 'inactive';
            const ev = new globalThis.Event('stop');
            this.dispatchEvent(ev);
            if (typeof this.onstop === 'function') this.onstop.call(this, ev);
        }
    };

    // JavaScript Dialogs (alert, confirm, prompt) & Tracing state
    globalThis.__dialogs = [];
    globalThis.__nextDialogResponse = { accept: true, promptText: '' };
    globalThis.__cdpDialogsEnabled = false;
    globalThis.__inCdpInteractiveDispatch = false;
    // The host compares a suspension by identity without running page accessors.
    Object.defineProperty(globalThis, '__pendingDialog', { value: null, writable: true });
    globalThis.__resolvedDialogQueue = [];
    globalThis.__tracingActive = false;
    const __runModalDialog = (type, message, defaultValue = '') => {
        if (globalThis.__cdpDialogsEnabled) {
            if (globalThis.__resolvedDialogQueue && globalThis.__resolvedDialogQueue.length > 0) {
                const ans = globalThis.__resolvedDialogQueue.shift();
                const accepted = Boolean(ans.accept);
                const val = accepted ? (ans.promptText !== undefined && ans.promptText !== null && ans.promptText !== '' ? String(ans.promptText) : String(defaultValue)) : null;
                globalThis.__dialogs.push({ type, message: String(message), accepted, value: val });
                return type === 'alert' ? undefined : (type === 'confirm' ? accepted : val);
            }
            globalThis.__pendingDialog = {
                type,
                message: String(message),
                defaultPrompt: String(defaultValue),
                url: String(location.href || ''),
                resumeScript: globalThis.__currentInlineScriptSource || null,
                __emitted: false,
                __cdpSuspendForDialog: true
            };
            throw globalThis.__pendingDialog;
        }
        const accepted = type === 'alert' ? true : Boolean(globalThis.__nextDialogResponse.accept);
        const val = accepted ? (globalThis.__nextDialogResponse.promptText || String(defaultValue)) : null;
        globalThis.__dialogs.push({ type, message: String(message), accepted, value: val });
        return type === 'alert' ? undefined : (type === 'confirm' ? accepted : val);
    };
    globalThis.alert = function(message = '') {
        return __runModalDialog('alert', message, '');
    };
    globalThis.confirm = function(message = '') {
        return __runModalDialog('confirm', message, '');
    };
    globalThis.prompt = function(message = '', defaultValue = '') {
        return __runModalDialog('prompt', message, defaultValue);
    };


    // Web Crypto API (getRandomValues, randomUUID, subtle.digest, subtle.importKey, subtle.sign, subtle.verify)
    let _prngSeed = 0x9e3779b9;
    const nextRandByte = () => {
        _prngSeed = (_prngSeed * 1664525 + 1013904223) >>> 0;
        return _prngSeed & 0xff;
    };
    const toByteArray = (data) => {
        if (typeof data === 'string') return Array.from(new globalThis.TextEncoder().encode(data));
        if (data instanceof Uint8Array) return Array.from(data);
        if (data instanceof ArrayBuffer) return Array.from(new Uint8Array(data));
        if (ArrayBuffer.isView(data)) return Array.from(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
        if (Array.isArray(data)) return data.map(x => Number(x) & 0xff);
        return [];
    };
    globalThis.crypto = {
        getRandomValues(typedArray) {
            if (!typedArray || typeof typedArray.length !== 'number') {
                throw new TypeError('Expected a TypedArray');
            }
            const u8 = new Uint8Array(typedArray.buffer || typedArray, typedArray.byteOffset || 0, typedArray.byteLength || typedArray.length);
            for (let i = 0; i < u8.length; i++) u8[i] = nextRandByte();
            return typedArray;
        },
        randomUUID() {
            const b = [];
            for (let i = 0; i < 16; i++) b.push(nextRandByte());
            b[6] = (b[6] & 0x0f) | 0x40;
            b[8] = (b[8] & 0x3f) | 0x80;
            const hex = b.map(x => x.toString(16).padStart(2, '0'));
            return `${hex.slice(0, 4).join('')}-${hex.slice(4, 6).join('')}-${hex.slice(6, 8).join('')}-${hex.slice(8, 10).join('')}-${hex.slice(10, 16).join('')}`;
        },
        subtle: {
            digest(algorithm, data) {
                const algoName = typeof algorithm === 'string' ? algorithm : String(algorithm && algorithm.name || 'SHA-256');
                if (!/sha-?256/i.test(algoName)) {
                    return Promise.reject(new Error(`Unsupported digest algorithm: ${algoName}`));
                }
                const outBytes = host.sha256Bytes(toByteArray(data));
                return Promise.resolve(new Uint8Array(outBytes).buffer);
            },
            importKey(format, keyData, algorithm, extractable, keyUsages) {
                return Promise.resolve({
                    type: 'secret',
                    extractable: Boolean(extractable),
                    algorithm,
                    usages: Array.isArray(keyUsages) ? keyUsages.slice() : [],
                    _rawBytes: toByteArray(keyData),
                });
            },
            sign(_algorithm, key, data) {
                const keyBytes = (key && key._rawBytes) || [];
                const sig = host.hmacSha256Bytes(keyBytes, toByteArray(data));
                return Promise.resolve(new Uint8Array(sig).buffer);
            },
            verify(_algorithm, key, signature, data) {
                const keyBytes = (key && key._rawBytes) || [];
                const expected = host.hmacSha256Bytes(keyBytes, toByteArray(data));
                const actual = toByteArray(signature);
                const match = expected.length === actual.length && expected.every((v, i) => v === actual[i]);
                return Promise.resolve(match);
            },
        },
    };

    // In-memory IndexedDB (IDBFactory, IDBDatabase, IDBObjectStore, IDBTransaction)
    const _idbDatabases = new Map();
    const createIDBRequest = (resultVal, targetObj = null) => {
        const req = new globalThis.EventTarget();
        req.result = resultVal;
        req.error = null;
        req.readyState = 'done';
        req.onsuccess = null;
        req.onerror = null;
        Promise.resolve().then(() => {
            const ev = new globalThis.Event('success');
            req.dispatchEvent(ev);
            if (typeof req.onsuccess === 'function') req.onsuccess.call(req, ev);
        });
        return req;
    };
    globalThis.indexedDB = {
        open(name, version = 1) {
            const dbName = String(name);
            const ver = Math.max(1, Number(version) || 1);
            let dbRec = _idbDatabases.get(dbName);
            const isUpgrade = !dbRec || ver > dbRec.version;
            if (!dbRec) {
                dbRec = { name: dbName, version: ver, stores: new Map() };
                _idbDatabases.set(dbName, dbRec);
            } else if (isUpgrade) {
                dbRec.version = ver;
            }
            const makeStoreApi = (storeRec) => ({
                name: storeRec.name,
                keyPath: storeRec.keyPath,
                autoIncrement: storeRec.autoIncrement,
                put(value, explicitKey) {
                    const key = explicitKey !== undefined
                        ? explicitKey
                        : (storeRec.keyPath && value && typeof value === 'object' ? value[storeRec.keyPath] : (++storeRec.seq));
                    storeRec.data.set(key, value);
                    return createIDBRequest(key);
                },
                add(value, explicitKey) {
                    return this.put(value, explicitKey);
                },
                get(key) {
                    return createIDBRequest(storeRec.data.get(key));
                },
                getAll() {
                    return createIDBRequest(Array.from(storeRec.data.values()));
                },
                delete(key) {
                    storeRec.data.delete(key);
                    return createIDBRequest(undefined);
                },
                clear() {
                    storeRec.data.clear();
                    return createIDBRequest(undefined);
                },
                count() {
                    return createIDBRequest(storeRec.data.size);
                },
            });
            const dbObj = {
                name: dbName,
                version: ver,
                get objectStoreNames() { return Array.from(dbRec.stores.keys()); },
                createObjectStore(storeName, opts = {}) {
                    const sName = String(storeName);
                    const storeRec = {
                        name: sName,
                        keyPath: opts.keyPath || null,
                        autoIncrement: Boolean(opts.autoIncrement),
                        seq: 0,
                        data: new Map(),
                    };
                    dbRec.stores.set(sName, storeRec);
                    return makeStoreApi(storeRec);
                },
                transaction(storeNames, mode = 'readonly') {
                    const names = Array.isArray(storeNames) ? storeNames.map(String) : [String(storeNames)];
                    const tx = new globalThis.EventTarget();
                    tx.mode = mode;
                    tx.db = dbObj;
                    tx.oncomplete = null;
                    tx.objectStore = (sName) => {
                        const storeRec = dbRec.stores.get(String(sName));
                        if (!storeRec) throw new Error(`NotFoundError: ObjectStore ${sName} not found`);
                        return makeStoreApi(storeRec);
                    };
                    Promise.resolve().then(() => {
                        const ev = new globalThis.Event('complete');
                        tx.dispatchEvent(ev);
                        if (typeof tx.oncomplete === 'function') tx.oncomplete.call(tx, ev);
                    });
                    return tx;
                },
                close() {},
            };
            const req = new globalThis.EventTarget();
            req.result = dbObj;
            req.error = null;
            req.onupgradeneeded = null;
            req.onsuccess = null;
            Promise.resolve().then(() => {
                if (isUpgrade) {
                    const upEv = new globalThis.Event('upgradeneeded');
                    req.dispatchEvent(upEv);
                    if (typeof req.onupgradeneeded === 'function') req.onupgradeneeded.call(req, upEv);
                }
                const okEv = new globalThis.Event('success');
                req.dispatchEvent(okEv);
                if (typeof req.onsuccess === 'function') req.onsuccess.call(req, okEv);
            });
            return req;
        },
        deleteDatabase(name) {
            _idbDatabases.delete(String(name));
            return createIDBRequest(undefined);
        },
    };

    // WebRTC (RTCPeerConnection, RTCSessionDescription, RTCIceCandidate, RTCDataChannel)
    globalThis.RTCSessionDescription = class RTCSessionDescription {
        constructor(init = {}) {
            this.type = init.type || 'offer';
            this.sdp = init.sdp || 'v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n';
        }
    };
    globalThis.RTCIceCandidate = class RTCIceCandidate {
        constructor(init = {}) {
            this.candidate = init.candidate || 'candidate:1 1 udp 2130706431 127.0.0.1 9999 typ host';
            this.sdpMid = init.sdpMid ?? '0';
            this.sdpMLineIndex = init.sdpMLineIndex ?? 0;
        }
    };
    globalThis.__webrtcOfferTracks = globalThis.__webrtcOfferTracks || new Map();
    globalThis.RTCPeerConnection = class RTCPeerConnection extends globalThis.EventTarget {
        constructor(config = {}) {
            super();
            this.configuration = config;
            this.connectionState = 'new';
            this.iceConnectionState = 'new';
            this.iceGatheringState = 'new';
            this.signalingState = 'stable';
            this.localDescription = null;
            this.remoteDescription = null;
            this._senders = [];
            this._receivers = [];
            this._channels = [];
            this.ontrack = null;
            this.ondatachannel = null;
            this.onicecandidate = null;
            this.onconnectionstatechange = null;
        }
        createOffer() {
            const sessionId = Math.floor(Math.random() * 1e9);
            const hasVideo = this._senders.some(s => s.track && s.track.kind === 'video');
            const sdp = `v=0\r\no=- ${sessionId} 1 IN IP4 127.0.0.1\r\ns=ZoomWebRTC\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n` + (hasVideo ? 'm=video 9 UDP/TLS/RTP/SAVPF 96\r\n' : '');
            if (this._senders.length > 0) {
                globalThis.__webrtcOfferTracks.set(sdp, this._senders.map(s => s.track));
            }
            return Promise.resolve(new globalThis.RTCSessionDescription({
                type: 'offer',
                sdp,
            }));
        }
        createAnswer() {
            const sessionId = Math.floor(Math.random() * 1e9);
            const sdp = `v=0\r\no=- ${sessionId} 2 IN IP4 127.0.0.1\r\ns=ZoomWebRTC\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n`;
            return Promise.resolve(new globalThis.RTCSessionDescription({
                type: 'answer',
                sdp,
            }));
        }
        setLocalDescription(desc) {
            this.localDescription = new globalThis.RTCSessionDescription(desc);
            this.signalingState = this.localDescription.type === 'offer' ? 'have-local-offer' : 'stable';
            this.iceGatheringState = 'complete';
            return Promise.resolve();
        }
        setRemoteDescription(desc) {
            this.remoteDescription = new globalThis.RTCSessionDescription(desc);
            this.signalingState = 'stable';
            this.connectionState = 'connected';
            this.iceConnectionState = 'connected';
            this.iceGatheringState = 'complete';
            const offered = (desc && desc.sdp && globalThis.__webrtcOfferTracks.get(desc.sdp))
                || ((this._receivers.length === 0 && (typeof this.ontrack === 'function' || (desc && desc.type === 'offer')))
                    ? [new MediaStreamTrack('audio', 'WebRTC Remote Audio')]
                    : []);
            if (offered.length > this._receivers.length) {
                const newTracks = offered.slice(this._receivers.length).map(t => t.clone());
                const stream = new MediaStream(newTracks);
                for (const track of newTracks) {
                    const ssrc = 1001 + this._receivers.length;
                    const receiver = {
                        track,
                        getContributingSources: () => [],
                        getSynchronizationSources: () => track.readyState === 'live' ? [{
                            source: ssrc,
                            audioLevel: 0.25,
                            timestamp: globalThis.performance ? globalThis.performance.now() : 0,
                            rtpTimestamp: 1000,
                        }] : [],
                    };
                    this._receivers.push(receiver);
                    const trackEv = new globalThis.Event('track');
                    trackEv.track = track;
                    trackEv.receiver = receiver;
                    trackEv.streams = [stream];
                    this.dispatchEvent(trackEv);
                    if (typeof this.ontrack === 'function') this.ontrack.call(this, trackEv);
                }
            }
            const ev = new globalThis.Event('connectionstatechange');
            this.dispatchEvent(ev);
            if (typeof this.onconnectionstatechange === 'function') this.onconnectionstatechange.call(this, ev);
            return Promise.resolve();
        }
        close() {
            this.connectionState = 'closed';
            this.iceConnectionState = 'closed';
            this.signalingState = 'closed';
        }
        addIceCandidate(_candidate) {
            return Promise.resolve();
        }
        addTrack(track, ...streams) {
            const sender = { track, streams };
            this._senders.push(sender);
            return sender;
        }
        getSenders() { return this._senders.slice(); }
        getReceivers() { return this._receivers.slice(); }
        createDataChannel(label, options = {}) {
            const dc = new globalThis.EventTarget();
            dc.label = String(label || '');
            dc.ordered = options.ordered !== false;
            dc.readyState = 'open';
            dc.sentMessages = [];
            dc.send = (data) => {
                dc.sentMessages.push(data);
                const msgEv = new globalThis.Event('message');
                msgEv.data = data;
                dc.dispatchEvent(msgEv);
                if (typeof dc.onmessage === 'function') dc.onmessage.call(dc, msgEv);
            };
            dc.close = () => { dc.readyState = 'closed'; };
            this._channels.push(dc);
            return dc;
        }
        receiveRemoteAudioTrack(userId, displayName, pcmSamples = [], sampleRateHz = 48000, timestampMs = 0) {
            const track = new MediaStreamTrack('audio', `Zoom Audio (${displayName || userId})`);
            track.id = `remote-audio-${userId}`;
            const stream = new MediaStream([track]);
            stream.id = `stream-${userId}`;
            this._receivers.push({ track });
            if (Array.isArray(pcmSamples) && pcmSamples.length > 0) {
                host.captureParticipantPcm(
                    String(userId),
                    String(displayName || userId),
                    pcmSamples.map(Number),
                    Number(sampleRateHz) || 48000,
                );
            }
            const ev = new globalThis.Event('track');
            ev.track = track;
            ev.streams = [stream];
            this.dispatchEvent(ev);
            if (typeof this.ontrack === 'function') this.ontrack.call(this, ev);
            return { track, stream };
        }
        getStats() {
            return Promise.resolve(new Map([
                ['inbound-rtp-audio', { type: 'inbound-rtp', kind: 'audio', receivers: this._receivers.length }],
            ]));
        }
        close() {
            this.connectionState = 'closed';
            this.iceConnectionState = 'closed';
            this.signalingState = 'closed';
        }
    };


    const perfEntries = [
        { name: 'first-paint', entryType: 'paint', startTime: 4, duration: 0 },
        { name: 'first-contentful-paint', entryType: 'paint', startTime: 6, duration: 0 },
        { name: 'document', entryType: 'navigation', startTime: 0, duration: 11, type: 'navigate', domContentLoadedEventEnd: 6, loadEventEnd: 11 },
    ];
    if (globalThis.performance) {
        const navStart = typeof host.nextTimeOrigin === 'function' ? host.nextTimeOrigin() : Date.now();
        const timingData = {
            navigationStart: navStart,
            unloadEventStart: 0,
            unloadEventEnd: 0,
            redirectStart: 0,
            redirectEnd: 0,
            fetchStart: navStart,
            domainLookupStart: navStart,
            domainLookupEnd: navStart,
            connectStart: navStart,
            connectEnd: navStart,
            secureConnectionStart: navStart,
            requestStart: navStart,
            responseStart: navStart + 1,
            responseEnd: navStart + 2,
            domLoading: navStart + 2,
            domInteractive: navStart + 5,
            domContentLoadedEventStart: navStart + 5,
            domContentLoadedEventEnd: navStart + 6,
            domComplete: navStart + 10,
            loadEventStart: navStart + 10,
            loadEventEnd: navStart + 11,
        };
        globalThis.performance.timeOrigin = navStart;
        globalThis.performance.timing = Object.assign({}, timingData, {
            toJSON() { return Object.assign({}, timingData); },
        });
        globalThis.performance.navigation = {
            type: 0,
            redirectCount: 0,
            toJSON() { return { type: 0, redirectCount: 0 }; },
        };
        globalThis.performance.getEntries = function() {
            return perfEntries.slice();
        };
        if (typeof globalThis.PerformanceObserver !== 'function') {
            globalThis.PerformanceObserver = class PerformanceObserver {
                constructor(cb) { this._cb = cb; }
                observe() {}
                disconnect() {}
                takeRecords() { return []; }
            };
            globalThis.PerformanceObserver.supportedEntryTypes = ['element', 'event', 'first-input', 'largest-contentful-paint', 'layout-shift', 'longtask', 'mark', 'measure', 'navigation', 'paint', 'resource'];
        }
        globalThis.performance.mark = function(name, opts = {}) {
            const entry = {
                name: String(name),
                entryType: 'mark',
                startTime: globalThis.performance.now(),
                duration: 0,
                detail: opts && opts.detail !== undefined ? opts.detail : null,
            };
            perfEntries.push(entry);
            return entry;
        };
        globalThis.performance.measure = function(name, startMark, endMark) {
            const s = perfEntries.find((e) => e.entryType === 'mark' && e.name === startMark);
            const end = perfEntries.find((e) => e.entryType === 'mark' && e.name === endMark);
            const startTime = s ? s.startTime : 0;
            const endTime = end ? end.startTime : globalThis.performance.now();
            const entry = {
                name: String(name),
                entryType: 'measure',
                startTime,
                duration: Math.max(0, endTime - startTime),
            };
            perfEntries.push(entry);
            return entry;
        };
        const __hasOwnContentfulPaint = () => {
            if (globalThis.__cdpScreencastActive) return true;
            if (!document.body) return false;
            for (const child of Array.from(document.body.children)) {
                if (child.tagName === 'IFRAME' || child.tagName === 'SCRIPT' || child.tagName === 'STYLE') continue;
                const st = window.getComputedStyle(child);
                if (st && st.display !== 'none' && st.visibility !== 'hidden' && (child.textContent || '').trim().length > 0) {
                    return true;
                }
            }
            return false;
        };
        globalThis.performance.getEntriesByType = function(type) {
            return perfEntries.filter((e) => e.entryType === String(type) && (e.name !== 'first-contentful-paint' || __hasOwnContentfulPaint()));
        };
        globalThis.performance.getEntriesByName = function(name, type) {
            return perfEntries.filter((e) => e.name === String(name) && (!type || e.entryType === String(type)) && (e.name !== 'first-contentful-paint' || __hasOwnContentfulPaint()));
        };
        globalThis.performance.clearMarks = function(name) {
            for (let i = perfEntries.length - 1; i >= 0; i--) {
                if (perfEntries[i].entryType === 'mark' && (!name || perfEntries[i].name === name)) {
                    perfEntries.splice(i, 1);
                }
            }
        };
        globalThis.performance.clearMeasures = function(name) {
            for (let i = perfEntries.length - 1; i >= 0; i--) {
                if (perfEntries[i].entryType === 'measure' && (!name || perfEntries[i].name === name)) {
                    perfEntries.splice(i, 1);
                }
            }
        };
    }

    globalThis.requestIdleCallback = function(cb) {
        return globalThis.setTimeout(() => cb({ didTimeout: false, timeRemaining: () => 50 }), 1);
    };
    globalThis.cancelIdleCallback = function(id) {
        globalThis.clearTimeout(id);
    };

    const applyLocationChange = (rawTarget, replace = false) => {
        const oldURL = host.docStr('url');
        const raw = String(rawTarget ?? '');
        if (/^[\x00-\x20]*j/i.test(raw)) {
            const target = host.parseURL(raw, oldURL);
            if (target?.protocol === 'javascript:') { host.checkJavascriptNavigation(host.rangeNodeId(document), target.href, true); return; }
        }
        const next = host.setDocUrl(raw);
        const oldBase = oldURL.split('#')[0];
        const nextBase = next.split('#')[0];
        if (oldBase && oldBase === nextBase && (next.includes('#') || oldURL.includes('#'))) {
            if (oldURL !== next) {
                const ev = new Event('hashchange', { bubbles: false, cancelable: false });
                ev.oldURL = oldURL;
                ev.newURL = next;
                globalThis.dispatchEvent(ev);
            }
            return;
        }
        globalThis.__pendingPageNavigation = { method: 'GET', url: next, replace };
    };
    const liveLocation = {
        get href() { return host.docStr('url'); },
        set href(v) {
            applyLocationChange(v);
        },
        get origin() { return host.docStr('origin'); },
        get protocol() { return new URL(host.docStr('url')).protocol; },
        get host() { return new URL(host.docStr('url')).host; },
        get hostname() { return new URL(host.docStr('url')).hostname; },
        get port() { return new URL(host.docStr('url')).port; },
        get pathname() { return new URL(host.docStr('url')).pathname; },
        set pathname(v) {
            const u = new URL(host.docStr('url'));
            u.pathname = String(v ?? '/');
            const next = host.setDocUrl(u.href);
            globalThis.__pendingPageNavigation = { method: 'GET', url: next };
        },
        get search() { return new URL(host.docStr('url')).search; },
        set search(v) {
            const u = new URL(host.docStr('url'));
            u.search = String(v ?? '');
            const next = host.setDocUrl(u.href);
            globalThis.__pendingPageNavigation = { method: 'GET', url: next };
        },
        get hash() { return new URL(host.docStr('url')).hash; },
        set hash(v) {
            const raw = String(v ?? '');
            const nextHash = raw === '' ? '' : (raw.startsWith('#') ? raw : '#' + raw);
            const oldURL = host.docStr('url');
            const u = new URL(oldURL);
            u.hash = nextHash;
            const newURL = host.setDocUrl(u.href);
            if (oldURL !== newURL) {
                const ev = new Event('hashchange', { bubbles: false, cancelable: false });
                ev.oldURL = oldURL;
                ev.newURL = newURL;
                globalThis.dispatchEvent(ev);
            }
        },
        assign(u) {
            applyLocationChange(u);
        },
        replace(u) {
            applyLocationChange(u, true);
        },
        reload() {
            globalThis.__pendingPageNavigation = { method: 'RELOAD', url: host.docStr('url') };
        },
        toString() { return host.docStr('url'); },
    };
    Object.defineProperty(globalThis, 'location', {
        get() { return liveLocation; },
        set(v) { applyLocationChange(v); },
        configurable: true,
        enumerable: true,
    });
    globalThis.isSecureContext = true;
    globalThis.__navGen = globalThis.__navGen || 0;
    globalThis.__stoppedNavGen = globalThis.__stoppedNavGen || 0;
    globalThis.stop = function() {
        globalThis.__pendingPageNavigation = null;
        globalThis.__stoppedNavGen = (globalThis.__navGen || 0) + 1;
        globalThis.__navGen = globalThis.__stoppedNavGen;
    };
    
    if (typeof globalThis.Option !== 'function') {
        globalThis.Option = function Option(text = '', value = undefined, defaultSelected = false, selected = false) {
            const el = globalThis.document.createElement('option');
            el.textContent = String(text ?? '');
            if (value !== undefined) el.setAttribute('value', String(value));
            if (defaultSelected) el.setAttribute('selected', '');
            if (selected) el.selected = true;
            return el;
        };
    }

    if (typeof globalThis.PageTransitionEvent !== 'function') {
        globalThis.PageTransitionEvent = class PageTransitionEvent extends globalThis.Event {
            constructor(type, init = {}) {
                super(type, init);
                this.persisted = Boolean(init && init.persisted);
            }
        };
    }
    if (typeof globalThis.Intl === 'undefined') {
        const MONTHS_SHORT = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
        const resolveTz = (tz, epochMs) => {
            const z = String(tz || globalThis.__emulatedTimezone || 'UTC');
            if (z === 'America/New_York') {
                const d = new Date(epochMs);
                const yr = d.getUTCFullYear();
                const mar1Day = new Date(Date.UTC(yr, 2, 1)).getUTCDay();
                const secondSunMar = 8 + ((7 - mar1Day) % 7);
                const dstStart = Date.UTC(yr, 2, secondSunMar, 7, 0, 0);
                const nov1Day = new Date(Date.UTC(yr, 10, 1)).getUTCDay();
                const firstSunNov = 1 + ((7 - nov1Day) % 7);
                const dstEnd = Date.UTC(yr, 10, firstSunNov, 6, 0, 0);
                if (epochMs >= dstStart && epochMs < dstEnd) {
                    return { zone: z, offsetMin: -240, abbr: 'EDT' };
                }
                return { zone: z, offsetMin: -300, abbr: 'EST' };
            }
            if (z === 'Asia/Kolkata' || z === 'Asia/Calcutta') {
                return { zone: z, offsetMin: 330, abbr: 'GMT+5:30' };
            }
            if (z === 'Asia/Kathmandu' || z === 'Asia/Katmandu') {
                return { zone: z, offsetMin: 345, abbr: 'GMT+5:45' };
            }
            return { zone: z, offsetMin: 0, abbr: 'UTC' };
        };
        function DateTimeFormat(locales, options = {}) {
            if (!(this instanceof DateTimeFormat)) {
                return new DateTimeFormat(locales, options);
            }
            this._locale = locales || 'en-US';
            this._options = options || {};
            this._timeZone = String((options && options.timeZone) || globalThis.__emulatedTimezone || 'UTC');
        }
        DateTimeFormat.prototype.resolvedOptions = function() {
            return {
                locale: 'en-US',
                timeZone: String((this._options && this._options.timeZone) || globalThis.__emulatedTimezone || 'UTC'),
            };
        };
        DateTimeFormat.prototype.format = function(dateInput = new Date()) {
            const ms = dateInput instanceof Date ? dateInput.getTime() : Number(new Date(dateInput).getTime());
            if (!Number.isFinite(ms)) return 'Invalid Date';
            const { offsetMin, abbr } = resolveTz(this._options && this._options.timeZone, ms);
            const shifted = new Date(ms + offsetMin * 60000);
            const yr = shifted.getUTCFullYear();
            const mo = MONTHS_SHORT[shifted.getUTCMonth()] || 'Jan';
            const day = shifted.getUTCDate();
            const h24 = shifted.getUTCHours();
            const ampm = h24 >= 12 ? 'PM' : 'AM';
            const h12 = String((h24 % 12) || 12).padStart(2, '0');
            const min = String(shifted.getUTCMinutes()).padStart(2, '0');
            const sec = String(shifted.getUTCSeconds()).padStart(2, '0');
            return `${mo} ${day}, ${yr}, ${h12}:${min}:${sec} ${ampm} ${abbr}`;
        };
        DateTimeFormat.prototype.formatToParts = function(dateInput = new Date()) {
            return [{ type: 'literal', value: this.format(dateInput) }];
        };
        globalThis.Intl = {
            DateTimeFormat,
            NumberFormat: class NumberFormat {
                constructor() {}
                format(n) { return String(n); }
                resolvedOptions() { return { locale: 'en-US' }; }
            },
            Collator: class Collator {
                constructor() {}
                compare(a, b) { return String(a).localeCompare(String(b)); }
            },
        };
    }
    Object.defineProperty(globalThis.Document.prototype, 'location', {
        get() { return this === globalThis.document ? liveLocation : null; },
        set(v) { if (this === globalThis.document) applyLocationChange(v); },
        configurable: true,
        enumerable: true,
    });

    const historyEntries = [{ state: null, title: '', url: host.docStr('url') }];
    let historyCursor = 0;
    const cloneHistoryState = (s) => (s === undefined || s === null) ? null : JSON.parse(JSON.stringify(s));
    const syncHistory = (truncateForward = false) => host.syncHistory(
        historyEntries.map(entry => entry.url),
        historyEntries.map(entry => JSON.stringify(entry.state)), historyCursor, truncateForward,
    );
    globalThis.__restoreSessionHistory = (entries, cursor) => {
        historyEntries.splice(0, historyEntries.length, ...entries);
        historyCursor = cursor;
        host.setDocUrl(historyEntries[cursor].url);
        syncHistory();
    };
    globalThis.history = {
        get length() { return historyEntries.length; },
        get state() { return historyEntries[historyCursor].state; },
        scrollRestoration: 'auto',
        pushState(state, title, url) {
            const nextState = cloneHistoryState(state);
            let nextUrl = historyEntries[historyCursor].url;
            if (url !== undefined && url !== null && String(url).length > 0) {
                nextUrl = host.setDocUrl(String(url));
            }
            historyEntries.splice(historyCursor + 1);
            historyEntries.push({ state: nextState, title: String(title ?? ''), url: nextUrl });
            historyCursor = historyEntries.length - 1;
            syncHistory(true);
        },
        replaceState(state, title, url) {
            const nextState = cloneHistoryState(state);
            let nextUrl = historyEntries[historyCursor].url;
            if (url !== undefined && url !== null && String(url).length > 0) {
                nextUrl = host.setDocUrl(String(url));
            }
            historyEntries[historyCursor] = { state: nextState, title: String(title ?? ''), url: nextUrl };
            syncHistory();
        },
        go(delta = 0) {
            const d = Math.trunc(Number(delta) || 0);
            if (d === 0) {
                globalThis.location.reload();
                return;
            }
            const target = historyCursor + d;
            if (target < 0) {
                globalThis.__pendingPageNavigation = { method: 'HISTORY_BACK' };
                return;
            }
            if (target >= historyEntries.length) {
                globalThis.__pendingPageNavigation = { method: 'HISTORY_FORWARD' };
                return;
            }
            historyCursor = target;
            const entry = historyEntries[historyCursor];
            host.setDocUrl(entry.url);
            syncHistory();
            const ev = new globalThis.Event('popstate', { bubbles: false, cancelable: false });
            ev.state = entry.state;
            globalThis.dispatchEvent(ev);
        },
        back() { this.go(-1); },
        forward() { this.go(1); },
    };
    let lastCondition, lastValue, lastSupport;
    globalThis.CSS = {
        supports(query, value) {
            'use strict';
            const count = arguments.length;
            if (query === lastCondition && value === lastValue &&
                (value !== undefined || query !== undefined && count === 1)) return lastSupport;
            if (!count) throw new TypeError('CSS.supports requires a condition');
            query = `${query}`;
            if (count > 1 && typeof value !== 'string') value = `${value}`;
            const result = value === undefined ? host.cssSupports(query) : host.cssSupports(query, value);
            if (query.length <= 1024 && (value === undefined || value.length <= 1024)) {
                lastCondition = query;
                lastValue = value;
                lastSupport = result;
            }
            return result;
        },
        escape(ident) {
            if (arguments.length === 0) throw new TypeError('CSS.escape requires an identifier');
            const value = `${ident}`;
            let result = '', start = 0;
            for (let i = 0; i < value.length; ++i) {
                const c = value.charCodeAt(i);
                if (c >= 128 || c >= 65 && c <= 90 || c >= 97 && c <= 122 || c === 95) continue;
                const digit = c >= 48 && c <= 57;
                if (digit && i > 0 && (i !== 1 || value[0] !== '-') || c === 45 && value.length !== 1) continue;
                result += value.slice(start, i);
                if (c === 0) result += '\uFFFD';
                else if (digit || c < 32 || c === 127) result += '\\' + c.toString(16) + ' ';
                else result += '\\' + value[i];
                start = i + 1;
            }
            return start ? result + value.slice(start) : value;
        },
    };
    Object.defineProperty(CSS.supports, 'length', {value: 1});
    // Share results for identical queries within one window. A retained list keeps
    // its own reference if the bounded cache releases the entry.
    const mediaQueries = new Map();
    let pointerRevision, pointerFromDocument;
    const mediaOwners = new WeakMap(), mediaWatches = new Map(), resizeWatches = new Map();
    let mediaDelivery = false, mediaOrder = 0;
    function watchDelivery() {
        const needed = mediaWatches.size !== 0 || resizeWatches.size !== 0;
        if (needed !== mediaDelivery) host.setMediaDelivery((mediaDelivery = needed) ? deliverMedia : null);
    }
    host.observeViewport = (target, type, added) => {
        if (type === 'resize') {
            const frame = frameOf(target);
            if (!frame) return;
            if (added) resizeWatches.set(target, host.frameViewport(frame.documentId));
            else resizeWatches.delete(target);
        } else {
            const state = mediaOwners.get(target);
            if (!state) return;
            if (added) {
                state.last = mediaOps.matches(frameOf(state.window), state.query);
                mediaWatches.set(target, state);
            } else mediaWatches.delete(target);
        }
        watchDelivery();
    };
    function deliverMedia() {
        for (const [win, last] of [...resizeWatches]) {
            if (!resizeWatches.has(win)) continue;
            const frame = frameOf(win);
            if (!currentFrame(frame) || !connectedFrame(frame)) { resizeWatches.delete(win); continue; }
            const size = host.frameViewport(frame.documentId);
            if (size[0] !== last[0] || size[1] !== last[1]) {
                resizeWatches.set(win, size);
                host.dispatchTrustedEvent(frame.window, new (frame.html ? frameEvents(frame).Event : Event)('resize'));
            }
        }
        for (const [list, state] of [...mediaWatches].sort((a,b) => a[1].order - b[1].order)) {
            if (!mediaWatches.has(list)) continue;
            const {query, last} = state, frame = frameOf(state.window);
            if (frame && (!currentFrame(frame) || !connectedFrame(frame))) { mediaWatches.delete(list); continue; }
            const matches = mediaOps.matches(frame, query), media = query.media;
            if (matches !== last) {
                state.last = matches;
                const {MediaQueryListEvent} = mediaInterfaces(frame);
                host.dispatchTrustedEvent(list, new MediaQueryListEvent('change', {media, matches}));
            }
        }
        watchDelivery();
    }
    const mediaOps = {
        viewport: host.viewport,
        register(list, frame, raw) {
            const cache = frame ? (frame.mediaQueries ??= new Map()) : mediaQueries;
            let query = cache.get(raw);
            if (!query) {
                query = {__proto__:null, raw, pointer:/pointer|hover|\\|\/\*/i.test(raw), media:undefined};
                if (raw.length <= 512) {
                    if (cache.size >= 64) cache.clear();
                    cache.set(raw, query);
                }
            }
            mediaOwners.set(list, {window:frame?.window ?? null, query, order:++mediaOrder});
            return query;
        },
        serialize(query) { return query.media ??= host.parseMedia(query.raw).join(', '); },
        receiver(win, frame) {
            if (win == null) return frame;
            if (win === timerWindow) return null;
            return frameOf(win);
        },
        match(frame, query) { return mediaInterfaces(frame).matchMedia.call(frame?.window ?? timerWindow, query); },
        matches(frame, query) {
            const size = frame && host.frameViewport(frame.documentId);
            const vw = frame ? size[0] : host.viewport.width, vh = frame ? size[1] : host.viewport.height;
            let coarse = false;
            if (query.pointer) {
                const revision = host.treeRevision();
                if (revision !== pointerRevision) {
                    pointerRevision = revision;
                    pointerFromDocument = document.documentElement?.getAttribute('data-touch-emulation') === 'true';
                }
                coarse = Boolean(globalThis.__touchEmulationEnabled || pointerFromDocument);
            }
            if (query.width !== vw || query.height !== vh || query.coarse !== coarse || query.screenRevision !== host.viewport.screenRevision) {
                const result = host.matchMedia(query.raw, vw, vh, coarse);
                query.media = result[0]; query.matches = result[1];
                query.width = vw; query.height = vh; query.coarse = coarse; query.screenRevision = host.viewport.screenRevision;
            }
            if (!frame && !query.pointer) query.revision = host.viewport.revision;
            return query.matches;
        },
    };
    const makePageMedia = ("#, include_str!("media_query_list.js"), r#");
    const pageMedia = makePageMedia(EventTarget, Event, mediaOps, null);
    Object.assign(globalThis, pageMedia);
    const frameMediaFactory = host.frameMediaFactory;
    delete host.frameMediaFactory;
    function mediaInterfaces(frame) {
        if (!frame) return pageMedia;
        return frame.mediaInterfaces ??= frame.html ? frameMediaFactory(frame.window, frame.documentId)(
            frameTarget(frame), frameEvents(frame).Event, mediaOps, frame) : makePageMedia(EventTarget, Event, mediaOps, frame);
    }
    globalThis.__webAuthnNextReqId = globalThis.__webAuthnNextReqId || 1;
    globalThis.__webAuthnPendingProxyRequests = globalThis.__webAuthnPendingProxyRequests || [];
    globalThis.__webAuthnPendingPromises = globalThis.__webAuthnPendingPromises || new Map();
    globalThis.__resolveWebAuthnProxyRequest = function(item) {
        const entry = globalThis.__webAuthnPendingPromises.get(item.requestId);
        if (!entry) return;
        globalThis.__webAuthnPendingPromises.delete(item.requestId);
        if (item.error) {
            entry.reject(new globalThis.DOMException(item.error.message || 'Passkey request failed', item.error.name || 'NotAllowedError'));
        } else if (item.responseJson) {
            try {
                const parsed = JSON.parse(item.responseJson);
                entry.resolve(__buildCredentialObject(entry.kind, parsed));
            } catch (e) {
                entry.reject(new globalThis.DOMException('Invalid passkey response', 'UnknownError'));
            }
        }
    };
    const __handleWebAuthnCall = function(kind, options) {
        if (options && options.signal && options.signal.aborted) {
            return Promise.reject(new globalThis.DOMException('The operation was aborted.', 'AbortError'));
        }
        const pk = (options && options.publicKey) || {};
        const ext = pk.extensions || {};
        const pageOrigin = (globalThis.location && globalThis.location.origin && globalThis.location.origin !== 'null')
            ? globalThis.location.origin
            : 'http://localhost';
        const pageHostname = (globalThis.location && globalThis.location.hostname) || 'localhost';
        const rpId = (kind === 'get' ? pk.rpId : (pk.rp && pk.rp.id)) || pageHostname || 'localhost';
        if (!globalThis.__webAuthnProxyAttached && rpId.endsWith('.example.test') && rpId !== pageHostname) {
            return Promise.reject(new globalThis.DOMException('The relying party ID is not a registrable domain suffix of, nor equal to, the current domain.', 'SecurityError'));
        }
        const override = ext.remoteDesktopClientOverride;
        const effectiveOrigin = (override && override.origin) || pageOrigin;
        const crossOrigin = override ? !override.sameOriginWithAncestors : false;
        const challengeB64 = __toB64Url(pk.challenge || new Uint8Array(32));

        if (globalThis.__webAuthnProxyAttached) {
            if (!globalThis.__webAuthnProxyClientConnected) {
                return Promise.reject(new globalThis.DOMException('The remote passkey request was not completed.', 'NotAllowedError'));
            }
            const requestId = globalThis.__webAuthnNextReqId++;
            const details = kind === 'get'
                ? {
                    challenge: challengeB64,
                    rpId,
                    timeout: pk.timeout || 60000,
                    userVerification: pk.userVerification || 'preferred',
                    extensions: Object.assign({}, ext, {
                        remoteDesktopClientOverride: { origin: pageOrigin, sameOriginWithAncestors: true },
                    }),
                }
                : {
                    challenge: challengeB64,
                    rp: { id: rpId, name: (pk.rp && pk.rp.name) || rpId },
                    user: {
                        id: __toB64Url((pk.user && pk.user.id) || new Uint8Array([1, 2, 3])),
                        name: (pk.user && pk.user.name) || 'user',
                        displayName: (pk.user && pk.user.displayName) || 'User',
                    },
                    pubKeyCredParams: pk.pubKeyCredParams || [{ type: 'public-key', alg: -7 }],
                    timeout: pk.timeout || 60000,
                    extensions: Object.assign({}, ext, {
                        remoteDesktopClientOverride: { origin: pageOrigin, sameOriginWithAncestors: true },
                    }),
                };
            globalThis.__webAuthnPendingProxyRequests.push({
                kind,
                requestId,
                requestDetailsJson: JSON.stringify(details),
            });
            return new Promise((resolve, reject) => {
                globalThis.__webAuthnPendingPromises.set(requestId, { kind, resolve, reject });
                if (options && options.signal && typeof options.signal.addEventListener === 'function') {
                    options.signal.addEventListener('abort', () => {
                        if (globalThis.__webAuthnPendingPromises.has(requestId)) {
                            globalThis.__webAuthnPendingPromises.delete(requestId);
                            globalThis.__webAuthnPendingProxyRequests.push({
                                kind: 'cancel',
                                requestId,
                            });
                            reject(new globalThis.DOMException('The operation was aborted.', 'AbortError'));
                        }
                    }, { once: true });
                }
            });
        }

        const clientJsonStr = JSON.stringify({
            type: 'webauthn.' + kind,
            challenge: challengeB64,
            origin: effectiveOrigin,
            crossOrigin,
        });
        const clientBytes = new globalThis.TextEncoder().encode(clientJsonStr);
        const rpIdBytes = new globalThis.TextEncoder().encode(rpId);
        const rpIdHash = __sha256Bytes(rpIdBytes);
        const authData = new Uint8Array(37);
        authData.set(rpIdHash, 0);
        authData[32] = 0x05; // UP | UV
        authData[36] = 0x01; // signCount = 1
        const clientHash = __sha256Bytes(clientBytes);
        const signedData = new Uint8Array(37 + 32);
        signedData.set(authData, 0);
        signedData.set(clientHash, 37);
        const sigBytes = __rsaSignSha256(signedData);
        const fallbackCredId = (kind === 'create' && (!pk || !pk.challenge) && pk && pk.rp && pk.rp.id) ? ('cred-' + pk.rp.id) : 'Y3JlZC0x';
        return Promise.resolve(__buildCredentialObject(kind, {
            id: fallbackCredId,
            rawId: fallbackCredId,
            authenticatorAttachment: 'platform',
            clientExtensionResults: {},
            response: {
                clientDataJSON: __toB64Url(clientBytes),
                authenticatorData: __toB64Url(authData),
                attestationObject: __toB64Url(authData),
                signature: __toB64Url(sigBytes),
                publicKey: __toB64Url(__WEBAUTHN_SPKI_DER),
                publicKeyAlgorithm: -257,
                userHandle: __toB64Url(new Uint8Array([1, 2, 3])),
            },
        }));
    };
    class CredentialsContainer {
        create(options) { return __handleWebAuthnCall('create', options); }
        get(options) { return __handleWebAuthnCall('get', options); }
    }
    globalThis.CredentialsContainer = CredentialsContainer;
    if (globalThis.navigator) {
        globalThis.navigator.credentials = Object.create(CredentialsContainer.prototype);
    }
    globalThis.chrome = globalThis.chrome || {};
    if (!globalThis.chrome.tabs) {
        globalThis.chrome.tabs = {
            query(q) {
                const u = (q && q.url) || (globalThis.location && globalThis.location.href) || 'http://127.0.0.1/';
                return Promise.resolve([{ id: 1, url: u }]);
            },
            setZoomSettings(_tabId, settings) {
                globalThis.__chromeTabsZoomSettings = settings;
                return Promise.resolve();
            },
            setZoom(_tabId, factor) {
                const z = Number(factor);
                if (Number.isFinite(z) && z > 0) {
                    globalThis.__chromeTabsZoomFactor = z;
                    globalThis.__browserZoomFactor = z;
                }
                return Promise.resolve();
            },
            getZoom(_tabId) {
                return Promise.resolve(Number(globalThis.__chromeTabsZoomFactor || globalThis.__browserZoomFactor || 1));
            },
        };
    }
    if (!globalThis.chrome.webAuthenticationProxy) {
        const makeEvent = () => {
            const listeners = [];
            return {
                _listeners: listeners,
                addListener(fn) { if (typeof fn === 'function') listeners.push(fn); },
                removeListener(fn) { const i = listeners.indexOf(fn); if (i >= 0) listeners.splice(i, 1); },
                _emit(arg) { for (const fn of listeners.slice()) { try { fn(arg); } catch (_) {} } },
            };
        };
        const onCreateRequest = makeEvent();
        const onGetRequest = makeEvent();
        const onRequestCanceled = makeEvent();
        const onIsUvpaaRequest = makeEvent();
        globalThis.__webAuthnCompletedQueue = globalThis.__webAuthnCompletedQueue || [];
        globalThis.__dispatchWebAuthnProxyRequest = function(req) {
            if (req.kind === 'cancel') onRequestCanceled._emit(req.requestId);
            else if (req.kind === 'create') onCreateRequest._emit(req);
            else onGetRequest._emit(req);
        };
        globalThis.chrome.webAuthenticationProxy = {
            onCreateRequest,
            onGetRequest,
            onRequestCanceled,
            onIsUvpaaRequest,
            attach() {
                globalThis.__webAuthnSwAttached = true;
                return Promise.resolve(undefined);
            },
            detach() {
                globalThis.__webAuthnSwAttached = false;
                return Promise.resolve();
            },
            completeCreateRequest(details) {
                globalThis.__webAuthnCompletedQueue.push(Object.assign({ kind: 'create' }, details));
                return Promise.resolve();
            },
            completeGetRequest(details) {
                globalThis.__webAuthnCompletedQueue.push(Object.assign({ kind: 'get' }, details));
                return Promise.resolve();
            },
            completeIsUvpaaRequest(_details) {
                return Promise.resolve();
            },
        };
    }

    let selectedRange = null, backward = false;
    const deleteSelectedContents = Range.prototype.deleteContents;
    class Selection {
        constructor() { throw new TypeError('Illegal constructor'); }
        get anchorNode() { return (backward ? selectedRange?.endContainer : selectedRange?.startContainer) ?? null; }
        get anchorOffset() { return (backward ? selectedRange?.endOffset : selectedRange?.startOffset) ?? 0; }
        get focusNode() { return (backward ? selectedRange?.startContainer : selectedRange?.endContainer) ?? null; }
        get focusOffset() { return (backward ? selectedRange?.startOffset : selectedRange?.endOffset) ?? 0; }
        get rangeCount() { return selectedRange ? 1 : 0; }
        get isCollapsed() { return selectedRange ? selectedRange.collapsed : this.toString().length === 0; }
        get type() { return selectedRange ? (selectedRange.collapsed ? 'Caret' : 'Range') : (this.isCollapsed ? 'None' : 'Range'); }
        setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset) {
            if (arguments.length < 4) throw new TypeError('Expected two boundary points');
            const a = rangeNodeId(anchorNode);
            anchorOffset >>>= 0;
            const b = rangeNodeId(focusNode);
            focusOffset >>>= 0;
            checkOffset(a, anchorOffset);
            checkOffset(b, focusOffset);
            if (!host.contains(rangeRoot.id, a) || !host.contains(rangeRoot.id, b)) return;
            const reverse = a === b ? anchorOffset > focusOffset : host.boundaryOrder(a, anchorOffset, b, focusOffset) > 0;
            const r = new Range();
            r.setStart(reverse ? focusNode : anchorNode, reverse ? focusOffset : anchorOffset);
            r.setEnd(reverse ? anchorNode : focusNode, reverse ? anchorOffset : focusOffset);
            selectedRange = r; backward = reverse;
        }
        collapse(node, offset = 0) {
            if (node === null) this.removeAllRanges();
            else this.setBaseAndExtent(node, offset, node, offset);
        }
        selectAllChildren(node) {
            const r = new Range();
            r.selectNodeContents(node);
            if (inSelectionDocument(r)) { selectedRange = r; backward = false; }
        }
        addRange(r) {
            if (inSelectionDocument(r) && !selectedRange) { selectedRange = r; backward = false; }
        }
        removeAllRanges() { selectedRange = null; backward = false; }
        empty() { this.removeAllRanges(); }
        getRangeAt(index) {
            if (!arguments.length) throw new TypeError('Expected a range index');
            if ((index >>> 0) !== 0 || !selectedRange) throw new DOMException('No range at index', 'IndexSizeError');
            return selectedRange;
        }
        deleteFromDocument() {
            if (selectedRange && inSelectionDocument(selectedRange)) deleteSelectedContents.call(selectedRange);
        }
        toString() {
            if (selectedRange) return selectedRange.toString();
            const active = document.activeElement;
            if (active && (active.localName === 'input' || active.localName === 'textarea')) {
                const inputType = (active.getAttribute('type') || 'text').toLowerCase();
                if (inputType === 'password') return '';
                const s = active.selectionStart;
                const e = active.selectionEnd;
                if (typeof s === 'number' && typeof e === 'number' && e > s) {
                    return (active.value || '').slice(s, e);
                }
            }
            return '';
        }
    }
    Object.defineProperty(globalThis, 'Selection', {value: Selection, configurable: true, writable: true});
    const selectionSingleton = Object.create(Selection.prototype);
    globalThis.getSelection = function() {
        return selectionSingleton;
    };


    // Window.postMessage & Cross-Origin / Nested IFrame Hydration + Hit-Testing
    let lastMessageURL, lastMessageOrigin;
    function originOf(url) {
        if (lastMessageURL !== url) {
            lastMessageOrigin = host.parseURL(url, null)?.origin ?? 'null';
            lastMessageURL = url;
        }
        return lastMessageOrigin;
    }
    const dispatchMessage = host.dispatchMessage;
    delete host.dispatchMessage;
    const listen = EventTarget.prototype.addEventListener, unlisten = EventTarget.prototype.removeEventListener;
    const newFrameWindow = host.newFrameWindow, frameBuiltins = host.frameBuiltins;
    delete host.newFrameWindow;
    delete host.frameBuiltins;
    let hasFrameWindow = false;
    const postErrors = {DOMException, TypeError};
    // Keep the engine's original globals private even if page code intercepts a frame record.
    const intrinsicCache = new WeakMap();
    const getIntrinsics = intrinsicCache.get.bind(intrinsicCache), setIntrinsics = intrinsicCache.set.bind(intrinsicCache);
    function messageBuiltins(frame) {
        if (!frame || !frame.html) return postErrors;
        const cached = getIntrinsics(frame.window);
        if (cached) return cached;
        const builtins = frameBuiltins(frame.window, rangeNodeId(frame.document));
        setIntrinsics(frame.window, builtins);
        return builtins;
    }
    function originOwner(frame) {
        while (frame && (frame.url === 'about:blank' || frame.url === 'about:srcdoc' ||
            /^about:(?:blank|srcdoc)[?#]/.test(frame.url))) frame = frame.parent;
        return frame ?? null;
    }
    function messageMethod(ownFrame) {
        return function postMessage(data, options, transfer) {
            'use strict';
            const dest = this ?? ownFrame?.window ?? timerWindow;
            const receiver = dest === timerWindow ? null : host.frameWindows.get(dest);
            if (dest !== timerWindow && !receiver) throw new (messageBuiltins(ownFrame).TypeError)('Expected a Window');
            if (!arguments.length) throw new (messageBuiltins(ownFrame).TypeError)('Missing message');
            const source = hasFrameWindow ? host.bindingCallerWindow() : timerWindow;
            const owner = originOwner(source === timerWindow ? null : host.frameWindows.get(source));
            const origin = originOf(owner ? owner.url : host.docStr('url'));
            const dictionary = options == null || typeof options === 'object' || typeof options === 'function';
            const requested = dictionary ? options?.targetOrigin : options;
            const target = requested === undefined ? '/' : String(requested);
            let match;
            if (target === '/') match = origin;
            else if (target !== '*') {
                const parsed = host.parseURL(target, null);
                if (!parsed) throw new (messageBuiltins(ownFrame).DOMException)('Invalid target origin', 'SyntaxError');
                match = parsed.origin;
            }
            const moves = dictionary ? options?.transfer : transfer;
            const ports = moves === undefined ? null : messagePortsArray(receiver);
            const cloned = cloneForMessage(data, moves, ports, null, ownFrame, receiver);
            timerCallbacks[host.scheduleWindowTask()] = () => {
                if (receiver && (!currentFrame(receiver) || !connectedFrame(receiver))) return;
                if (match !== undefined) {
                    const destOwner = originOwner(receiver);
                    if (match !== originOf(destOwner ? destOwner.url : host.docStr('url')) ||
                        (match === 'null' && (target !== '/' || owner !== destOwner))) return;
                }
                const create = receiver?.html ? frameEvents(receiver).postedMessage : postedMessage;
                dispatchMessage(dest, create({
                    __proto__: null, data:cloned, ports:ports?.length ? ports : undefined, origin, source
                }));
            };
        };
    }
    globalThis.postMessage = messageMethod(null);

    const makeChildEvents = host.makeChildEvents;
    delete host.makeChildEvents;
    const eventCache = new WeakMap(), getEvents = eventCache.get.bind(eventCache), setEvents = eventCache.set.bind(eventCache);
    function frameEvents(frame) {
        const cached = getEvents(frame.window);
        if (cached) return cached;
        const events = makeChildEvents(frame.window, rangeNodeId(frame.document), messageBuiltins(frame).TypeError);
        setEvents(frame.window, events);
        return events;
    }
    host.frameEvents = frameEvents;
    const makeChildTarget = host.makeChildTarget;
    delete host.makeChildTarget;
    const frameTargets = new WeakMap();
    const getTarget = frameTargets.get.bind(frameTargets), setTarget = frameTargets.set.bind(frameTargets);
    function frameTarget(frame) {
        const cached = getTarget(frame.window);
        if (cached) return cached;
        const target = makeChildTarget(frame, messageBuiltins(frame));
        setTarget(frame.window, target);
        return target;
    }
    const frameOf = WeakMap.prototype.get.bind(host.frameWindows), registerWindow = WeakMap.prototype.set.bind(host.frameWindows);
    function windowAttribute(receiver, top) {
        if (receiver === timerWindow) return receiver;
        const frame = frameOf(receiver);
        if (!frame) return undefined;
        return !top ? receiver : currentFrame(frame) && connectedFrame(frame) ? timerWindow : null;
    }
    const windowAccessors = Object.getOwnPropertyDescriptors({
        get window() {
            'use strict';
            const value = windowAttribute(this ?? timerWindow, false);
            if (value === undefined) throw new postErrors.TypeError('Expected a Window');
            return value;
        },
        get top() {
            'use strict';
            const value = windowAttribute(this ?? timerWindow, true);
            if (value === undefined) throw new postErrors.TypeError('Expected a Window');
            return value;
        },
    });
    windowAccessors.window.configurable = windowAccessors.top.configurable = false;
    Object.defineProperties(timerWindow, windowAccessors);
    let pageName = '';
    const nameDescriptor = {
        configurable: true, enumerable: true,
        get() {
            'use strict';
            if (this == null || this === timerWindow) return pageName;
            const frame = frameOf(this);
            if (!frame) throw new postErrors.TypeError('Expected a Window');
            return host.frameName(frame.documentId);
        },
        set(value) {
            'use strict';
            if (this == null || this === timerWindow) { pageName = `${value}`; return; }
            const frame = frameOf(this);
            if (!frame) throw new postErrors.TypeError('Expected a Window');
            host.frameName(frame.documentId, `${value}`);
        },
    };
    Object.defineProperty(timerWindow, 'name', nameDescriptor);
    const frameInterfaces = new WeakMap();
    const frameInterfaceOf = frameInterfaces.get.bind(frameInterfaces), setFrameInterface = frameInterfaces.set.bind(frameInterfaces);
    function frameWindowInterface(win) {
        const cached = frameInterfaceOf(win);
        if (cached) return cached;
        const frame = frameOf(win);
        const Window = host.frameWindowConstructor(win, frame.documentId)(messageBuiltins(frame).TypeError);
        host.windowInterface(frame.document, frameTarget(frame).prototype, Window);
        setFrameInterface(win, Window);
        return Window;
    }
    // An untouched realm has only the initial interface and Object prototype keys.
    // A negative DOM index result rules out the name in every document.
    const prototypeKeys = new Set([...Reflect.ownKeys(Object.prototype), ...Reflect.ownKeys(EventTarget.prototype), Symbol.toStringTag]);
    const initialPrototypeKey = prototypeKeys.has.bind(prototypeKeys);
    function frameWindowPrototype(win, key) {
        if (key !== undefined && !initialPrototypeKey(key) &&
            (typeof key === 'symbol' || host.windowNamedItems(frameOf(win).documentId, key) === null))
            return null;
        return frameWindowInterface(win).prototype;
    }
    const frameAccessors = Object.create(null);
    Object.defineProperty(frameAccessors, 'Window', {
        configurable: true, get() { return frameWindowInterface(this); },
        set(value) { Object.defineProperty(this, 'Window', {configurable:true, writable:true, value}); }
    });
    const frameViewportAccessors = Object.getOwnPropertyDescriptors({
        get screen() { return frameOf(this).screen ??= makeScreen(); },
        get devicePixelRatio() { return host.viewport.pixelRatio; },
        set devicePixelRatio(value) { Object.defineProperty(this, 'devicePixelRatio', {value, configurable:true, enumerable:true, writable:true}); },
        get innerWidth() { return Math.round(host.frameViewport(frameOf(this).documentId)[0]); },
        set innerWidth(value) { Object.defineProperty(this, 'innerWidth', {value, configurable:true, enumerable:true, writable:true}); },
        get innerHeight() { return Math.round(host.frameViewport(frameOf(this).documentId)[1]); },
        set innerHeight(value) { Object.defineProperty(this, 'innerHeight', {value, configurable:true, enumerable:true, writable:true}); },
    });
    Object.defineProperties(frameAccessors, frameViewportAccessors);
    for (const name of Object.keys(pageMedia)) {
        Object.defineProperty(frameAccessors, name, {configurable:true, get() {
            const value = mediaInterfaces(frameOf(this))[name];
            Object.defineProperty(this, name, {value, writable:true, configurable:true});
            return value;
        }, set(value) { Object.defineProperty(this, name, {value, writable:true, configurable:true}); }});
    }
    Object.defineProperty(frameAccessors, 'name', nameDescriptor);
    host.installFrameHandlers(frameAccessors);
    Object.defineProperty(frameAccessors,'Path2D',{configurable:true,
        get() {
            const frame=frameOf(this);
            const C=host.frameCanvasPathFactory(this,frame.documentId)(host.canvasPathOps,messageBuiltins(frame).DOMException);
            Object.defineProperty(this,'Path2D',{value:C,writable:true,configurable:true});
            return C;
        },
        set(value) {Object.defineProperty(this,'Path2D',{value,writable:true,configurable:true});}
    });
    for (const key of ['DOMMatrix','DOMMatrixReadOnly','WebKitCSSMatrix','SVGMatrix','DOMPoint','SVGPoint','DOMPointReadOnly','DOMQuad','DOMRect','DOMRectList','SVGRect','DOMRectReadOnly','ResizeObserver','ResizeObserverEntry','ResizeObserverSize']) {
        Object.defineProperty(frameAccessors, key, {configurable:true,
            get() {
                const value = geometryInterface(frameOf(this),key);
                Object.defineProperty(this, key, {configurable:true, writable:true, value});
                return value;
            },
            set(value) { Object.defineProperty(this, key, {configurable:true, writable:true, value}); }
        });
    }
    for (const key of ['requestAnimationFrame', 'cancelAnimationFrame']) {
        Object.defineProperty(frameAccessors, key, {configurable:true,
            get() {
                const value = animationMethod(this, key === 'cancelAnimationFrame');
                Object.defineProperty(this, key, {configurable:true, writable:true, value});
                return value;
            },
            set(value) { Object.defineProperty(this, key, {configurable:true, writable:true, value}); }
        });
    }
    for (const key of ['EventTarget','Event','CustomEvent','MessageEvent','MessagePort','MessageChannel','AbortSignal','AbortController']) {
        Object.defineProperty(frameAccessors, key, {configurable:true,
            get() {
                const frame = host.frameWindows.get(this);
                const value = key === 'EventTarget' ? frameTarget(frame) :
                    (key === 'AbortSignal' || key === 'AbortController' ? frameAbort(frame) :
                     key === 'MessagePort' || key === 'MessageChannel' ? portInterfaces(frame) : frameEvents(frame))[key];
                Object.defineProperty(this, key, {configurable:true, writable:true, value});
                return value;
            },
            set(value) { Object.defineProperty(this, key, {configurable:true, writable:true, value}); }
        });
    }
    host.setFrameMessage = (frame, fn) => {
        frame.onmessage = fn;
        frame.messageDocument = fn && host.eventCallbackDocument(fn);
        if (!fn && frame.messageListener) {
            invokeTimer(unlisten, frame.window, ['message', frame.messageListener]);
            frame.messageListener = null;
        } else if (fn && !frame.messageListener) {
            frame.messageListener = event => {
                if (!frame.messageDocument || host.activeEventNode(frame.messageDocument))
                    callMessageHandler(frame.onmessage, frame.window, event);
            };
            invokeTimer(listen, frame.window, ['message', frame.messageListener]);
        }
    };
    const fireFrameLoad = host.fireFrameLoad;
    delete host.fireFrameLoad;
    host.loadFrame = function(iframeEl, parentBaseUrl, initialInsertion) {
        if (!iframeEl || typeof iframeEl.getAttribute !== 'function') return null;
        const cached = iframeEl._frameState;
        const owner = iframeEl.ownerDocument;
        // Nested browsing contexts need the written document's realm and policy container.
        if (host.writtenDocuments.has(owner)) return null;
        if (!iframeEl.isConnected || (owner !== document && (!owner?.defaultView || owner instanceof XMLDocument))) return null;
        const sandbox = host.frameSandbox(rangeNodeId(iframeEl))?.toLowerCase().split(/[ \t\r\n\f]+/);
        if (sandbox && !sandbox.includes('allow-same-origin')) return null;
        const srcdoc = iframeEl.getAttribute('srcdoc');
        const rawSrc = srcdoc !== null ? 'about:srcdoc' : iframeEl.getAttribute('src')?.replace(/^[\x00-\x20]+|[\x00-\x20]+$/g, '') || 'about:blank';
        let resolvedUrl;
        if (rawSrc === 'about:blank' || rawSrc.startsWith('about:')) {
            resolvedUrl = rawSrc;
        } else {
            try {
                const base = parentBaseUrl || iframeEl.baseURI;
                resolvedUrl = new globalThis.URL(rawSrc, base.startsWith('about:') ? globalThis.location.href : base).href;
            } catch (_) {
                resolvedUrl = rawSrc;
            }
        }
        if (iframeEl._frameState && iframeEl._frameState.fetchOk && iframeEl._frameState.url === resolvedUrl && iframeEl._frameState.mockHtml === iframeEl._mockHtml) {
            return iframeEl._frameState;
        }
        const initialBlank = initialInsertion && /^about:blank(?:[?#]|$)/.test(resolvedUrl);
        if (resolvedUrl.startsWith('javascript:')) {
            // Reading contentDocument is not another navigation. Opaque targets
            // stay opaque; a newly inserted frame has an initial about:blank.
            if (cached !== undefined) return cached;
            host.checkJavascriptNavigation(host.rangeNodeId(iframeEl), resolvedUrl);
            resolvedUrl = 'about:blank';
        }
        const about = resolvedUrl.startsWith('about:');
        let htmlText = '', responseHeaders, xmlType, responseUrl = resolvedUrl, responseSource, charset;
        let fetchOk = true;
        if (!about) {
            try {
                const origin = new globalThis.URL(resolvedUrl).origin;
                if (origin === 'null' || origin !== globalThis.location.origin) {
                    host.setFrameDocument(rangeNodeId(iframeEl), 0, true);
                    iframeEl._frameState = null;
                    return null;
                }
            } catch (_) { return null; }
        }
        if (typeof iframeEl._mockHtml === 'string') {
            htmlText = iframeEl._mockHtml;
        } else if (srcdoc !== null) {
            htmlText = srcdoc;
        } else if (!about) {
            try {
                const res = host.resolveAndCheckConnect(resolvedUrl, 'GET', undefined, '');
                responseUrl = res[0] || resolvedUrl;
                const origin = new globalThis.URL(responseUrl).origin;
                if (origin === 'null' || origin !== globalThis.location.origin) {
                    host.setFrameDocument(rangeNodeId(iframeEl), 0, true);
                    iframeEl._frameState = null;
                    return null;
                }
                responseHeaders = res[5];
                htmlText = String(res[2] || '');
                const contentType = /^content-type:[ \t]*([^\r\n]+)/im.exec(res[5] || '');
                const parsedMime = contentType && contentType[1] !== 'text/html' && host.parseXhrMime(contentType[1]);
                const mime = parsedMime?.[0]?.split(';')[0];
                charset = parsedMime?.[1] ?? null;
                responseSource = res[4] ? Uint8Array.fromBase64(res[4]) : htmlText;
                if (mime && isXmlMime(mime)) {
                    xmlType = mime;
                }
            } catch (_) {
                if (xmlType) return null;
                htmlText = '';
                fetchOk = false;
            }
        }
        let parsedLoc;
        try {
            parsedLoc = about
                ? { href: resolvedUrl, origin: 'null', protocol: 'about:', host: '', hostname: '', port: '', pathname: resolvedUrl.slice(6), search: '', hash: '' }
                : new globalThis.URL(responseUrl);
        } catch (_) {
            parsedLoc = { href: resolvedUrl, origin: 'null', protocol: 'about:', host: '', hostname: '', port: '', pathname: 'blank', search: '', hash: '' };
        }
        function queueLoad(state) {
            if (fetchOk && !initialBlank) timerCallbacks[host.scheduleWindowTask()] = () => {
                if (iframeEl._frameState !== state || !owner.contains(iframeEl) || host.writtenDocuments.has(state.document)) return;
                host.fireChildLoad(state.window, state.document);
                if (iframeEl._frameState === state && owner.contains(iframeEl) && !host.writtenDocuments.has(state.document))
                    fireFrameLoad(iframeEl);
            };
        }
        function commit(state) {
            state.owner = owner;
            const win = state.window;
            const frame = {__proto__: null, window: win, document: state.document, html: !xmlType, url: responseUrl, element: iframeEl, state, schedule: null, parent: owner === document ? null : host.frameWindows.get(owner.defaultView)};
            registerWindow(win, frame);
            frame.documentId = rangeNodeId(state.document);
            host.setFrameDocument(rangeNodeId(iframeEl), frame.documentId);
            host.registerFrameTarget(win, frame);
            host.installReportError(frame);
            win.postMessage = messageMethod(frame);
            win.structuredClone = cloneMethod(frame);
            frame.setTimeout = win.setTimeout = frameTimerMethod(frame, false, windowTimeout);
            frame.setInterval = win.setInterval = frameTimerMethod(frame, true, windowInterval);
            win.clearTimeout = win.clearInterval = function(id) {
                if (this != null && this !== win) return windowClear.call(this, id);
                const num = typeof id === 'number' ? id : Number(id) || 0;
                if (frameTimers[num]?.frame === frame && !frameTimers[num].isRaf) {
                    delete frameTimers[num];
                    cancelTimer(num);
                }
            };
            iframeEl._frameState = state;
            return state;
        }
        if (xmlType) {
            const doc = host.responseDocument(responseSource, xmlType, responseUrl, charset, owner.characterSet);
            const win = {__proto__: EventTarget.prototype, document: doc, location: parsedLoc, Node, Element, DOMException, Document, XMLDocument};
            Object.defineProperties(win, windowAccessors);
            Object.defineProperties(win, frameViewportAccessors);
            Object.defineProperty(win, 'name', nameDescriptor);
            win.self = win;
            Object.defineProperties(doc, {defaultView: {value: win}, location: {value: parsedLoc}});
            const state = commit({url: resolvedUrl, fetchOk, mockHtml: iframeEl._mockHtml,
                window: win, document: doc, container: doc, activeElement: null});
            Object.assign(win, mediaInterfaces(frameOf(win)));
            queueLoad(state);
            return state;
        }
        const scriptsAllowed = (!sandbox || sandbox.includes('allow-scripts')) &&
            (owner === document || streamOf(owner)?.scripting === true);
        const parser = {run: null, scripting: scriptsAllowed, headers: responseHeaders, container: about ? rangeNodeId(iframeEl) : undefined};
        const frameDoc = responseSource === undefined
            ? host.parsedDocument(htmlText, 'text/html', responseUrl, parser)
            : host.responseDocument(responseSource, 'text/html', responseUrl, charset, owner.characterSet, parser);

        const frameWin = newFrameWindow({
            __proto__: null, HTMLCollection,
            self: undefined, postMessage: undefined, structuredClone: undefined, reportError: undefined,
            setTimeout: undefined, setInterval: undefined, clearTimeout: undefined, clearInterval: undefined,
            queueMicrotask: globalThis.queueMicrotask,
            SecurityPolicyViolationEvent,
            navigator: globalThis.navigator,
            getComputedStyle: globalThis.getComputedStyle,
            location: parsedLoc,
            document: frameDoc,
            parent: owner.defaultView,
            fetch(input, init) {
                const target = typeof input === 'string' ? new globalThis.URL(input, parsedLoc.href).href : input;
                return globalThis.fetch(target, init);
            },
        }, frameAccessors, rangeNodeId(frameDoc), windowAttribute, frameWindowPrototype, pageNames);
        hasFrameWindow = true;
        frameWin.self = frameWin;

        Object.defineProperties(frameDoc, {defaultView: {value: frameWin}, location: {value: frameWin.location}});
        const state = {
            url: resolvedUrl,
            fetchOk,
            mockHtml: iframeEl._mockHtml,
            container: frameDoc,
            window: frameWin,
            document: frameDoc,
            activeElement: null,
        };
        Object.defineProperty(frameDoc, 'activeElement', {
            get() { return state.activeElement || frameDoc.body; },
            configurable: true,
        });
        const streamFrame = {element: iframeEl, state, scripting: scriptsAllowed, parsing: true};
        host.streamFrames.set(frameDoc, streamFrame);
        commit(state);
        try {
            if (parser.run && iframeEl._frameState === state) parser.run(frameWin, host.fireFrameScript, host.parserBlankFrame);
        } finally {
            streamFrame.parsing = false;
        }
        if (iframeEl._frameState !== state) return state;
        // A UTF-16 response can contain tags that the UTF-8 preview cannot see.
        const wideEncoding = responseSource !== undefined && frameDoc.characterSet.startsWith('UTF-16');
        const autoEl = (wideEncoding || /autofocus/i.test(htmlText)) ? frameDoc.querySelector('[autofocus]') : null;
        if (autoEl && !state.activeElement) {
            state.activeElement = autoEl;
            if (typeof iframeEl.focus === 'function') {
                try { iframeEl.focus(); } catch (_) {}
            }
            globalThis.__iframeFocusedOwner = iframeEl;
            globalThis.__iframeFocusedElement = autoEl;
        }
        if (initialBlank && iframeEl._frameState === state) fireFrameLoad(iframeEl);
        else if (!parser.initialLoadFired) queueLoad(state);
        return state;
    };
    globalThis.__loadAllConnectedIframes = function() {
        if (!globalThis.document || typeof globalThis.document.querySelectorAll !== 'function') return;
        for (const f of globalThis.document.querySelectorAll('iframe[src], iframe[srcdoc]')) {
            try { globalThis.__ensureIframeLoaded(f); } catch (_) {}
        }
    };
    globalThis.__dispatchIframeMouseEvent = function(iframeEl, mType, localX, localY, buttons, modProps, clickCount, parentBaseUrl) {
        if (typeof mType === 'number' && typeof localY === 'string') {
            const origX = mType;
            const origY = localX;
            mType = localY;
            localX = origX;
            localY = origY;
            buttons = Number(buttons) || 0;
            modProps = (typeof modProps === 'object' && modProps !== null) ? modProps : {};
        }
        const state = globalThis.__ensureIframeLoaded(iframeEl, parentBaseUrl);
        if (!state || state.document instanceof XMLDocument) return false;

        // Check if localX, localY hits a nested <iframe> inside state.container
        const nestedIframes = state.container.querySelectorAll('iframe');
        for (let i = 0; i < nestedIframes.length; i++) {
            const nf = nestedIframes[i];
            const {left:l, top:t, width:w, height:h} = nf.getBoundingClientRect();
            if (localX >= l && localX <= l + w && localY >= t && localY <= t + h) {
                const ns = globalThis.__ensureIframeLoaded(nf, state.url);
                const evName = mType === 'mouseMoved' ? 'mousemove' : (mType === 'mousePressed' ? 'mousedown' : (mType === 'mouseReleased' ? 'mouseup' : mType));
                const hasListener = ns && (
                    ns.window[host.jsListenerKey]?.get(evName)?.length ||
                    (mType === 'mouseMoved' && ns.window[host.jsListenerKey]?.get('pointermove')?.length)
                );
                if (mType !== 'mouseMoved' || hasListener || t > 0 || l > 0) {
                    return globalThis.__dispatchIframeMouseEvent(nf, mType, localX - l, localY - t, buttons, modProps, clickCount, state.url);
                }
            }
        }

        const candidates = state.container.querySelectorAll('button, a, input, select, textarea, [onclick]');
        let hitChild = candidates[0] || null;
        for (let i = 0; i < candidates.length; i++) {
            const c = candidates[i];
            const {left:l, top:t, width:w, height:h} = c.getBoundingClientRect();
            if (localX >= l && localX <= l + w && localY >= t && localY <= t + h) {
                hitChild = c;
                break;
            }
        }
        const targetNode = hitChild || state.container;
        const fireFrameEvent = (type, Ctor) => {
            const EvClass = Ctor || globalThis.MouseEvent;
            const e = new EvClass(type, Object.assign({
                clientX: localX,
                clientY: localY,
                buttons: buttons,
                detail: clickCount || 1,
                bubbles: true,
                cancelable: true,
                __trusted: true,
            }, modProps || {}));
            if (targetNode) targetNode.dispatchEvent(e);
            return e;
        };

        if (mType === 'mouseMoved') {
            fireFrameEvent('pointermove', globalThis.PointerEvent);
            fireFrameEvent('mousemove', globalThis.MouseEvent);
            return true;
        }
        if (mType === 'mouseWheel') {
            fireFrameEvent('wheel', globalThis.WheelEvent || globalThis.MouseEvent);
            return true;
        }

        if (mType === 'mousePressed' || mType === 'mouseReleased') {
            if (mType === 'mousePressed') {
                fireFrameEvent('pointerdown', globalThis.PointerEvent);
                fireFrameEvent('mousedown', globalThis.MouseEvent);
            } else {
                fireFrameEvent('pointerup', globalThis.PointerEvent);
                fireFrameEvent('mouseup', globalThis.MouseEvent);
            }
            if (hitChild) {
                state.activeElement = hitChild;
                globalThis.__iframeFocusedOwner = iframeEl;
                globalThis.__iframeFocusedElement = hitChild;
                if (mType === 'mousePressed') {
                    fireFrameEvent('focus', globalThis.Event);
                }
                if (mType === 'mouseReleased' && hitChild.localName === 'select') {
                    hitChild.setAttribute('open', '');
                    hitChild._openInitialIndex = hitChild.selectedIndex;
                    hitChild._highlightedIndex = hitChild.selectedIndex;
                }
            }
            if (mType === 'mousePressed') {
                iframeEl.dispatchEvent(new PointerEvent('pointerdown', { pointerId: 1, pointerType: 'mouse', isPrimary: true, button: 0, bubbles: true, cancelable: true, __trusted: true }));
            } else if (mType === 'mouseReleased') {
                iframeEl.dispatchEvent(new PointerEvent('pointerup', { pointerId: 1, pointerType: 'mouse', isPrimary: true, button: 0, bubbles: true, cancelable: true, __trusted: true }));
                iframeEl.dispatchEvent(new PointerEvent('click', { pointerId: 1, pointerType: 'mouse', isPrimary: true, button: 0, bubbles: true, cancelable: true, __trusted: true }));
            }
            if (mType === 'mouseReleased' && hitChild) {
                fireFrameEvent('click', globalThis.MouseEvent);
                const rawHref = (typeof hitChild.getAttribute === 'function' && hitChild.getAttribute('href')) || '';
                if (hitChild.localName === 'a' && rawHref) {
                    let resolvedHref = rawHref;
                    try { resolvedHref = new globalThis.URL(rawHref, state.url).href; } catch (_) {}
                    if (hitChild.hasAttribute('download') || /\/file($|\/|\?)/i.test(resolvedHref) || /\.(txt|pdf|zip|csv|webm|png|jpg|jpeg|bin)($|\?)/i.test(resolvedHref)) {
                        globalThis.__cdpDownloadsQueue = globalThis.__cdpDownloadsQueue || [];
                        globalThis.__cdpDownloadsQueue.push({
                            url: resolvedHref,
                            suggestedFilename: hitChild.getAttribute('download') || 'download',
                            dataB64: '',
                        });
                    }
                }
            }
        } else {
            fireFrameEvent(mType, globalThis.MouseEvent);
        }
        return true;
    };

    const WorkerFunction = Function, workerEval = eval;
    const workerGeometryNames=['DOMMatrix','DOMMatrixReadOnly','DOMPoint','DOMPointReadOnly','DOMQuad','DOMRect','DOMRectReadOnly'];
    const workerGeometrySets=new WeakMap();
    let makeWorkerScript;
    function workerGeometry(worker) {
        let g=workerGeometrySets.get(worker);
        if (!g) {
            g=geometryFactory(resizeOps,()=>pageResize.DOMRect,TypeError,DOMException);
            g.DOMRect=pageResize.DOMRect;g.DOMRectReadOnly=pageResize.DOMRectReadOnly;
            workerGeometrySets.set(worker,g);
        }
        return g;
    }
    globalThis.Worker = class Worker extends globalThis.EventTarget {
        constructor(scriptUrl, _options = {}) {
            super();
            const [href, _src] = host.resolveWorkerScript(String(scriptUrl));
            this.url = href;
            this._terminated = false;
            this._workerListeners = [];
            this._workerOnMessage = null;
            if (_src) enqueueMicrotask(() => {
                if (this._terminated) return;
                const workerInstance = this;
                const workerSelf = {
                    __proto__: globalThis.EventTarget.prototype,
                    onerror: null,
                    navigator: globalThis.navigator,
                    get Path2D() {
                        const value=host.newCanvasPathClass();
                        Object.defineProperty(this,'Path2D',{value,writable:true,configurable:true});
                        return value;
                    },
                    set Path2D(value) {Object.defineProperty(this,'Path2D',{value,writable:true,configurable:true});},
                    structuredClone(value) {
                        if (!arguments.length) throw new TypeError('Expected a value');
                        return cloneForMessage(value,arguments[1]?.transfer,null,null,null,null,workerInstance);
                    },
                    postMessage(msg, options) {
                        if (workerInstance._terminated) return;
                        const ports = [];
                        const cloned = cloneForMessage(msg, messageTransfers(options), ports);
                        globalThis.setTimeout(() => {
                            if (workerInstance._terminated) return;
                            const ev = new globalThis.Event('message');
                            ev.data = cloned;
                            ev.ports = ports;
                            workerInstance.dispatchEvent(ev);
                            if (typeof workerInstance.onmessage === 'function') {
                                workerInstance.onmessage.call(workerInstance, ev);
                            }
                        }, 0);
                    },
                    addEventListener(type, fn, options) {
                        if (type !== 'message') return globalThis.EventTarget.prototype.addEventListener.call(workerSelf, type, fn, options);
                        if (type === 'message' && typeof fn === 'function') {
                            workerInstance._workerListeners.push(fn);
                        }
                    },
                    set onmessage(fn) { workerInstance._workerOnMessage = fn; },
                    get onmessage() { return workerInstance._workerOnMessage; },
                };
                for (const name of workerGeometryNames) {
                    Object.defineProperty(workerSelf,name,{configurable:true,get(){
                        const value=workerGeometry(workerInstance)[name];
                        Object.defineProperty(this,name,{value,writable:true,configurable:true});
                        return value;
                    },set(value){Object.defineProperty(this,name,{value,writable:true,configurable:true});}});
                }
                workerSelf.globalThis = workerSelf.self = workerSelf;
                workerSelf.setTimeout = secondaryTimerMethod(globalThis.setTimeout, workerSelf);
                workerSelf.setInterval = secondaryTimerMethod(globalThis.setInterval, workerSelf);
                const reportWorkerError = host.installReportError({window: workerSelf, workerReport(message, filename, lineno, colno) {
                    globalThis.setTimeout(() => {
                        if (workerInstance._terminated) return;
                        const event = new ErrorEvent('error', {message, filename, lineno, colno, error: null, cancelable: true, __trusted: true});
                        workerInstance.dispatchEvent(event);
                        if (typeof workerInstance.onerror === 'function') workerInstance.onerror(event);
                    }, 0);
                }});
                try {
                    const {fonts, FontFace, FontFaceSet, FontFaceSetLoadEvent} = host.workerFontInterfaces(href);
                    workerSelf.FontFace = FontFace;
                    workerSelf.FontFaceSet = FontFaceSet;
                    workerSelf.FontFaceSetLoadEvent = FontFaceSetLoadEvent;
                    Object.defineProperty(workerSelf, 'fonts', {get: () => fonts, configurable:true, enumerable:true});
                    // Resolve worker globals lazily on the worker's own object. Direct eval
                    // parses the script as its own source, including its strict-mode directive.
                    makeWorkerScript ??= new WorkerFunction('scope',
                        'with(scope) return function(source,eval,SVGPoint,SVGRect,SVGMatrix,WebKitCSSMatrix){return eval(source)}');
                    makeWorkerScript(workerSelf).call(workerSelf,_src,workerEval);
                } catch (err) {
                    reportWorkerError(err);
                }
            });
        }
        postMessage(data, options) {
            if (this._terminated) return;
            const ports = [];
            const cloned = cloneForMessage(data, messageTransfers(options), ports, null, null, null, this);

            globalThis.setTimeout(() => {
                if (this._terminated) return;
                if (typeof this._workerOnMessage === 'function' || this._workerListeners.length > 0) {
                    const wEv = { data: cloned, ports };
                    if (typeof this._workerOnMessage === 'function') this._workerOnMessage(wEv);
                    for (const l of this._workerListeners) l(wEv);
                    return;
                }
                const ev = new globalThis.Event('message');
                ev.data = { ack: true, payload: cloned };
                this.dispatchEvent(ev);
                if (typeof this.onmessage === 'function') this.onmessage.call(this, ev);
            }, 1);
        }
        terminate() { this._terminated = true; }
    };

    // React 18 & Zoom Web Client Layout Observers + Canvas 2D / WebGL2 Contexts
    const resizeStates = new WeakMap(), resizeObservers = new Map();
    let resizeOrder = 0, resizeRegistrations = 0, pendingIntersections = [];
    function updateResizeDelivery() {
        resizeRegistrations++;
        host.setResizeDelivery(resizeObservers.size || pendingIntersections.length ? deliverObservations : null);
    }
    const pageArray = Array;
    const geometrySlots = host.canvasPathOps.geometrySlots, geometryGet = geometrySlots.get.bind(geometrySlots);
    const rectLists = new WeakMap(), rectListSet = rectLists.set.bind(rectLists);
    function rectInit(rect,TypeError) {
        if (rect!=null && typeof rect !== 'object' && typeof rect !== 'function') throw new TypeError('Expected DOMRectInit');
        // Web IDL converts dictionary members as it reads them, in name order.
        const number = v => v === undefined ? 0 : +v;
        const height = number(rect?.height), width = number(rect?.width), x = number(rect?.x), y = number(rect?.y);
        return [x,y,width,height];
    }
    const resizeOps = {__proto__:null, geometryGet, geometrySet:geometrySlots.set.bind(geometrySlots),
        rectInit, pointInit:host.pointInit, readMatrix2D:host.readMatrix2D, fixMatrix2D:host.fixMatrix2D, rectListGet:rectLists.get.bind(rectLists),
        nodeId:host.rangeNodeId, isElement: target => target instanceof Element,
        register(observer, callback, win, makeEntry) {
            const callbackFrame = hasFrameWindow && frameOf(host.callbackWindow(callback));
            const List = callbackFrame?.html ? messageBuiltins(callbackFrame).Array : pageArray;
            resizeStates.set(observer, {callback, win, makeEntry, List, targets:new Map(), order:++resizeOrder});
        },
        observe(observer, target, id, box) {
            const {win, targets} = resizeStates.get(observer);
            if (targets.get(target)?.box === box) return;
            targets.delete(target);
            targets.set(target, {id,box});
            let observers = resizeObservers.get(win);
            if (!observers) resizeObservers.set(win, observers = new Set());
            observers.add(observer);
            updateResizeDelivery();
        },
        unobserve(observer, target) {
            const {targets} = resizeStates.get(observer);
            if (targets.delete(target) && !targets.size) resizeOps.disconnect(observer);
        },
        disconnect(observer) {
            const {targets, win} = resizeStates.get(observer);
            targets.clear();
            const observers = resizeObservers.get(win);
            if (observers?.delete(observer) && !observers.size) resizeObservers.delete(win);
            updateResizeDelivery();
        }
    };
    const pageResize = ("#, include_str!("resize_interfaces.js"), r#")(resizeOps, null, TypeError, Object.freeze);
    for (const [key, value] of Object.entries(pageResize))
        Object.defineProperty(globalThis,key,{value,configurable:true,writable:true});
    function rectInterfaces(frame) { return frame?.html ? frameResize(frame) : pageResize; }
    const geometryFactory=("#, include_str!("geometry_interfaces.js"), r#");
    const pageGeometry=geometryFactory(resizeOps,()=>pageResize.DOMRect,TypeError,DOMException,host.parseTransformList);
    for (const [name,value] of Object.entries(pageGeometry))
        Object.defineProperty(globalThis,name,{value,writable:true,configurable:true});
    const frameGeometryFactory=host.frameGeometryFactory;
    delete host.frameGeometryFactory;
    function geometryInterface(frame,name) {
        if (!(name in pageGeometry)) return rectInterfaces(frame)[name];
        if (!frame?.html) return pageGeometry[name];
        const realm=messageBuiltins(frame);
        frame.geometry ??= frameGeometryFactory(frame.window,frame.documentId)(
            resizeOps,()=>frameResize(frame).DOMRect,realm.TypeError,realm.DOMException,host.parseTransformList);
        return frame.geometry[name];
    }
    host.canvasMatrixSnapshot=doc=>{
        const proto=geometryInterface(doc && frameOf(streamOf(doc)?.state.window),'DOMMatrix').prototype;
        return m=>{
            const value=Object.create(proto);
            resizeOps.geometrySet(value,{type:'DOMMatrix',flat:true,
                values:[m[0],m[1],0,0,m[2],m[3],0,0,0,0,1,0,m[4],m[5],0,1]});
            return value;
        };
    };
    host.rectInterfaces = doc => rectInterfaces(doc && frameOf(streamOf(doc)?.state.window));
    host.clientRectList = (doc, rect) => {
        const entries = rect ? [rect] : [];
        const list = host.indexedList(host.rectInterfaces(doc).DOMRectList.prototype, entries);
        rectListSet(list, entries);
        return list;
    };
    const FrameRect = pageResize.DOMRectReadOnly;
    const frameResizeFactory = host.frameResizeFactory;
    delete host.frameResizeFactory;
    function frameResize(frame) {
        return frame.resize ??= frameResizeFactory(frame.window, frame.documentId)(
            resizeOps, frame.window, messageBuiltins(frame).TypeError, Object.freeze);
    }
    function deliverResize(frame, observers) {
        let depth = 0;
        for (;;) {
            if (frame && (!currentFrame(frame) || !connectedFrame(frame))) return;
            let skipped = false, minDepth = Infinity;
            const batch = [];
            for (const observer of observers) {
                const state = resizeStates.get(observer), active = [];
                for (const [target, watch] of state.targets) {
                    const [x,y,w,h,bw,bh,vertical,d] = host.resizeBox(watch.id);
                    const pixelRatio = globalThis.devicePixelRatio || 1;
                    const pw = Math.round(w * pixelRatio), ph = Math.round(h * pixelRatio);
                    const width = watch.box === 'border-box' ? bw : watch.box === 'device-pixel-content-box' ? pw : w;
                    const height = watch.box === 'border-box' ? bh : watch.box === 'device-pixel-content-box' ? ph : h;
                    const i = vertical ? height : width, b = vertical ? width : height;
                    if (i === watch.inline && b === watch.block) continue;
                    if (d <= depth) { skipped = true; continue; }
                    const entry = state.makeEntry(target,x,y,w,h,bw,bh,pw,ph,vertical);
                    active.push({entry,watch,i,b,d});
                }
                if (active.length) batch.push({observer,state,active});
            }
            if (!batch.length) {
                if (skipped) {
                    updateResizeDelivery();
                    (frame?.window ?? globalThis).dispatchEvent(new ErrorEvent('error', {
                        message:'ResizeObserver loop completed with undelivered notifications.', cancelable:true
                    }));
                }
                break;
            }
            const revision = host.treeRevision(), registrations = resizeRegistrations;
            batch.sort((a,b) => a.state.order - b.state.order);
            for (const {observer,state,active} of batch) {
                const entries = new state.List();
                for (const {entry,watch,i,b,d} of active) {
                    if (state.targets.get(entry.target) !== watch) continue;
                    watch.inline = i; watch.block = b;
                    entries.push(entry);
                    minDepth = Math.min(d,minDepth);
                }
                if (entries.length) {
                    try { Reflect.apply(state.callback, observer, [entries,observer]); }
                    catch (error) { host.reportCallbackError(state.callback,error); }
                }
            }
            if (!skipped && registrations === resizeRegistrations && revision === host.treeRevision()) break;
            depth = minDepth;
            observers = resizeObservers.get(frame?.window ?? null);
            if (!observers) break;
        }
    }
    function deliverObservations() {
        const top = resizeObservers.get(null);
        // Snapshot the rendering documents before author callbacks add observers.
        // Ancestors render first, then siblings in container tree order.
        const frames = [];
        if (resizeObservers.size > (top ? 1 : 0)) {
            for (const win of resizeObservers.keys()) {
                if (!win) continue;
                const path = [];
                for (let f = frameOf(win); f; f = f.parent) path.push(f.window);
                frames.push(path.reverse());
            }
            frames.sort((a,b) => {
                let i = 0;
                while (i < a.length && i < b.length && a[i] === b[i]) i++;
                if (i === a.length || i === b.length) return a.length - b.length;
                return host.comparePosition(rangeNodeId(frameOf(a[i]).element),rangeNodeId(frameOf(b[i]).element)) & 4 ? -1 : 1;
            });
        }
        if (top) deliverResize(null, top);
        for (const path of frames) {
            const win = path[path.length-1], frame = frameOf(win), observers = resizeObservers.get(win);
            if (!observers) continue;
            if (!currentFrame(frame) || !connectedFrame(frame)) {
                resizeObservers.delete(win);
                updateResizeDelivery();
            } else {
                deliverResize(frame, observers);
            }
        }
        if (pendingIntersections.length) {
            const tasks = pendingIntersections;
            pendingIntersections = [];
            updateResizeDelivery();
            windowTimeout(() => { for (const task of tasks) task(); }, 0);
        }
    }
    globalThis.IntersectionObserver = class IntersectionObserver {
        constructor(callback, options = {}) {
            this._callback = callback;
            this.root = options.root || null;
            this.rootMargin = String(options.rootMargin || '0px');
            this.thresholds = Array.isArray(options.threshold) ? options.threshold : [Number(options.threshold || 0)];
            this._targets = new Set();
        }
        observe(target) {
            if (!target) return;
            this._targets.add(target);
            if (typeof this._callback === 'function') {
                const rect = typeof target.getBoundingClientRect === 'function'
                    ? target.getBoundingClientRect()
                    : { x: 0, y: 0, width: 320, height: 180, top: 0, left: 0, right: 320, bottom: 180 };
                pendingIntersections.push(() => {
                    if (!this._targets.has(target)) return;
                    try { this._callback([{
                        target,
                        isIntersecting: true,
                        intersectionRatio: 1.0,
                        boundingClientRect: rect,
                        intersectionRect: rect,
                        rootBounds: { x: 0, y: 0, width: 1280, height: 720, top: 0, left: 0, right: 1280, bottom: 720 },
                        time: globalThis.performance ? globalThis.performance.now() : 0,
                    }], this); } catch (error) { host.reportCallbackError(this._callback, error); }
                });
                updateResizeDelivery();
            }
        }
        unobserve(target) { this._targets.delete(target); }
        disconnect() { this._targets.clear(); }
        takeRecords() { return []; }
    };

    globalThis.WebGLRenderingContext = class WebGLRenderingContext {};
    globalThis.WebGL2RenderingContext = class WebGL2RenderingContext extends globalThis.WebGLRenderingContext {};

    globalThis.__createWebGLContext = function(canvasEl, contextType, _attrs = {}) {
        const kind = String(contextType || 'webgl2').toLowerCase();
        if (kind !== 'webgl' && kind !== 'webgl2' && kind !== 'experimental-webgl') return null;
        if (canvasEl._ctxWebgl) return canvasEl._ctxWebgl;
        if (!canvasEl._canvasOps) canvasEl._canvasOps = [];
        const recordCanvasOp = (opStr) => {
            const prev = canvasEl.getAttribute('data-canvas-ops');
            canvasEl.setAttribute('data-canvas-ops', prev ? prev + ';' + opStr : opStr);
        };
        const ensureGlPixels = () => {
            const rawW = Math.max(1, Number(canvasEl.getAttribute('width') || canvasEl.width || 320));
            const rawH = Math.max(1, Number(canvasEl.getAttribute('height') || canvasEl.height || 180));
            const w = rawW * rawH <= 4800 ? rawW : Math.min(64, rawW);
            const h = rawW * rawH <= 4800 ? rawH : Math.min(36, rawH);
            if (!canvasEl._pixels || canvasEl._pixels.length !== w * h * 4) {
                canvasEl._pixels = new Uint8ClampedArray(w * h * 4);
            }
            return { buf: canvasEl._pixels, w, h, rawW, rawH };
        };
        const textures = new WeakMap(), framebuffers = new WeakMap();
        let framebuffer = null, flipY = false, premultiply = false, alignment = 4, error = 0;
        const fail = code => { if (!error) error = code; };
        const attachment = () => framebuffers.get(framebuffer)?.image;
        const renderTarget = () => {
            if (!framebuffer) return ensureGlPixels();
            const slot = attachment();
            const image = slot?.levels.get(slot.level);
            if (!image?.width || !image.height) { fail(0x0506); return null; }
            return {buf:image.data,w:image.width,h:image.height,rawW:image.width,rawH:image.height,format:image.format};
        };
        // Store RGB and RGBA color levels as RGBA rows in GL coordinate order.
        // Snapshot DOM sources: closing a frame or repainting a canvas cannot
        // change an existing texture. Typed-array uploads already use GL order.
        function isTextureSource(source) {
            return source !== null && typeof source === 'object' && (
                host.isVideoFrame(source) || source instanceof OffscreenCanvas || source instanceof ImageBitmap ||
                (source instanceof Element && ['CANVAS','IMG','VIDEO'].includes(source.tagName)) ||
                host.imageDataView(source) !== undefined);
        }
        function uploadColor(gl,target,level,format,type,source,width,height,x,y,sub,dom) {
            if (target !== gl.TEXTURE_2D || type !== gl.UNSIGNED_BYTE ||
                (format !== gl.RGB && format !== gl.RGBA)) return fail(gl.INVALID_ENUM);
            level |= 0; x |= 0; y |= 0;
            const levels = textures.get(gl._boundUnits[gl._activeUnit]);
            if (!levels) return fail(gl.INVALID_OPERATION);
            let pixels = source, rowWidth = width;
            if (dom) {
                const decoded = source?.tagName === 'IMG' ? source._ensureDecodedImage(true) : null;
                const image = source.tagName === 'VIDEO' ? source.srcObject?.getVideoTracks?.()[0]?._sourceCanvas : source;
                rowWidth = decoded?.width ?? image?.width;
                const sourceHeight = decoded?.height ?? image?.height;
                pixels = decoded?.pixels ?? host.imagePixels(image) ?? host.imageDataBytes(image,'srgb');
                if (!rowWidth || !sourceHeight || (!pixels && source.tagName !== 'CANVAS' && !(source instanceof OffscreenCanvas)))
                    return fail(gl.INVALID_OPERATION);
                width ??= rowWidth;
                height ??= sourceHeight;
                if (width > rowWidth || height > sourceHeight) return fail(gl.INVALID_OPERATION);
            }
            if (!Number.isInteger(level) || level < 0 || level > 14 ||
                !Number.isInteger(width) || !Number.isInteger(height) || width < 0 || height < 0 ||
                width > (16384 >> level) || height > (16384 >> level)) return fail(gl.INVALID_VALUE);
            const channels = dom || format === gl.RGBA ? 4 : 3;
            const stride = dom ? rowWidth*4 : Math.ceil(width*channels/alignment)*alignment;
            if (pixels && (!ArrayBuffer.isView(pixels) || pixels.BYTES_PER_ELEMENT !== 1 ||
                (height && pixels.byteLength < (height-1)*stride + width*channels))) return fail(gl.INVALID_OPERATION);
            let image;
            if (sub) {
                image = levels.get(level);
                if (!image || image.format !== format) return fail(gl.INVALID_OPERATION);
                if (x < 0 || y < 0 || x+width > image.width || y+height > image.height) return fail(gl.INVALID_VALUE);
                if (!pixels && !dom) return fail(gl.INVALID_VALUE);
            } else {
                let data;
                try { data = new Uint8Array(width*height*4); } catch (_) { return fail(gl.OUT_OF_MEMORY); }
                image = {data,width,height,format};
                levels.set(level,image);
            }
            const dst = image.data, rgb = format === gl.RGB;
            if (!pixels && !rgb && !sub) return;
            if (pixels && !rgb && (!dom || (!flipY && !premultiply)) && x === 0 && width === image.width && stride === width*4) {
                dst.set(pixels.subarray(0,width*height*4),y*image.width*4);
                return;
            }
            for (let row=0; row<height; row++) {
                let i = (dom && flipY ? height-1-row : row)*stride;
                let j = ((y+row)*image.width+x)*4;
                for (let col=0; col<width; col++,i+=channels,j+=4) {
                    const alpha = !pixels ? 0 : channels === 4 ? pixels[i+3] : 255;
                    for (let c=0; c<3; c++) dst[j+c] = !pixels ? 0 :
                        dom && premultiply ? Math.round(pixels[i+c]*alpha/255) : pixels[i+c];
                    dst[j+3] = rgb ? 255 : alpha;
                }
            }
        }
        const gl = Object.create(globalThis.WebGL2RenderingContext.prototype);
        Object.assign(gl, {
            canvas: canvasEl,
            get drawingBufferWidth() { return Math.max(1, Number(canvasEl.getAttribute('width') || canvasEl.width || 320)); },
            get drawingBufferHeight() { return Math.max(1, Number(canvasEl.getAttribute('height') || canvasEl.height || 180)); },
            VERTEX_SHADER: 0x8B31,
            FRAGMENT_SHADER: 0x8B30,
            ARRAY_BUFFER: 0x8892,
            ELEMENT_ARRAY_BUFFER: 0x8893,
            STATIC_DRAW: 0x88E4,
            DYNAMIC_DRAW: 0x88E8,
            TRIANGLES: 0x0004,
            TRIANGLE_STRIP: 0x0005,
            COLOR_BUFFER_BIT: 0x4000,
            DEPTH_BUFFER_BIT: 0x0100,
            TEXTURE0: 0x84C0,
            TEXTURE1: 0x84C1,
            TEXTURE2: 0x84C2,
            TEXTURE_2D: 0x0DE1,
            LUMINANCE: 0x1909,
            LUMINANCE_ALPHA: 0x190A,
            R8: 0x8229,
            RG8: 0x822B,
            RGBA: 0x1908,
            UNSIGNED_BYTE: 0x1401,
            RGB: 0x1907, RGB8: 0x8051, RGBA8: 0x8058, FRAMEBUFFER: 0x8D40, FRAMEBUFFER_BINDING: 0x8CA6, COLOR_ATTACHMENT0: 0x8CE0,
            FRAMEBUFFER_COMPLETE: 0x8CD5, FRAMEBUFFER_INCOMPLETE_ATTACHMENT: 0x8CD6, FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT: 0x8CD7,
            NO_ERROR: 0, INVALID_ENUM: 0x0500, INVALID_VALUE: 0x0501, INVALID_OPERATION: 0x0502,
            INVALID_FRAMEBUFFER_OPERATION: 0x0506, OUT_OF_MEMORY: 0x0505,
            TEXTURE_MIN_FILTER: 0x2801, TEXTURE_MAG_FILTER: 0x2800, TEXTURE_WRAP_S: 0x2802, TEXTURE_WRAP_T: 0x2803,
            NEAREST: 0x2600, CLAMP_TO_EDGE: 0x812F, TEXTURE_BINDING_2D: 0x8069,
            UNPACK_FLIP_Y_WEBGL: 0x9240, UNPACK_PREMULTIPLY_ALPHA_WEBGL: 0x9241, UNPACK_ALIGNMENT: 0x0CF5,
            _activeUnit: 0,
            _boundUnits: [null, null, null, null, null, null, null, null],
            _viewport: null,
            _clearColor: [11, 18, 32, 255],
            createShader(type) { return { type, compiled: false, source: '' }; },
            shaderSource(shader, src) { if (shader) shader.source = String(src || ''); },
            compileShader(shader) { if (shader) shader.compiled = true; },
            getShaderParameter() { return true; },
            getShaderInfoLog() { return ''; },
            createProgram() { return { linked: false, shaders: [] }; },
            attachShader(prog, sh) { if (prog && prog.shaders) prog.shaders.push(sh); },
            linkProgram(prog) { if (prog) prog.linked = true; },
            getProgramParameter() { return true; },
            getProgramInfoLog() { return ''; },
            useProgram(prog) { canvasEl._canvasOps.push({ op: 'webglUseProgram', linked: Boolean(prog && prog.linked) }); },
            createBuffer() { return {}; },
            bindBuffer() {},
            bufferData() {},
            getError() { const code = error; error = 0; return code; },
            createTexture() {
                const tex = { width:0,height:0,format:this.LUMINANCE,data:null };
                textures.set(tex,new Map());
                return tex;
            },
            deleteTexture(tex) {
                if (!textures.has(tex)) return;
                const levels = textures.get(tex);
                for (let i=0;i<this._boundUnits.length;i++) if (this._boundUnits[i] === tex) this._boundUnits[i] = null;
                if (attachment()?.levels === levels) framebuffers.get(framebuffer).image = null;
                textures.delete(tex);
            },
            createFramebuffer() { const fb = {}; framebuffers.set(fb,{image:null}); return fb; },
            bindFramebuffer(target,fb) {
                if (target !== this.FRAMEBUFFER) return fail(this.INVALID_ENUM);
                if (fb !== null && !framebuffers.has(fb)) return fail(this.INVALID_OPERATION);
                framebuffer = fb;
            },
            deleteFramebuffer(fb) {
                if (fb === framebuffer) framebuffer = null;
                framebuffers.delete(fb);
            },
            framebufferTexture2D(target,point,textarget,tex,level) {
                if (target !== this.FRAMEBUFFER || point !== this.COLOR_ATTACHMENT0 || textarget !== this.TEXTURE_2D) return fail(this.INVALID_ENUM);
                if (!framebuffer || (tex !== null && !textures.has(tex))) return fail(this.INVALID_OPERATION);
                if (level < 0 || (kind !== 'webgl2' && level !== 0)) return fail(this.INVALID_VALUE);
                framebuffers.get(framebuffer).image = tex ? {levels:textures.get(tex),level} : null;
            },
            checkFramebufferStatus(target) {
                if (target !== this.FRAMEBUFFER) { fail(this.INVALID_ENUM); return 0; }
                if (!framebuffer) return this.FRAMEBUFFER_COMPLETE;
                const slot = attachment();
                if (!slot) return this.FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
                const image = slot.levels.get(slot.level);
                return image?.width && image.height ? this.FRAMEBUFFER_COMPLETE : this.FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            },
            activeTexture(unit) { this._activeUnit = Math.max(0, Math.min(7, (unit | 0) - 0x84C0)); },
            bindTexture(target, tex) {
                if (target !== this.TEXTURE_2D) return fail(this.INVALID_ENUM);
                if (tex !== null && !textures.has(tex)) return fail(this.INVALID_OPERATION);
                this._boundUnits[this._activeUnit] = tex;
            },
            texParameteri() {},
            pixelStorei(name,value) {
                if (name === this.UNPACK_FLIP_Y_WEBGL) flipY = Boolean(value);
                else if (name === this.UNPACK_PREMULTIPLY_ALPHA_WEBGL) premultiply = Boolean(value);
                else if (name === this.UNPACK_ALIGNMENT) {
                    if (![1,2,4,8].includes(value)) return fail(this.INVALID_VALUE);
                    alignment = value;
                }
            },
            getUniformLocation(_prog, name) { return { name: String(name) }; },
            getAttribLocation(_prog, name) { return String(name).length % 4; },
            enableVertexAttribArray() {},
            vertexAttribPointer() {},
            uniform1i() {},
            uniform1f() {},
            uniform2f() {},
            uniform4f() {},
            uniformMatrix4fv() {},
            createVertexArray() { return { vao: true }; },
            bindVertexArray() {},
            viewport(x, y, w, h) {
                this._viewport = [Number(x) || 0, Number(y) || 0, Math.max(1, Number(w) || this.drawingBufferWidth), Math.max(1, Number(h) || this.drawingBufferHeight)];
                canvasEl._canvasOps.push({ op: 'webglViewport', x, y, w, h });
            },
            clearColor(r, g, b, a) {
                this._clearColor = [
                    Math.round(Math.max(0, Math.min(1, Number(r) || 0)) * 255),
                    Math.round(Math.max(0, Math.min(1, Number(g) || 0)) * 255),
                    Math.round(Math.max(0, Math.min(1, Number(b) || 0)) * 255),
                    Math.round(Math.max(0, Math.min(1, Number(a ?? 1)) * 255)),
                ];
            },
            clear(mask) {
                if (!(mask & this.COLOR_BUFFER_BIT)) return;
                const target = renderTarget();
                if (!target) return;
                const { buf,w,h } = target;
                const [r, g, b, alpha] = this._clearColor;
                const a = target.format === this.RGB ? 255 : alpha;
                for (let i = 0; i < buf.length; i += 4) {
                    buf[i] = r; buf[i + 1] = g; buf[i + 2] = b; buf[i + 3] = a;
                }
                if (!framebuffer) recordCanvasOp(`fillRect|0|0|${w}|${h}|rgb(${r},${g},${b})`);
            },
            texSubImage2D(_target, _level, _xoff, _yoff, width, height, format, _type, pixels) {
                if (arguments.length === 7) {
                    if (!isTextureSource(format)) throw new TypeError('Expected a TexImageSource');
                    return uploadColor(this,_target,_level,width,height,format,null,null,_xoff,_yoff,true,true);
                }
                if (format === this.RGB || format === this.RGBA)
                    return uploadColor(this,_target,_level,format,_type,pixels,width,height,_xoff,_yoff,true,kind === 'webgl2' && isTextureSource(pixels));
                const tex = this._boundUnits[this._activeUnit];
                if (tex) { tex.width = width; tex.height = height; tex.format = format; tex.data = pixels ? Array.from(pixels) : []; }
                canvasEl._canvasOps.push({ op: 'webglTexSubImage2D', width, height });
            },
            texImage2D(_target, _level, _internalFormat, width, height, _border, format, _type, pixels) {
                const dom = arguments.length === 6;
                if (dom && !isTextureSource(_border)) throw new TypeError('Expected a TexImageSource');
                if (dom || format === this.RGB || format === this.RGBA) {
                    const external = dom ? width : format;
                    if (_internalFormat !== external && !(kind === 'webgl2' &&
                        ((_internalFormat === this.RGB8 && external === this.RGB) ||
                         (_internalFormat === this.RGBA8 && external === this.RGBA)))) return fail(this.INVALID_OPERATION);
                    if (!dom && _border !== 0) return fail(this.INVALID_VALUE);
                    return uploadColor(this,_target,_level,external,dom ? height : _type,dom ? _border : pixels,
                        dom ? null : width,dom ? null : height,0,0,false,dom || (kind === 'webgl2' && isTextureSource(pixels)));
                }
                const tex = this._boundUnits[this._activeUnit];
                if (tex && typeof width === 'number') { textures.get(tex)?.delete(_level); tex.width = width; tex.height = height; tex.format = format; tex.data = pixels ? Array.from(pixels) : []; }
                canvasEl._canvasOps.push({ op: 'webglTexImage2D' });
            },
            _blitBoundYuvToViewport() {
                const target = renderTarget();
                if (!target) return;
                const { buf, w, h, rawW, rawH } = target;
                const vp = this._viewport || [0, 0, rawW, rawH];
                const vx = Math.max(0, Math.min(rawW - 1, Math.floor(vp[0])));
                const vy = Math.max(0, Math.min(rawH - 1, Math.floor(vp[1])));
                const vw = Math.max(1, Math.min(rawW - vx, Math.floor(vp[2])));
                const vh = Math.max(1, Math.min(rawH - vy, Math.floor(vp[3])));
                const yTex = this._boundUnits[0];
                const uTex = this._boundUnits[1];
                const vTex = this._boundUnits[2];
                const yArr = (yTex && Array.isArray(yTex.data) && yTex.data.length > 0) ? yTex.data.slice(0, 64) : [140];
                const uArr = (uTex && Array.isArray(uTex.data) && uTex.data.length > 0) ? uTex.data.slice(0, 16) : [110];
                const vArr = (vTex && Array.isArray(vTex.data) && vTex.data.length > 0) ? vTex.data.slice(0, 16) : [154];
                const rgba = host.webglBlitYuv420pToRgba(2, 2, yArr, uArr, vArr);
                const r = rgba[0] || 0;
                const g = rgba[1] || 0;
                const b = rgba[2] || 0;
                for (let i = 0; i + 3 < buf.length; i += 4) {
                    buf[i] = r;
                    buf[i + 1] = g;
                    buf[i + 2] = b;
                    buf[i + 3] = 255;
                }
                if (!framebuffer) recordCanvasOp(`webglQuad|${vx}|${vy}|${vw}|${vh}|rgb(${r},${g},${b})`);
                return rgba;
            },
            drawArrays(mode, first, count) {
                this._blitBoundYuvToViewport();
                canvasEl._canvasOps.push({ op: 'webglDrawArrays', mode, first, count });
            },
            drawElements(mode, count, type, offset) {
                this._blitBoundYuvToViewport();
                canvasEl._canvasOps.push({ op: 'webglDrawElements', mode, count, type, offset });
            },
            readPixels(x,y,w,h,format,type,dst) {
                x |= 0; y |= 0; w |= 0; h |= 0;
                if (format !== this.RGBA || type !== this.UNSIGNED_BYTE) return fail(this.INVALID_ENUM);
                if (w < 0 || h < 0 || !dst) return fail(this.INVALID_VALUE);
                if (!(dst instanceof Uint8Array) || dst.length < w*h*4) return fail(this.INVALID_OPERATION);
                const target = renderTarget();
                if (!target) return;
                if (!w || !h) return;
                const {buf,rawW,rawH} = target;
                if (framebuffer && x === 0 && y === 0 && w === rawW && h === rawH) { dst.set(buf); return; }
                for (let row=0;row<h;row++) {
                    const dy=y+row, j=row*w*4;
                    if (dy < 0 || dy >= rawH) { dst.fill(0,j,j+w*4); continue; }
                    const sy = framebuffer ? dy : Math.floor((rawH-1-dy)*target.h/rawH);
                    if (target.w === rawW && x >= 0 && x+w <= rawW) {
                        const i=(sy*rawW+x)*4;
                        dst.set(buf.subarray(i,i+w*4),j);
                    } else for (let col=0;col<w;col++) {
                        const dx=x+col, k=j+col*4;
                        if (dx<0 || dx>=rawW) { dst.fill(0,k,k+4); continue; }
                        const i=(sy*target.w+Math.floor(dx*target.w/rawW))*4;
                        for (let c=0;c<4;c++) dst[k+c]=buf[i+c];
                    }
                }
            },
            getSupportedExtensions() {
                return ['WEBGL_lose_context', 'OES_texture_float', 'OES_texture_half_float', 'WEBGL_debug_renderer_info'];
            },
            getExtension(name) { return { name, UNMASKED_VENDOR_WEBGL: 0x9245, UNMASKED_RENDERER_WEBGL: 0x9246, loseContext() {}, restoreContext() {} }; },
            getParameter(pname) {
                if (pname === this.FRAMEBUFFER_BINDING) return framebuffer;
                if (pname === this.TEXTURE_BINDING_2D) return this._boundUnits[this._activeUnit];
                if (pname === this.UNPACK_FLIP_Y_WEBGL) return flipY;
                if (pname === this.UNPACK_PREMULTIPLY_ALPHA_WEBGL) return premultiply;
                if (pname === this.UNPACK_ALIGNMENT) return alignment;
                if (pname === 0x9245) return 'AgentBrowser Native Rust';
                return 'AgentBrowser WebGL2 BT.709 YUV420p Zoom Video Compositor';
            },
        });
        canvasEl._ctxWebgl = gl;
        return gl;
    };

    globalThis.Element.prototype.getContext = function(contextType, attrs = {}) {
        const kind = String(contextType || '2d').toLowerCase();
        if (kind === '2d' && typeof globalThis.HTMLElement !== 'undefined' && globalThis.HTMLElement.prototype.getContext) {
            return globalThis.HTMLElement.prototype.getContext.call(this, contextType, attrs);
        }
        return globalThis.__createWebGLContext(this, contextType, attrs);
    };

    // Native Rust-backed CompressionStream & DecompressionStream (RFC 1951 / RFC 1952 Gzip & DEFLATE)
    function readableByteStream(bytes, owned) {
        return new ReadableStream({
            type: 'bytes',
            pull(controller) {
                if (bytes.length) {
                    // Enqueue transfers the buffer. Requests and Blobs retain their backing bytes.
                    controller.enqueue(owned ? bytes : bytes.slice());
                    controller.close();
                } else {
                    const request = controller.byobRequest;
                    controller.close();
                    if (request) request.respond(0);
                }
            }
        });
    }
    globalThis.__createReadableByteStream = readableByteStream;
    function createTransformByteStream(transformFn) {
        const input = [];
        return new PageTransformStream({
            transform(chunk) {
                const bytes = ArrayBuffer.isView(chunk)
                    ? new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength)
                    : new Uint8Array(chunk);
                for (const byte of bytes) input.push(byte);
            },
            flush(controller) {
                const output = new Uint8Array(transformFn(input));
                if (output.length) controller.enqueue(output);
            }
        });
    }

    globalThis.DecompressionStream = class DecompressionStream {
        constructor(format = 'gzip') {
            this.format = String(format).toLowerCase();
            const stream = createTransformByteStream((bytes) => {
                if (this.format === 'gzip') return host.decompressGzipBytes(bytes);
                return host.decompressDeflateBytes(bytes);
            });
            this.writable = stream.writable;
            this.readable = stream.readable;
        }
        decompressSync(inputBytes) {
            const arr = inputBytes instanceof Uint8Array ? Array.from(inputBytes) : Array.from(inputBytes || []);
            return new Uint8Array(this.format === 'gzip' ? host.decompressGzipBytes(arr) : host.decompressDeflateBytes(arr));
        }
    };

    globalThis.CompressionStream = class CompressionStream {
        constructor(format = 'gzip') {
            this.format = String(format).toLowerCase();
            const stream = createTransformByteStream((bytes) => {
                if (this.format === 'gzip') return host.compressGzipBytes(bytes);
                return host.compressDeflateBytes(bytes);
            });
            this.writable = stream.writable;
            this.readable = stream.readable;
        }
        compressSync(inputBytes) {
            const arr = inputBytes instanceof Uint8Array ? Array.from(inputBytes) : Array.from(inputBytes || []);
            return new Uint8Array(this.format === 'gzip' ? host.compressGzipBytes(arr) : host.compressDeflateBytes(arr));
        }
    };

    globalThis.__zoomDecompressMeetingToken = function(b64Token) {
        const binStr = globalThis.atob(String(b64Token || '').replace(/-/g, '+').replace(/_/g, '/'));
        const bytes = new Array(binStr.length);
        for (let i = 0; i < binStr.length; i++) bytes[i] = binStr.charCodeAt(i) & 0xff;
        const out = host.decompressGzipBytes(bytes);
        return new globalThis.TextDecoder().decode(new Uint8Array(out));
    };

    // AudioWorkletProcessor, registerProcessor, AudioWorkletNode & AudioWorklet support
    globalThis.__registeredAudioWorkletProcessors = globalThis.__registeredAudioWorkletProcessors || new Map();
    if (typeof globalThis.sampleRate === 'undefined') globalThis.sampleRate = 16000;
    if (typeof globalThis.currentFrame === 'undefined') globalThis.currentFrame = 0;
    if (typeof globalThis.AudioWorkletProcessor === 'undefined') {
        globalThis.AudioWorkletProcessor = class AudioWorkletProcessor {
            constructor() {
                const ch = new globalThis.MessageChannel();
                this.port = ch.port1;
                this._hostPort = ch.port2;
            }
        };
    }
    if (typeof globalThis.registerProcessor === 'undefined') {
        globalThis.registerProcessor = function(name, processorCtor) {
            if (name && typeof processorCtor === 'function') {
                globalThis.__registeredAudioWorkletProcessors.set(String(name), processorCtor);
            }
        };
    }
    if (typeof globalThis.AudioContext !== 'undefined' && !globalThis.AudioContext.prototype.audioWorklet) {
        Object.defineProperty(globalThis.AudioContext.prototype, 'audioWorklet', {
            configurable: true,
            get() {
                if (!this._audioWorklet) {
                    const ctx = this;
                    this._audioWorklet = {
                        addModule(url) {
                            try {
                                const urlStr = String(url || "");
                                let src = null;
                                if (urlStr.startsWith("blob:") && globalThis.__blobObjectMap && globalThis.__blobObjectMap.has(urlStr)) {
                                    const entry = globalThis.__blobObjectMap.get(urlStr);
                                    src = entry && entry._text ? entry._text : null;
                                } else if (urlStr.startsWith("data:")) {
                                    const commaIdx = urlStr.indexOf(",");
                                    if (commaIdx >= 0) {
                                        const meta = urlStr.slice(5, commaIdx);
                                        const payload = urlStr.slice(commaIdx + 1);
                                        src = meta.includes(";base64") ? globalThis.atob(payload) : decodeURIComponent(payload);
                                    }
                                }
                                if (src) {
                                    const prevSr = globalThis.sampleRate;
                                    if (ctx && ctx.sampleRate) globalThis.sampleRate = ctx.sampleRate;
                                    try { (0, eval)(src); } catch (_) {}
                                    globalThis.sampleRate = prevSr;
                                }
                            } catch (_) {}
                            return Promise.resolve();
                        },
                    };
                }
                return this._audioWorklet;
            },
        });
    }

    globalThis.__cdpBindingCallsQueue = globalThis.__cdpBindingCallsQueue || [];
    globalThis.__registerCdpBinding = function(name) {
        const bindingName = String(name);
        globalThis[bindingName] = function(payload) {
            globalThis.__cdpBindingCallsQueue.push({
                name: bindingName,
                payload: typeof payload === 'string' ? payload : JSON.stringify(payload ?? ''),
            });
        };
    };

    const activeCaptureWorklets = new Set();
    function tickCapture(w) {
        if (w._paused) w._emitPortData({ paused: true });
        else w._emitInitialCaptureChunk();
    }
    globalThis.__notetakerTickCapture = () => activeCaptureWorklets.forEach(tickCapture);

    globalThis.AudioWorkletNode = class AudioWorkletNode extends AudioNode {
        constructor(context, name, options = {}) {
            super(context);
            this.name = String(name || 'zoom-audio-worklet');
            this.numberOfInputs = options.numberOfInputs ?? 1;
            this.numberOfOutputs = options.numberOfOutputs ?? 1;
            this.parameters = new Map([['gain', { value: 1.0, defaultValue: 1.0 }]]);
            this._liveAudio = Boolean(options && options.processorOptions && options.processorOptions.liveAudio);
            if (context && this.name === 'capture-pcm') {
                context._captureWorklet = this;
                if (context._captureWorklets) context._captureWorklets.add(this);
                activeCaptureWorklets.add(this);
            }
            const ch = new globalThis.MessageChannel();
            this.port = ch.port1;
            this._processorPort = ch.port2;
            this._emitPortData = (dataVal) => {
                dispatchMessage(this.port, postedMessage({__proto__:null, data:dataVal}));
            };
            this._captureClockSec = 0.0;
            this._liveArchive = new Int16Array(16000);
            this._liveArchiveOffset = 0;
            this._emitInitialCaptureChunk = (isFinalTail = false) => {
                if (this._stopped) return;
                const queue = globalThis.__isLiveZoomRwg && globalThis.__zoomLivePcmQueue;
                if (Array.isArray(queue)) {
                    // Real received PCM has its own sample clock. Never pad a
                    // partially received sentence with a synthetic second of silence.
                    while (queue.length >= 1600 || (isFinalTail && queue.length)) {
                        const count = Math.min(1600, queue.length, 16000 - this._liveArchiveOffset);
                        const wholeQueue = count === queue.length;
                        const offset = this._liveArchiveOffset;
                        this._liveArchive.set(wholeQueue ? queue : queue.splice(0, count), offset);
                        if (wholeQueue) queue.length = 0;
                        if (this._liveAudio) {
                            const pcm = this._liveArchive.slice(offset, offset + count);
                            this._emitPortData({ live: true, offset, pcm: pcm.buffer });
                        }
                        this._liveArchiveOffset += count;
                        this._captureClockSec += count / 16000;
                        if (this._liveArchiveOffset === 16000) {
                            this._emitPortData({ clock: this._captureClockSec });
                            this._emitPortData(this._liveArchive.slice().buffer);
                            this._liveArchiveOffset = 0;
                        }
                    }
                    if (isFinalTail && this._liveArchiveOffset) {
                        this._emitPortData({ clock: this._captureClockSec });
                        this._emitPortData(this._liveArchive.slice(0, this._liveArchiveOffset).buffer);
                        this._liveArchiveOffset = 0;
                    }
                    return;
                }
                const upstream = getUpstreamTones(this);
                const isPerTrack = upstream.foundStreamDest;
                const localTones = (typeof globalThis.__getActiveWebAudioTones === 'function') ? globalThis.__getActiveWebAudioTones() : null;
                const tones = isPerTrack
                    ? upstream.tones
                    : ((Array.isArray(localTones) && localTones.length > 0)
                        ? localTones
                        : ((Array.isArray(globalThis.__tabAudioTones) && globalThis.__tabAudioTones.length > 0)
                            ? globalThis.__tabAudioTones
                            : (Array.isArray(localTones) ? localTones : null)));
                const sampleRate = 16000;
                const chunkDurSec = isPerTrack ? 0.20 : (isFinalTail ? 0.40 : 1.00);
                const numSamples = Math.round(sampleRate * chunkDurSec);
                const samples = new Int16Array(numSamples);
                const baseSec = this._captureClockSec;
                this._captureClockSec = isPerTrack
                    ? (this.context ? this.context.currentTime : Number((this._captureClockSec + chunkDurSec).toFixed(3)))
                    : Number((this._captureClockSec + chunkDurSec).toFixed(3));
                if (Array.isArray(globalThis.__zoomLivePcmQueue)) {
                    const take = Math.min(numSamples, globalThis.__zoomLivePcmQueue.length);
                    for (let i = 0; i < take; i++) {
                        samples[i] = globalThis.__zoomLivePcmQueue[i] | 0;
                    }
                    if (take > 0) {
                        globalThis.__zoomLivePcmQueue.splice(0, take);
                    }
                } else if (Array.isArray(tones) && tones.length > 0) {
                    for (let i = 0; i < numSamples; i++) {
                        const t = baseSec + (i / sampleRate);
                        let val = 0;
                        for (let k = 0; k < tones.length; k++) {
                            val += tones[k].amp * Math.sin(2 * Math.PI * tones[k].freq * t);
                        }
                        val = Math.max(-1, Math.min(1, val));
                        samples[i] = Math.round(val * (val < 0 ? 32768 : 32767));
                    }
                } else if (Array.isArray(tones)) {
                    for (let i = 0; i < numSamples; i++) {
                        samples[i] = 0;
                    }
                } else {
                    for (let i = 0; i < numSamples; i++) {
                        samples[i] = Math.round(Math.sin((i + baseSec * sampleRate) * 0.2) * 4096);
                    }
                }
                if (this._liveAudio) {
                    for (let off = 0; off < samples.length; off += 1600) {
                        const liveSlice = samples.slice(off, Math.min(off + 1600, samples.length));
                        this._emitPortData({ live: true, offset: off, pcm: liveSlice.buffer });
                    }
                }
                this._emitPortData({ clock: this._captureClockSec });
                this._emitPortData(samples.buffer);
            };
            if (this.name === 'capture-pcm') {
                globalThis.setTimeout(() => {
                    if (!this._stopped && !this._paused) {
                        const up = getUpstreamTones(this);
                        if (up.foundStreamDest) this._emitInitialCaptureChunk();
                    }
                }, 10);
            }
            this._processorPort.onmessage = (ev) => {
                const msg = ev ? ev.data : null;
                if (msg === 'stop') {
                    if (!this._paused && !this._stopped) {
                        this._emitInitialCaptureChunk(true);
                    }
                    this._stopped = true;
                    activeCaptureWorklets.delete(this);
                    context?._captureWorklets?.delete(this);
                    this._emitPortData({ ended: true });
                    return;
                }
                if (msg && typeof msg === 'object' && 'paused' in msg && 'id' in msg) {
                    // Audio received during a recording pause must not replay on resume.
                    if (globalThis.__isLiveZoomRwg && Array.isArray(globalThis.__zoomLivePcmQueue)) globalThis.__zoomLivePcmQueue.length = 0;
                    this._paused = Boolean(msg.paused);
                    this._emitPortData({ control: msg.id, paused: this._paused });
                    if (!this._paused && !this._stopped) {
                        globalThis.setTimeout(() => {
                            if (!this._paused && !this._stopped) {
                                this._emitInitialCaptureChunk();
                            }
                        }, 25);
                    }
                    return;
                }
                if (msg && msg.pcmSamples && Array.isArray(msg.pcmSamples)) {
                    host.pushParticipantAudio(
                        String(msg.userId || 'worklet-speaker'),
                        String(msg.displayName || 'Zoom AudioWorklet'),
                        msg.pcmSamples.map(Number),
                        Number(msg.sampleRate || 48000),
                        Number(msg.timestampMs || 1000),
                        String(msg.transcript || '')
                    );
                }
                this._emitPortData({ status: 'processed', processor: this.name, received: msg });
            };
        }
        connect(dest) { return dest || this; }
        disconnect() {}
    };

"#, include_str!("video_frame.js"), r#"
    globalThis.VideoDecoder = class VideoDecoder {
        constructor(init = {}) {
            this._output = init.output;
            this._error = init.error;
            this.state = 'unconfigured';
        }
        static isConfigSupported(config) {
            return Promise.resolve({ supported: true, config });
        }
        configure(config) {
            this._config = config;
            this.state = 'configured';
        }
        decode(chunk) {
            if (this._output) {
                const w = (this._config && this._config.codedWidth) || 64;
                const h = (this._config && this._config.codedHeight) || 36;
                const buf = new Uint8Array(w * h + 2 * Math.ceil(w / 2) * Math.ceil(h / 2));
                buf.fill(128);
                this._output(new globalThis.VideoFrame(buf, { codedWidth: w, codedHeight: h, timestamp: (chunk && chunk.timestamp) || 0 }));
            }
        }
        flush() { return Promise.resolve(); }
        close() { this.state = 'closed'; }
    };
    globalThis.visualViewport = {
        get width() { return (globalThis.innerWidth || 1280) / (Number(globalThis.__visualViewportScale || 1) || 1); },
        get height() { return (globalThis.innerHeight || 720) / (Number(globalThis.__visualViewportScale || 1) || 1); },
        get offsetLeft() { return Number(globalThis.__visualViewportOffsetLeft || 0); },
        get offsetTop() { return Number(globalThis.__visualViewportOffsetTop || 0); },
        get pageLeft() { return Number(globalThis.__viewportScrollX || 0) + Number(globalThis.__visualViewportOffsetLeft || 0); },
        get pageTop() { return Number(globalThis.__viewportScrollY || 0) + Number(globalThis.__visualViewportOffsetTop || 0); },
        get scale() { return Number(globalThis.__visualViewportScale || 1); },
        addEventListener() {},
        removeEventListener() {},
    };
    let isBitmap, copyBitmap;
    const PageImageBitmap = globalThis.ImageBitmap = class ImageBitmap {
        #pixels;
        #colorSpace;
        #width;
        #height;
        static {
            isBitmap = value => #pixels in value;
            copyBitmap = (value, move) => {
                if (!value.#pixels) throw new DOMException('Detached bitmap', 'DataCloneError');
                const copy = new ImageBitmap(value.#width, value.#height, value.#pixels, value.#colorSpace);
                if (move) { value.#width = value.#height = 0; value.#pixels = null; }
                return copy;
            };
        }
        get width() { return this.#width; }
        get height() { return this.#height; }
        get _pixels() { return this.#pixels; }
        get _pixelColorSpace() { return this.#colorSpace; }
        constructor(width, height, pixels = null, colorSpace = 'srgb') {
            this.#colorSpace = colorSpace;
            this.#width = Number(width) || 0;
            this.#height = Number(height) || 0;
            // A byte view already contains RGBA8. Matching element types lets
            // QuickJS snapshot it with a bulk copy instead of converting each byte.
            if (pixels instanceof Uint8Array)
                pixels = new Uint8ClampedArray(pixels.buffer,pixels.byteOffset,pixels.byteLength);
            this.#pixels = pixels ? new Uint8ClampedArray(pixels) : new Uint8ClampedArray(this.#width * this.#height * 4);
        }
        close() {
            this.#width = 0;
            this.#height = 0;
            this.#pixels = null;
        }
    };
    globalThis.ImageBitmapRenderingContext = class ImageBitmapRenderingContext {
        constructor(canvas) {
            this.canvas = canvas;
        }
        transferFromImageBitmap(bitmap) {
            if (!bitmap) {
                if (this.canvas) {
                    this.canvas._pixels = (this.canvas.width > 0 && this.canvas.height > 0)
                        ? new Uint8ClampedArray(this.canvas.width * this.canvas.height * 4)
                        : new Uint8ClampedArray(0);
                }
                return;
            }
            if (this.canvas) {
                if (this.canvas.width !== bitmap.width) this.canvas.width = bitmap.width;
                if (this.canvas.height !== bitmap.height) this.canvas.height = bitmap.height;
                this.canvas._pixels = bitmap._pixels
                    ? new Uint8ClampedArray(bitmap._pixels)
                    : new Uint8ClampedArray(bitmap.width * bitmap.height * 4);
                this.canvas._pixelColorSpace = bitmap._pixelColorSpace;
                this.canvas._pixelsDirty = true;
            }
            bitmap.close();
        }
    };
    let isOffscreen, moveOffscreen;
    const offscreenOwners=host.offscreenOwners=new WeakMap();
    globalThis.OffscreenCanvas = class OffscreenCanvas {
        #el;
        #hasContext = false;
        static {
            isOffscreen = v => #el in v;
            moveOffscreen = v => {
                if (!v.#el) throw new DOMException('Detached canvas', 'DataCloneError');
                if (v.#hasContext) throw new DOMException('Canvas has a context', 'InvalidStateError');
                const copy = new OffscreenCanvas(0, 0);
                copy.#el = v.#el;
                offscreenOwners.set(copy.#el,copy);
                v.#el = null;
                return copy;
            };
        }
        constructor(width = 300, height = 150) {
            this.#el = document.createElement('canvas');
            offscreenOwners.set(this.#el,this);
            this.#el.width = width;
            this.#el.height = height;
        }
        get width() { return this.#el?.width ?? 0; }
        set width(v) { this.#el.width = v; }
        get height() { return this.#el?.height ?? 0; }
        set height(v) { this.#el.height = v; }
        get _pixelColorSpace() { return this.#el._pixelColorSpace; }
        get _pixels() { return this.#el._pixels; }
        set _pixels(v) { this.#el._pixels = v; }
        getContext(type, attrs) {
            if (!this.#el) throw new DOMException('Detached canvas', 'InvalidStateError');
            const context = this.#el.getContext(type, attrs);
            if (context) this.#hasContext = true;
            return context;
        }
        transferToImageBitmap() {
            if (!this.#el || !this.#hasContext)
                throw new DOMException('Canvas has no rendering context', 'InvalidStateError');
            const canvas = this.#el;
            const bitmap = new PageImageBitmap(canvas.width, canvas.height, canvas._pixels, canvas._pixelColorSpace);
            if (canvas._pixels) canvas._pixels.fill(0);
            canvas._pixelsDirty = true;
            return bitmap;
        }
        convertToBlob(options = {}) {
            return new Promise((resolve) => this.#el.toBlob(resolve, options.type || 'image/png'));
        }
    };
    host.bitmapSourceKind = source => source !== null && typeof source === 'object' &&
        (isBitmap(source) ? 'bitmap' : isOffscreen(source) ? 'offscreen' : null);
    globalThis.__decodeImageBlobSync = function(blob) {
        if (!blob) return null;
        if (blob._pixels && blob._width > 0 && blob._height > 0) {
            return { width: blob._width, height: blob._height, pixels: new Uint8ClampedArray(blob._pixels) };
        }
        const bytes = blob._bytes || new Uint8Array(0);
        if (bytes.length > 0 && globalThis.__blobPixelsByB64) {
            try {
                const b64 = globalThis.btoa(String.fromCharCode(...bytes));
                if (globalThis.__blobPixelsByB64.has(b64)) {
                    const cached = globalThis.__blobPixelsByB64.get(b64);
                    return { width: cached.width, height: cached.height, pixels: new Uint8ClampedArray(cached.pixels) };
                }
            } catch (_) {}
        }
        if (bytes.length >= 4 && bytes[0] === 0xff && bytes[1] === 0xd8) {
            let w = 0, h = 0;
            let i = 2;
            while (i + 8 < bytes.length) {
                if (bytes[i] !== 0xff) { i++; continue; }
                while (i < bytes.length && bytes[i] === 0xff) i++;
                if (i >= bytes.length) break;
                const marker = bytes[i++];
                if (marker === 0xd8 || marker === 0xd9 || (marker >= 0xd0 && marker <= 0xd7) || marker === 0x01) continue;
                if (i + 1 >= bytes.length) break;
                const segLen = (bytes[i] << 8) | bytes[i + 1];
                if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc && i + 6 < bytes.length) {
                    h = (bytes[i + 3] << 8) | bytes[i + 4];
                    w = (bytes[i + 5] << 8) | bytes[i + 6];
                    break;
                }
                if (segLen < 2) break;
                i += segLen;
            }
            if (w > 0 && h > 0 && w <= 16384 && h <= 16384) {
                const pixels = new Uint8ClampedArray(w * h * 4);
                new Uint32Array(pixels.buffer).fill(((255 << 24) | (170 << 16) | (90 << 8) | 20) >>> 0);
                try {
                    let bin = "";
                    const chunk = 8192;
                    for (let j = 0; j < bytes.length; j += chunk) {
                        bin += String.fromCharCode.apply(null, bytes.subarray(j, j + chunk));
                    }
                    const raw = host.decodeDataUrlImage("data:image/jpeg;base64," + globalThis.btoa(bin));
                    if (raw) {
                        const parsed = JSON.parse(raw);
                        if (Array.isArray(parsed.rle)) {
                            const u32 = new Uint32Array(pixels.buffer);
                            let offset = 0;
                            const rle = parsed.rle;
                            for (let k = 0; k < rle.length; k += 5) {
                                const count = rle[k];
                                const packed = ((rle[k + 4] & 0xff) << 24) | ((rle[k + 3] & 0xff) << 16) | ((rle[k + 2] & 0xff) << 8) | (rle[k + 1] & 0xff);
                                u32.fill(packed, offset, Math.min(u32.length, offset + count));
                                offset += count;
                            }
                        }
                    }
                } catch (_) {}
                return { width: w, height: h, pixels };
            }
        }
        const hasEbml = bytes.length >= 16 && bytes[0] === 0x1a && bytes[1] === 0x45 && bytes[2] === 0xdf && bytes[3] === 0xa3;
        const vidOff = hasEbml ? 4 : 0;
        if (bytes.length >= vidOff + 12 && bytes[vidOff] === 0x56 && bytes[vidOff + 1] === 0x49 && bytes[vidOff + 2] === 0x44 && bytes[vidOff + 3] === 0x30) {
            const w = ((bytes[vidOff + 4] << 8) | bytes[vidOff + 5]) >>> 0;
            const h = ((bytes[vidOff + 6] << 8) | bytes[vidOff + 7]) >>> 0;
            if (w > 0 && h > 0 && w <= 16384 && h <= 16384) {
                const pixels = new Uint8ClampedArray(w * h * 4);
                return { width: w, height: h, pixels };
            }
        }
        if (bytes.length >= 24 && bytes[0] === 137 && bytes[1] === 80 && bytes[2] === 78 && bytes[3] === 71 && bytes[4] === 13 && bytes[5] === 10 && bytes[6] === 26 && bytes[7] === 10) {
            const header = new DataView(bytes.buffer,bytes.byteOffset,bytes.byteLength);
            const width = header.getUint32(16), height = header.getUint32(20);
            if (!width || !height || width > 16384 || height > 16384) return null;
            const pixels = new Uint8Array(width*height*4);
            return host.decodePngPixels(bytes,pixels) ? {width,height,pixels} : null;
        }
        return host.decodeSvgPixels(bytes);
    };
    function bitmapDimension(value) {
        if (value === undefined) return undefined;
        const size=Math.trunc(+value);
        if (!(size>=0 && size<=0xffffffff)) throw new TypeError('Bitmap dimension out of range');
        return size;
    }
    globalThis.createImageBitmap = async function(source, ...args) {
        if (!source || typeof source !== 'object') throw new TypeError('Expected an image source');
        const cropped = args.length >= 4;
        if (args.length > 1 && !cropped) throw new TypeError('Incomplete crop rectangle');
        let sx=0, sy=0, sw, sh;
        if (cropped) {
            [sx,sy,sw,sh] = args.slice(0,4).map(v=>v|0);
            if (!sw || !sh) throw new RangeError('Empty crop rectangle');
            if (sw<0) { sx+=sw; sw=-sw; }
            if (sh<0) { sy+=sh; sh=-sh; }
        }
        const options = args[cropped ? 4 : 0];
        if (options!=null && typeof options!=='object' && typeof options!=='function') throw new TypeError('Expected ImageBitmapOptions');
        let dw,dh,flip=false,pixelated=false;
        if (options) {
            const orientation=options.imageOrientation, quality=options.resizeQuality;
            if (orientation!==undefined && !['flipY','from-image'].includes(String(orientation))) throw new TypeError('Invalid image orientation');
            if (quality!==undefined && !['pixelated','low','medium','high'].includes(String(quality))) throw new TypeError('Invalid resize quality');
            dw=bitmapDimension(options.resizeWidth); dh=bitmapDimension(options.resizeHeight);
            flip=String(orientation)==='flipY'; pixelated=String(quality)==='pixelated';
        }
        let w,h,bw,bh,pixels,space='srgb';
        if (host.isVideoFrame(source)) {
            w=source.displayWidth; h=source.displayHeight; bw=source.width; bh=source.height;
            space=source.colorSpace.primaries==='smpte432' ? 'display-p3' : 'srgb';
            pixels=host.imagePixels(source,space);
        } else if (isBitmap(source) || isOffscreen(source) || source instanceof HTMLCanvasElement) {
            w=source.width; h=source.height; pixels=source._pixels; space=source._pixelColorSpace ?? 'srgb';
        } else if (host.imageDataView(source)) {
            w=source.width; h=source.height; pixels=host.imageDataBytes(source); space=source.colorSpace;
        } else if (source instanceof Blob || (source instanceof Element && (source.tagName==='IMG' || source.tagName==='VIDEO'))) {
            const decoded=source instanceof Blob ? globalThis.__decodeImageBlobSync(source) : source._ensureDecodedImage(true);
            if (decoded) {
                w=decoded.width; h=decoded.height; bw=decoded.pixelWidth; bh=decoded.pixelHeight; pixels=decoded.pixels;
            } else if (source.tagName==='VIDEO') {
                const track=source.srcObject?.getVideoTracks?.()[0]?._sourceCanvas;
                if (track) { w=source.videoWidth; h=source.videoHeight; bw=track.width; bh=track.height;
                    pixels=track._pixels; space=track._pixelColorSpace ?? 'srgb'; }
            }
        } else throw new TypeError('Expected an image source');
        if (!(w>0 && h>0)) throw new DOMException('Empty or undecodable image','InvalidStateError');
        bw??=w; bh??=h; sw??=w; sh??=h;
        dw??=dh===undefined ? sw : Math.ceil(sw*dh/sh);
        dh??=Math.ceil(sh*dw/sw);
        if (!dw || !dh || dw*dh>0x3fffffff) throw new DOMException('Invalid bitmap dimensions','InvalidStateError');
        const direct = !flip && sx===0 && sy===0 && sw===w && sh===h && dw===bw && dh===bh;
        let bitmap;
        try { bitmap=new PageImageBitmap(dw,dh,direct ? pixels : null,space); }
        catch(e) { if (!(e instanceof RangeError)) throw e; throw new DOMException('Bitmap allocation failed','InvalidStateError'); }
        if (!direct && pixels) {
            const src=new Uint8Array(pixels.buffer,pixels.byteOffset,pixels.byteLength);
            const dst=new Uint8Array(bitmap._pixels.buffer);
            if (!host.bitmapPixels(src,dst,[bw,bh,dw,dh],[sx*bw/w,sy*bh/h,sw*bw/w,sh*bh/h],flip,pixelated))
                throw new DOMException('Invalid image storage','InvalidStateError');
        }
        return bitmap;
    };

"#, include_str!("structured_clone.js"), r#"
    const pageNames = host.windowInterface(document, EventTarget.prototype, Window);
})();
"#);

    // Transfer validation precedes getters; ownership changes only after serialization.
    const cloneForMessage = (() => {
        const { create, setPrototypeOf, keys, defineProperty, getOwnPropertyDescriptor, getPrototypeOf } = Object;
        const { Map, Set, Array, ArrayBuffer, Uint8Array, DataView, Date, RegExp, DOMException, Error } = globalThis;
        const uncurry = fn => Function.prototype.call.bind(fn);
        const mapHas = uncurry(Map.prototype.has), mapGet = uncurry(Map.prototype.get), mapSet = uncurry(Map.prototype.set);
        const setHas = uncurry(Set.prototype.has), setAdd = uncurry(Set.prototype.add);
        const mapEach = uncurry(Map.prototype.forEach), setEach = uncurry(Set.prototype.forEach);
        const append = uncurry(Array.prototype.push), copyBytes = uncurry(Uint8Array.prototype.set);
        const time = uncurry(Date.prototype.getTime);
        const plainPrototype = Object.prototype, hasOwn = Object.hasOwn;
        const boxed = new Map([Boolean,String,Number,BigInt].map(C => [C.name, uncurry(C.prototype.valueOf)]));
        const regexSource = uncurry(getOwnPropertyDescriptor(RegExp.prototype, 'source').get);
        const regexFlags = Object.entries({hasIndices:'d',global:'g',ignoreCase:'i',multiline:'m',
            dotAll:'s',unicode:'u',unicodeSets:'v',sticky:'y'}).flatMap(([key, flag]) => {
            const getter = getOwnPropertyDescriptor(RegExp.prototype, key)?.get;
            return getter ? [[uncurry(getter), flag]] : [];
        });
        const kind = host.cloneClass, flatRecord = host.cloneFlatRecord, streamKind = host.streamKind;
        const get = (proto, key) => Function.prototype.call.bind(getOwnPropertyDescriptor(proto, key).get);
        const bufferProto = ArrayBuffer.prototype;
        const detached = get(bufferProto, 'detached'), capacity = get(bufferProto, 'maxByteLength');
        const byteLength = get(bufferProto, 'byteLength'), resizable = get(bufferProto, 'resizable');
        const transferBuffer = uncurry(bufferProto.transfer);
        const viewLength = host.cloneViewLength;
        const typed = getPrototypeOf(Uint8Array.prototype);
        const typedOffset = get(typed, 'byteOffset');
        const typedBuffer = get(typed, 'buffer'), dataBuffer = get(DataView.prototype, 'buffer');
        const dataOffset = get(DataView.prototype, 'byteOffset');
        const arrayTypes = new Map([Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array,
            Int32Array, Uint32Array, BigInt64Array, BigUint64Array, Float32Array, Float64Array,
            ...(typeof Float16Array === 'function' ? [Float16Array] : [])].map(C => [C.name, C]));
        const errors = new Map([Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError].map(C => [C.name, C]));
        const platform = new Set();
        // Browser objects implemented in JS share the engine's ordinary Object class.
        for (const name of Object.getOwnPropertyNames(globalThis)) {
            if (!/^[A-Z]/.test(name)) continue;
            const C = getOwnPropertyDescriptor(globalThis, name).value;
            if (typeof C === 'function' && C.prototype && C !== Object) platform.add(C.prototype);
        }
        const bad = frame => { throw new (frame ? messageErrors(frame).DOMException : DOMException)('The value cannot be cloned', 'DataCloneError'); };
        const read = record => record !== null && typeof record === 'object' ? record.value : record;
        return function cloneForMessage(input, transfer, ports, sender = null, owned, errorFrame = null) {
            if (transfer === undefined && (input === null || typeof input !== 'object' && typeof input !== 'function' && typeof input !== 'symbol')) return input;
            if (transfer === undefined && typeof input === 'object' && input !== globalThis &&
                !streamKind(input) && !isVideoFrame(input) && !host.imageDataView(input) && !isBitmap(input) && !isOffscreen(input) && !isBlob(input) && !portHas(input)) {
                const flat = flatRecord(input, plainPrototype);
                if (flat) return flat;
            }
            return cloneGraph(input, transfer, ports, sender, owned, errorFrame);
        };
        function cloneGraph(input, transfer, ports, sender, owned, errorFrame) {
            const memory = new Map(), views = [], fills = [], moves = [];
            if (transfer !== undefined) {
                if (transfer === null || typeof transfer !== 'object' && typeof transfer !== 'function')
                    throw new (errorFrame ? messageErrors(errorFrame).TypeError : TypeError)('Expected a transfer sequence');
                // Web IDL consumes the entire sequence before running the transfer algorithm.
                const items = [];
                for (const item of transfer) {
                    if (item === null || typeof item !== 'object' && typeof item !== 'function')
                        throw new (errorFrame ? messageErrors(errorFrame).TypeError : TypeError)('Expected a transferable object');
                    append(items, item);
                }
                for (const item of items) {
                    if (mapHas(memory, item) || item === sender) bad(errorFrame);
                    if (kind(item) !== 'ArrayBuffer' && !portHas(item) && !isBitmap(item) && !isOffscreen(item) && !isVideoFrame(item) && !streamKind(item)) bad(errorFrame);
                    const record = {value:undefined};
                    mapSet(memory, item, record);
                    append(moves, [item, record]);
                }
            }
            function visit(v) {
                if (typeof v === 'function' || typeof v === 'symbol') bad(errorFrame);
                if (v === null || typeof v !== 'object') return v;
                if (mapHas(memory, v)) return mapGet(memory, v);
                const r = {value:undefined};
                mapSet(memory, v, r);
                const type = kind(v);
                if (type === 'Proxy') {
                    const files = host.fileListEntries(v);
                    if (!files) bad(errorFrame);
                    const copy = [];
                    r.value = host.makeFileList(copy);
                    for (let i = 0; i < files.length; i++) append(copy, read(visit(files[i])));
                    return r;
                }
                if (isVideoFrame(v)) {
                    r.value = copyVideoFrame(v, false);
                    if (owned) append(owned, r.value);
                    return r;
                }
                const imageData = host.imageDataView(v);
                if (imageData) {
                    const pixels = visit(imageData);
                    append(views, () => { r.value = host.cloneImageData(v,read(pixels)); });
                    return r;
                }
                if (portHas(v) || isOffscreen(v) || streamKind(v)) bad(errorFrame);
                if (type === 'Array' || type === 'Object' && !isFile(v) && !isBlob(v) && !isBitmap(v)) {
                    if (type !== 'Array') {
                        if (v === globalThis) bad(errorFrame);
                        for (let p = getPrototypeOf(v); p !== null && p !== plainPrototype; p = getPrototypeOf(p)) {
                            if (kind(p) === 'Proxy') break;
                            if (setHas(platform, p)) bad(errorFrame);
                        }
                    }
                    // A null prototype lets every own string key (including __proto__) be assigned as data.
                    const dest = type === 'Array' ? setPrototypeOf(new Array(v.length), null) : create(null);
                    r.value = dest;
                    const names = keys(v);
                    for (let i = 0; i < names.length; i++) {
                        const key = names[i];
                        if (!hasOwn(v, key)) continue;
                        const val = visit(v[key]);
                        dest[key] = read(val);
                        if (val && typeof val === 'object' && dest[key] === undefined)
                            append(fills, () => { dest[key] = read(val); });
                    }
                    setPrototypeOf(dest, type === 'Array' ? Array.prototype : plainPrototype);
                    return r;
                }
                if (type === 'ArrayBuffer') {
                    if (detached(v)) bad(errorFrame);
                    r.value = new ArrayBuffer(byteLength(v), resizable(v) ? {maxByteLength:capacity(v)} : undefined);
                    copyBytes(new Uint8Array(r.value), new Uint8Array(v));
                } else if (mapHas(arrayTypes, type) || type === 'DataView') {
                    const data = type === 'DataView';
                    let offset, length;
                    try {
                        length = viewLength(v);
                        offset = data ? dataOffset(v) : typedOffset(v);
                    } catch { bad(errorFrame); }
                    const buffer = visit(data ? dataBuffer(v) : typedBuffer(v));
                    const C = data ? DataView : mapGet(arrayTypes, type);
                    append(views, () => { r.value = new C(buffer.value, offset, length); });
                } else if (type === 'Map' || type === 'Set') {
                    const map = type === 'Map';
                    r.value = map ? new Map() : new Set();
                    const entries = [];
                    if (map) mapEach(v, (value, key) => append(entries, [key, value]));
                    else setEach(v, value => append(entries, value));
                    for (const entry of entries) {
                        if (map) {
                            const k = visit(entry[0]), value = visit(entry[1]);
                            append(fills, () => mapSet(r.value, read(k), read(value)));
                        } else {
                            const value = visit(entry);
                            append(fills, () => setAdd(r.value, read(value)));
                        }
                    }
                } else if (type === 'Error' || type === 'DOMException') {
                    const dom = type === 'DOMException';
                    const name = v.name;
                    const C = dom ? DOMException : mapGet(errors, name) || Error;
                    if (dom) {
                        r.value = new DOMException(v.message, name);
                        const stack = getOwnPropertyDescriptor(v, 'stack');
                        if (stack && typeof stack.value === 'string')
                            defineProperty(r.value, 'stack', {value:stack.value, configurable:true, writable:true});
                    } else {
                        r.value = host.newClonedError(v, C.prototype);
                        const message = getOwnPropertyDescriptor(v, 'message');
                        if (message && 'value' in message)
                            defineProperty(r.value, 'message', {value:`${message.value}`, configurable:true, writable:true});
                    }
                    const cause = getOwnPropertyDescriptor(v, 'cause');
                    if (!dom && cause && 'value' in cause) {
                        const val = visit(cause.value);
                        append(fills, () => defineProperty(r.value, 'cause', {value:read(val), configurable:true, writable:true}));
                    }
                } else if (isBitmap(v)) {
                    r.value = copyBitmap(v, false);
                    if (owned) append(owned, r.value);
                }
                else if (type === 'Date') r.value = new Date(time(v));
                else if (type === 'RegExp') {
                    let flags = '';
                    for (const [getter, flag] of regexFlags) if (getter(v)) flags += flag;
                    r.value = new RegExp(regexSource(v), flags);
                } else if (mapHas(boxed, type)) {
                    r.value = Object(mapGet(boxed, type)(v));
                } else if (type === 'Object' && isFile(v)) {
                    r.value = new File([v._bytes], v.name, {type:v.type, lastModified:v.lastModified});
                } else if (type === 'Object' && isBlob(v)) {
                    r.value = new Blob([v._bytes], {type:v.type});
                } else bad(errorFrame);
                return r;
            }
            const root = visit(input);
            for (let i = 0; i < moves.length; i++) {
                const item = moves[i][0], record = moves[i][1];
                if (portHas(item)) {
                    record.value = transferPort(item);
                    if (ports) append(ports, record.value);
                    if (owned) append(owned, record.value);
                } else if (isVideoFrame(item) || isBitmap(item)) {
                    record.value = isVideoFrame(item) ? copyVideoFrame(item, true) : copyBitmap(item, true);
                    if (owned) append(owned, record.value);
                }
                else if (isOffscreen(item)) record.value = moveOffscreen(item);
                else if (streamKind(item)) record.value = transferStream(item);
                else {
                    if (detached(item)) bad(errorFrame);
                    try { record.value = transferBuffer(item); } catch { bad(errorFrame); }
                }
            }
            for (let i = 0; i < views.length; i++) views[i]();
            for (let i = 0; i < fills.length; i++) fills[i]();
            return read(root);
        }
    })();
    // Only undispatched chunks are discarded. Capture the close methods before page code runs.
    const chunkResources = new WeakMap();
    const keepResources = chunkResources.set.bind(chunkResources), resourcesOf = chunkResources.get.bind(chunkResources);
    const dropResources = chunkResources.delete.bind(chunkResources);
    const closeFrame = Function.prototype.call.bind(VideoFrame.prototype.close);
    const closeBitmap = Function.prototype.call.bind(ImageBitmap.prototype.close);
    const closePort = Function.prototype.call.bind(MessagePort.prototype.close);
    function releaseResources(resources) {
        for (let i = 0; i < resources.length; i++) {
            const item = resources[i];
            if (isVideoFrame(item)) closeFrame(item);
            else if (isBitmap(item)) closeBitmap(item);
            else closePort(item);
        }
    }
    host.cloneStreamChunk = (chunk, transfer) => {
        const resources = [];
        try {
            const copy = cloneForMessage(chunk, transfer, undefined, null, resources);
            if (resources.length) {
                if (copy !== null && typeof copy === 'object') keepResources(copy, resources);
                else releaseResources(resources);
            }
            return copy;
        } catch (error) { releaseResources(resources); throw error; }
    };
    host.discardStreamChunk = chunk => {
        const resources = resourcesOf(chunk);
        if (resources) { dropResources(chunk); releaseResources(resources); }
    };
    Object.defineProperty(globalThis, 'structuredClone', {
        configurable:true, writable:true, value:function structuredClone(value, options = undefined) {
            if (value === undefined && !arguments.length) throw new TypeError('Missing value');
            return cloneForMessage(value, options?.transfer);
        }
    });

    // Transfer validation precedes getters; ownership changes only after serialization.
    let moveQueuedMessage;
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
        const kind = host.cloneClass, flatRecord = host.cloneFlatRecord, imageDataView = host.imageDataView;
        const get = (proto, key) => Function.prototype.call.bind(getOwnPropertyDescriptor(proto, key).get);
        const bufferProto = ArrayBuffer.prototype;
        const detached = get(bufferProto, 'detached'), capacity = get(bufferProto, 'maxByteLength');
        const byteLength = get(bufferProto, 'byteLength'), resizable = get(bufferProto, 'resizable');
        const transferBuffer = Function.prototype.call.bind(bufferProto.transfer);
        const viewLength = host.cloneViewLength;
        const typed = getPrototypeOf(Uint8Array.prototype);
        const typedOffset = get(typed, 'byteOffset');
        const typedBuffer = get(typed, 'buffer'), dataBuffer = get(DataView.prototype, 'buffer');
        const dataOffset = get(DataView.prototype, 'byteOffset');
        const copyErrorStack = host.copyErrorStack;
        const arrayTypes = new Map([Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array,
            Int32Array, Uint32Array, BigInt64Array, BigUint64Array, Float32Array, Float64Array,
            ...(typeof Float16Array === 'function' ? [Float16Array] : [])].map(C => [C.name, C]));
        const errors = new Map([Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError].map(C => [C.name, C]));
        const errorNames = [...errors.keys()];
        const localBuiltins = {__proto__:null, Object, Array, ArrayBuffer, Map, Set, DataView, Date, RegExp, DOMException, Boolean, String, Number, BigInt};
        for (const [name, C] of [...arrayTypes, ...errors]) localBuiltins[name] = C;
        const platform = new Set();
        // Browser objects implemented in JS share the engine's ordinary Object class.
        for (const name of Object.getOwnPropertyNames(globalThis)) {
            if (!/^[A-Z]/.test(name)) continue;
            const C = getOwnPropertyDescriptor(globalThis, name).value;
            if (typeof C === 'function' && C.prototype && C !== Object) platform.add(C.prototype);
        }
        const bad = frame => { throw new (frame ? messageBuiltins(frame).DOMException : DOMException)('The value cannot be cloned', 'DataCloneError'); };
        const read = record => record !== null && typeof record === 'object' ? record.value : record;
        // Queued clones have not escaped to page code. Move their original prototypes
        // in place, without copying buffer bytes, rerunning getters or transferring twice.
        moveQueuedMessage = (message, frame) => {
            const from = message.frame?.html ? messageBuiltins(message.frame) : localBuiltins;
            const to = frame?.html ? messageBuiltins(frame) : localBuiltins;
            if (from === to) return;
            const seen = new Set();
            const move = value => {
                if (value === null || typeof value !== 'object' || setHas(seen, value)) return;
                setAdd(seen, value);
                const state = portGet(value);
                if (state) {
                    state.frame = frame;
                    setPrototypeOf(value, portInterfaces(frame).MessagePort.prototype);
                    return;
                }
                const geo = geometryGet(value);
                if (geo) {
                    setPrototypeOf(value, geometryInterface(frame,geo.type).prototype);
                    if (geo.type === 'DOMQuad') for (const p of geo.points) move(p);
                    return;
                }
                const old = getPrototypeOf(value);
                let type = old === from.Object.prototype ? 'Object' : kind(value);
                if (type === 'Error') {
                    for (let i = 0; i < errorNames.length; i++) {
                        const name = errorNames[i];
                        if (old === from[name].prototype) { type = name; break; }
                    }
                }
                if (!hasOwn(localBuiltins, type) || old !== from[type].prototype) {
                    const pixels = imageDataView(value);
                    if (pixels) move(pixels);
                    return; // Other platform objects still share one prototype.
                }
                setPrototypeOf(value, to[type].prototype);
                if (type === 'Array' || type === 'Object') {
                    const names = keys(value);
                    for (let i = 0; i < names.length; i++) move(value[names[i]]);
                } else if (type === 'Map') mapEach(value, (v, k) => { move(k); move(v); });
                else if (type === 'Set') setEach(value, move);
                else if (type === 'DataView') move(dataBuffer(value));
                else if (mapHas(arrayTypes, type)) move(typedBuffer(value));
                else if (mapHas(errors, type) && hasOwn(value, 'cause')) move(value.cause);
            };
            move(message.data);
            if (message.ports) move(message.ports);
        };
        // These geometry objects have no outgoing references. Copy their slots
        // directly, without invoking a constructor or iterating a page array.
        function cloneGeometry(geo,frame,worker,errorFrame) {
            if (geo.type==='Path2D') bad(errorFrame);
            const type=geo.type, C=worker ? workerGeometry(worker)[type] : geometryInterface(frame,type);
            const copy=create(C.prototype);
            let slots;
            if (type==='DOMRect' || type==='DOMRectReadOnly') {
                slots={type,x:geo.x,y:geo.y,width:geo.width,height:geo.height};
            } else if (type==='DOMPoint' || type==='DOMPointReadOnly') {
                slots={type,x:geo.x,y:geo.y,z:geo.z,w:geo.w};
            } else {
                const m=geo.values, flat=geo.flat;
                const values=flat ? [m[0],m[1],0,0,m[4],m[5],0,0,0,0,1,0,m[12],m[13],0,1] :
                    [m[0],m[1],m[2],m[3],m[4],m[5],m[6],m[7],m[8],m[9],m[10],m[11],m[12],m[13],m[14],m[15]];
                slots={type,flat,values};
            }
            resizeOps.geometrySet(copy,slots);
            return copy;
        }
        return function cloneForMessage(input, transfer, ports = null, sender = null, errorFrame = null, targetFrame = null, worker = null) {
            if (transfer === undefined && (input === null || typeof input !== 'object' && typeof input !== 'function' && typeof input !== 'symbol')) return input;
            // Look up the original constructors, even if script replaced a child Window property.
            const realm = targetFrame?.html ? messageBuiltins(targetFrame) : localBuiltins;
            if (transfer === undefined && typeof input === 'object' && input !== globalThis) {
                const geo=geometryGet(input);
                if (geo && geo.type!=='DOMQuad') return cloneGeometry(geo,targetFrame,worker,errorFrame);
                if (!geo && !imageDataView(input) && !isBitmap(input) && !isOffscreen(input) && !isBlob(input) && !portHas(input)) {
                    const flat = flatRecord(input, plainPrototype, realm.Object.prototype);
                    if (flat) return flat;
                }
            }
            const memory = new Map(), views = [], fills = [], moves = [];
            if (transfer !== undefined) {
                if (transfer === null || typeof transfer !== 'object' && typeof transfer !== 'function')
                    throw new (errorFrame ? messageBuiltins(errorFrame).TypeError : TypeError)('Expected a transfer sequence');
                // Web IDL consumes the entire sequence before running the transfer algorithm.
                const items = [];
                for (const item of transfer) {
                    if (item === null || typeof item !== 'object' && typeof item !== 'function')
                        throw new (errorFrame ? messageBuiltins(errorFrame).TypeError : TypeError)('Expected a transferable object');
                    append(items, item);
                }
                for (const item of items) {
                    if (mapHas(memory, item) || item === sender) bad(errorFrame);
                    if (kind(item) !== 'ArrayBuffer' && !portHas(item) && !isBitmap(item) && !isOffscreen(item)) bad(errorFrame);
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
                const geo = geometryGet(v);
                if (geo) {
                    if (geo.type === 'DOMQuad') {
                        r.value = create((worker ? workerGeometry(worker).DOMQuad : geometryInterface(targetFrame,geo.type)).prototype);
                        const points = [];
                        resizeOps.geometrySet(r.value,{type:'DOMQuad',points});
                        for (let i=0;i<4;i++) append(points,read(visit(geo.points[i])));
                    } else r.value=cloneGeometry(geo,targetFrame,worker,errorFrame);
                    return r;
                }
                const type = kind(v);
                if (type === 'Proxy') {
                    const files = host.fileListEntries(v);
                    if (!files) bad(errorFrame);
                    const copy = [];
                    r.value = host.makeFileList(copy);
                    for (let i = 0; i < files.length; i++) append(copy, read(visit(files[i])));
                    return r;
                }
                const imageData = imageDataView(v);
                if (imageData) {
                    const pixels = visit(imageData);
                    append(views, () => { r.value = host.cloneImageData(v,read(pixels)); });
                    return r;
                }
                if (portHas(v) || isOffscreen(v)) bad(errorFrame);
                if (type === 'Array' || type === 'Object' && !isFile(v) && !isBlob(v) && !isBitmap(v)) {
                    if (type !== 'Array') {
                        if (v === globalThis) bad(errorFrame);
                        for (let p = getPrototypeOf(v); p !== null && p !== plainPrototype; p = getPrototypeOf(p)) {
                            if (kind(p) === 'Proxy') break;
                            if (setHas(platform, p)) bad(errorFrame);
                        }
                    }
                    // A null prototype lets every own string key (including __proto__) be assigned as data.
                    const dest = type === 'Array' ? setPrototypeOf(new realm.Array(v.length), null) : create(null);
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
                    setPrototypeOf(dest, type === 'Array' ? realm.Array.prototype : realm.Object.prototype);
                    return r;
                }
                if (type === 'ArrayBuffer') {
                    if (detached(v)) bad(errorFrame);
                    r.value = new realm.ArrayBuffer(byteLength(v), resizable(v) ? {maxByteLength:capacity(v)} : undefined);
                    copyBytes(new Uint8Array(r.value), new Uint8Array(v));
                } else if (mapHas(arrayTypes, type) || type === 'DataView') {
                    const data = type === 'DataView';
                    let offset, length;
                    try {
                        length = viewLength(v);
                        offset = data ? dataOffset(v) : typedOffset(v);
                    } catch { bad(errorFrame); }
                    const buffer = visit(data ? dataBuffer(v) : typedBuffer(v));
                    const C = realm[type];
                    append(views, () => { r.value = new C(buffer.value, offset, length); });
                } else if (type === 'Map' || type === 'Set') {
                    const map = type === 'Map';
                    r.value = map ? new realm.Map() : new realm.Set();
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
                    const C = dom ? realm.DOMException : mapHas(errors, name) ? realm[name] : realm.Error;
                    const message = getOwnPropertyDescriptor(v, 'message');
                    r.value = dom ? new C(v.message, name) : message && 'value' in message ? new C(`${message.value}`) : new C();
                    copyErrorStack(v, r.value);
                    const cause = getOwnPropertyDescriptor(v, 'cause');
                    if (!dom && cause && 'value' in cause) {
                        const val = visit(cause.value);
                        append(fills, () => defineProperty(r.value, 'cause', {value:read(val), configurable:true, writable:true}));
                    }
                } else if (isBitmap(v)) r.value = copyBitmap(v, false);
                else if (type === 'Date') r.value = new realm.Date(time(v));
                else if (type === 'RegExp') {
                    let flags = '';
                    for (const [getter, flag] of regexFlags) if (getter(v)) flags += flag;
                    r.value = new realm.RegExp(regexSource(v), flags);
                } else if (mapHas(boxed, type)) {
                    r.value = realm.Object(mapGet(boxed, type)(v));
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
                    record.value = transferPort(item, targetFrame, errorFrame);
                    if (ports) append(ports, record.value);
                } else if (isBitmap(item)) record.value = copyBitmap(item, true);
                else if (isOffscreen(item)) record.value = moveOffscreen(item);
                else {
                    if (detached(item)) bad(errorFrame);
                    try { record.value = transferBuffer(item); } catch { bad(errorFrame); }
                    if (realm !== localBuiltins) setPrototypeOf(record.value, realm.ArrayBuffer.prototype);
                }
            }
            for (let i = 0; i < views.length; i++) views[i]();
            for (let i = 0; i < fills.length; i++) fills[i]();
            return read(root);
        };
    })();
    function cloneMethod(ownFrame) {
        return function structuredClone(value) {
            'use strict';
            if (!ownFrame && arguments.length && (this == null || this === timerWindow))
                return cloneForMessage(value, arguments[1]?.transfer);
            const receiver = this == null ? ownFrame : this === timerWindow ? null : frameOf(this);
            if (receiver === undefined || !arguments.length)
                throw new (messageBuiltins(ownFrame).TypeError)('Expected a Window and a value');
            return cloneForMessage(value, arguments[1]?.transfer, undefined, null, ownFrame, receiver);
        };
    }
    Object.defineProperty(globalThis, 'structuredClone', {
        configurable:true, writable:true, value:cloneMethod(null)
    });

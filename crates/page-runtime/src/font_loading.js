(function fontInterfaces(host, workerURL, requests = {serial:0, pending:new Map()}) {
    const faces = new WeakMap();
    const descriptors = {
        ascentOverride:['ascent-override','normal'], descentOverride:['descent-override','normal'],
        display:['font-display','auto'], featureSettings:['font-feature-settings','normal'],
        lineGapOverride:['line-gap-override','normal'], sizeAdjust:['size-adjust','100%'],
        stretch:['font-stretch','normal'], style:['font-style','normal'], unicodeRange:['unicode-range','U+0-10FFFF'],
        variationSettings:['font-variation-settings','normal'], weight:['font-weight','normal'],
    };
    const failure = name => new DOMException('Font could not be loaded', name);
    const finishFont = requests.finish ??= (id, bytes) => {
        const finish = requests.pending.get(id);
        if (finish) { requests.pending.delete(id); finish(bytes); }
    };
    function setDescriptor(s, name, value) {
        const v = host.fontDescriptor(descriptors[name][0], `${value}`);
        if (v == null) throw failure('SyntaxError');
        s.props[name] = v;
    }
    function applyFace(face) {
        const s = faces.get(face);
        if (!s.bytes || !s.sets?.has(documents.get(document))) return;
        const family = host.fontFamilies(s.family)?.[0] ?? s.family;
        if (!host.setLayoutFont(s.id,family,s.props.unicodeRange ?? 'U+0-10FFFF',face.style,s.bytes))
            throw new DOMException('Document font limit exceeded','QuotaExceededError');
    }
    function changed(face) {
        applyFace(face);
        for (const set of faces.get(face).sets ?? []) {
            sets.get(set).usedRev = undefined;
            Promise.resolve().then(() => used(set));
        }
    }
    function complete(face, bytes, errorName) {
        const s = faces.get(face);
        if (bytes) {
            s.bytes = bytes;
            try { applyFace(face); } catch(e) { s.status = 'error'; s.reject(e); return; }
            s.status = 'loaded';
            s.resolve(face);
        } else {
            s.status = 'error';
            s.reject(failure(errorName));
        }
    }
    class FontFace {
        constructor(family, source, options = {}) {
            if (arguments.length < 2) throw new TypeError('Expected a font family and source');
            const s = {id:++requests.serial, family:host.fontFamily(`${family}`), props:Object.create(null), status:'unloaded'};
            s.promise = new Promise((resolve,reject) => {s.resolve = resolve; s.reject = reject;});
            faces.set(this,s);
            let bytes;
            if (ArrayBuffer.isView(source)) bytes = new Uint8Array(new Uint8Array(source.buffer, source.byteOffset, source.byteLength));
            else if (source !== null && typeof source === 'object' && host.cloneClass(source) === 'ArrayBuffer') bytes = new Uint8Array(new Uint8Array(source));
            else {
                const urls = host.fontUrls(`${source}`);
                if (urls) s.urls = urls.flatMap(url => {
                    try { return [new URL(url, workerURL ?? document.baseURI).href]; } catch { return []; }
                });
            }
            try {
                for (const name of Object.keys(descriptors)) {
                    const v = options?.[name];
                    if (v !== undefined) setDescriptor(s, name, v);
                }
                const width = options?.width;
                if (width !== undefined) setDescriptor(s, 'stretch', width);
                if (!bytes && !s.urls) throw failure('SyntaxError');
            } catch(e) {
                if (!(e instanceof DOMException)) throw e;
                s.status = 'error'; s.reject(e); return;
            }
            if (bytes) {
                s.status = 'loading';
                Promise.resolve().then(() => complete(this, host.decodeFont(bytes), 'SyntaxError'));
            }
        }
        get family() { return faces.get(this).family; }
        set family(value) { faces.get(this).family = host.fontFamily(`${value}`); changed(this); }
        get status() { return faces.get(this).status; }
        get loaded() { return faces.get(this).promise; }
        load() {
            const s = faces.get(this);
            if (s.status === 'unloaded') {
                s.status = 'loading';
                for (const set of s.sets ?? []) begin(set, this);
                const next = (i) => {
                    for (; i < s.urls.length; ++i) {
                        const id = ++requests.serial;
                        if (!host.queueFont(id, s.urls[i], finishFont)) continue;
                        requests.pending.set(id, bytes => {
                            const decoded = bytes && host.decodeFont(bytes);
                            if (decoded) {
                                complete(this,decoded);
                            } else next(i + 1);
                        });
                        return;
                    }
                    complete(this, null, 'NetworkError');
                };
                Promise.resolve().then(() => next(0));
            }
            return s.promise;
        }
    }
    for (const [key, [,fallback]] of Object.entries(descriptors)) {
        const descriptor = {enumerable:true, configurable:true,
            get() { return faces.get(this).props[key] ?? fallback; },
            set(v) { setDescriptor(faces.get(this), key, v); if (key === 'unicodeRange' || key === 'style') changed(this); }};
        Object.defineProperty(FontFace.prototype, key, descriptor);
        if (key === 'stretch') Object.defineProperty(FontFace.prototype, 'width', descriptor);
    }
    class FontFaceSetLoadEvent extends Event {
        #faces;
        constructor(type, init = {}) {
            if (!arguments.length) throw new TypeError('Event type is required');
            super(type, init);
            const seq = init?.fontfaces;
            this.#faces = Object.freeze(seq === undefined ? [] : [...seq].map(face => {
                if (!faces.has(face)) throw new TypeError('Expected a FontFace');
                return face;
            }));
        }
        get fontfaces() { return this.#faces; }
    }
    const documents = new WeakMap(), sets = new WeakMap(), key = {};
    function begin(set, face) {
        const s = sets.get(set);
        if (s.loading.has(face)) return;
        if (!s.resolve) {
            s.ready = new Promise(resolve => { s.resolve = resolve; });
            setTimeout(() => set.dispatchEvent(new FontFaceSetLoadEvent('loading')), 0);
        }
        s.loading.add(face);
        face.loaded.then(() => end(set,face,true), () => end(set,face,false));
    }
    function end(set, face, ok) {
        const s = sets.get(set);
        if (!s.loading.delete(face)) return;
        if (ok != null) (ok ? s.loaded : s.failed).push(face);
        if (!s.loading.size) setTimeout(() => {
            if (s.loading.size || !s.resolve) return;
            const resolve = s.resolve; s.resolve = null;
            const loaded = s.loaded.splice(0), failed = s.failed.splice(0);
            resolve(set);
            set.dispatchEvent(new FontFaceSetLoadEvent('loadingdone', {fontfaces:loaded}));
            if (failed.length) set.dispatchEvent(new FontFaceSetLoadEvent('loadingerror', {fontfaces:failed}));
        }, 0);
    }
    function attach(set,face) {
        (faces.get(face).sets ??= new Set()).add(set);
        if (face.status === 'loading') begin(set,face);
        if (face.status === 'loaded') applyFace(face);
    }
    function detach(set,face) {
        const fs = faces.get(face);
        if (set === documents.get(document) && fs.bytes) host.setLayoutFont(fs.id,'','','',null);
        fs.sets?.delete(set);
        end(set,face,null);
    }
    function sync(set) {
        const s = sets.get(set);
        if (!s.doc) return s;
        const rev = host.treeRevision();
        if (rev === s.rev) return s;
        s.rev = rev;
        const connected = new Set();
        function visit(rules, base) {
            for (const r of rules) {
                if (r.type === 5) {
                    const d = r.style, family = host.fontFamilies(d.fontFamily)?.[0];
                    if (!family || !d.src) continue;
                    let f = s.rules.get(r);
                    if (!f || faces.get(f).src !== d.src) {
                        f = new FontFace(family, d.src);
                        const fs = faces.get(f);
                        fs.src = d.src;
                        fs.urls = host.fontUrls(d.src).flatMap(url => {
                            try { return [new URL(url,base).href]; } catch { return []; }
                        });
                        s.rules.set(r,f);
                    }
                    const fs = faces.get(f), oldFamily = fs.family, oldRange = fs.props.unicodeRange, oldStyle = fs.props.style;
                    fs.family = family;
                    for (const [name,[desc, fallback]] of Object.entries(descriptors)) {
                        faces.get(f).props[name] = d.getPropertyValue(desc) || fallback;
                    }
                    if (oldFamily !== family || oldRange !== fs.props.unicodeRange || oldStyle !== fs.props.style) applyFace(f);
                    connected.add(f);
                    if (!s.css.has(f)) attach(set,f);
                } else if (r.cssRules && (r.type !== 4 || matchMedia(r.conditionText).matches) &&
                    (r.type !== 12 || CSS.supports(r.conditionText))) visit(r.cssRules,base);
            }
        }
        for (const sheet of s.doc.styleSheets) {
            if (sheet.disabled || sheet.media.length && !matchMedia(sheet.media.mediaText).matches) continue;
            let rules;
            try { rules = sheet.cssRules; } catch { continue; }
            visit(rules,sheet.href || s.doc.baseURI);
        }
        for (const face of s.css) if (!connected.has(face)) detach(set,face);
        s.css = connected;
        return s;
    }
    function coverage(face, text) {
        if (!text.length) return false;
        if (face.unicodeRange === 'U+0-10FFFF') return true;
        const ranges = face.unicodeRange.split(',').map(r => r.trim().slice(2).split('-').map(n => parseInt(n,16)));
        for (const ch of text) {
            const cp = ch.codePointAt(0);
            if (ranges.some(([lo,hi = lo]) => lo <= cp && cp <= hi)) return true;
        }
        return false;
    }
    function matches(set, names, style, text) {
        const groups = new Map(names.map(name => [name.toLowerCase(), {rank:Infinity, faces:[]}]));
        for (const f of set) {
            const name = (host.fontFamilies(f.family)?.[0] ?? f.family).toLowerCase();
            const group = groups.get(name);
            if (!group) continue;
            const rank = host.fontStyleRank(style, f.style);
            if (rank < group.rank) { group.rank = rank; group.faces.length = 0; }
            if (rank === group.rank && coverage(f,text)) group.faces.push(f);
        }
        return [...groups.values()].flatMap(group => group.faces);
    }
    function used(set) {
        const s = sync(set);
        if (s.usedRev === s.rev || s.doc !== document) return;
        s.usedRev = s.rev;
        if (!s.css.size && !s.added.size) return;
        for (const [list,style,text] of host.usedFontText(host.rangeNodeId(s.doc))) {
            const names = host.fontFamilies(list) ?? [];
            for (const f of matches(set,names,style,text)) f.load();
        }
    }
    function query(set, font, text) {
        const query = host.fontQuery(`${font}`);
        if (!query) throw failure('SyntaxError');
        return matches(set,query[1],query[0],`${text}`);
    }
    class FontFaceSet extends EventTarget {
        constructor(token,doc) {
            super();
            if (token !== key) throw new TypeError('Illegal constructor');
            sets.set(this,{doc, css:new Set(), added:new Set(), rules:new WeakMap(), loading:new Set(),
                loaded:[],failed:[],ready:Promise.resolve(this)});
        }
        get size() { const s = sync(this); return s.css.size + s.added.size; }
        has(face) {
            if (!faces.has(face)) throw new TypeError('Expected a FontFace');
            const s = sync(this); return s.css.has(face) || s.added.has(face);
        }
        add(face) {
            if (!faces.has(face)) throw new TypeError('Expected a FontFace');
            const s = sync(this);
            if (s.css.has(face)) throw new DOMException('CSS-connected face', 'InvalidModificationError');
            if (!s.added.has(face)) {
                s.added.add(face); attach(this,face); s.usedRev = undefined;
                Promise.resolve().then(() => used(this));
            }
            return this;
        }
        delete(face) {
            if (!faces.has(face)) throw new TypeError('Expected a FontFace');
            if (!sync(this).added.delete(face)) return false;
            detach(this,face);
            sets.get(this).usedRev = undefined;
            Promise.resolve().then(() => used(this));
            return true;
        }
        clear() { for (const f of sync(this).added) this.delete(f); }
        *values() { const s = sync(this); yield* s.css; yield* s.added; }
        *entries() { for (const f of this) yield [f,f]; }
        forEach(fn,self) { for (const f of this) fn.call(self,f,f,this); }
        get ready() { used(this); return sets.get(this).ready; }
        get status() { used(this); return sets.get(this).resolve ? 'loading' : 'loaded'; }
        async load(font,text=' ') { return Promise.all(query(this,font,text).map(f => f.load())); }
        check(font,text=' ') { return query(this,font,text).every(f => f.status === 'loaded'); }
    }
    FontFaceSet.prototype.keys = FontFaceSet.prototype[Symbol.iterator] = FontFaceSet.prototype.values;
    for (const type of ['loading','loadingdone','loadingerror']) {
        Object.defineProperty(FontFaceSet.prototype,'on'+type,{configurable:true,enumerable:true,
            get() { return sets.get(this)[type+'Handler'] ?? null; },
            set(fn) {
                const s = sets.get(this), old = s[type+'Handler'];
                if (old) this.removeEventListener(type,old);
                s[type+'Handler'] = typeof fn === 'function' ? fn : null;
                if (s[type+'Handler']) this.addEventListener(type,fn);
            }});
    }
    function documentFonts(doc) {
        let set = documents.get(doc);
        if (!set) { set = new FontFaceSet(key,doc); documents.set(doc,set); }
        return set;
    }
    if (workerURL !== undefined) return {FontFace, FontFaceSetLoadEvent, FontFaceSet, fonts:new FontFaceSet(key,null)};
    return {FontFace, FontFaceSetLoadEvent, FontFaceSet, documentFonts, updateDocument:doc => used(documentFonts(doc)),
        worker: url => fontInterfaces(host,url,requests)};
})

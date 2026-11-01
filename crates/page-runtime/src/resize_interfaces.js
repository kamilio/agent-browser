((ops, win, TypeError, freeze) => {
    const {rectGet, rectSet} = ops;
    function data(rect, mutable = false) {
        const r = rectGet(rect);
        if (!r || mutable && !r.mutable) throw new TypeError('Expected a DOMRect');
        return r;
    }
    const {min, max} = Math;
    function fromRect(C, rect) {
        if (rect == null) return new C();
        if (typeof rect !== 'object' && typeof rect !== 'function') throw new TypeError('Expected DOMRectInit');
        // Web IDL converts dictionary members as it reads them, in name order.
        const number = v => v === undefined ? 0 : +v;
        const height = number(rect.height), width = number(rect.width), x = number(rect.x), y = number(rect.y);
        return new C(x,y,width,height);
    }
    class DOMRectReadOnly {
        constructor(x=0,y=0,width=0,height=0) {
            rectSet(this, {x:+x, y:+y, width:+width, height:+height, mutable:false});
        }
        static fromRect(rect = undefined) { return fromRect(DOMRectReadOnly, rect); }
        get x() { return data(this).x; }
        get y() { return data(this).y; }
        get width() { return data(this).width; }
        get height() { return data(this).height; }
        get top() { const {y,height} = data(this); return min(y,y+height); }
        get right() { const {x,width} = data(this); return max(x,x+width); }
        get bottom() { const {y,height} = data(this); return max(y,y+height); }
        get left() { const {x,width} = data(this); return min(x,x+width); }
        toJSON() {
            const {x,y,width,height} = data(this);
            return {x,y,width,height,top:min(y,y+height),right:max(x,x+width),bottom:max(y,y+height),left:min(x,x+width)};
        }
    }
    class DOMRect extends DOMRectReadOnly {
        constructor(x=0,y=0,width=0,height=0) {
            super(x,y,width,height);
            rectGet(this).mutable = true;
        }
        static fromRect(rect = undefined) { return fromRect(DOMRect, rect); }
        get x() { return data(this,true).x; }
        set x(v) { data(this,true).x = +v; }
        get y() { return data(this,true).y; }
        set y(v) { data(this,true).y = +v; }
        get width() { return data(this,true).width; }
        set width(v) { data(this,true).width = +v; }
        get height() { return data(this,true).height; }
        set height(v) { data(this,true).height = +v; }
    }
    for (const C of [DOMRectReadOnly, DOMRect]) {
        for (const key of Object.getOwnPropertyNames(C.prototype)) {
            if (key !== 'constructor') Object.defineProperty(C.prototype,key,{enumerable:true});
        }
        Object.defineProperty(C,'fromRect',{enumerable:true});
        Object.defineProperty(C.prototype,Symbol.toStringTag,{value:C.name,configurable:true});
    }
    class DOMRectList {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return ops.rectListGet(this).length; }
        item(index) {
            const entries = ops.rectListGet(this);
            if (!entries || !arguments.length) throw new TypeError('Expected a DOMRectList and an index');
            return entries[index >>> 0] ?? null;
        }
    }
    Object.defineProperty(DOMRectList.prototype, 'length', {enumerable:true});
    Object.defineProperty(DOMRectList.prototype, 'item', {enumerable:true});
    Object.defineProperty(DOMRectList.prototype, Symbol.iterator, {value:Array.prototype.values, writable:true, configurable:true});
    Object.defineProperty(DOMRectList.prototype, Symbol.toStringTag, {value:'DOMRectList', configurable:true});
    const resizeToken = {};
    class ResizeObserverSize {
        #inline; #block;
        constructor(token, i, b) {
            if (token !== resizeToken) throw new TypeError('Illegal constructor');
            this.#inline = i; this.#block = b;
        }
        get inlineSize() { return this.#inline; }
        get blockSize() { return this.#block; }
    }
    class ResizeObserverEntry {
        #target; #rect; #content; #border; #pixels;
        constructor(token, target, x, y, w, h, bw, bh, pw, ph, vertical) {
            if (token !== resizeToken) throw new TypeError('Illegal constructor');
            const size = (a,b) => freeze([new ResizeObserverSize(token, vertical ? b : a, vertical ? a : b)]);
            this.#target = target;
            this.#rect = new DOMRectReadOnly(x,y,w,h);
            this.#content = size(w,h); this.#border = size(bw,bh); this.#pixels = size(pw,ph);
        }
        get target() { return this.#target; }
        get contentRect() { return this.#rect; }
        get contentBoxSize() { return this.#content; }
        get borderBoxSize() { return this.#border; }
        get devicePixelContentBoxSize() { return this.#pixels; }
    }
    const makeEntry = (target,x,y,w,h,bw,bh,pw,ph,vertical) =>
        new ResizeObserverEntry(resizeToken,target,x,y,w,h,bw,bh,pw,ph,vertical);
    class ResizeObserver {
        constructor(callback) {
            if (typeof callback !== 'function') throw new TypeError('Expected a ResizeObserver callback');
            ops.register(this, callback, win, makeEntry);
        }
        observe(target, options = {}) {
            if (!(ops.isElement(target))) throw new TypeError('Expected an Element');
            const id = ops.nodeId(target);
            const value = options?.box;
            const box = value === undefined ? 'content-box' : `${value}`;
            if (box !== 'content-box' && box !== 'border-box' && box !== 'device-pixel-content-box')
                throw new TypeError('Invalid ResizeObserver box');
            ops.observe(this, target, id, box);
        }
        unobserve(target) {
            if (!(ops.isElement(target))) throw new TypeError('Expected an Element');
            ops.unobserve(this, target);
        }
        disconnect() { ops.disconnect(this); }
    }
    return {__proto__:null, DOMRectReadOnly, DOMRect, DOMRectList, SVGRect:DOMRect, ResizeObserverSize, ResizeObserverEntry, ResizeObserver};
})

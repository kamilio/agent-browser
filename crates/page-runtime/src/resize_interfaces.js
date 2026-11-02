((ops, win, TypeError, freeze) => {
    const {geometryGet, geometrySet, pointInit, pointMatrixTransform} = ops;
    function data(rect, mutable = false) {
        const r = geometryGet(rect);
        if (r?.type!=='DOMRect' && (mutable || r?.type!=='DOMRectReadOnly')) throw new TypeError('Expected a DOMRect');
        return r;
    }
    const {min, max} = Math;
    function rectInit(rect) {
        if (rect!=null && typeof rect !== 'object' && typeof rect !== 'function') throw new TypeError('Expected DOMRectInit');
        // Web IDL converts dictionary members as it reads them, in name order.
        const number = v => v === undefined ? 0 : +v;
        const height = number(rect?.height), width = number(rect?.width), x = number(rect?.x), y = number(rect?.y);
        return [x,y,width,height];
    }
    class DOMRectReadOnly {
        constructor(x=0,y=0,width=0,height=0) {
            geometrySet(this, {x:+x, y:+y, width:+width, height:+height, type:'DOMRectReadOnly'});
        }
        static fromRect(rect = undefined) { return new DOMRectReadOnly(...rectInit(rect)); }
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
            geometryGet(this).type = 'DOMRect';
        }
        static fromRect(rect = undefined) { return new DOMRect(...rectInit(rect)); }
        get x() { return data(this,true).x; }
        set x(v) { data(this,true).x = +v; }
        get y() { return data(this,true).y; }
        set y(v) { data(this,true).y = +v; }
        get width() { return data(this,true).width; }
        set width(v) { data(this,true).width = +v; }
        get height() { return data(this,true).height; }
        set height(v) { data(this,true).height = +v; }
    }
    function pointData(value,mutable=false) {
        const p=geometryGet(value);
        if (p?.type!=='DOMPoint' && (mutable || p?.type!=='DOMPointReadOnly')) throw new TypeError('Expected DOMPoint');
        return p;
    }
    function fromPoint(C,v) {
        const {x,y,z,w}=pointInit(v,TypeError);
        return new C(x,y,z,w);
    }
    class DOMPointReadOnly {
        constructor(x=0,y=0,z=0,w=1) {
            geometrySet(this,{type:'DOMPointReadOnly',x:+x,y:+y,z:+z,w:+w});
        }
        static fromPoint(v=undefined) {return fromPoint(DOMPointReadOnly,v);}
        matrixTransform(m=undefined) {return pointMatrixTransform(pointData(this),m,DOMPoint);}
        toJSON() {const {x,y,z,w}=pointData(this); return {x,y,z,w};}
    }
    class DOMPoint extends DOMPointReadOnly {
        constructor(x=0,y=0,z=0,w=1) {super(x,y,z,w);geometryGet(this).type='DOMPoint';}
        static fromPoint(v=undefined) {return fromPoint(DOMPoint,v);}
    }
    for (const key of ['x','y','z','w']) {
        Object.defineProperty(DOMPointReadOnly.prototype,key,{configurable:true,enumerable:true,get(){return pointData(this)[key];}});
        Object.defineProperty(DOMPoint.prototype,key,{configurable:true,enumerable:true,
            get(){return pointData(this,true)[key];},set(v){pointData(this,true)[key]=+v;}});
    }
    function quadPoints(v) {
        const q=geometryGet(v);
        if (q?.type!=='DOMQuad') throw new TypeError('Expected DOMQuad');
        return q.points;
    }
    class DOMQuad {
        constructor(p1=undefined,p2=undefined,p3=undefined,p4=undefined) {
            geometrySet(this,{type:'DOMQuad',points:[p1,p2,p3,p4].map(p=>fromPoint(DOMPoint,p))});
        }
        static fromRect(v=undefined) {
            const [x,y,width,height]=rectInit(v);
            return new DOMQuad({x,y},{x:x+width,y},{x:x+width,y:y+height},{x,y:y+height});
        }
        static fromQuad(v=undefined) {
            if (v!=null && typeof v!=='object' && typeof v!=='function') throw new TypeError('Expected DOMQuadInit');
            const q=Object.create(DOMQuad.prototype);
            geometrySet(q,{type:'DOMQuad',points:['p1','p2','p3','p4'].map(k=>fromPoint(DOMPoint,v?.[k]))});
            return q;
        }
        get p1(){return quadPoints(this)[0];}
        get p2(){return quadPoints(this)[1];}
        get p3(){return quadPoints(this)[2];}
        get p4(){return quadPoints(this)[3];}
        getBounds() {
            const p=quadPoints(this), xs=p.map(v=>geometryGet(v).x), ys=p.map(v=>geometryGet(v).y);
            const x=min(...xs), y=min(...ys);
            return new DOMRect(x,y,max(...xs)-x,max(...ys)-y);
        }
        toJSON() {
            const [p1,p2,p3,p4]=quadPoints(this);
            return {p1,p2,p3,p4};
        }
    }
    for (const C of [DOMRectReadOnly, DOMRect, DOMPointReadOnly, DOMPoint, DOMQuad]) {
        for (const key of Object.getOwnPropertyNames(C.prototype)) {
            if (key !== 'constructor') Object.defineProperty(C.prototype,key,{enumerable:true});
        }
        for (const name of ['fromRect','fromPoint','fromQuad'])
            if (Object.hasOwn(C,name)) Object.defineProperty(C,name,{enumerable:true});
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
    return {__proto__:null, DOMPoint, SVGPoint:DOMPoint, DOMPointReadOnly, DOMQuad, DOMRectReadOnly, DOMRect, DOMRectList, SVGRect:DOMRect, ResizeObserverSize, ResizeObserverEntry, ResizeObserver};
})

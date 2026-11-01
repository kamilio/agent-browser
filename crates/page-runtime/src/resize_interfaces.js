((ops, win, TypeError, freeze) => {
    class DOMRectReadOnly {
        #x; #y; #width; #height;
        constructor(x=0,y=0,width=0,height=0) {
            this.#x = +x; this.#y = +y; this.#width = +width; this.#height = +height;
        }
        static fromRect(rect = {}) { return new DOMRectReadOnly(rect.x, rect.y, rect.width, rect.height); }
        get x() { return this.#x; }
        get y() { return this.#y; }
        get width() { return this.#width; }
        get height() { return this.#height; }
        get left() { return Math.min(this.#x,this.#x+this.#width); }
        get right() { return Math.max(this.#x,this.#x+this.#width); }
        get top() { return Math.min(this.#y,this.#y+this.#height); }
        get bottom() { return Math.max(this.#y,this.#y+this.#height); }
        toJSON() { const {x,y,width,height,top,right,bottom,left}=this; return {x,y,width,height,top,right,bottom,left}; }
    }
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
    return {__proto__:null, DOMRectReadOnly, ResizeObserverSize, ResizeObserverEntry, ResizeObserver};
})

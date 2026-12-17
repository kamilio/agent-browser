    let isVideoFrame, copyVideoFrame;
    const FrameBytes = Uint8Array, FramePixels = Uint8ClampedArray, FrameWords = Uint32Array;
    const writeFrameBytes = Function.prototype.call.bind(FrameBytes.prototype.set);
    const frameResource = Symbol();
    const frameBuffer = Function.prototype.call.bind(Object.getOwnPropertyDescriptor(Object.getPrototypeOf(FrameBytes.prototype), 'buffer').get);
    const frameOffset = Function.prototype.call.bind(Object.getOwnPropertyDescriptor(Object.getPrototypeOf(FrameBytes.prototype), 'byteOffset').get);
    const frameSlice = (bytes, start, end) => new FrameBytes(frameBuffer(bytes), frameOffset(bytes) + start, end - start);
    const FrameRect = globalThis.DOMRectReadOnly = class DOMRectReadOnly {
        #x; #y; #width; #height;
        constructor(x=0,y=0,width=0,height=0) {
            this.#x = +x; this.#y = +y; this.#width = +width; this.#height = +height;
        }
        static fromRect(rect = {}) { return new FrameRect(rect.x, rect.y, rect.width, rect.height); }
        get x() { return this.#x; }
        get y() { return this.#y; }
        get width() { return this.#width; }
        get height() { return this.#height; }
        get left() { return Math.min(this.#x,this.#x+this.#width); }
        get right() { return Math.max(this.#x,this.#x+this.#width); }
        get top() { return Math.min(this.#y,this.#y+this.#height); }
        get bottom() { return Math.max(this.#y,this.#y+this.#height); }
        toJSON() { const {x,y,width,height,top,right,bottom,left}=this; return {x,y,width,height,top,right,bottom,left}; }
    };
    function frameRotation(value) {
        const degrees = +value;
        if (!Number.isFinite(degrees)) throw new TypeError('Invalid frame rotation');
        return (Math.round((degrees % 360) / 90) * 90 + 360) % 360;
    }
    function frameRect(rect, format, width, height) {
        const x = Math.trunc(rect.x ?? 0), y = Math.trunc(rect.y ?? 0);
        const w = Math.trunc(rect.width ?? 0), h = Math.trunc(rect.height ?? 0);
        if (!(x >= 0 && y >= 0 && w > 0 && h > 0 && x+w <= width && y+h <= height) ||
            ((/^I42[02]/.test(format) || format === 'NV12') && x % 2) ||
            ((format.startsWith('I420') || format === 'NV12') && y % 2)) throw new TypeError('Invalid frame rectangle');
        return {x,y,width:w,height:h};
    }
    function framePlanes(format, width, height, layout, crop) {
        const yuv = /^I(420|422|444)(A?)(P10|P12)?$/.exec(format);
        const sample = yuv?.[3] ? 2 : 1;
        // Horizontal subsampling, vertical subsampling, bytes per sample.
        const chroma = [yuv?.[1] === '444' ? 1 : 2, yuv?.[1] === '420' ? 2 : 1, sample];
        const full = [1,1,sample];
        const shapes = yuv ? [full,chroma,chroma] : format === 'NV12' ? [full,[2,2,2]] : [[1,1,4]];
        if (yuv?.[2]) shapes.push(full);
        if (layout && layout.length !== shapes.length) throw new TypeError('Invalid plane count');
        let end = 0;
        const planes = [];
        for (const [sx,sy,bytes] of shapes) {
            const index = planes.length, rowBytes = Math.ceil(width/sx)*bytes, rows = Math.ceil(height/sy);
            const offset = layout ? Number(layout[index].offset) : end;
            const stride = layout ? Number(layout[index].stride) : rowBytes;
            const limit = offset + stride * rows;
            if (!Number.isSafeInteger(offset) || offset < 0 || !Number.isSafeInteger(stride) ||
                stride < rowBytes || limit > 0xffffffff ||
                planes.some(p => p.base < limit && offset < p.limit)) throw new TypeError('Invalid plane layout');
            planes.push({base:offset,limit,stride,
                offset:crop ? offset + crop.y/sy*stride + crop.x/sx*bytes : offset,
                rowBytes:crop ? Math.ceil(crop.width/sx)*bytes : rowBytes,
                rows:crop ? Math.ceil(crop.height/sy) : rows});
            end = Math.max(end,limit);
        }
        return {planes,size:end};
    }
    function copyFramePlanes(out, output, bytes, input) {
        for (let i = 0; i < input.planes.length; i++) {
            const from = input.planes[i], to = output.planes[i];
            if (from.stride === from.rowBytes && to.stride === from.rowBytes)
                writeFrameBytes(out, frameSlice(bytes, from.offset, from.offset + from.rows*from.rowBytes), to.offset);
            else for (let row=0; row < from.rows; row++) {
                const start = from.offset + row * from.stride;
                writeFrameBytes(out, frameSlice(bytes, start, start + from.rowBytes), to.offset + row * to.stride);
            }
        }
    }
    const closedFrameColor = Object.freeze({primaries:null,transfer:null,matrix:null,fullRange:null});
    function copyFormat(source, requested, colorSpace) {
        if (requested === undefined) return source;
        if (!/^(RGBA|BGRA|RGBX|BGRX)$/.test(requested) ||
            (colorSpace !== undefined && colorSpace !== 'srgb' && colorSpace !== 'display-p3'))
            throw new DOMException('Unsupported frame conversion','NotSupportedError');
        return requested;
    }
    function convertPacked(bytes, source, target) {
        const out = new FrameBytes(bytes);
        const swap = source[0] !== target[0], opaque = source.endsWith('X') || target.endsWith('X');
        for (let i=0; i<out.length; i+=4) {
            if (swap) { const red=out[i]; out[i]=out[i+2]; out[i+2]=red; }
            if (opaque) out[i+3]=255;
        }
        return out;
    }
    function nativeFrameRgba(bytes, width, height, format, color, target) {
        const rgba = new FrameBytes(width*height*4);
        if (!host.frameRgba(bytes,rgba,width,height,format,color,target)) throw new DOMException('Unsupported frame color conversion','NotSupportedError');
        return rgba;
    }
    const canvasColors = {
        'srgb': {primaries:'bt709',transfer:'iec61966-2-1'},
        'display-p3': {primaries:'smpte432',transfer:'iec61966-2-1'}
    };
    host.canvasPixelsIn = (pixels, width, height, from, to) => {
        if (from === to || !pixels) return pixels;
        const bytes = new FrameBytes(frameBuffer(pixels),frameOffset(pixels),pixels.byteLength);
        return nativeFrameRgba(bytes,width,height,'RGBA',canvasColors[from],to);
    };
    function packedInSpace(r,target) {
        return /^(RGB|BGR)/.test(r.format) && r.colorSpace.fullRange !== false && (r.colorSpace.transfer ?? 'iec61966-2-1') === 'iec61966-2-1' &&
            (r.colorSpace.primaries ?? 'bt709') === (target === 'display-p3' ? 'smpte432' : 'bt709');
    }
    function frameRgba(r, target) {
        const cached = target === 'display-p3' ? r.p3Pixels : r.pixels;
        if (cached) return cached;
        const pixels = packedInSpace(r,target)
            ? (r.format[0] === 'R' ? r.bytes : convertPacked(r.bytes,r.format,'RGBA'))
            : nativeFrameRgba(r.bytes,r.width,r.height,r.format,r.colorSpace,target);
        if (target === 'display-p3') r.p3Pixels = pixels;
        else r.pixels = pixels;
        return pixels;
    }
    function discardFrameAlpha(r) {
        if (/^(RGBA|BGRA)$/.test(r.format)) {
            const format = r.format.slice(0,3)+'X';
            return {...r, format, bytes:convertPacked(r.bytes,r.format,format), pixels:null,p3Pixels:null,visiblePixels:null};
        }
        if (/^I[0-9]+A/.test(r.format)) {
            const format = r.format.replace('A','');
            return {...r, format, pixels:null,p3Pixels:null,visiblePixels:null, bytes:frameSlice(r.bytes,0,framePlanes(format,r.width,r.height).size)};
        }
        return r;
    }
    const PageVideoFrame = globalThis.VideoFrame = class VideoFrame {
        #resource;
        #timestamp;
        #duration;
        #renderPixels;
        #packedLayout;
        static {
            host.isVideoFrame = isVideoFrame = value => typeof value === 'object' && value !== null && #resource in value;
            host.imagePixels = (source, target = 'srgb') => {
                if (typeof source !== 'object' || source === null || !(#resource in source)) {
                    const pixels=source?._pixels;
                    return !pixels || (source._pixelColorSpace ?? 'srgb') === target ? pixels :
                        host.canvasPixelsIn(pixels,source.width,source.height,source._pixelColorSpace ?? 'srgb',target);
                }
                const r = source.#resource;
                if (!r) return null;
                const pixels = frameRgba(r,target);
                if (!r.visible && !r.rotation && !r.flip) return pixels;
                if (target === 'srgb' && r.visiblePixels) return r.visiblePixels;
                const w = r.visible?.width ?? r.width, h = r.visible?.height ?? r.height;
                const out = new FramePixels(w*h*4);
                if (r.rotation || r.flip) {
                    const src = new FrameWords(frameBuffer(pixels),frameOffset(pixels),r.width*r.height);
                    const dst = new FrameWords(frameBuffer(out));
                    const left = r.visible?.x ?? 0, top = r.visible?.y ?? 0;
                    const stride = r.rotation % 180 ? h : w;
                    for (let y=0; y<h; ++y) for (let x=0; x<w; ++x) {
                        const dx = r.rotation===90 ? h-1-y : r.rotation===180 ? w-1-x : r.rotation===270 ? y : x;
                        const dy = r.rotation===90 ? x : r.rotation===180 ? h-1-y : r.rotation===270 ? w-1-x : y;
                        dst[dy*stride + (r.flip ? stride-1-dx : dx)] = src[(top+y)*r.width+left+x];
                    }
                } else {
                    copyFramePlanes(out,framePlanes('RGBA',w,h),pixels,framePlanes('RGBA',r.width,r.height,null,r.visible));
                }
                if (target === 'srgb') r.visiblePixels = out;
                return out;
            };
            copyVideoFrame = (frame, move) => {
                if (!frame.#resource) throw new DOMException('Closed VideoFrame', 'DataCloneError');
                const copy = new VideoFrame(frameResource, frame);
                if (move) {
                    frame.#resource = null;
                    frame.#renderPixels = null;
                }
                return copy;
            };
        }
        constructor(data, init = {}, owned = undefined) {
            if (data === frameResource) {
                this.#resource = init.#resource;
                this.#timestamp = init.#timestamp;
                this.#duration = init.#duration;
                return;
            }
            if (data && typeof data === 'object' && #resource in data) {
                if (!data.#resource) throw new DOMException('Closed VideoFrame', 'InvalidStateError');
                this.#resource = data.#resource;
                if (init.rotation !== undefined || init.flip !== undefined || init.visibleRect !== undefined || init.displayWidth !== undefined || init.displayHeight !== undefined) {
                    const r = data.#resource;
                    const visible = init.visibleRect === undefined ? r.visible : frameRect(init.visibleRect,r.format,r.width,r.height);
                    const delta = frameRotation(init.rotation ?? 0);
                    const rotation = (r.rotation + (r.flip ? 360-delta : delta)) % 360;
                    const swap = rotation % 180;
                    this.#resource = {...r, visible, rotation, flip:r.flip !== Boolean(init.flip), visiblePixels:null, publicRect:null,
                        displayWidth:Number((swap ? init.displayHeight : init.displayWidth) ?? Math.round(r.displayWidth*(visible?.width ?? r.width)/(r.visible?.width ?? r.width))),
                        displayHeight:Number((swap ? init.displayWidth : init.displayHeight) ?? Math.round(r.displayHeight*(visible?.height ?? r.height)/(r.visible?.height ?? r.height)))};
                    this.#validateDisplay(init);
                }
                if (init.alpha === 'discard') this.#resource = discardFrameAlpha(this.#resource);
                this.#timestamp = init.timestamp ?? data.#timestamp;
                this.#duration = init.duration ?? data.#duration;
                return;
            }
            const raw = owned === frameResource ? data : ArrayBuffer.isView(data) ? new FrameBytes(data.buffer, data.byteOffset, data.byteLength) :
                data instanceof ArrayBuffer || (typeof SharedArrayBuffer === 'function' && data instanceof SharedArrayBuffer) ? new FrameBytes(data) : null;
            const video = !raw && data?.tagName === 'VIDEO';
            if (!raw && !(data && typeof data === 'object' &&
                (isOffscreen(data) || isBitmap(data) || video || data.tagName === 'CANVAS' || data.tagName === 'IMG')))
                throw new TypeError('Expected a frame source');
            if (init.timestamp === undefined && !video) throw new TypeError('Missing frame timestamp');
            const image = !raw && data.tagName === 'IMG' ? data._ensureDecodedImage(true) : null;
            if (!raw && data.tagName === 'IMG' && !image) throw new DOMException('Undecoded image source','InvalidStateError');
            const canvasSize = !raw && host.canvasImageSize(data);
            let width = Number(raw ? init.codedWidth : video ? data.videoWidth : image?.width ?? canvasSize?.[0] ?? data.width);
            let height = Number(raw ? init.codedHeight : video ? data.videoHeight : image?.height ?? canvasSize?.[1] ?? data.height);
            if (!raw && (!width || !height)) throw new DOMException('Empty image source','InvalidStateError');
            if (!Number.isSafeInteger(width) || width <= 0 || !Number.isSafeInteger(height) || height <= 0)
                throw new TypeError('Invalid frame dimensions');
            const format = init.format || (raw ? 'I420' : 'RGBA');
            if (!/^(?:I(?:420|422|444)A?(?:P10|P12)?|NV12|RGBA|RGBX|BGRA|BGRX)$/.test(format))
                throw new TypeError('Invalid frame format');
            let visible = init.visibleRect === undefined ? null : frameRect(init.visibleRect,format,width,height);
            let bytes = raw;
            if (raw && owned !== frameResource) {
                const input = framePlanes(format,width,height,init.layout,visible);
                if (raw.byteLength < input.size) throw new TypeError('Frame buffer is too small');
                if (visible) { width=visible.width; height=visible.height; }
                const packed = !visible && !init.layout ? input : framePlanes(format,width,height);
                bytes = new FrameBytes(packed.size);
                if (input === packed) writeFrameBytes(bytes,frameSlice(raw,0,packed.size));
                else copyFramePlanes(bytes,packed,raw,input);
                visible = null;
            }
            const source = video ? data.srcObject?.getVideoTracks?.()[0]?._sourceCanvas : data;
            let pixels = owned === frameResource ? init._pixels : !raw ? image?.pixels ?? source?._pixels : null;
            if (!raw && ((image?.pixelWidth ?? source?._pixelWidth ?? width) !== width ||
                         (image?.pixelHeight ?? source?._pixelHeight ?? height) !== height)) {
                const canvas = new OffscreenCanvas(width,height);
                const ctx = canvas.getContext('2d',{colorSpace:source._pixelColorSpace ?? 'srgb'});
                ctx.drawImage(source,0,0,width,height);
                pixels = ctx.getImageData(0,0,width,height).data;
            }
            if (!raw && format === 'RGBA') bytes = pixels ? new FrameBytes(pixels) : new FrameBytes(width*height*4);
            if (format.endsWith('X') && bytes) for (let i=3; i<bytes.length; i+=4) bytes[i]=255;
            const rgb = /^(RGB|BGR)/.test(format);
            const rotation = frameRotation(init.rotation ?? 0);
            const swap = rotation % 180;
            this.#resource = {
                bytes, visible, rotation, flip:Boolean(init.flip),
                pixels: owned === frameResource ? pixels : null,
                format, width, height,
                displayWidth:Number((swap ? init.displayHeight : init.displayWidth) ?? visible?.width ?? width),
                displayHeight:Number((swap ? init.displayWidth : init.displayHeight) ?? visible?.height ?? height),
                colorSpace:Object.freeze({...(init.colorSpace ?? {primaries:!raw && source?._pixelColorSpace === 'display-p3' ? 'smpte432' : 'bt709',transfer:rgb?"iec61966-2-1":"bt709",matrix:rgb?"rgb":"bt709",fullRange:rgb})})
            };
            this.#validateDisplay(init);
            if (init.alpha === 'discard') this.#resource = discardFrameAlpha(this.#resource);
            this.#timestamp = init.timestamp ?? Math.round((data.currentTime || 0)*1000000);
            this.#duration = init.duration ?? null;
        }
        #validateDisplay(init) {
            const {displayWidth:w,displayHeight:h} = this.#resource;
            if ((init.displayWidth === undefined) !== (init.displayHeight === undefined) ||
                !Number.isInteger(w) || !Number.isInteger(h) || w <= 0 || h <= 0 || w > 0xffffffff || h > 0xffffffff)
                throw new TypeError('Invalid display size');
        }
        get codedRect() { const r=this.#resource; return r ? r.codedRect ??= new FrameRect(0,0,r.width,r.height) : null; }
        get visibleRect() {
            const r=this.#resource;
            return r?.visible ? r.publicRect ??= new FrameRect(r.visible.x,r.visible.y,r.visible.width,r.visible.height) : this.codedRect;
        }
        get format() { return this.#resource?.format ?? null; }
        get codedWidth() { return this.#resource?.width ?? 0; }
        get codedHeight() { return this.#resource?.height ?? 0; }
        get rotation() { return this.#resource?.rotation ?? 0; }
        get flip() { return this.#resource?.flip ?? false; }
        get displayWidth() { const r=this.#resource; return r ? r.rotation % 180 ? r.displayHeight : r.displayWidth : 0; }
        get displayHeight() { const r=this.#resource; return r ? r.rotation % 180 ? r.displayWidth : r.displayHeight : 0; }
        get width() { const r=this.#resource; return r ? r.rotation % 180 ? r.visible?.height ?? r.height : r.visible?.width ?? r.width : 0; }
        get height() { const r=this.#resource; return r ? r.rotation % 180 ? r.visible?.width ?? r.width : r.visible?.height ?? r.height : 0; }
        get timestamp() { return this.#timestamp; }
        get duration() { return this.#duration; }
        get colorSpace() { return this.#resource?.colorSpace ?? closedFrameColor; }
        get _pixels() {
            if (!this.#resource) return null;
            return this.#renderPixels ??= new FramePixels(host.imagePixels(this));
        }
        allocationSize(options = {}) {
            if (!this.#resource) throw new DOMException('Closed VideoFrame', 'InvalidStateError');
            const r=this.#resource;
            const format=copyFormat(r.format,options.format,options.colorSpace);
            const rect=options.rect === undefined ? r.visible : frameRect(options.rect,r.format,r.width,r.height);
            return framePlanes(format,rect?.width ?? r.width,rect?.height ?? r.height,options.layout).size;
        }
        async copyTo(dest, options = {}) {
            if (!this.#resource) throw new DOMException('Closed VideoFrame', 'InvalidStateError');
            if (!ArrayBuffer.isView(dest) && !(dest instanceof ArrayBuffer) &&
                !(typeof SharedArrayBuffer === 'function' && dest instanceof SharedArrayBuffer))
                throw new TypeError('Expected a BufferSource');
            const view = ArrayBuffer.isView(dest) ? new FrameBytes(dest.buffer, dest.byteOffset, dest.byteLength) :
                new FrameBytes(dest);
            const r=this.#resource;
            const format=copyFormat(r.format,options.format,options.colorSpace);
            const rect=options.rect === undefined ? r.visible : frameRect(options.rect,r.format,r.width,r.height);
            const input=!rect && format === r.format
                ? (this.#packedLayout ??= framePlanes(format,r.width,r.height))
                : framePlanes(format,r.width,r.height,null,rect);
            const output=rect || options.layout ? framePlanes(format,rect?.width ?? r.width,rect?.height ?? r.height,options.layout) : input;
            if (view.length < output.size) throw new TypeError('Destination is too small');
            if (r.bytes) {
                let bytes = r.bytes, source = r.format;
                if (options.format !== undefined && !packedInSpace(r,options.colorSpace ?? 'srgb')) {
                    bytes = frameRgba(r,options.colorSpace ?? 'srgb');
                    source = 'RGBA';
                }
                if (input === output) writeFrameBytes(view,bytes);
                else copyFramePlanes(view,output,bytes,input);
                if (source !== format && (format[0] !== source[0] || format.endsWith('X'))) {
                    const plane = output.planes[0];
                    const swap = format[0] !== source[0];
                    for (let row=0; row<plane.rows; row++) {
                        const start=plane.offset+row*plane.stride;
                        for (let i=start; i<start+plane.rowBytes; i+=4) {
                            if (swap) { const red=view[i]; view[i]=view[i+2]; view[i+2]=red; }
                            if (format.endsWith('X')) view[i+3]=255;
                        }
                    }
                }
            }
            return output.planes.map(({offset,stride}) => ({offset,stride}));
        }
        clone() {
            if (!this.#resource) throw new DOMException('Closed VideoFrame', 'InvalidStateError');
            return new VideoFrame(frameResource, this);
        }
        close() { this.#resource = null; this.#renderPixels = null; }
    };

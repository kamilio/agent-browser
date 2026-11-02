use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn css_color_edits_preserve_priorities_and_linear_p3_paint() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>canvas {color:green;color:bad}</style><canvas></canvas>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const canvas = document.querySelector('canvas'), s = canvas.style;
        if (getComputedStyle(canvas).color !== 'rgb(0, 128, 0)') throw Error('invalid declaration won');
        canvas.setAttribute('style','color::bad');
        if (s.length || canvas.getAttribute('style') !== 'color::bad') throw Error('style attribute changed');
        s.setProperty('color', '#123', 'important');
        s.color = 'rgb(calc(1) 2 3); width: 100px';
        if (s.cssText !== 'color: rgb(17, 34, 51) !important;') throw Error('invalid edit: '+s.cssText);
        s.color = 'color(display-p3-linear 50% .5 .5)';
        if (s.color !== 'color(display-p3-linear 0.5 0.5 0.5)' || s.getPropertyPriority('color') ||
            getComputedStyle(canvas).color !== s.color) throw Error('linear P3 declaration');
        const ctx = canvas.getContext('2d');
        ctx.fillStyle = s.color;
        ctx.fillRect(0, 0, 1, 1);
        if (String(ctx.getImageData(0,0,1,1).data) !== '188,188,188,255') throw Error('linear P3 transfer');
    "#, "css-colors.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn relative_colors_resolve_typed_channels_and_follow_the_foreground() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<canvas style='background-color:rgb(from currentColor b calc(g / 2) r);color:#4080c0'></canvas>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const canvas = document.querySelector('canvas'), ctx = canvas.getContext('2d');
        const relative = 'rgb(from currentColor b calc(g / 2) r)';
        ctx.fillStyle = relative;
        if (ctx.fillStyle !== getComputedStyle(canvas).backgroundColor) throw Error('style and canvas disagree');
        ctx.fillRect(0,0,1,1);
        if (String(ctx.getImageData(0,0,1,1).data) !== '192,64,64,255') throw Error('relative pixel');
        canvas.style.color = 'green';
        if (getComputedStyle(canvas).backgroundColor === ctx.fillStyle) throw Error('stale foreground');
        ctx.fillStyle = 'color(from color(display-p3 none 1 0 / none) display-p3 b g r)';
        if (ctx.fillStyle !== 'color(display-p3 0 1 none / none)') throw Error('missing channels');
        for (const value of ['rgb(from red r g calc(b + 1%))', 'hsl(from red calc(h + 10deg) s l)',
                             'rgb(from red r g 1.)', 'rgb(from red r g b / alpha / 1)'])
            if (CSS.supports('color', value)) throw Error('accepted ' + value);
        if (!CSS.supports('color', 'hsl(from red calc(0.5turn + 45deg) s calc(sin(l) * 100))'))
            throw Error('channel arithmetic');
    "#, "relative-color.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn color_mix_uses_the_cascaded_foreground_and_matches_canvas_pixels() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<body style='color:magenta'><canvas style='background:color-mix(in srgb, currentColor, black);color:inherit'></canvas>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const canvas = document.querySelector('canvas'), style = getComputedStyle(canvas);
        const mix = 'color-mix(in srgb, black, currentColor)';
        const ctx = canvas.getContext('2d');
        ctx.fillStyle = mix;
        if (!CSS.supports('color', mix) || style.backgroundColor !== 'color(srgb 0.5 0 0.5)' ||
            ctx.fillStyle !== style.backgroundColor) throw Error('current color in a mix');
        ctx.fillRect(0, 0, 1, 1);
        if (String(ctx.getImageData(0, 0, 1, 1).data) !== '128,0,128,255') throw Error('mixed pixel');
        canvas.style.color = 'color-mix(in srgb, currentColor 50%, blue 50%)';
        if (style.color !== 'color(srgb 0.5 0 1)' || style.backgroundColor !== 'color(srgb 0.25 0 0.5)')
            throw Error('foreground inheritance or background did not update');
        ctx.fillStyle = mix;
        if (ctx.fillStyle !== style.backgroundColor) throw Error('stale canvas color');
        ctx.fillStyle = 'color-mix(in srgb, color(srgb 1 none 0 / none), color(srgb 0 0 1 / 0.5))';
        if (ctx.fillStyle !== 'color(srgb 0.5 0 0.5 / 0.5)') throw Error('borrow alpha before mixing');
        ctx.fillStyle = 'green';
        ctx.fillStyle = 'color-mix(in srgb, red 25%, color-mix(in srgb, blue, blue) 25%)';
        if (ctx.fillStyle !== 'color(srgb 0.5 0 0.5 / 0.5)') throw Error('nested mix alpha');
        if (CSS.supports('color', 'color-mix(in srgb longer hue, red, blue)') ||
            CSS.supports('color', 'color-mix(red 1.%, blue)') ||
            CSS.supports('color', 'color-mix(red 101%, blue)') ||
            CSS.supports('color', 'color-mix(in srgb, red, )')) throw Error('invalid mix');
        const nested = 'color-mix(in srgb, red, '.repeat(90) + 'white' + ')'.repeat(90);
        if (CSS.supports('color', nested)) throw Error('nesting limit');
    "#, "mix.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn frame_copy_and_canvas_readback_match_reference_colors() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "",
        "https://color.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        (async () => {
            function check(bytes,expected,tolerance=0) {
                if (bytes.length!==expected.length || expected.some((v,i)=>Math.abs(bytes[i]-v)>tolerance))
                    throw Error(bytes+' expected '+expected);
            }
            // Limited-range BT.709 black and white, with independent alpha.
            const frame = new VideoFrame(Uint8Array.of(16,235,128,128,77,199),
                {format:'I420A',codedWidth:2,codedHeight:1,timestamp:0});
            const out = new Uint8Array(11).fill(13);
            await frame.copyTo(out,{format:'BGRA',layout:[{offset:2,stride:9}]});
            check(out,[13,13,0,0,0,77,255,255,255,199,13]);
            // SMPTE 170M / BT.601 matrix red, BT.709 primaries, sRGB transfer.
            const red = new VideoFrame(Uint8Array.of(81,90,240),{
                format:'NV12',codedWidth:1,codedHeight:1,timestamp:0,
                colorSpace:{matrix:'smpte170m',primaries:'bt709',transfer:'iec61966-2-1',fullRange:false}
            });
            await red.copyTo(out,{format:'RGBA'});
            check(out.slice(0,4),[254,0,0,255],1);
            // sRGB red (D65) encoded in Display P3, rounded to eight bits.
            const rgb = new VideoFrame(Uint8Array.of(255,0,0,63),{
                format:'RGBA',codedWidth:1,codedHeight:1,timestamp:0
            });
            await rgb.copyTo(out,{format:'BGRA',colorSpace:'display-p3'});
            check(out.slice(0,4),[35,51,234,63],1);
            const ctx = new OffscreenCanvas(1,1).getContext('2d',{colorSpace:'display-p3'});
            ctx.drawImage(rgb,0,0);
            check(ctx.getImageData(0,0,1,1).data,[234,51,35,63],1);
            check(ctx.getImageData(0,0,1,1,{colorSpace:'srgb'}).data,[255,0,0,63],2);
            // Source rectangles use display coordinates even when one display pixel
            // spans two coded pixels. The right half is solid red at intensity 40.
            const scaled = new VideoFrame(Uint8Array.of(10,0,0,255,10,0,0,255,40,0,0,255,40,0,0,255),{
                format:'RGBA',codedWidth:4,codedHeight:1,displayWidth:2,displayHeight:1,timestamp:0
            });
            const crop = new OffscreenCanvas(1,1).getContext('2d');
            crop.drawImage(scaled,1,0,1,1,0,0,1,1);
            check(crop.getImageData(0,0,1,1).data,[40,0,0,255]);
            // Rotation followed by a horizontal flip transposes these two pixels.
            const upright = new VideoFrame(scaled,{rotation:90,flip:true});
            const vertical = new OffscreenCanvas(1,2).getContext('2d');
            vertical.drawImage(upright,0,0,1,2);
            check(vertical.getImageData(0,0,1,2).data,[10,0,0,255,40,0,0,255]);
            // Bitmap crop coordinates use the oriented display size (1x2),
            // even though the frame holds four coded samples.
            const flipped = await createImageBitmap(upright,0,0,1,2,{imageOrientation:'flipY'});
            const turned = new VideoFrame(flipped,{timestamp:0});
            flipped.close();
            const turns = new Uint8Array(turned.allocationSize()); await turned.copyTo(turns);
            check(turns,[40,0,0,255,10,0,0,255]);
            // SVG supplied as bytes must use the root viewBox and preserve uncovered pixels.
            const svg = new TextEncoder().encode('<?xml version="1.0"?><svg viewBox="0 0 2 1"><rect width="1" height="1" fill="rgba(255,0,0,0.5)"/></svg>');
            const svgBitmap = await createImageBitmap(new Blob([svg],{type:'image/svg+xml'}));
            const painted = new OffscreenCanvas(2,1).getContext('2d');
            painted.drawImage(svgBitmap,0,0);
            check([svgBitmap.width,svgBitmap.height],[2,1]);
            check(painted.getImageData(0,0,2,1).data,[255,0,0,128,0,0,0,0]);
            for (const text of ['<svg width="0" viewBox="0 0 2 2"/>',
                                '<svg width="16384" height="16384"/>',
                                '<html><svg width="2" height="1"/></html>']) {
                let error;
                try { await createImageBitmap(new Blob([text],{type:'image/svg+xml'})); }
                catch (e) { error=e.name; }
                if (error!=='InvalidStateError') throw Error('accepted invalid SVG: '+text);
            }
            // Scale two pixels to three. The center mixes transparent blue
            // with opaque red and must remain red in unpremultiplied storage.
            const input=new ImageData(Uint8ClampedArray.of(255,0,0,255,0,0,255,0),2,1);
            const resized=await createImageBitmap(input,{resizeWidth:3,resizeHeight:1});
            const view=new OffscreenCanvas(3,1).getContext('2d'); view.drawImage(resized,0,0);
            check(view.getImageData(0,0,3,1).data,[255,0,0,255,255,0,0,128,0,0,0,0]);
            // Snapshot only the supplied view, independently of the original buffer.
            const backing=Uint8ClampedArray.of(0,0,0,0,33,67,99,255,0,0,0,0);
            const snapshot=await createImageBitmap(new ImageData(backing.subarray(4,8),1,1));
            backing.fill(0); view.drawImage(snapshot,0,0);
            check(view.getImageData(0,0,1,1).data,[33,67,99,255]);
            const original = new Uint8Array(upright.allocationSize());
            await upright.copyTo(original);
            check(original,[10,0,0,255,10,0,0,255,40,0,0,255,40,0,0,255]);
            // Half-transparent red over half-transparent blue. An overlapping
            // self-draw must read the original pixels before changing them.
            const layers = new OffscreenCanvas(3,1), layer = layers.getContext('2d');
            const base = layer.createImageData(3,1);
            base.data.set([0,0,255,128,34,34,34,255,0,0,0,0]);layer.putImageData(base,0,0);
            const overlay = new VideoFrame(Uint8Array.of(255,0,0,128,10,20,30,0),{
                format:'RGBA',codedWidth:2,codedHeight:1,timestamp:0
            });
            layer.drawImage(overlay,0,0);
            check(layer.getImageData(0,0,2,1).data,[170,0,85,192,34,34,34,255]);
            layer.drawImage(layers,0,0,2,1,1,0,2,1);
            check(layer.getImageData(2,0,1,1).data,[34,34,34,255]);
            layer.clearRect(0,0,3,1);
            layer.fillStyle = 'rgba(0,0,255,.5)';
            layer.fillRect(0,0,3,1);
            layer.save();
            layer.globalAlpha = 0.5;
            layer.globalAlpha = Infinity;
            layer.fillStyle = 'red';
            layer.fillStyle = 'rgb(100%,0,0)';
            layer.fillRect(1,1,-1,-1);
            layer.drawImage(overlay,1,0);
            layer.clearRect(2,0,1,1);
            check(layer.getImageData(0,0,3,1).data,[170,0,85,192,102,0,153,160,0,0,0,0]);
            layer.restore();
            if (layer.fillStyle!=='rgba(0, 0, 255, 0.5)' || layer.globalAlpha!==1) throw Error('paint state');
            // This P3 green is outside sRGB: routing a bitmap through sRGB loses it.
            const canvas = new OffscreenCanvas(1,1), wide=canvas.getContext('2d',{colorSpace:'display-p3'});
            const green = wide.createImageData(1,1); green.data.set([0,255,0,255]);
            wide.putImageData(green,0,0);
            const bitmap = canvas.transferToImageBitmap();
            const wideFrame = new VideoFrame(await createImageBitmap(bitmap),{timestamp:0});
            await wideFrame.copyTo(out,{format:'RGBA',colorSpace:'display-p3'});
            check(out.slice(0,4),[0,255,0,255]);
            // A two-pixel grayscale/alpha PNG; the image element's presentation
            // dimensions must not change the size of the video frame.
            const grayBytes = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAQAAABeK7cBAAAADUlEQVR4nGMIaFj6HwAFDgJ1bdu6XAAAAABJRU5ErkJggg=='),c=>c.charCodeAt(0));
            const grayBlob = new Blob([grayBytes],{type:'image/png'});
            const grayImage = new Image();
            grayImage.src = URL.createObjectURL(grayBlob);
            grayImage.width = 9;
            await grayImage.decode();
            const expectedGray = [80,80,80,128,165,165,165,255];
            for (const source of [grayImage, await createImageBitmap(grayBlob)]) {
                const grayFrame = new VideoFrame(source,{timestamp:0});
                check([grayFrame.codedWidth,grayFrame.codedHeight],[2,1]);
                await grayFrame.copyTo(out,{format:'RGBA'});
                check(out.slice(0,8),expectedGray);
            }
            let rejected = false;
            try { await createImageBitmap(new Blob([grayBytes.slice(0,33)],{type:'image/png'})); }
            catch(e) { rejected = e.name === 'InvalidStateError'; }
            if (!rejected) throw Error('Accepted PNG with no image data');
            // The offline Chromium reference draws the same SDR midtones for
            // BT.709 and sRGB transfer labels, but lightens linear-light input.
            for (const [transfer,expected] of [['bt709',[50,100,147,255]],['linear',[122,168,200,255]]]) {
                const mid = new VideoFrame(new Uint16Array([384,620,416]),{
                    format:'I420P10',codedWidth:1,codedHeight:1,timestamp:0,
                    colorSpace:{matrix:'bt709',primaries:'bt709',transfer,fullRange:false}
                });
                await mid.copyTo(out,{format:'RGBA'});
                check(out.slice(0,4),expected,4);
            }
            // Ten-bit planar samples are little endian, not their low eight bits.
            const deep = new VideoFrame(new Uint16Array([64,940,512,512]),{
                format:'I420P10',codedWidth:2,codedHeight:1,timestamp:0
            });
            await deep.copyTo(out,{format:'RGBX'});
            check(out.slice(0,8),[0,0,0,255,255,255,255,255]);
        })().then(()=>globalThis.result='pass', e=>globalThis.result=String(e))
    "#, "color.js", timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("String(globalThis.result)", "result.js", timeout)
            .unwrap(),
        "pass"
    );
}

#[test]
fn framebuffer_reads_the_attached_texture_after_the_source_frame_closes() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "",
        "https://color.test/",
        None,
    )
    .unwrap();
    let result = page.evaluate_to_string(r#"(() => {
        const gl = new OffscreenCanvas(2,2).getContext('webgl');
        const t = gl.createTexture(), fb = gl.createFramebuffer();
        gl.bindTexture(gl.TEXTURE_2D,t);
        gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,2,2,0,gl.RGBA,gl.UNSIGNED_BYTE,null);
        const frame = new VideoFrame(Uint8Array.of(200,80,40,128, 10,20,30,255),
                                    {format:'RGBA',codedWidth:1,codedHeight:2,timestamp:0});
        gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL,true);
        gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL,true);
        gl.texSubImage2D(gl.TEXTURE_2D,0,1,0,gl.RGBA,gl.UNSIGNED_BYTE,frame);
        frame.close();
        gl.bindTexture(gl.TEXTURE_2D,null);
        gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
        gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,t,0);
        const bytes = new Uint8Array(8);
        gl.readPixels(1,0,1,2,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
        const uploaded = String(bytes);
        gl.clearColor(0,1,0,0.5);
        gl.clear(gl.COLOR_BUFFER_BIT);
        gl.readPixels(-1,1,2,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
        const cleared = String(bytes);
        gl.deleteTexture(t);
        if (gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT)
            throw Error('deleted attachment still bound');
        if (gl.getError() !== gl.NO_ERROR) throw Error('unexpected upload or read error');
        gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
        if (gl.getError() !== gl.INVALID_FRAMEBUFFER_OPERATION) throw Error('incomplete read accepted');
        return uploaded+';'+cleared;
    })()"#, "framebuffer.js", timeout).unwrap();
    assert_eq!(result, "10,20,30,255,100,40,20,128;0,0,0,0,0,255,0,128");
}

#[test]
fn image_data_preserves_buffer_identity_through_clone_and_uploads_half_float_samples() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "",
        "https://color.test/",
        None,
    )
    .unwrap();
    let result = page
        .evaluate_to_string(
            r#"(() => {
        const canvas = document.createElement('canvas');
        canvas.setAttribute('width','12px'); canvas.setAttribute('height','  +2.9');
        const ctx=canvas.getContext('2d');ctx.fillStyle='red';ctx.fillRect(11,1,1,1);
        const edge=ctx.getImageData(11,1,2,1);
        if (canvas.width!==12 || canvas.height!==2 || String(edge.data)!=='255,0,0,255,0,0,0,0')
            throw Error('canvas attribute dimensions disagree with readback');
        const a = new ImageData(new Float16Array([0.5,0.25,1,1]),1,1,{pixelFormat:'rgba-float16'});
        const [image,data] = structuredClone([a,a.data],{transfer:[a.data.buffer]});
        if (!(image instanceof ImageData) || image.data !== data || a.data.byteLength !== 0)
            throw Error('ImageData clone lost its typed array');
        const gl = new OffscreenCanvas(1,1).getContext('webgl');
        const texture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D,texture);
        gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,image);
        gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
        gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,texture,0);
        const bytes=new Uint8Array(4);
        gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
        if (gl.getError()!==gl.NO_ERROR) throw Error('ImageData upload failed');
        return String(bytes);
    })()"#,
            "image-data.js",
            Duration::from_secs(2),
        )
        .unwrap();
    assert_eq!(result, "128,64,255,255");
}

#[test]
fn canvas_tile_writes_clip_rows_and_respect_the_image_data_view_offset() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<canvas width='6' height='5'></canvas>", "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const c=document.querySelector('canvas').getContext('2d');
        const bytes=new Uint8ClampedArray(7+4*4*4+11);
        const tile=new ImageData(bytes.subarray(7,71),4,4);
        for(let i=0;i<tile.data.length;i++) tile.data[i]=i+1;
        c.putImageData(tile,-1,1,0,1,4,3);
        const result=c.getImageData(0,0,6,5).data;
        for(let y=0;y<5;y++) for(let x=0;x<6;x++) for(let k=0;k<4;k++){
            const expected=y>=2 && x<3 ? tile.data[((y-1)*4+x+1)*4+k] : 0;
            if(result[(y*6+x)*4+k]!==expected) throw Error('pixel '+[x,y,k]);
        }
    "#,"clipped-tile.js",Duration::from_secs(2)).unwrap();
}

#[test]
fn draw_image_converts_only_the_selected_overload_before_reading_source_pixels() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<canvas width='2' height='1'></canvas>", "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const dst = document.querySelector('canvas').getContext('2d');
        const src = new OffscreenCanvas(1,1), paint = src.getContext('2d');
        const unreachable = {valueOf() { throw Error('unexpected coordinate conversion'); }};
        for (const fake of [Object.create(ImageBitmap.prototype), new Proxy(src, {}),
                            {tagName:'CANVAS',_pixels:new Uint8Array(4)}]) {
            try { dst.drawImage(fake, unreachable, 0); throw Error('accepted invalid source'); }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        dst.drawImage(document.createElementNS('http://www.w3.org/2000/svg','image'), 0, 0);
        dst.drawImage(src, 0,0,1,1, {valueOf() {
            paint.fillStyle='lime'; paint.fillRect(0,0,1,1); return 1;
        }},0,1,1, unreachable);
        if (String(dst.getImageData(1,0,1,1).data) !== '0,255,0,255') throw Error('stale pixels');
        const frame = new VideoFrame(src, {timestamp:0});
        try { dst.drawImage(frame, {valueOf(){ frame.close(); return 0; }}, 0); throw Error('accepted closed frame'); }
        catch (e) { if (e.name !== 'InvalidStateError') throw e; }
    "#, "draw-image-arguments.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn page_paint_matches_canvas_blending_clipping_and_later_pixel_writes() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>*{margin:0;padding:0}canvas{display:block;width:4px;height:1px;background:#fff}</style><canvas width=4 height=1></canvas>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const canvas=document.querySelector('canvas'), c=canvas.getContext('2d');
        c.fillStyle='blue'; c.fillRect(0,0,4,1); c.save();
        c.rect(1,0,2,1); c.clip(); c.globalCompositeOperation='copy';
        c.fillStyle='red'; c.fillRect(1,0,1,1); c.restore();
        if(c.globalCompositeOperation!=='source-over') throw Error('state did not restore');
        c.fillStyle='red'; c.globalCompositeOperation='hue'; c.fillRect(0,0,1,1);
        const data=c.createImageData(1,1); data.data.set([0,255,0,255]); c.putImageData(data,3,0);
        const expected='94,0,0,255,255,0,0,255,0,0,0,0,0,255,0,255';
        if (String(c.getImageData(0,0,4,1).data)!==expected) throw Error('unexpected composite: '+c.getImageData(0,0,4,1).data);
    "#, "composite.js", Duration::from_secs(2)).unwrap();
    let fb = page
        .with_layout(4., 1., agent_browser_layout::render_page_to_framebuffer)
        .unwrap();
    assert_eq!(
        fb.pixels,
        [
            [94, 0, 0, 255],
            [255, 0, 0, 255],
            [255; 4],
            [0, 255, 0, 255]
        ]
    );
    page.evaluate("canvas.setAttribute('width','4'); if(c.globalCompositeOperation!=='source-over') throw Error('resize');",
        "resize.js",Duration::from_secs(1)).unwrap();
    let fb = page
        .with_layout(4., 1., agent_browser_layout::render_page_to_framebuffer)
        .unwrap();
    assert_eq!(fb.pixels, [[255; 4]; 4]);
}

#[test]
fn mirrored_and_rotated_video_frames_reach_the_page_framebuffer() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>*{margin:0;padding:0}canvas{display:block;width:3px;height:2px;background:white}</style><canvas width=3 height=2></canvas>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(
        r#"
        const canvas=document.querySelector('canvas'), c=canvas.getContext('2d');
        const frame=new VideoFrame(Uint8Array.of(255,0,0,255, 0,255,0,255),
            {format:'RGBA',codedWidth:2,codedHeight:1,timestamp:0});
        c.setTransform(-1,0,0,1,2,0);
        const preview=new OffscreenCanvas(2,2).getContext('2d');
        preview.setTransform(-1,0,0,1,2,0);
        for(const alpha of [255,128]) {
            const colors=Uint8Array.of(255,0,0,255,0,255,0,alpha,0,0,255,255,255,255,0,255);
            const sample=new VideoFrame(colors,{format:'RGBA',codedWidth:2,codedHeight:2,timestamp:0});
            preview.fillStyle='black'; preview.fillRect(0,0,2,2); preview.drawImage(sample,0,0); sample.close();
            const expected=[0,alpha,0,255,255,0,0,255,255,255,0,255,0,0,255,255];
            if(String(preview.getImageData(0,0,2,2).data)!==String(expected))
                throw Error('mirrored camera row order or alpha');
        }
        const snapshot=c.getTransform(), copy=structuredClone(snapshot);
        snapshot.e=9;
        if (!(copy instanceof DOMMatrix) || copy.e!==2) throw Error('matrix clone');
        c.drawImage(frame,0,0);
        c.save();
        c.setTransform(0,1,-1,0,3,0);
        c.drawImage(frame,0,0); frame.close();
        c.restore();
        if (c.getTransform().a!==-1 || c.getTransform().e!==2) throw Error('restored matrix');
        c.beginPath(); c.moveTo(0,0); c.lineTo(1,0); c.lineTo(0,1); c.clip();
        const tile=c.createImageData(1,1); tile.data.set([0,0,255,255]); c.putImageData(tile,0,1);
        if (String(c.getImageData(0,0,3,2).data)!==
            '0,255,0,255,255,0,0,255,255,0,0,255,0,0,255,255,0,0,0,0,0,255,0,255')
            throw Error('canvas readback: '+c.getImageData(0,0,3,2).data);
    "#,
        "video-transform.js",
        Duration::from_secs(2),
    )
    .unwrap();
    let fb = page
        .with_layout(3., 2., agent_browser_layout::render_page_to_framebuffer)
        .unwrap();
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    assert_eq!(
        fb.pixels,
        [green, red, red, [0, 0, 255, 255], [255; 4], green]
    );
    page.evaluate(
        "canvas.width=3; if(!c.getTransform().isIdentity) throw Error('resize')",
        "resize.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn clipped_ellipse_updates_preserve_the_rest_of_the_painted_canvas() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>*{margin:0;padding:0}canvas{display:block}</style><canvas width=12 height=5></canvas>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(
        r#"
        const c=document.querySelector('canvas').getContext('2d');
        c.fillStyle='blue'; c.fillRect(0,0,12,5);
        c.fillStyle='red'; c.beginPath(); c.arc(2.5,2.5,2.4,0,2*Math.PI); c.fill();
        c.beginPath(); c.ellipse(8.5,2.5,2.4,2.4,0,0,2*Math.PI); c.clip();
        c.fillStyle='lime'; c.fillRect(0,0,12,5);
    "#,
        "badges.js",
        Duration::from_secs(2),
    )
    .unwrap();
    let fb = page
        .with_layout(12., 5., agent_browser_layout::render_page_to_framebuffer)
        .unwrap();
    for y in 0..5 {
        for x in 0..12 {
            let dy = y as i32 - 2;
            let inside = |cx: i32| (x as i32 - cx).pow(2) + dy * dy <= 5;
            let color = if inside(2) {
                [255, 0, 0, 255]
            } else if inside(8) {
                [0, 255, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            assert_eq!(fb.pixels[y * 12 + x], color, "pixel {x},{y}");
        }
    }
}

#[test]
fn transformed_bezier_paths_agree_on_hit_testing_fill_and_clipping() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "",
        "about:blank",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        const c=new OffscreenCanvas(64,24).getContext('2d');
        c.translate(2,2);
        c.moveTo(0,0);
        c.quadraticCurveTo(10,20,20,0);
        c.closePath();
        c.translate(24,0);
        c.moveTo(0,0); c.bezierCurveTo(0,20,20,20,20,0);
        c.resetTransform();
        c.fillStyle='red'; c.fill();
        c.clip(); c.fillStyle='lime'; c.fillRect(0,0,64,24);
        for (const [x,y,inside] of [[12,9,true],[12,13,false],[36,15,true],[36,18,false],
                                   [1,2,false],[25,2,false]]) {
            const pixel=c.getImageData(x,y,1,1).data;
            if (c.isPointInPath(x+0.5,y+0.5)!==inside ||
                String(pixel)!==(inside ? '0,255,0,255' : '0,0,0,0'))
                throw Error('curve mismatch at '+[x,y]+': '+pixel);
        }
    "#,
        "curves.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn rounded_panel_and_clipped_translucent_strokes_match_page_paint() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>*{margin:0;padding:0}canvas{display:block}</style><canvas width=12 height=8></canvas>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(
        r#"
        const c=document.querySelector('canvas').getContext('2d');
        c.fillStyle='white'; c.fillRect(0,0,12,8);
        c.beginPath(); c.roundRect(12,0,-12,8,[4,0,0,0]);
        c.fillStyle='blue'; c.fill();
        c.beginPath(); c.rect(1,1,7,6); c.clip();
        c.beginPath(); c.moveTo(-2,4); c.lineTo(12,4); c.moveTo(4,-2); c.lineTo(4,10);
        c.scale(2,1); c.lineWidth=2; c.strokeStyle='rgba(255,0,0,0.5)'; c.stroke();
        if (!c.isPointInStroke(3,1.5) || !c.isPointInStroke(11.5,4) || c.isPointInStroke(6.5,6.5))
            throw Error('stroke hit test does not match the transformed pen');
        if (String(c.getImageData(4,4,1,1).data)!=='128,0,127,255')
            throw Error('overlapping strokes must composite once');
    "#,
        "panel-stroke.js",
        Duration::from_secs(2),
    )
    .unwrap();
    let fb = page
        .with_layout(12., 8., agent_browser_layout::render_page_to_framebuffer)
        .unwrap();
    for y in 0..8 {
        for x in 0..12 {
            let dx = x as f32 + 0.5 - 8.;
            let dy = y as f32 + 0.5 - 4.;
            let expected = if dx > 0. && dy < 0. && dx * dx + dy * dy > 16. {
                [255; 4]
            } else if (1..8).contains(&x)
                && (1..7).contains(&y)
                && ((2..6).contains(&x) || (3..5).contains(&y))
            {
                [128, 0, 127, 255]
            } else {
                [0, 0, 255, 255]
            };
            assert_eq!(fb.pixels[y * 12 + x], expected, "pixel {x},{y}");
        }
    }
}

#[test]
fn reusable_paths_draw_under_the_current_transform_without_changing_the_default_path() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<canvas width=30 height=17></canvas><iframe srcdoc=''></iframe>", "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const c=document.querySelector('canvas').getContext('2d');
        const w=document.querySelector('iframe').contentWindow;
        const src=new w.Path2D('m 1 1 h 4 v 3 h -4 z'), copy=new Path2D(src), dst=new Path2D();
        if(w.Path2D===Path2D || !(src instanceof w.Path2D)) throw Error('child path prototype');
        try {src.arc(0,0,-1,0,1);throw Error('accepted negative radius');}
        catch(e) {if(!(e instanceof w.DOMException) || e.name!=='IndexSizeError') throw e;}
        try {structuredClone(src);throw Error('cloned a Path2D');}
        catch(e) {if(e.name!=='DataCloneError') throw e;}
        dst.addPath(copy,{a:2,d:2,e:3,f:1});
        copy.rect(0,0,30,17); src.rect(0,0,30,17);
        c.rect(0,0,2,2); c.translate(4,2);
        c.fillStyle='red'; c.fill(dst);
        c.fillStyle='blue'; c.fill();
        for(let y=0;y<17;y++) for(let x=0;x<30;x++) {
            const inside=x>=9 && x<17 && y>=5 && y<11;
            if(c.isPointInPath(dst,x+.5,y+.5)!==inside) throw Error('hit test '+[x,y]);
            const expect=inside ? '255,0,0,255' : x<2 && y<2 ? '0,0,255,255' : '0,0,0,0';
            if(String(c.getImageData(x,y,1,1).data)!==expect) throw Error('pixel '+[x,y]);
        }
        const line=new Path2D(); line.moveTo(1,1); line.lineTo(5,1);
        line.addPath(line,{f:3}); line.lineTo(5,8);
        c.resetTransform(); c.lineWidth=2; c.strokeStyle='lime'; c.stroke(line);
        if(!c.isPointInStroke(line,5,7) || c.isPointInStroke(line,2,2.5) ||
           String(c.getImageData(5,7,1,1).data)!=='0,255,0,255') throw Error('self-add endpoint');
        const curved=new Path2D(); curved.moveTo(0,0); curved.quadraticCurveTo(5,10,10,0);
        c.scale(2,2); c.clip(curved); c.fillStyle='white'; c.fillRect(0,0,15,8);
        if(String(c.getImageData(10,8,1,1).data)!=='255,255,255,255' ||
           String(c.getImageData(10,10,1,1).data)!=='255,0,0,255') throw Error('curve clip');
    "#,"reusable-path.js",Duration::from_secs(2)).unwrap();
}

#[test]
fn dashed_strokes_preserve_closed_joins_caps_and_subpath_phase() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "", "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const c=new OffscreenCanvas(40,30).getContext('2d'), ring=new Path2D();
        ring.rect(6,6,8,8); c.setLineDash([7,3]); c.lineWidth=4;
        c.stroke(ring);
        const alpha=(x,y)=>c.getImageData(x,y,1,1).data[3];
        // Both sides of the seam are painted; butt caps would miss the outer corner.
        if(!alpha(4,4) || !c.isPointInStroke(ring,4.5,4.5) || alpha(13,5)) throw Error('closed seam');
        c.save(); c.resetTransform(); c.setLineDash([0,4]); c.lineCap='round'; c.lineWidth=2;
        const p=new Path2D(); p.moveTo(19,2); p.lineTo(19,14); p.moveTo(23,3); p.lineTo(23,15);
        c.stroke(p);
        for(const [x,y,drawn] of [[19,2,true],[19,4,false],[19,14,true],[23,3,true],[23,5,false]]) {
            if(!!alpha(x,y)!==drawn || c.isPointInStroke(p,x+.5,y+.5)!==drawn) throw Error('dot at '+[x,y]);
        }
        c.restore();
        if(String(c.getLineDash())!=='7,3' || c.lineCap!=='butt') throw Error('saved dash');
        const copy=c.getLineDash();copy[0]=100;
        try {c.setLineDash([NaN,Symbol()]);throw Error('did not finish conversions');} catch(e){if(!(e instanceof TypeError)) throw e;}
        if(c.getLineDash()[0]!==7) throw Error('mutated stored dash');
        c.setLineDash([2,3]); c.lineDashOffset=1; c.scale(2,1);
        const line=new Path2D('M8 22h10'); c.stroke(line);
        if(!alpha(16,22) || alpha(20,22) || !alpha(25,22)) throw Error('user-space dash length');
        c.save(); c.reset(); c.restore();
        if(alpha(4,4) || c.lineDashOffset!==0 || c.getLineDash().length || !c.getTransform().isIdentity)
            throw Error('reset retained pixels or saved state');
        c.setLineDash([4,4]); c.lineWidth=2;
        c.moveTo(-1e9,5); c.lineTo(1e9,5); c.stroke();
        for(let x=0;x<40;x++) if(alpha(x,5)!==(x%8<4 ? 255 : 0)) throw Error('culled phase at '+x);
        if (!c.isPointInStroke(999999993,5) || c.isPointInStroke(999999997,5))
            throw Error('hit test outside the canvas');
    "#,"dashed-path.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn ordinary_video_draws_update_page_paint_and_leave_offscreen_frames_readable() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>*{margin:0;padding:0}canvas{display:block;width:2px;height:1px}</style><canvas width=2 height=1></canvas>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const c=document.querySelector('canvas').getContext('2d');
        const frame=new VideoFrame(Uint8Array.of(255,0,0,255,0,255,0,255),
            {format:'RGBA',codedWidth:2,codedHeight:1,timestamp:0});
        c.fillStyle='white'; c.fillRect(0,0,2,1); c.drawImage(frame,0,0);
    "#,"video.js",Duration::from_secs(2)).unwrap();
    let pixels = |page: &PageRuntime| page.with_layout(2., 1., agent_browser_layout::render_page_to_framebuffer).unwrap().pixels;
    assert_eq!(pixels(&page), [[255,0,0,255],[0,255,0,255]]);
    page.evaluate(r#"
        c.clearRect(0,0,2,1); c.drawImage(frame,0,0);
        const initial=new OffscreenCanvas(2,1), tile=structuredClone(initial,{transfer:[initial]});
        const t=tile.getContext('2d');
        t.drawImage(frame,0,0); frame.close();
        if(t.canvas!==tile || String(t.getImageData(1,0,1,1).data)!=='0,255,0,255') throw Error('offscreen tile');
        t.fillStyle='blue'; t.fillRect(0,0,1,1);
        const held=new VideoFrame(tile,{timestamp:1});
        t.clearRect(0,0,2,1); c.drawImage(held,0,0,1,1,1,0,1,1); held.close();
    "#,"preview.js",Duration::from_secs(2)).unwrap();
    assert_eq!(pixels(&page), [[255,0,0,255],[0,0,255,255]]);
    page.evaluate(r#"
        c.reset(); const image=c.createImageData(1,1); image.data.set([0,255,0,255]); c.putImageData(image,1,0);
    "#,"upload.js",Duration::from_secs(2)).unwrap();
    assert_eq!(pixels(&page)[1], [0,255,0,255]);
}

#[test]
fn canvas_readback_follows_image_cors_through_redirects_and_bitmaps() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<canvas width=2 height=2></canvas>",
        "https://app.test/",
        None,
    )
    .unwrap();
    let svg=br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="red"/></svg>"#;
    page.register_virtual_response_with_headers(
        "/redir",
        302,
        vec![("Location".into(), "https://cdn.test/image.svg".into())],
        "",
    )
    .unwrap();
    page.register_virtual_response_with_headers(
        "https://cdn.test/image.svg",
        200,
        vec![("Access-Control-Allow-Origin".into(), "*".into())],
        svg,
    )
    .unwrap();
    page.evaluate(r#"
        const c=document.querySelector('canvas'),ctx=c.getContext('2d'),img=new Image();
        const blocked=f=>{try{f()}catch(e){if(e.name==='SecurityError') return;throw e;}throw Error('exposed opaque pixels')};
        const video=document.createElement('video');video.srcObject=c.captureStream();
        img.src='/redir';ctx.drawImage(img,0,0);
        blocked(()=>c.captureStream());
        blocked(()=>new VideoFrame(video,{timestamp:0}));
        const patternCanvas=document.createElement('canvas'),pat=patternCanvas.getContext('2d');
        pat.fillStyle=pat.createPattern(video,'repeat');blocked(()=>patternCanvas.toDataURL());
        const gl=document.createElement('canvas').getContext('webgl');
        gl.bindTexture(gl.TEXTURE_2D,gl.createTexture());
        blocked(()=>gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,video));
        blocked(()=>c.toDataURL());blocked(()=>c.toBlob(()=>{}));blocked(()=>ctx.getImageData(0,0,1,1));
        const off=new OffscreenCanvas(2,2);off.getContext('2d').drawImage(c,0,0);
        const bitmap=off.transferToImageBitmap();
        blocked(()=>new VideoFrame(bitmap,{timestamp:0}));
        ctx.reset();ctx.drawImage(bitmap,0,0);blocked(()=>c.toDataURL());c.width=2;
        const dest=document.createElement('canvas');dest.getContext('bitmaprenderer').transferFromImageBitmap(bitmap);
        blocked(()=>dest.toDataURL());dest.setAttribute('width','2');
        const clear=new Image();clear.src=dest.toDataURL();ctx.drawImage(clear,0,0);
        if(ctx.getImageData(0,0,1,1).data[3]) throw Error('resize retained previous pixels');
        img.crossOrigin='anonymous';ctx.drawImage(img,0,0);
        if (String(ctx.getImageData(0,0,1,1).data)!=='255,0,0,255' || !c.toDataURL().startsWith('data:image/png;base64,iVBOR'))
            throw Error('CORS-approved image not readable');
        img.crossOrigin='use-credentials';ctx.clearRect(0,0,2,2);ctx.drawImage(img,0,0);
        if (ctx.getImageData(0,0,1,1).data[3]) throw Error('credentialed wildcard accepted');
    "#,"canvas-origin.js",timeout).unwrap();
}

#[test]
fn canvas_exports_snapshot_all_pixels_before_the_callback_task() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<canvas width=180 height=140></canvas>",
        "about:blank",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const c=document.querySelector('canvas'), ctx=c.getContext('2d'), im=ctx.createImageData(180,140);
        for(let i=0;i<im.data.length;i+=4){im.data[i]=(i>>2)%251;im.data[i+3]=255}
        ctx.putImageData(im,0,0);
        const url=c.toDataURL(); let blob, offResult, order='';
        const off=new OffscreenCanvas(5,5);off.getContext('2d').fillRect(0,0,5,5);
        const opts={get quality(){order+='q';return {valueOf(){order+='n';return 0.8}}},get type(){order+='t';return 'image/jpeg'}};
        const proto=HTMLCanvasElement.prototype, original=proto.toBlob;
        proto.toBlob=()=>{throw Error('called public toBlob')};
        try { off.convertToBlob(opts).then(b=>offResult=b.type,e=>offResult=e.name); }
        finally { proto.toBlob=original; }
        const large=document.createElement('canvas');large.setAttribute('width','100000000');
        if (large.toDataURL()!=='data:,') throw Error('oversized canvas was exported');
        if(order!=='qnt') throw Error('dictionary conversion order: '+order);
        c.toBlob(b=>blob=b); ctx.clearRect(0,0,1,1);
        if (url===c.toDataURL() || blob!==undefined) throw Error('snapshot or callback timing');
    "#,"snapshot.js",timeout).unwrap();
    page.advance_timers(Duration::from_millis(20), timeout)
        .unwrap();
    page.evaluate(r#"
        if(offResult!=='image/jpeg') throw Error('offscreen export: '+offResult);
        const img=new Image();img.src=url;ctx.clearRect(0,0,180,140);ctx.drawImage(img,0,0);
        const last=ctx.getImageData(179,139,1,1).data;
        if(last[0]!==25199%251 || last[3]!==255) throw Error('lost end of image');
        if ('data:image/png;base64,'+blob._bytes.toBase64()!==url) throw Error('wrong blob snapshot');
    "#,"read-export.js",timeout).unwrap();
}

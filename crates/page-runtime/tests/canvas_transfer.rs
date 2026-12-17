use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn page() -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body style='margin:0'><canvas width='64' height='32'></canvas></body>",
        "https://canvas.test/",
        None,
    )
    .unwrap()
}

#[test]
fn worker_direct_eval_retains_local_canvas_bindings() {
    let mut page = page();
    let timeout = Duration::from_secs(3);
    page.evaluate(r#"
        let result;const url=URL.createObjectURL(new Blob([`
            const canvas=new OffscreenCanvas(4,4);canvas.getContext('2d');
            function attempt(value){try{eval('postMessage(value,[value])')}catch(e){postMessage(e.name)}}
            attempt(canvas);
        `],{type:'text/javascript'}));
        const worker=new Worker(url);worker.onmessage=e=>{result=e.data;worker.terminate();URL.revokeObjectURL(url)};
    "#, "worker-eval.js",timeout).unwrap();
    page.advance_timers(Duration::from_millis(50), timeout)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "result.js", timeout)
            .unwrap(),
        "InvalidStateError"
    );
}

#[test]
fn canvas_transfer_locks_placeholder_context_and_preserves_inherited_direction() {
    page().evaluate(r#"
        function check(v,m){if(!v)throw Error(m)}
        function invalid(f){try{f();throw Error('accepted operation')}catch(e){check(e.name==='InvalidStateError','wrong error '+e)}}
        for(const type of ['2d','webgl','bitmaprenderer']){
            const c=document.createElement('canvas');check(c.getContext(type),'context '+type);
            invalid(()=>c.transferControlToOffscreen());
        }
        const c=document.querySelector('canvas');c.dir='rtl';const source=c.transferControlToOffscreen();
        check(source instanceof OffscreenCanvas && source.width===64 && source.height===32,'transferred size');
        invalid(()=>c.transferControlToOffscreen());invalid(()=>c.getContext('2d'));invalid(()=>{c.width=7});invalid(()=>{c.height=9});
        c.setAttribute('width','200');c.setAttribute('height','100');
        check(c.width===200 && c.height===100 && c.clientWidth===64 && c.clientHeight===32,'placeholder attributes and bitmap size');
        c.style.width='128px';check(c.clientHeight===64,'placeholder bitmap aspect ratio');
        const copy=structuredClone(source,{transfer:[source]});
        check(source.width===0 && source.height===0,'sender detached');invalid(()=>source.getContext('2d'));
        c.dir='ltr';c.style.direction='ltr';
        const x=copy.getContext('2d');check(x.canvas===copy,'offscreen context owner');
        const rtl=()=>{const m=x.measureText('Hello');return m.actualBoundingBoxLeft>m.actualBoundingBoxRight};
        check(x.direction==='inherit' && rtl(),'inherited direction captured before transfer');
        x.direction='ltr';check(!rtl(),'explicit direction');x.reset();check(rtl(),'reset retains inherited direction');
        copy.width=80;check(rtl(),'resize retains inherited direction');
        invalid(()=>structuredClone(copy,{transfer:[copy]}));
    "#, "canvas-transfer.js",Duration::from_secs(3)).unwrap();
}

#[test]
fn worker_canvas_transfer_retains_direction_pixels_and_placeholder_owner() {
    let mut page = page();
    let timeout = Duration::from_secs(3);
    page.evaluate(r#"
        let result;const c=document.querySelector('canvas');c.dir='rtl';
        const first=c.transferControlToOffscreen();const moved=structuredClone(first,{transfer:[first]});
        c.dir='ltr';
        const url=URL.createObjectURL(new Blob([`
            onmessage=e=>{
                const c=e.data,x=c.getContext('2d');const m=x.measureText('Hello');
                c.width=48;c.height=24;x.fillStyle='lime';x.fillRect(0,0,48,24);
                postMessage({owner:x.canvas===c,rtl:m.actualBoundingBoxLeft>m.actualBoundingBoxRight});
            };
        `],{type:'text/javascript'}));
        const worker=new Worker(url);worker.onmessage=e=>{result=e.data;worker.terminate();URL.revokeObjectURL(url)};
        worker.postMessage(moved,[moved]);
    "#, "worker-canvas.js",timeout).unwrap();
    page.advance_timers(Duration::from_millis(50), timeout)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result.owner && result.rtl", "result.js", timeout)
            .unwrap(),
        "true"
    );
    page.with_tree(|tree| {
        let id = agent_browser_dom::DocumentQueries::query_selector(tree, tree.root(), "canvas")
            .unwrap()
            .unwrap();
        let bitmap = tree.canvas_placeholder(id).unwrap();
        assert_eq!((bitmap.width, bitmap.height), (48, 24));
        assert!(bitmap.pixels.iter().all(|p| *p == [0, 255, 0, 255]));
        assert_eq!(bitmap.pixels.len(), 48 * 24);
        let layout = agent_browser_layout::LayoutTree::compute(tree, 100., 100.);
        let image = agent_browser_layout::render_page_to_framebuffer(tree, &layout);
        assert_eq!(image.get_pixel(20, 10), Some([0, 255, 0, 255]));
    })
    .unwrap();
}

#[test]
fn placeholder_publishes_snapshots_and_survives_attribute_changes() {
    let mut page = page();
    let timeout = Duration::from_secs(3);
    page.evaluate(r#"
        const c=document.querySelector('canvas'),o=c.transferControlToOffscreen(),x=o.getContext('2d');
        o.width=40;o.height=20;x.fillStyle='red';x.fillRect(0,0,40,20);
        c.setAttribute('width','100');c.removeAttribute('height');
        if(c.clientWidth!==64 || c.clientHeight!==32)throw Error('published before rendering task');
    "#, "publish.js",timeout).unwrap();
    page.advance_timers(Duration::from_millis(20), timeout)
        .unwrap();
    page.evaluate(r#"
        if(c.clientWidth!==40 || c.clientHeight!==20)throw Error('published size');
        const d=document.createElement('canvas');d.width=40;d.height=20;const y=d.getContext('2d');
        y.drawImage(c,0,0);if(y.getImageData(39,19,1,1).data.join(',')!=='255,0,0,255')throw Error('placeholder image source');
        c.setAttribute('width','200');c.setAttribute('height','200');
        if(c.clientWidth!==40 || c.clientHeight!==20)throw Error('attributes resized bitmap');
        y.clearRect(0,0,40,20);y.drawImage(c,0,0);
        if(y.getImageData(39,19,1,1).data.join(',')!=='255,0,0,255')throw Error('attributes cleared bitmap');
        x.fillStyle='blue';x.fillRect(0,0,40,20);
        y.clearRect(0,0,40,20);y.drawImage(c,0,0);
        if(y.getImageData(0,0,1,1).data.join(',')!=='255,0,0,255')throw Error('snapshot aliased backing store');
    "#, "snapshot.js",timeout).unwrap();
    page.advance_timers(Duration::from_millis(20), timeout)
        .unwrap();
    let url = page
        .evaluate_to_string("c.toDataURL()", "export.js", timeout)
        .unwrap();
    let bytes = agent_browser_layout::decode_base64(url.split_once(',').unwrap().1).unwrap();
    let image = agent_browser_layout::decode_png(&bytes).unwrap();
    assert_eq!((image.width, image.height), (40, 20));
    assert!(
        image
            .framebuffer
            .pixels
            .iter()
            .all(|p| *p == [0, 0, 255, 255])
    );
    page.evaluate(r#"
        const frame=new VideoFrame(c,{timestamp:0});
        if(frame.codedWidth!==40 || frame.codedHeight!==20)throw Error('video frame bitmap size');frame.close();
        let bitmapResult;createImageBitmap(c).then(bitmap=>{
            bitmapResult=bitmap.width===40 && bitmap.height===20;
            y.clearRect(0,0,40,20);y.drawImage(bitmap,0,0);bitmap.close();
            bitmapResult=bitmapResult && y.getImageData(39,19,1,1).data.join(',')==='0,0,255,255';
        });
        const gl=new OffscreenCanvas(40,20).getContext('webgl');
        gl.bindTexture(gl.TEXTURE_2D,gl.createTexture());gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,c);
        const f=gl.createFramebuffer();gl.bindFramebuffer(gl.FRAMEBUFFER,f);gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,gl.getParameter(gl.TEXTURE_BINDING_2D),0);
        const pixel=new Uint8Array(4);gl.readPixels(39,19,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel);
        if(pixel.join(',')!=='0,0,255,255')throw Error('placeholder texture source');
    "#, "image-sources.js",timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("bitmapResult", "bitmap.js", timeout)
            .unwrap(),
        "true"
    );
}

#[test]
fn offscreen_webgl_bitmap_and_wide_color_publish_pixels() {
    let mut page = page();
    let timeout = Duration::from_secs(3);
    page.evaluate(r#"
        const canvases=['webgl','bitmaprenderer','2d'].map(type=>{
            const c=document.createElement('canvas');c.width=type==='webgl'?192:4;c.height=type==='webgl'?108:2;
            document.body.appendChild(c);const o=c.transferControlToOffscreen(),x=o.getContext(type,{colorSpace:'display-p3'});
            if(x.canvas!==o)throw Error('context owner '+type);
            if(type==='webgl'){x.clearColor(0,1,0,1);x.clear(x.COLOR_BUFFER_BIT)}
            else if(type==='bitmaprenderer')createImageBitmap(new ImageData(new Uint8ClampedArray([255,0,0,255]),1,1)).then(b=>x.transferFromImageBitmap(b));
            else{x.fillStyle='color(display-p3 1 0 0.5)';x.fillRect(0,0,4,2)}
            return {c,o,x};
        });
    "#, "contexts.js",timeout).unwrap();
    page.advance_timers(Duration::from_millis(50), timeout)
        .unwrap();
    page.evaluate(r#"
        const d=new OffscreenCanvas(4,2),y=d.getContext('2d');
        for(let i=0;i<3;i++){
            y.clearRect(0,0,4,2);y.drawImage(canvases[i].c,0,0,4,2);
            const actual=y.getImageData(0,0,1,1).data.join(',');
            const expected=i===0?'0,255,0,255':i===1?'255,0,0,255':canvases[i].x.getImageData(0,0,1,1,{colorSpace:'srgb'}).data.join(',');
            if(actual!==expected)throw Error('published color '+i+': '+actual+' != '+expected);
        }
        canvases[2].x.reset();
    "#, "colors.js",timeout).unwrap();
    page.advance_timers(Duration::from_millis(20), timeout)
        .unwrap();
    assert_eq!(page.evaluate_to_string("y.clearRect(0,0,4,2);y.drawImage(canvases[2].c,0,0);y.getImageData(0,0,1,1).data.join(',')", "reset.js",timeout).unwrap(),"0,0,0,0");
}

use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn page() -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 64 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<canvas width='4' height='2'></canvas>",
        "https://canvas.test/",
        None,
    )
    .unwrap()
}
fn eval(page: &mut PageRuntime, script: &str) -> String {
    page.evaluate_to_string(script, "export.js", Duration::from_secs(3))
        .unwrap()
}
fn bytes(url: &str) -> Vec<u8> {
    agent_browser_layout::decode_base64(url.split_once(',').unwrap().1).unwrap()
}

#[test]
fn png_export_contains_real_pixels_and_transparency_without_page_caches() {
    let mut page = page();
    let url = eval(
        &mut page,
        r#"
        var c=document.querySelector('canvas'),x=c.getContext('2d');
        x.putImageData(new ImageData(new Uint8ClampedArray([
            255,0,0,255, 0,255,0,128, 0,0,255,255, 0,0,0,0,
            255,255,255,255, 0,0,0,255, 255,0,255,64, 0,255,255,255
        ]),4,2),0,0);
        c.toDataURL()
    "#,
    );
    let image = agent_browser_layout::decode_png(&bytes(&url)).expect("standalone PNG decoder");
    assert_eq!((image.width, image.height), (4, 2));
    assert_eq!(
        image.framebuffer.pixels,
        vec![
            [255, 0, 0, 255],
            [0, 255, 0, 128],
            [0, 0, 255, 255],
            [0, 0, 0, 0],
            [255, 255, 255, 255],
            [0, 0, 0, 255],
            [255, 0, 255, 64],
            [0, 255, 255, 255]
        ]
    );
    assert_eq!(eval(&mut page, "c.toDataURL('IMAGE/PNG')"), url);
    assert_eq!(eval(&mut page, "c.toDataURL('image/unsupported')"), url);
}

#[test]
fn jpeg_export_composites_alpha_on_black_and_honors_quality() {
    let mut page = page();
    let url = eval(
        &mut page,
        r#"
        var c=document.querySelector('canvas');c.width=32;c.height=16;
        var x=c.getContext('2d');x.fillStyle='rgba(255,0,0,0.5)';x.fillRect(0,0,16,16);
        c.toDataURL('image/jpeg',1)
    "#,
    );
    assert!(url.starts_with("data:image/jpeg;base64,"));
    let image = terminal_png_rust::jpeg::decode(&bytes(&url), 1024 * 1024)
        .expect("standalone JPEG decoder");
    assert_eq!((image.width, image.height), (32, 16));
    let at = 8 * 32 + 8;
    assert!((image.pixels[at][0] as i32 - 128).abs() <= 3);
    assert!(image.pixels[at][1] <= 3 && image.pixels[at][2] <= 3);
    assert_eq!(&image.pixels[8 * 32 + 24], &[0, 0, 0, 255]);
    assert_eq!(
        eval(
            &mut page,
            "c.toDataURL('image/jpeg','0.1')===c.toDataURL('image/jpeg')"
        ),
        "true"
    );
    assert_eq!(
        eval(
            &mut page,
            r#"
        c.width=c.height=64;var p=x.createImageData(64,64);
        for(let i=0;i<p.data.length;i++)p.data[i]=i%4===3?255:(i*73+(i>>5)*31)%256;
        x.putImageData(p,0,0);
        c.toDataURL('image/jpeg',1).length>c.toDataURL('image/jpeg',0.1).length
    "#
        ),
        "true"
    );
}

#[test]
fn blob_export_snapshots_pixels_and_runs_after_microtasks() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        var c=document.querySelector('canvas'),x=c.getContext('2d'),out='',order=[];
        x.fillStyle='red';x.fillRect(0,0,4,2);
        c.toBlob(async function(blob){
            order.push('blob');
            out=blob.type+'|'+btoa(String.fromCharCode(...new Uint8Array(await blob.arrayBuffer())));
        },'IMAGE/PNG');
        Promise.resolve().then(()=>order.push('microtask'));
        x.fillStyle='blue';x.fillRect(0,0,4,2);
        'started'
    "#,
    );
    assert_eq!(eval(&mut page, "order.join(',')"), "microtask");
    page.advance_timers(Duration::from_millis(10), Duration::from_secs(3))
        .unwrap();
    assert_eq!(eval(&mut page, "order.join(',')"), "microtask,blob");
    let output = eval(&mut page, "out");
    let (mime, b64) = output.split_once('|').unwrap();
    assert_eq!(mime, "image/png");
    let decoded =
        agent_browser_layout::decode_png(&agent_browser_layout::decode_base64(b64).unwrap())
            .unwrap();
    assert!(
        decoded
            .framebuffer
            .pixels
            .iter()
            .all(|p| *p == [255, 0, 0, 255])
    );
}

#[test]
fn empty_canvases_and_missing_blob_callbacks_match_browser_behavior() {
    let mut page = page();
    assert_eq!(
        eval(
            &mut page,
            "var c=document.querySelector('canvas');c.width=0;c.toDataURL()"
        ),
        "data:,"
    );
    assert_eq!(
        eval(&mut page, "try{c.toBlob(null);'wrong'}catch(e){e.name}"),
        "TypeError"
    );
    eval(
        &mut page,
        "var out='waiting';c.toBlob(b=>{out=b===null?'null':'wrong'})",
    );
    assert_eq!(eval(&mut page, "out"), "waiting");
    page.advance_timers(Duration::from_millis(10), Duration::from_secs(3))
        .unwrap();
    assert_eq!(eval(&mut page, "out"), "null");
}

#[test]
fn exported_files_reload_as_images_and_copied_blobs_without_side_data() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        var result='waiting';
        (async()=>{
            const c=document.querySelector('canvas');c.width=32;c.height=16;const x=c.getContext('2d');
            for(const type of ['image/png','image/jpeg']) {
                x.fillStyle='#2040e0';x.fillRect(0,0,32,16);
                const url=c.toDataURL(type);
                const blob=await new Promise(r=>c.toBlob(r,type));
                x.fillStyle='red';x.fillRect(0,0,32,16);
                const copy=new Blob([await blob.arrayBuffer()],{type:blob.type});
                const bitmap=await createImageBitmap(copy);
                if(bitmap.width!==32||bitmap.height!==16)throw Error('bitmap dimensions');
                const image=new Image();image.src=url;await image.decode();
                if(image.naturalWidth!==32||image.naturalHeight!==16)throw Error('image dimensions');
                for(const source of [bitmap,image]) {
                    x.clearRect(0,0,32,16);x.drawImage(source,0,0);
                    const pixel=x.getImageData(8,8,1,1).data;
                    if(Math.abs(pixel[0]-32)>3||Math.abs(pixel[1]-64)>3||Math.abs(pixel[2]-224)>3||pixel[3]!==255)
                        throw Error(type+' wrong reloaded pixels '+pixel);
                }
            }
            result='pass';
        })().catch(e=>result=String(e.stack||e));
        'started'
    "#,
    );
    page.advance_timers(Duration::from_millis(250), Duration::from_secs(3))
        .unwrap();
    assert_eq!(eval(&mut page, "result"), "pass");
}

#[test]
fn offscreen_export_produces_a_real_file_and_empty_canvas_rejects() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        var result='waiting',url='';
        (async()=>{
            try{await new OffscreenCanvas(1,1).convertToBlob();throw Error('missing context accepted')}catch(e){if(e.name!=='InvalidStateError')throw e}
            const c=new OffscreenCanvas(3,2),x=c.getContext('2d');
            x.fillStyle='lime';x.fillRect(0,0,3,2);
            const blob=await c.convertToBlob({type:'image/not-supported'});
            if(blob.type!=='image/png')throw Error('fallback MIME');
            url='data:image/png;base64,'+btoa(String.fromCharCode(...new Uint8Array(await blob.arrayBuffer())));
            c.height=0;
            try{await c.convertToBlob();throw Error('empty canvas resolved')}catch(e){if(e.name!=='IndexSizeError')throw e}
            result='pass';
        })().catch(e=>result=String(e.stack||e));'started'
    "#,
    );
    page.advance_timers(Duration::from_millis(250), Duration::from_secs(3))
        .unwrap();
    assert_eq!(eval(&mut page, "result"), "pass");
    let image = agent_browser_layout::decode_png(&bytes(&eval(&mut page, "url"))).unwrap();
    assert_eq!((image.width, image.height), (3, 2));
    assert!(
        image
            .framebuffer
            .pixels
            .iter()
            .all(|p| *p == [0, 255, 0, 255])
    );
}

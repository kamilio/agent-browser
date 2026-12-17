use agent_browser_dom::DocumentQueries;
use agent_browser_layout::{Framebuffer, LayoutTree, render_page_to_framebuffer};
use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(3);

fn page() -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body style='margin:0;background:white'><canvas width='64' height='32'></canvas></body>",
        "https://canvas.test/",
        None,
    )
    .unwrap()
}

fn evaluate(page: &mut PageRuntime, script: &str) {
    page.evaluate(script, "paint.js", TIMEOUT).unwrap();
}

fn render(page: &PageRuntime) -> Framebuffer {
    page.with_tree(|tree| {
        let layout = LayoutTree::compute(tree, 300., 150.);
        render_page_to_framebuffer(tree, &layout)
    })
    .unwrap()
}

#[test]
fn page_paints_the_same_text_and_pixels_as_canvas_export() {
    let mut page = page();
    evaluate(
        &mut page,
        r#"
        const c=document.querySelector('canvas'),x=c.getContext('2d');
        x.fillStyle='white';x.fillRect(0,0,64,32);
        x.fillStyle='black';x.font='18px sans-serif';x.fillText('Hello',1,22);
        x.putImageData(new ImageData(new Uint8ClampedArray([0,255,0,255]),1,1),63,31);
    "#,
    );
    let url = page
        .evaluate_to_string("c.toDataURL()", "export.js", TIMEOUT)
        .unwrap();
    let bytes = agent_browser_layout::decode_base64(url.split_once(',').unwrap().1).unwrap();
    let expected = agent_browser_layout::decode_png(&bytes)
        .unwrap()
        .framebuffer;
    assert!(expected.pixels.contains(&[0, 0, 0, 255]));
    let actual = render(&page);
    for y in 0..32 {
        for x in 0..64 {
            assert_eq!(
                actual.get_pixel(x, y),
                expected.get_pixel(x, y),
                "pixel {x},{y}"
            );
        }
    }
}

#[test]
fn fallback_has_no_layout_paint_or_hit_target_but_keeps_its_dom() {
    for display in ["block", "flex", "grid", "inline-block"] {
        let mut page = page();
        evaluate(
            &mut page,
            &format!(
                r#"
            const c=document.querySelector('canvas');c.style.display='{display}';
            c.innerHTML='<span id="fallback" style="position:fixed;left:0;top:0;width:200px;height:100px;background:red">fallback</span>';
            if(c.textContent!=='fallback')throw Error('lost fallback DOM');
            if(c.clientWidth!==64 || c.clientHeight!==32)throw Error('fallback changed size');
        "#
            ),
        );
        page.with_tree(|tree| {
            let canvas = DocumentQueries::query_selector(tree, tree.root(), "canvas")
                .unwrap()
                .unwrap();
            let fallback = DocumentQueries::query_selector(tree, tree.root(), "#fallback")
                .unwrap()
                .unwrap();
            let layout = LayoutTree::compute(tree, 300., 150.);
            assert_eq!(layout.rect_of(fallback).width, 0., "{display}");
            assert!(!layout.is_visible(fallback), "{display}");
            assert!(!layout.paint_order().contains(&fallback), "{display}");
            assert_eq!(
                layout.element_from_point(10., 10.),
                Some(canvas),
                "{display}"
            );
        })
        .unwrap();
        assert_eq!(render(&page).get_pixel(10, 10), Some([255, 255, 255, 255]));
    }
}

#[test]
fn clear_reset_and_resize_replace_previously_published_pixels() {
    let mut page = page();
    evaluate(
        &mut page,
        "const c=document.querySelector('canvas'),x=c.getContext('2d');x.fillStyle='red';x.fillRect(0,0,64,32)",
    );
    assert_eq!(render(&page).get_pixel(10, 10), Some([255, 0, 0, 255]));
    evaluate(&mut page, "x.clearRect(0,0,20,20)");
    assert_eq!(render(&page).get_pixel(10, 10), Some([255, 255, 255, 255]));
    assert_eq!(render(&page).get_pixel(30, 10), Some([255, 0, 0, 255]));
    for reset in [
        "x.reset()",
        "c.width=64",
        "c.setAttribute('height','32')",
        "c.width=0",
    ] {
        evaluate(&mut page, "x.fillStyle='red';x.fillRect(0,0,64,32)");
        evaluate(&mut page, reset);
        assert_eq!(
            render(&page).get_pixel(30, 10),
            Some([255, 255, 255, 255]),
            "{reset}"
        );
    }
    evaluate(
        &mut page,
        "c.width=20;c.height=10;if(c.clientWidth!==20 || c.clientHeight!==10)throw Error('resize delayed');x.fillStyle='blue';x.fillRect(0,0,20,10)",
    );
    assert_eq!(render(&page).get_pixel(19, 9), Some([0, 0, 255, 255]));
    assert_eq!(render(&page).get_pixel(20, 10), Some([255, 255, 255, 255]));
}

#[test]
fn webgl_bitmaprenderer_and_wide_color_reach_page_paint() {
    let mut page = page();
    evaluate(
        &mut page,
        r#"
        const c=document.querySelector('canvas');c.width=192;c.height=108;
        const gl=c.getContext('webgl');gl.clearColor(0,1,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
    "#,
    );
    assert_eq!(render(&page).get_pixel(191, 107), Some([0, 255, 0, 255]));
    let mut page = self::page();
    evaluate(
        &mut page,
        r#"
        const c=document.querySelector('canvas'),x=c.getContext('bitmaprenderer');
        createImageBitmap(new ImageData(new Uint8ClampedArray([0,0,255,255]),1,1)).then(b=>x.transferFromImageBitmap(b));
    "#,
    );
    assert_eq!(render(&page).get_pixel(0, 0), Some([0, 0, 255, 255]));
    evaluate(&mut page, "x.transferFromImageBitmap(null)");
    assert_eq!(render(&page).get_pixel(0, 0), Some([255, 255, 255, 255]));
    let mut page = self::page();
    evaluate(
        &mut page,
        r#"
        const c=document.querySelector('canvas'),x=c.getContext('2d',{colorSpace:'display-p3'});
        x.fillStyle='color(display-p3 1 0 0.5)';x.fillRect(0,0,64,32);
    "#,
    );
    let expected: Vec<u8> = page
        .evaluate_to_string(
            "x.getImageData(0,0,1,1,{colorSpace:'srgb'}).data.join(',')",
            "color.js",
            TIMEOUT,
        )
        .unwrap()
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect();
    assert_eq!(
        render(&page).get_pixel(10, 10).unwrap().as_slice(),
        expected
    );
}

#[test]
fn drawing_in_jobs_and_timers_is_visible_and_pixel_reads_do_not_mutate_tree() {
    let mut page = page();
    evaluate(
        &mut page,
        r#"
        const c=document.querySelector('canvas'),x=c.getContext('2d');
        queueMicrotask(()=>{x.fillStyle='red';x.fillRect(0,0,64,32)});
        setTimeout(()=>{x.fillStyle='blue';x.fillRect(0,0,64,32)},10);
    "#,
    );
    assert_eq!(render(&page).get_pixel(10, 10), Some([255, 0, 0, 255]));
    page.advance_timers(Duration::from_millis(20), TIMEOUT)
        .unwrap();
    assert_eq!(render(&page).get_pixel(10, 10), Some([0, 0, 255, 255]));
    let revision = page.with_tree(|tree| tree.revision()).unwrap();
    evaluate(&mut page, "for(let i=0;i<10;i++)x.getImageData(0,0,1,1)");
    assert_eq!(page.with_tree(|tree| tree.revision()).unwrap(), revision);
}

#[test]
fn canvas_pixels_scale_and_composite_over_the_page_background() {
    let mut page = page();
    evaluate(
        &mut page,
        r#"
        const c=document.querySelector('canvas'),x=c.getContext('2d');
        c.width=2;c.height=2;c.style.width='20px';c.style.height='20px';
        x.putImageData(new ImageData(new Uint8ClampedArray([
            255,0,0,255, 0,0,255,128, 0,255,0,255, 0,0,0,0
        ]),2,2),0,0);
        const source=document.createElement('canvas');source.width=1;source.height=1;
        source.getContext('2d').fillRect(0,0,1,1);
        x.drawImage(source,0,1);
    "#,
    );
    let image = render(&page);
    assert_eq!(image.get_pixel(5, 5), Some([255, 0, 0, 255]));
    assert_eq!(image.get_pixel(15, 5), Some([127, 127, 255, 255]));
    assert_eq!(image.get_pixel(5, 15), Some([0, 0, 0, 255]));
    assert_eq!(image.get_pixel(15, 15), Some([255, 255, 255, 255]));
}

#[test]
fn webgl_readback_does_not_republish_or_invalidate_layout() {
    let mut page = page();
    evaluate(
        &mut page,
        "const c=document.querySelector('canvas'),g=c.getContext('webgl');g.clearColor(0,1,0,1);g.clear(g.COLOR_BUFFER_BIT)",
    );
    let revision = page.with_tree(|tree| tree.revision()).unwrap();
    evaluate(
        &mut page,
        "g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array(4))",
    );
    assert_eq!(page.with_tree(|tree| tree.revision()).unwrap(), revision);
}

#[test]
fn block_fallback_does_not_break_the_canvas_inline_line() {
    let mut page = page();
    evaluate(
        &mut page,
        r#"
        const c=document.querySelector('canvas');c.style.display='inline';
        const before=document.createElement('span');before.style.cssText='display:inline-block;width:10px;height:10px';
        document.body.insertBefore(before,c);
        const after=before.cloneNode();document.body.appendChild(after);
        const positions=()=>[c,after].map(el=>{const r=el.getBoundingClientRect();return [r.x,r.y,r.width,r.height]}).join(';');
        const original=positions();
        c.innerHTML='<div style="width:500px;height:200px">fallback</div>';
        if(positions()!==original)throw Error('fallback changed inline flow: '+original+' -> '+positions());
    "#,
    );
}

#[test]
fn full_image_draws_blend_partial_alpha_at_word_and_row_boundaries() {
    let mut page = page();
    evaluate(
        &mut page,
        r#"
        for(const width of [1,3,4,7,8,15,16,17,63,64,65]) {
            const source=new OffscreenCanvas(width,2),sx=source.getContext('2d');
            const dest=new OffscreenCanvas(width,2),dx=dest.getContext('2d');
            for(const index of [0,width-1,width,2*width-1]) for(const alpha of [0,1,127,128,254,255]) {
                const image=new ImageData(width,2);
                for(let i=0;i<image.data.length;i+=4){image.data[i]=255;image.data[i+3]=255}
                image.data[index*4+3]=alpha;sx.putImageData(image,0,0);
                dx.fillStyle='blue';dx.fillRect(0,0,width,2);dx.drawImage(source,0,0);
                const actual=dx.getImageData(0,0,width,2).data;
                for(let i=0;i<actual.length;i+=4) {
                    const a=i/4===index?alpha:255;
                    if(actual[i]!==a || actual[i+1]!==0 || actual[i+2]!==255-a || actual[i+3]!==255)
                        throw Error(`alpha mismatch width=${width} index=${index} alpha=${alpha} pixel=${i/4}`);
                }
            }
        }
    "#,
    );
}

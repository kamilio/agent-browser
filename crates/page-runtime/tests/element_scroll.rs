use agent_browser_layout::render_page_to_framebuffer;
use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn nested_scroll_clips_paint_and_input_and_survives_relayout() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<!doctype html><body style="margin:0"><div id="outer" style="width:12px;height:10px;overflow:hidden">
        <div id="inner" style="margin-left:6px;width:10px;height:10px;overflow:auto">
        <canvas id="tile" width="20" height="10" style="display:block;width:20px;height:10px"></canvas>
        <div id="fixed" style="position:fixed;left:15px;top:0;width:2px;height:2px;background:green"></div>
        </div></div></body>"#,
        "about:blank", None,
    ).unwrap();
    let eval = |page: &mut PageRuntime, js| {
        page.evaluate_to_string(js, "scroll.js", Duration::from_secs(2))
            .unwrap()
    };
    assert_eq!(
        eval(
            &mut page,
            r#"
        const [outer,inner,tile,fixed] = ['outer','inner','tile','fixed'].map(id => document.getElementById(id));
        const ctx = tile.getContext('2d');
        ctx.fillStyle = 'blue'; ctx.fillRect(0,0,10,10);
        ctx.fillStyle = 'red'; ctx.fillRect(10,0,10,10);
        ctx.clearRect(12,0,1,10);
        outer.scrollLeft = inner.scrollLeft = 10000;
        const hits = () => [outer.scrollLeft,inner.scrollLeft,tile.getBoundingClientRect().x,
            document.elementFromPoint(3,3) === tile,document.elementsFromPoint(12,3).includes(tile),
            document.elementFromPoint(15,1) === fixed].join(',');
        hits()
    "#
        ),
        "4,10,-8,true,false,true"
    );
    let pixels = page
        .with_layout(24., 12., render_page_to_framebuffer)
        .unwrap();
    let white = [255, 255, 255, 255];
    assert_eq!(pixels.get_pixel(1, 3), Some(white));
    assert_eq!(pixels.get_pixel(3, 3), Some([255, 0, 0, 255]));
    assert_eq!(pixels.get_pixel(4, 3), Some(white));
    assert_eq!(pixels.get_pixel(12, 3), Some(white));
    assert_eq!(pixels.get_pixel(15, 1), Some([0, 128, 0, 255]));
    assert_eq!(
        eval(&mut page, "outer.style.width='20px'; hits()"),
        "0,10,-4,false,true,true"
    );
    assert_eq!(
        eval(
            &mut page,
            "inner.scrollLeft=Infinity; [inner.scrollLeft,tile.getBoundingClientRect().x,tile.offsetLeft].join(',')"
        ),
        "0,6,6"
    );
}

#[test]
fn scaled_snapshot_preserves_fixed_scrollport_and_page_scroll_position() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<!doctype html><style>body{margin:0}#port{position:fixed;left:4px;top:3px;width:8px;height:6px;overflow:auto;border:1px solid}
        @media(max-width:40px){#port{width:40px}}</style>
        <div id="port"><div style="width:12px;height:6px;background:red"></div><div id="marker" style="width:12px;height:6px;background:blue"></div></div>"#,
        "about:blank", None,
    ).unwrap();
    let eval = |page: &mut PageRuntime, js| {
        page.evaluate_to_string(js, "fixed.js", Duration::from_secs(2))
            .unwrap()
    };
    assert_eq!(
        eval(
            &mut page,
            "const p=document.querySelector('#port'),m=document.querySelector('#marker'); p.scrollTo(100,100); window.scrollTo(10,10); [p.scrollLeft,p.scrollTop,m.getBoundingClientRect().x,m.getBoundingClientRect().y,document.elementFromPoint(8,7)===m].join(',')"
        ),
        "4,6,1,4,true"
    );
    let image = page
        .with_layout(100., 50., |tree, layout| {
            let mut snapshot = layout.clone();
            snapshot.transform_for_viewport(tree, 10., 10., 0., 0., 2., 200., 100.);
            snapshot.viewport_width = 200.;
            snapshot.viewport_height = 100.;
            render_page_to_framebuffer(tree, &snapshot)
        })
        .unwrap();
    assert_eq!(image.get_pixel(11, 10), Some([0, 0, 255, 255]));
    assert_ne!(image.get_pixel(9, 10), Some([0, 0, 255, 255]));
    assert_eq!(image.get_pixel(28, 10), Some([255, 255, 255, 255]));
    page.with_layout(30., 50., render_page_to_framebuffer)
        .unwrap();
    assert_eq!(eval(&mut page, "p.scrollLeft"), "4");
}

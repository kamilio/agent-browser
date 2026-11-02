use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn scrolling_reveals_auto_contents_and_moves_the_following_sibling() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        r#"<!doctype html><style>body{margin:0}#port{height:60px;overflow:auto}
        #tile{content-visibility:auto;contain-intrinsic-height:10px}</style>
        <div style="height:1000px"></div><div id="port"><div style="height:200px"></div>
        <div id="tile"><div id="child" style="height:50px"></div></div>
        <div id="sibling" style="height:200px"></div></div>"#,
        "about:blank",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const [port,tile,child,sibling] = ['port','tile','child','sibling'].map(id => document.getElementById(id));
        function check(height, visible) {
            const next = sibling.getBoundingClientRect().top - tile.getBoundingClientRect().top;
            if (tile.offsetHeight !== height || next !== height ||
                child.checkVisibility({contentVisibilityAuto:true}) !== visible)
                throw Error([tile.offsetHeight, next, visible]);
        }
        check(10,false);
        port.scrollTop = 200;
        check(10,false);
        window.scrollTo(0,1000);
        check(50,true);
        child.style.height = '55px';
        check(55,true);
        port.scrollTop = 0;
        check(10,false);
        port.scrollTop = 200;
        check(55,true);
        document.documentElement.scrollTop = 0;
        check(10,false);
    "#, "scroll-auto.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn rendered_frames_remember_content_boxes_without_an_observer() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<style></style><iframe></iframe>",
        "about:blank",
        None,
    )
    .unwrap();
    let limit = Duration::from_secs(2);
    page.evaluate(r#"
        const frame = document.querySelector('iframe');
        frame.srcdoc = '<style>main{width:max-content;padding:3px;border:1px solid}</style><main><div style="width:80px;height:40px"></div></main>';
        const child = frame.contentDocument, tile = child.querySelector('main');
        child.styleSheets[0].insertRule('main{contain-intrinsic-size:auto 5px auto 7px}', 1);
    "#, "frame-setup.js", limit).unwrap();
    page.advance_timers(Duration::from_millis(32), limit)
        .unwrap();
    page.evaluate(r#"
        tile.style.contentVisibility = 'hidden';
        if (tile.clientWidth !== 86 || tile.clientHeight !== 46) throw Error([tile.clientWidth, tile.clientHeight]);
        tile.style.containIntrinsicWidth = '2px';
        if (tile.clientWidth !== 8) throw Error('lost width should use fallback');
        tile.style.containIntrinsicWidth = 'auto 10px';
        if (tile.clientWidth !== 16 || tile.clientHeight !== 46) throw Error('only one axis should be forgotten');
    "#, "frame-size.js", limit).unwrap();
}

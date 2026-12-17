use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn offscreen_bounds_preserve_layout_coordinates_and_scroll_into_view() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 * 1024 * 1024, stack_bytes: 512 * 1024, source_bytes: 1024 * 1024 },
        "<style>body{margin:0}#wide{width:1800px;height:30px}#search{position:relative;left:1500px;width:200px;height:40px}</style><body><div id='wide'></div><input id='search' type='search'></body>",
        "https://bounds.example/", None,
    ).unwrap();
    page.evaluate(r#"
        const wide = document.getElementById('wide'), input = document.getElementById('search');
        if (wide.getBoundingClientRect().width !== 1800) throw Error('Wide stylesheet box was clipped');
        const before = input.getBoundingClientRect();
        if (before.left < innerWidth) throw Error('Offscreen input was moved into the viewport');
        input.scrollIntoView({block:'center',inline:'center'});
        const after = input.getBoundingClientRect();
        if (!(scrollX > 0) || Math.abs(after.left + scrollX - before.left) > 0.01)
            throw Error('Scrolling changed the layout coordinate');
        if (document.elementFromPoint(after.x + after.width / 2, after.y + after.height / 2) !== input)
            throw Error('Scrolled input geometry disagrees with hit testing');
        scrollTo(0, 0);
        if (input.getBoundingClientRect().left !== before.left) throw Error('Original offscreen coordinate lost');
    "#, "offscreen-bounds.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn measuring_a_covered_element_does_not_change_the_hit_target() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 * 1024 * 1024, stack_bytes: 512 * 1024, source_bytes: 1024 * 1024 },
        "<body><a id='link' href='/next' style='position:absolute;left:20px;top:20px;width:100px;height:40px'>Covered link</a><div id='cover' style='position:absolute;left:20px;top:20px;width:100px;height:40px;z-index:5;background:red'></div></body>",
        "https://hit.example/", None,
    ).unwrap();
    page.evaluate(r#"
        const link = document.getElementById('link'), cover = document.getElementById('cover');
        if (document.elementFromPoint(70,40) !== cover) throw Error('Initial hit did not find cover');
        const rect = link.getBoundingClientRect();
        if (document.elementFromPoint(rect.x+rect.width/2,rect.y+rect.height/2) !== cover)
            throw Error('Reading bounds made a covered link clickable');
        cover.style.pointerEvents = 'none';
        if (document.elementFromPoint(70,40) !== link) throw Error('Hit did not update after pointer-events change');
        cover.style.pointerEvents = 'auto';
        link.getBoundingClientRect();
        if (document.elementFromPoint(70,40) !== cover) throw Error('Measured link bypassed restored cover');
    "#, "hit-testing.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn document_hits_use_live_root_fallback_and_clip_the_viewport_pixel() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><style>html,body{margin:0;padding:0}#target{width:20px;height:5px}</style><body><div id=target></div>",
        "https://hit.test/", None,
    ).unwrap();
    page.evaluate(r#"
        const root=document.documentElement,target=document.getElementById('target');
        function hit(x,y,expected) {
            if(document.elementFromPoint(x,y)!==expected)throw Error('Unexpected hit at '+x+','+y);
        }
        hit(1,1,target);hit(50,50,root);
        hit(-.49,1,target);hit(-.5,1,null);hit(1,-.5,null);
        hit(innerWidth-.51,50,root);hit(innerWidth-.5,50,null);
        hit(50,innerHeight-.51,root);hit(50,innerHeight-.5,null);
        hit(19.9,1,target);hit(20,1,document.body);
        target.style.width='2000px';
        hit(innerWidth-1,1,target);hit(innerWidth,1,null);hit(-1,1,null);
        root.style.pointerEvents='none';hit(1,1,root);
        root.style.visibility='hidden';hit(1,1,root);
        root.style.display='none';hit(1,1,null);hit(50,50,null);
        root.style.cssText='';target.style.display='none';hit(50,50,root);
        root.remove();hit(50,50,null);
        document.appendChild(root);hit(50,50,root);
        const detached=document.implementation.createHTMLDocument('Detached');
        if(detached.elementFromPoint(1,1)!==null)throw Error('Detached document has no viewport');
        target.style.cssText='position:absolute;left:4.5px;top:4.5px;width:20px;height:5px';
        hit(3.5,4.5,root);hit(3.51,4.5,target);hit(24.49,4.5,target);hit(24.5,4.5,root);
        hit(4.5,3.5,root);hit(4.5,3.51,target);hit(4.5,9.5,root);
    "#, "root-hits.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn hit_coordinates_follow_webidl_conversion_before_document_view_checks() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><body style='margin:0'><div id=target style='width:20px;height:5px'></div>",
        "https://hit.test/", None,
    ).unwrap();
    page.evaluate(r#"
        function typeError(fn) { try { fn(); } catch(e) { if(e instanceof TypeError)return; throw e; } throw Error('Expected TypeError'); }
        for(const doc of [document,document.implementation.createHTMLDocument('Detached')]) {
            for(const args of [[],[1],[NaN,1],[1,Infinity],[-Infinity,1],[undefined,1],[1n,1],[Symbol(),1]]) {
                typeError(()=>doc.elementFromPoint(...args));
            }
            let converted=false;
            typeError(()=>doc.elementFromPoint(NaN,{valueOf(){converted=true;return 1}}));
            if(converted)throw Error('Second coordinate converted after invalid first coordinate');
        }
        for(const receiver of [null,{},document.body,Object.create(document),Object.create(Document.prototype)]) {
            typeError(()=>Document.prototype.elementFromPoint.call(receiver,1,1));
        }
        const target=document.getElementById('target');
        if(document.elementFromPoint('1',true)!==target || document.elementFromPoint(null,null)!==target)throw Error('Numeric conversion');
        let conversions=0;
        const coordinate={valueOf(){conversions++;return 1}};
        if(document.elementFromPoint(coordinate,coordinate)!==target || conversions!==2)throw Error('Coordinate coercion count');
    "#, "hit-coordinate-conversion.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn default_body_spacing_and_frame_content_viewports_follow_live_styles() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><body><div id=target style='width:200px;height:20px'></div><iframe id=frame style='width:120px;height:80px;padding:10px;border:4px solid red'></iframe>",
        "https://hit.test/", None,
    ).unwrap();
    page.evaluate(r#"
        const target=document.getElementById('target'),frame=document.getElementById('frame');
        let box=target.getBoundingClientRect();
        if(box.x!==8 || box.y!==8)throw Error('Default body spacing: '+JSON.stringify(box));
        if(getComputedStyle(document.body).marginLeft!=='8px' || getComputedStyle(document.body).margin!=='8px')throw Error('Computed body margin');
        if(document.elementFromPoint(200,15)!==target)throw Error('Hit within default body spacing');
        const win=frame.contentWindow;
        function viewport(width,height) {
            if(win.innerWidth!==width || win.innerHeight!==height)
                throw Error('Frame viewport: '+win.innerWidth+','+win.innerHeight+' expected '+width+','+height);
        }
        viewport(120,80);
        frame.style.boxSizing='border-box';viewport(92,52);
        frame.style.width='140px';frame.style.height='100px';viewport(112,72);
        frame.style.padding='5px';frame.style.borderWidth='2px';viewport(126,86);
        frame.style.width='140.4px';frame.style.height='100.6px';viewport(126,87);
        document.body.style.margin='0';box=target.getBoundingClientRect();
        if(box.x!==0 || box.y!==0)throw Error('Author body margin override');
        document.body.style.removeProperty('margin');box=target.getBoundingClientRect();
        if(box.x!==8 || box.y!==8)throw Error('Body margin restoration');
    "#, "body-frame-viewport.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn unitless_nonzero_insets_do_not_move_hit_targets() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><style>#target{position:absolute;top:10;left:10;width:100px;height:100px}</style><body><div id=target></div>",
        "https://hit.test/", None,
    ).unwrap();
    page.evaluate(r#"
        const target=document.getElementById('target');
        const box=target.getBoundingClientRect();
        if(box.x!==8 || box.y!==8 || document.elementFromPoint(15,15)!==target)
            throw Error('Invalid inset moved the target: '+JSON.stringify(box));
        target.style.position='fixed';target.style.left='20px';target.style.top='30px';
        let next=target.getBoundingClientRect();
        if(next.x!==20 || next.y!==30)throw Error('Valid inset rejected');
        const sheet=document.createElement('style');
        sheet.textContent='#target {left:10 !important;top:10 !important}';document.head.appendChild(sheet);
        next=target.getBoundingClientRect();
        if(next.x!==20 || next.y!==30)throw Error('Invalid inset replaced a valid declaration');
        sheet.textContent='#target {left:INITIAL !important;top:INITIAL !important}';
        next=target.getBoundingClientRect();
        if(next.x!==8 || next.y!==8)throw Error('Case-insensitive inset reset');
        sheet.textContent='#target {--bad:10;left:var(--bad) !important;top:var(--bad) !important}';
        next=target.getBoundingClientRect();
        if(next.x!==8 || next.y!==8)throw Error('Invalid substitution must reset inset');
    "#, "invalid-hit-insets.js", Duration::from_secs(2)).unwrap();
}

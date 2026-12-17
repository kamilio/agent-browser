use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn box_sizing_edits_update_used_sizes_and_border_hits() {
    let mut page = PageRuntime::from_html(Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><body style='margin:0;background:white'><div id=p><div id=c style='width:40px;height:20px;border:3px solid red;background:green'><div id=child style='width:4px;height:4px'></div></div></div></body>",
        "https://box.test/", None).unwrap();
    page.evaluate(r#"
        const c=document.getElementById('c'),p=document.getElementById('p'),child=document.getElementById('child');
        function check(width,height,sizing) {
            const r=c.getBoundingClientRect(),s=getComputedStyle(c);
            if(r.width!==width || r.height!==height || s.boxSizing!==sizing)throw Error('dimensions '+[r.width,r.height,s.boxSizing]);
            if(document.elementFromPoint(r.right-1,r.y+1)!==c)throw Error('right border hit');
            if(document.elementFromPoint(r.x+1,r.bottom-1)!==c)throw Error('bottom border hit');
        }
        check(46,26,'content-box');
        c.style.padding='4px';check(54,34,'content-box');
        if(child.getBoundingClientRect().x!==7 || child.getBoundingClientRect().y!==7)throw Error('child offset');
        c.style.boxSizing='border-box';check(40,20,'border-box');
        c.style.borderWidth='5px';check(40,20,'border-box');
        c.style.boxSizing='initial';check(58,38,'content-box');
        p.style.boxSizing='border-box';c.style.boxSizing='inherit';check(40,20,'border-box');
        c.style.boxSizing='unset';check(58,38,'content-box');
        c.style.boxSizing='border-box';c.style.removeProperty('box-sizing');check(58,38,'content-box');
        c.style.boxSizing='var(--missing)';check(58,38,'content-box');
        c.style.cssText='width:100px;height:100px;max-width:40px;max-height:20px;padding:4px;border:3px solid red';
        check(54,34,'content-box');
        if(getComputedStyle(c).width!=='40px' || getComputedStyle(c).height!=='20px')throw Error('used maximum size');
        c.style.cssText='box-sizing:border-box;width:1px;height:2px;padding:4px;border:3px solid red';
        check(14,14,'border-box');
        if(getComputedStyle(c).width!=='14px' || getComputedStyle(c).height!=='14px')throw Error('edge floor');
        p.style.width='200px';c.style.width='50%';check(100,14,'border-box');
        if(getComputedStyle(c).width!=='100px')throw Error('used percentage size');
        c.style.width='auto';check(200,14,'border-box');
        if(getComputedStyle(c).width!=='200px')throw Error('used automatic size');
        c.style.cssText='width:40px;height:20px;opacity:0';
        if(getComputedStyle(c).width!=='40px' || getComputedStyle(c).height!=='20px')throw Error('transparent computed size');
        c.style.opacity='1';c.style.transform='scale(0)';
        if(getComputedStyle(c).width!=='40px' || getComputedStyle(c).height!=='20px')throw Error('zero-scale computed size');
        c.style.transform='none';p.style.opacity='0';
        if(getComputedStyle(c).width!=='40px' || getComputedStyle(c).height!=='20px')throw Error('transparent ancestor computed size');
        c.style.cssText='opacity:0;width:100px;height:60px;max-width:40px;max-height:20px;padding:4px;border:3px solid red';
        const transparent=getComputedStyle(c);
        if(transparent.opacity!=='0' || transparent.width!=='40px' || transparent.height!=='20px')throw Error('transparent constrained used size');
        const rect=c.getBoundingClientRect();
        if(rect.width!==54 || rect.height!==34)throw Error('transparent border box');
        c.style.maxWidth='30px';p.style.opacity='1';
        if(transparent.width!=='30px' || transparent.height!=='20px')throw Error('live transparent used size');
        c.style.opacity='1';
        if(transparent.opacity!=='1' || transparent.width!=='30px')throw Error('visible used size after opacity edit');
    "#, "box-sizing.js", Duration::from_secs(5)).unwrap();
}

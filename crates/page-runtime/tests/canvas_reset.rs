use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn page() -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body>",
        "https://canvas.test/",
        None,
    )
    .unwrap()
}

const STATE_SETTER_CHECKS: &str = r#"
    function check(value,message){if(!value)throw Error(message)}
    x.fillStyle='red';x.strokeStyle='blue';x.globalAlpha=.5;
    x.textAlign='center';x.textBaseline='middle';x.save();
    for(const [key,values] of [
        ['textAlign',['start','end','left','right','center']],
        ['textBaseline',['top','hanging','middle','alphabetic','ideographic','bottom']]
    ]) {
        for(const value of values) {
            x[key]=value;check(x[key]===value,'valid enum '+key);
            const hints=[];
            x[key]={[Symbol.toPrimitive](hint){hints.push(hint);return value}};
            check(x[key]===value && hints.join(',')==='string','enum conversion '+key);
        }
        const before=x[key];
        for(const value of ['',null,undefined,'CENTER','constructor','toString','valueOf','hasOwnProperty','__proto__','__defineGetter__','toLocaleString']) {
            x[key]=value;check(x[key]===before,'invalid enum '+key+'/'+value);
        }
    }
    for(const [key,values] of [
        ['textAlign',[Symbol()]],['textBaseline',[Symbol()]],
        ['fillStyle',[Symbol()]],['strokeStyle',[Symbol()]],
        ['globalAlpha',[Symbol(),0n,1n,Object(1n),{valueOf(){return 1n}}]]
    ])for(const value of values) {
        const before=x[key];let error;
        try{x[key]=value}catch(e){error=e}
        check(error instanceof TypeError && Object.is(x[key],before),'failed conversion '+key);
    }
    for(const value of [-1,1.1,NaN,Infinity,-Infinity,undefined]) {
        const before=x.globalAlpha;x.globalAlpha=value;
        check(Object.is(x.globalAlpha,before),'out-of-range alpha');
    }
    for(const [value,expected] of [[false,0],[true,1],['0.25',.25],[null,0],[-0,-0]]) {
        x.globalAlpha=value;check(Object.is(x.globalAlpha,expected),'numeric alpha conversion');
    }
    const hints=[];
    x.globalAlpha={[Symbol.toPrimitive](hint){hints.push(hint);return .75}};
    check(x.globalAlpha===.75 && hints.join(',')==='number','alpha conversion hint');
    x.fillStyle={toString(){return 'lime'}};x.strokeStyle={toString(){return 'yellow'}};
    check(x.fillStyle==='#00ff00' && x.strokeStyle==='#ffff00','paint string conversion');
    x.save();x.globalAlpha=.25;x.textAlign='left';x.restore();
    check(x.globalAlpha===.75 && x.textAlign==='center','inner state restored');
    x.restore();
    check(x.fillStyle==='#ff0000' && x.strokeStyle==='#0000ff' && x.globalAlpha===.5 &&
        x.textAlign==='center' && x.textBaseline==='middle','outer state restored');
    x.fillRect(0,0,1,1);
    check(Array.from(x.getImageData(0,0,1,1).data).join(',')==='255,0,0,128','restored paint');
"#;

#[test]
fn canvas_state_setters_follow_browser_conversion_and_restore_rules() {
    page()
        .evaluate(
            &format!(
                "for(const offscreen of [false,true]){{
                const c=offscreen?new OffscreenCanvas(4,4):document.createElement('canvas');
                c.width=c.height=4;const x=c.getContext('2d');{STATE_SETTER_CHECKS}
            }}"
            ),
            "canvas-state.js",
            Duration::from_secs(3),
        )
        .unwrap();
}

#[test]
fn worker_canvas_state_setters_follow_browser_conversion_and_restore_rules() {
    let mut page = page();
    let timeout = Duration::from_secs(3);
    page.evaluate(
        &format!(
            "let result;const url=URL.createObjectURL(new Blob([`try{{
                const c=new OffscreenCanvas(4,4),x=c.getContext('2d');
                {STATE_SETTER_CHECKS};postMessage('ok');
            }}catch(e){{postMessage(String(e))}}`],{{type:'text/javascript'}}));
            const worker=new Worker(url);
            worker.onmessage=e=>{{result=e.data;worker.terminate();URL.revokeObjectURL(url)}};"
        ),
        "worker-state.js",
        timeout,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(50), timeout)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "check.js", timeout)
            .unwrap(),
        "ok"
    );
}

#[test]
fn dimension_mutations_reset_pixels_paths_text_and_saved_states() {
    page().evaluate(r#"
        const changes=[
            c=>c.width=4,c=>c.height=5,c=>c.width=0,
            c=>c.setAttribute('width','4'),c=>c.setAttribute('WIDTH','4'),
            c=>c.setAttributeNS(null,'width','4'),
            c=>c.getAttributeNode('width').value='4',
            c=>c.getAttributeNode('width').nodeValue='4',
            c=>c.getAttributeNode('height').textContent='4',
            c=>{const a=document.createAttribute('width');a.value='4';c.setAttributeNode(a)},
            c=>c.removeAttribute('width'),c=>c.removeAttributeNS(null,'height'),
            c=>c.removeAttributeNode(c.getAttributeNode('width')),
            c=>c.attributes.removeNamedItem('height'),c=>c.toggleAttribute('width'),
            (c,x)=>x.reset(),
        ];
        for(const [i,change] of changes.entries()) {
            const c=document.createElement('canvas');c.width=c.height=4;
            const x=c.getContext('2d');
            x.fillStyle='red';x.strokeStyle='blue';x.globalAlpha=.5;x.font='20px serif';
            x.textAlign='center';x.textBaseline='middle';x.save();x.save();
            x.beginPath();x.rect(0,0,2,2);x.fillRect(0,0,4,4);
            change(c,x);
            function check() {
                if(c.getContext('2d')!==x || x.fillStyle!=='#000000' || x.strokeStyle!=='#000000' || x.globalAlpha!==1 ||
                    x.font!=='10px sans-serif' || x.textAlign!=='start' || x.textBaseline!=='alphabetic')
                    throw Error('state not reset: '+i);
                if(x.getImageData(0,0,4,4).data.some(v=>v))throw Error('pixels not reset: '+i);
            }
            check();x.restore();x.restore();check();x.fill();check();
        }
    "#, "canvas-reset.js", Duration::from_secs(3)).unwrap();
}

#[test]
fn unrelated_attributes_and_noop_removals_preserve_canvas_state() {
    page().evaluate(r#"
        const changes=[
            c=>c.setAttributeNS(null,'WIDTH','4'),
            c=>c.setAttributeNS('urn:test','x:width','4'),
            c=>c.setAttributeNode(c.getAttributeNode('width')),
            c=>c.toggleAttribute('width',true),c=>c.removeAttribute('missing'),
            c=>c.removeAttributeNS('urn:test','width'),
            c=>{c.removeAttribute('width');c.getContext('2d').fillStyle='red';c.removeAttribute('width')},
        ];
        for(const change of changes) {
            const c=document.createElement('canvas');c.width=c.height=4;
            const x=c.getContext('2d');x.fillStyle='red';change(c);
            if(x.fillStyle!=='#ff0000')throw Error('unrelated attribute reset the state');
        }
        const c=document.createElement('canvas');
        c.setAttributeNS('urn:test','width','12');
        const x=c.getContext('2d');x.fillStyle='red';
        c.setAttribute('width','20');
        if(c.width!==300 || x.fillStyle!=='#ff0000')throw Error('namespaced width changed canvas');
        c.removeAttribute('width');
        if(x.fillStyle!=='#ff0000')throw Error('namespaced removal reset canvas');
        c.setAttributeNS(null,'width','20');
        if(c.width!==20 || x.fillStyle!=='#000000')throw Error('unnamespaced width did not reset canvas');
    "#, "canvas-attributes.js", Duration::from_secs(3)).unwrap();
}

#[test]
fn canvas_dimension_properties_convert_to_unsigned_integers_before_resizing() {
    page().evaluate(r#"
        const c=document.createElement('canvas'),x=c.getContext('2d');
        if(Object.prototype.toString.call(c)!=='[object HTMLCanvasElement]')throw Error('canvas brand');
        if(Reflect.set(x,'canvas',document.createElement('canvas')) || x.canvas!==c)throw Error('canvas reference is writable');
        for(const [input,expected] of [[200-2**32,200],[2**32+4,4],[5.9,5],['400x',0],[Infinity,0],[NaN,0],[-1,300]]) {
            x.font='20px serif';x.save();c.width=input;x.restore();
            if(c.width!==expected || x.font!=='10px sans-serif')throw Error('width conversion/reset: '+input);
        }
        c.height=200-2**32;
        if(c.height!==200)throw Error('height conversion');
        x.font='20px serif';
        for(const value of [Symbol(),1n,{valueOf(){throw new TypeError('conversion')}}]) {
            try {c.width=value;throw Error('accepted invalid dimension')}catch(e){if(!(e instanceof TypeError))throw e}
            if(x.font!=='20px serif')throw Error('failed conversion reset state');
        }
    "#, "canvas-dimensions.js", Duration::from_secs(3)).unwrap();
}

#[test]
fn reset_keeps_context_color_space_and_clears_exported_pixels() {
    let result = page().evaluate_to_string(r#"
        const c=new OffscreenCanvas(4,4),x=c.getContext('2d',{colorSpace:'display-p3'});
        const initial=x.createImageData(1,1).colorSpace;
        x.fillStyle='red';x.fillRect(0,0,4,4);x.save();x.reset();x.restore();
        if(x.createImageData(1,1).colorSpace!==initial || initial!=='display-p3')throw Error('context attributes changed');
        if(x.getImageData(0,0,4,4).data.some(v=>v))throw Error('reset left pixels');
        const d=document.createElement('canvas');d.width=d.height=4;
        const y=d.getContext('2d');y.fillStyle='red';y.fillRect(0,0,4,4);y.reset();d.toDataURL()
    "#, "canvas-export-reset.js", Duration::from_secs(3)).unwrap();
    let bytes = agent_browser_layout::decode_base64(result.split_once(',').unwrap().1).unwrap();
    let image = agent_browser_layout::decode_png(&bytes).unwrap();
    assert!(image.framebuffer.pixels.iter().all(|p| *p == [0; 4]));
}

#[test]
fn worker_offscreen_resize_discards_saved_states_and_paths() {
    let mut page = page();
    let timeout = Duration::from_secs(3);
    page.evaluate(r#"
        let result;
        const url=URL.createObjectURL(new Blob([`
            try {
                const c=new OffscreenCanvas(4,4),x=c.getContext('2d');
                for(const change of [()=>c.width=4,()=>c.height=5,()=>x.reset()]) {
                    x.font='20px serif';x.textAlign='center';x.textBaseline='middle';x.fillStyle='red';x.save();
                    x.fillRect(0,0,4,4);x.beginPath();x.rect(0,0,2,2);change();x.restore();x.fill();
                    if(x.font!=='10px sans-serif' || x.textAlign!=='start' || x.textBaseline!=='alphabetic' ||
                        x.getImageData(0,0,4,4).data.some(v=>v))throw Error('worker reset failed');
                }
                postMessage('ok');
            }catch(e){postMessage(String(e))}
        `],{type:'text/javascript'}));
        const worker=new Worker(url);
        worker.onmessage=e=>{result=e.data;worker.terminate();URL.revokeObjectURL(url)};
    "#, "worker-reset.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(50), timeout)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "check.js", timeout)
            .unwrap(),
        "ok"
    );
}

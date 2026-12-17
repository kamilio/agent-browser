use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn page() -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body><canvas width='400' height='100'></canvas></body>",
        "https://canvas.test/",
        None,
    )
    .unwrap()
}

const CHECKS: &str = r#"
    function check(value,message){if(!value)throw Error(message)}
    check(x.direction==='inherit','default direction');
    for(const value of ['ltr','rtl','inherit']) {
        const hints=[];
        x.direction={[Symbol.toPrimitive](hint){hints.push(hint);return value}};
        check(x.direction===value && hints.join(',')==='string','direction conversion');
    }
    x.direction='rtl';
    for(const value of ['auto','RTL','rtl ','rtl\0','',null,undefined,'toString','__proto__']) {
        x.direction=value;check(x.direction==='rtl','invalid direction');
    }
    try{x.direction=Symbol();throw Error('accepted Symbol')}catch(e){check(e instanceof TypeError,'Symbol conversion')}
    check(x.direction==='rtl','conversion error preserves direction');
    x.font='24px Arial';
    const pixels=()=>Array.from(x.getImageData(0,0,400,100).data).join(',');
    const paint=(text,align,direction)=>{
        x.clearRect(0,0,400,100);x.direction=direction;x.textAlign=align;x.fillText(text,200,60);
        return pixels();
    };
    for(const direction of ['ltr','rtl']) {
        x.direction=direction;x.textAlign='left';const left=x.measureText('Ogy');
        for(const align of ['start','end','left','right','center']) {
            x.textAlign=align;const m=x.measureText('Ogy');
            const right=align==='right' || align===(direction==='rtl'?'start':'end');
            const offset=align==='center'?left.width/2:right?left.width:0;
            check(Math.abs(m.actualBoundingBoxLeft-left.actualBoundingBoxLeft-offset)<1e-9,'left measurement '+direction+'/'+align);
            check(Math.abs(m.actualBoundingBoxRight-left.actualBoundingBoxRight+offset)<1e-9,'right measurement '+direction+'/'+align);
            const expected=align==='center'?'center':right?'right':'left';
            check(paint('Ogy',align,direction)===paint('Ogy',expected,direction),'paint origin '+direction+'/'+align);
        }
    }
    // These two logical strings have the same visual order under opposite base directions.
    check(paint('abc אבג','left','rtl')===paint('אבג abc','left','ltr'),'bidi run order');
    check(paint('abc אבג','left','rtl')!==paint('abc אבג','left','ltr'),'direction invalidates the shaped run');
    x.direction='rtl';x.save();x.direction='ltr';x.save();x.direction='inherit';x.restore();
    check(x.direction==='ltr','nested restoration');x.restore();check(x.direction==='rtl','outer restoration');
    x.save();x.reset();x.restore();check(x.direction==='inherit','reset clears saved direction');
    x.direction='rtl';x.save();c.width=c.width;x.restore();check(x.direction==='inherit','resize clears saved direction');
"#;

#[test]
fn canvas_direction_controls_bidi_alignment_and_saved_state() {
    page().evaluate(&format!(
        "for(const offscreen of [false,true]){{const c=offscreen?new OffscreenCanvas(400,100):document.querySelector('canvas');const x=c.getContext('2d');{CHECKS}}}"
    ), "direction.js", Duration::from_secs(5)).unwrap();
}

#[test]
fn worker_canvas_direction_controls_bidi_alignment_and_saved_state() {
    let mut page = page();
    let timeout = Duration::from_secs(5);
    let script = format!(
        "try{{const c=new OffscreenCanvas(400,100),x=c.getContext('2d');{CHECKS};postMessage('ok')}}catch(e){{postMessage(String(e))}}"
    );
    page.evaluate(&format!(
        "let result;const url=URL.createObjectURL(new Blob([String.raw`{script}`],{{type:'text/javascript'}}));const worker=new Worker(url);worker.onmessage=e=>{{result=e.data;worker.terminate();URL.revokeObjectURL(url)}};"
    ), "worker-direction.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(50), timeout)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "result.js", timeout)
            .unwrap(),
        "ok"
    );
}

#[test]
fn inherited_canvas_direction_tracks_style_attributes_attachment_and_restoration() {
    page().evaluate(r#"
        const c=document.querySelector('canvas'),x=c.getContext('2d');x.font='24px Arial';
        function check(value,message){if(!value)throw Error(message)}
        function isRtl(){const m=x.measureText('Ogy');return m.actualBoundingBoxLeft>m.actualBoundingBoxRight}
        check(!isRtl(),'default inheritance');
        c.dir='rtl';check(isRtl(),'canvas dir');c.dir='ltr';check(!isRtl(),'changed canvas dir');
        c.removeAttribute('dir');document.body.dir='rtl';check(isRtl(),'ancestor dir');
        c.style.direction='ltr';check(!isRtl(),'inline overrides ancestor');
        c.style.direction='inherit';check(isRtl(),'explicit CSS inheritance');
        c.style.direction='initial';check(!isRtl(),'initial CSS direction');c.style.direction='';
        const sheet=document.createElement('style');document.head.appendChild(sheet);
        sheet.textContent='canvas { direction: ltr }';check(!isRtl(),'stylesheet direction');
        sheet.textContent='canvas { direction: rtl }';check(isRtl(),'changed stylesheet direction');
        x.save();x.direction='ltr';check(!isRtl(),'explicit context direction');
        sheet.textContent='canvas { direction: ltr }';x.restore();
        check(x.direction==='inherit' && !isRtl(),'restore retains inheritance, not resolved direction');
        sheet.textContent='canvas { direction: rtl }';check(isRtl(),'restored inheritance remains live');
        c.remove();check(!isRtl(),'detached canvas defaults to ltr');
        document.body.appendChild(c);check(isRtl(),'reattachment refreshes direction');
        const other=document.createElement('canvas');document.body.appendChild(other);other.style.direction='ltr';
        const y=other.getContext('2d');y.font=x.font;
        for(let i=0;i<4;i++){check(isRtl(),'first canvas');const m=y.measureText('Ogy');check(m.actualBoundingBoxLeft<m.actualBoundingBoxRight,'second canvas')}
        const o=new OffscreenCanvas(400,100).getContext('2d');o.font=x.font;
        check(o.measureText('Ogy').actualBoundingBoxLeft<o.measureText('Ogy').actualBoundingBoxRight,'offscreen ignores document direction');
    "#, "inherit-direction.js", Duration::from_secs(5)).unwrap();
}

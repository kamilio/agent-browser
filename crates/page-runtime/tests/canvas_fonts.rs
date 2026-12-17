use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn check(script: &str) {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<canvas width='320' height='100'></canvas>",
        "https://fonts.test/",
        None,
    )
    .unwrap();
    page.evaluate(&format!("const c=document.querySelector('canvas'), ctx=c.getContext('2d'); function check(v,m){{if(!v)throw Error(m)}}; {script}"), "fonts.js", Duration::from_secs(3)).unwrap();
}

#[test]
fn canvas_uses_font_advances_size_family_and_kerning() {
    check(
        r#"
        ctx.font='20px Arial';
        check(ctx.measureText('WWW').width > ctx.measureText('iii').width * 2, 'proportional advances');
        const small=ctx.measureText('Hello').width;
        ctx.font='40px Arial';
        check(Math.abs(ctx.measureText('Hello').width-small*2)<0.01, 'font size');
        check(ctx.measureText('AV').width < ctx.measureText('A').width + ctx.measureText('V').width, 'kerning');
        ctx.font='20px monospace';
        check(Math.abs(ctx.measureText('WWW').width-ctx.measureText('iii').width)<0.01, 'monospace');
        check(Math.abs(ctx.measureText('ABC').width-36)<0.01, 'bundled mono metrics');
        check(ctx.measureText('').width===0, 'empty text');
        check(ctx.measureText('a\tb\nc').width===ctx.measureText('a b c').width, 'canvas whitespace');
    "#,
    );
}

#[test]
fn text_metrics_are_readonly_snapshots_with_the_browser_interface() {
    check(
        r#"
        ctx.font='20px Arial';const m=ctx.measureText('Oégy');
        const keys=['width','actualBoundingBoxLeft','actualBoundingBoxRight','fontBoundingBoxAscent','fontBoundingBoxDescent',
            'actualBoundingBoxAscent','actualBoundingBoxDescent','hangingBaseline','alphabeticBaseline','ideographicBaseline','emHeightAscent','emHeightDescent'];
        check(m instanceof TextMetrics && Object.prototype.toString.call(m)==='[object TextMetrics]','metric type');
        check(TextMetrics.length===0 && Object.keys(m).length===0 && JSON.stringify(m)==='{}','metric object shape');
        try{new TextMetrics();throw Error('constructed metrics')}catch(e){check(e instanceof TypeError,'illegal constructor')}
        try{TextMetrics();throw Error('called metrics')}catch(e){check(e instanceof TypeError,'illegal call')}
        try{new (class extends TextMetrics {})();throw Error('constructed subclass')}catch(e){check(e instanceof TypeError,'illegal subclass')}
        check(Object.getPrototypeOf(m)===TextMetrics.prototype && m.constructor===TextMetrics,'metric prototype');
        check(Object.getOwnPropertyNames(TextMetrics.prototype)[0]==='constructor','prototype property order');
        const g=Object.getOwnPropertyDescriptor(globalThis,'TextMetrics');
        check(g.writable && !g.enumerable && g.configurable,'global descriptor');
        const p=Object.getOwnPropertyDescriptor(TextMetrics,'prototype');
        check(!p.writable && !p.enumerable && !p.configurable,'constructor prototype descriptor');
        const saved=keys.map(k=>m[k]);
        for(const key of keys) {
            const d=Object.getOwnPropertyDescriptor(TextMetrics.prototype,key);
            check(d.enumerable && d.configurable && typeof d.get==='function' && !d.set,'metric descriptor '+key);
            check(d.get.name==='get '+key && d.get.length===0,'getter shape '+key);
            check(!Reflect.set(m,key,100),'readonly '+key);
            try{d.get.call({});throw Error('invalid metric receiver')}catch(e){check(e instanceof TypeError,'getter receiver')}
            for(const receiver of [null,undefined,1,TextMetrics.prototype,Object.create(m),new Proxy(m,{})]) {
                try{d.get.call(receiver);throw Error('invalid metric receiver')}catch(e){check(e instanceof TypeError,'getter receiver '+key)}
            }
        }
        check(ctx.measureText('Oégy')!==m,'distinct measurement objects');
        ctx.font='36px monospace';ctx.textAlign='center';ctx.textBaseline='middle';
        ctx.measureText('different');ctx.fillText('Oégy',80,50);c.width=c.width;
        check(keys.every((k,i)=>Object.is(m[k],saved[i])),'measurement snapshot survives font, paint and resize');
        for(const name of ['hanging','alphabetic','ideographic']) {
            ctx.textBaseline=name;
            check(ctx.measureText('Hello')[name+'Baseline']===0,'chosen baseline origin '+name);
        }
    "#,
    );
}

#[test]
fn text_metrics_keep_each_alignment_snapshot_when_the_same_run_is_reused() {
    check(
        r#"
        const keys=['width','actualBoundingBoxLeft','actualBoundingBoxRight','fontBoundingBoxAscent','fontBoundingBoxDescent',
            'actualBoundingBoxAscent','actualBoundingBoxDescent','emHeightAscent','emHeightDescent',
            'hangingBaseline','alphabeticBaseline','ideographicBaseline'];
        const snapshots=[];
        for(const offscreen of [false,true]) {
            const c=offscreen?new OffscreenCanvas(320,100):document.createElement('canvas');
            c.width=320;c.height=100;const x=c.getContext('2d');x.font='20px Arial';
            const origins=[];
            for(const align of ['start','center','end','left','right']) {
                x.textAlign=align;
                for(const baseline of ['alphabetic','top','middle','bottom','hanging','ideographic']) {
                    x.textBaseline=baseline;
                    const first=x.measureText('Oégy'),second=x.measureText('Oégy');
                    check(first!==second && keys.every(k=>Object.is(first[k],second[k])),'distinct equal measurements');
                    snapshots.push([Object.freeze(first),keys.map(k=>first[k])]);
                    origins.push([align,baseline,first]);
                    Object.defineProperty(second,'width',{value:12345});
                    check(x.measureText('Oégy').width===first.width,'instance shadowing does not change cached geometry');
                    x.fillText('Oégy',100,50);
                    check(keys.every(k=>Object.is(first[k],x.measureText('Oégy')[k])),'painting preserves measurement');
                }
            }
            for(const [align,baseline,expected] of origins.reverse()) {
                x.textAlign=align;x.textBaseline=baseline;const actual=x.measureText('Oégy');
                check(keys.every(k=>Object.is(actual[k],expected[k])),'returning to an earlier text origin');
            }
            x.font='bold 40px monospace';x.measureText('Other');c.width=c.width;
            x.measureText('Oégy');
        }
        check(snapshots.every(([m,values])=>keys.every((k,i)=>Object.is(m[k],values[i]))),'retained alignment snapshots');
    "#,
    );
}

#[test]
fn text_conversion_precedes_font_selection_for_measurement_and_paint() {
    check(
        r#"
        ctx.font='20px Arial';const expected=ctx.measureText('Oégy');ctx.fillText('Oégy',20,50);
        const pixels=Array.from(ctx.getImageData(0,0,320,100).data);
        let conversions=0;
        const text={toString(){conversions++;ctx.font='20px Arial';return 'Oégy'}};
        ctx.font='32px monospace';const actual=ctx.measureText(text);
        check(conversions===1 && actual.width===expected.width && actual.emHeightAscent===expected.emHeightAscent,'measure text conversion');
        ctx.font='32px monospace';ctx.clearRect(0,0,320,100);ctx.fillText(text,20,50);
        check(conversions===2 && ctx.getImageData(0,0,320,100).data.every((v,i)=>v===pixels[i]),'paint text conversion');
        const numeric=ctx.measureText(1234),string=ctx.measureText('1234');
        check(numeric.width===string.width,'numeric text conversion');
    "#,
    );
}

#[test]
fn cached_font_bounds_scale_across_faces_and_combining_glyphs() {
    check(
        r#"
        const keys=['width','actualBoundingBoxLeft','actualBoundingBoxRight','actualBoundingBoxAscent','actualBoundingBoxDescent'];
        for(const face of ['Arial','monospace','serif','DejaVu Sans'])for(const style of ['','bold ','italic ']) {
            ctx.font=style+'16px '+face;const small=ctx.measureText('jYắ שלום 中文');
            ctx.font='12px monospace';ctx.measureText('intervening font');
            ctx.font=style+'32px '+face;const large=ctx.measureText('jYắ שלום 中文');
            check(keys.every(k=>Math.abs(large[k]-small[k]*2)<0.00001),'scaled metrics '+style+face);
        }
    "#,
    );
}

#[test]
fn font_selection_tracks_interleaved_canvas_styles() {
    check(
        r#"
        const other=new OffscreenCanvas(320,100).getContext('2d');
        const keys=['width','fontBoundingBoxAscent','fontBoundingBoxDescent','emHeightAscent','emHeightDescent'];
        for(const font of ['20px Arial','italic 20px Arial','bold 32px monospace','37.3px serif','9.75px DejaVu Sans']) {
            ctx.font=font;ctx.textBaseline='middle';const reference=ctx.measureText('Oégy');
            ctx.clearRect(0,0,320,100);ctx.fillText('Oégy',20,50);
            const pixels=Array.from(ctx.getImageData(0,0,320,100).data);
            ctx.measureText('invalidate the cached run');
            other.font='bold italic 12px serif';other.measureText('intervening canvas');
            const actual=ctx.measureText('Oégy');
            check(keys.every(k=>actual[k]===reference[k]),'font selection after other canvas '+font);
            ctx.clearRect(0,0,320,100);ctx.fillText('Oégy',20,50);
            check(ctx.getImageData(0,0,320,100).data.every((v,i)=>v===pixels[i]),'font selection paint '+font);
        }
    "#,
    );
}

// Offsets captured from Chromium with these same bundled font files loaded as
// FontFaces. In particular, italic Arial has different typographic descenders.
const EM_BASELINE_CHECKS: &str = r#"
    for(const [font,top,height] of [
        ['20px Arial',15.515625,20],['bold 20px Arial',15.515625,20],
        ['italic 20px Arial',15.5625,20],['bold italic 20px Arial',15.515625,20],
        ['20px monospace',15.453125,20],['bold 20px monospace',15.453125,20],
        ['italic 20px monospace',15.453125,20],['bold italic 20px monospace',15.453125,20],
        ['20px serif',15.203125,20],['bold 20px serif',15.203125,20],
        ['italic 20px serif',15.203125,20],['bold italic 20px serif',15.203125,20],
        ['20px DejaVu Sans',15.203125,20],
        ['0.5px Arial',0.390625,0.5],['1px Arial',0.78125,1],
        ['9.75px Arial',7.5625,9.75],['37.3px Arial',28.9375,37.296875]
    ]) {
        ctx.font=font;ctx.textBaseline='alphabetic';
        const reference=ctx.measureText('Oégy'),bottom=height-top;
        check(reference.emHeightAscent===top && reference.emHeightDescent===bottom,'font em box '+font);
        ctx.clearRect(0,0,320,100);ctx.fillText('Oégy',20,50);
        const pixels=Array.from(ctx.getImageData(0,0,320,100).data);
        for(const [baseline,offset] of [['top',top],['middle',(top-bottom)/2],['bottom',-bottom]]) {
            ctx.textBaseline=baseline;
            for(const text of ['Oégy','']) {
                const m=ctx.measureText(text);
                check(m.alphabeticBaseline===-offset,'alphabetic offset '+font+'/'+baseline);
                check(m.emHeightAscent===top-offset && m.emHeightDescent===bottom+offset,'relative em box');
                check(m.fontBoundingBoxAscent===reference.fontBoundingBoxAscent-offset,'font ascent offset');
                check(m.fontBoundingBoxDescent===reference.fontBoundingBoxDescent+offset,'font descent offset');
                if(text) {
                    check(m.width===reference.width,'baseline preserves advance');
                    check(m.actualBoundingBoxAscent===reference.actualBoundingBoxAscent-offset,'ink ascent offset');
                    check(m.actualBoundingBoxDescent===reference.actualBoundingBoxDescent+offset,'ink descent offset');
                }
            }
            ctx.clearRect(0,0,320,100);ctx.fillText('Oégy',20,50-offset);
            check(ctx.getImageData(0,0,320,100).data.every((v,i)=>v===pixels[i]),'paint follows measured baseline '+font+'/'+baseline);
        }
    }
"#;

#[test]
fn canvas_em_baselines_match_bundled_font_references_and_paint() {
    check(EM_BASELINE_CHECKS);
}

#[test]
fn worker_em_baselines_match_bundled_font_references_and_paint() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body>",
        "https://fonts.test/",
        None,
    )
    .unwrap();
    let timeout = Duration::from_secs(3);
    let script = format!(
        "const ctx=new OffscreenCanvas(320,100).getContext('2d');
        function check(v,m){{if(!v)throw Error(m)}};
        try{{{EM_BASELINE_CHECKS};postMessage('ok')}}catch(e){{postMessage(e.message)}}"
    );
    page.evaluate(
        &format!(
            "let result;const url=URL.createObjectURL(new Blob([`{script}`],{{type:'text/javascript'}}));
            const worker=new Worker(url);worker.onmessage=e=>{{result=e.data;worker.terminate();URL.revokeObjectURL(url)}};"
        ),
        "worker-baselines.js",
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
fn workers_expose_readonly_text_metrics() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body>",
        "https://fonts.test/",
        None,
    )
    .unwrap();
    let timeout = Duration::from_secs(3);
    page.evaluate(r#"
        let result;
        const url=URL.createObjectURL(new Blob([`
            const x=new OffscreenCanvas(100,60).getContext('2d');x.font='20px monospace';
            const m=x.measureText('ABC');
            const keys=['width','actualBoundingBoxLeft','actualBoundingBoxRight','fontBoundingBoxAscent','fontBoundingBoxDescent',
                'actualBoundingBoxAscent','actualBoundingBoxDescent','emHeightAscent','emHeightDescent',
                'hangingBaseline','alphabeticBaseline','ideographicBaseline'];
            const values=keys.map(k=>m[k]);
            x.textAlign='center';x.textBaseline='top';const aligned=x.measureText('ABC');
            x.fillText('ABC',50,10);x.font='32px serif';x.measureText('other');x.canvas.width=100;
            postMessage([m instanceof TextMetrics,Object.prototype.toString.call(m),Object.keys(m).length,Reflect.set(m,'width',999),m.width,
                m!==aligned,aligned.emHeightAscent===0,keys.every((k,i)=>Object.is(m[k],values[i]))]);
        `],{type:'text/javascript'}));
        const worker=new Worker(url);worker.onmessage=e=>{result=e.data;worker.terminate();URL.revokeObjectURL(url)};
    "#, "worker-metrics.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(50), timeout)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("JSON.stringify(result)", "check.js", timeout)
            .unwrap(),
        r#"[true,"[object TextMetrics]",0,false,36,true,true,true]"#
    );
}

#[test]
fn canvas_paints_outlines_and_updates_font_styles() {
    check(
        r#"
        ctx.font='32px Arial';ctx.fillStyle='red';ctx.fillText('Oégy',10,50);
        let data=ctx.getImageData(0,0,320,100).data;
        check(data.some((v,i)=>i%4===3 && v>0 && v<255), 'antialiased edges');
        check(data.some((v,i)=>i%4===3 && i>=50*320*4 && v>0), 'descenders below baseline');
        const before=Array.from(data);
        ctx.clearRect(0,0,320,100);ctx.font='bold italic 32px Arial';ctx.fillText('Oégy',10,50);
        data=ctx.getImageData(0,0,320,100).data;
        check(data.some((v,i)=>v!==before[i]), 'bold italic face');
        ctx.clearRect(0,0,320,100);ctx.fillText('   ',10,50);
        check(!ctx.getImageData(0,0,320,100).data.some(v=>v), 'spaces have no ink');
    "#,
    );
}

#[test]
fn canvas_limits_text_width_and_composites_coverage() {
    check(
        r#"
        ctx.font='32px Arial';ctx.textAlign='center';ctx.globalAlpha=0.5;ctx.fillStyle='red';
        ctx.fillText('Hello world',100,50,40);
        const data=ctx.getImageData(0,0,320,100).data;
        let count=0;
        for(let y=0;y<100;y++)for(let x=0;x<320;x++) {
            const at=(y*320+x)*4;
            if(data[at+3]) {
                count++;
                check(x>=79 && x<=121,'maxWidth alignment');
                check(data[at]===255 && data[at+1]===0 && data[at+2]===0,'unpremultiplied red');
                check(data[at+3]<=192,'coverage and globalAlpha');
            }
        }
        check(count>30,'visible compressed text');
        ctx.clearRect(0,0,320,100);ctx.fillText('unchanged',10,50,0);
        check(!ctx.getImageData(0,0,320,100).data.some(v=>v),'zero maxWidth');
    "#,
    );
}

#[test]
fn canvas_shapes_combining_marks_and_joined_arabic() {
    check(
        r#"
        ctx.font='32px Arial';ctx.fillText('a\u0301',10,50);
        const decomposed=Array.from(ctx.getImageData(0,0,320,100).data);
        ctx.clearRect(0,0,320,100);ctx.fillText('á',10,50);
        check(ctx.getImageData(0,0,320,100).data.every((v,i)=>v===decomposed[i]),'canonical combining marks');
        ctx.font='32px DejaVu Sans';
        const joined=ctx.measureText('سلام').width;
        const separate=Array.from('سلام').reduce((sum,c)=>sum+ctx.measureText(c).width,0);
        check(joined<separate*0.9,'Arabic joining and ligatures');
    "#,
    );
}

#[test]
fn canvas_glyph_coverage_composites_over_existing_pixels() {
    check(
        r#"
        for(const offscreen of [false,true]) {
            const canvas=offscreen?new OffscreenCanvas(100,60):document.createElement('canvas');
            canvas.width=100;canvas.height=60;
            const x=canvas.getContext('2d');x.font='32px Arial';
            for(const [left,top,limit] of [[10,40,undefined],[-3.25,22.5,11],[90.75,65.25,undefined]]) {
                x.clearRect(0,0,100,60);x.globalAlpha=1;x.fillStyle='black';
                x.fillText('O',left,top,limit);
                const coverage=x.getImageData(0,0,100,60).data;
                check(coverage.some((v,i)=>i%4===3 && v>0),'visible reference glyph');
                const bg=x.createImageData(100,60);
                for(let i=0;i<bg.data.length;i+=4) {
                    bg.data[i]=11;bg.data[i+1]=72;bg.data[i+2]=130;bg.data[i+3]=(i/4)%256;
                }
                for(const alpha of [0,0.3,1]) {
                    x.putImageData(bg,0,0);const before=x.getImageData(0,0,100,60).data;
                    x.fillStyle='rgba(211,31,58,0.7)';x.globalAlpha=alpha;x.fillText('O',left,top,limit);
                    const actual=x.getImageData(0,0,100,60).data;
                    for(let i=0;i<actual.length;i+=4) {
                        const sa=Math.round(coverage[i+3]*179*alpha/255);
                        const remain=before[i+3]*(255-sa),total=sa*255+remain;
                        const expected=sa===0?Array.from(before.slice(i,i+4)):
                            [211,31,58].map((c,k)=>Math.round((c*sa*255+before[i+k]*remain)/total))
                            .concat(Math.round(total/255));
                        for(let k=0;k<4;k++)check(actual[i+k]===expected[k],`glyph blend ${offscreen}/${left}/${alpha}/${i+k}`);
                    }
                }
            }
        }
    "#,
    );
}

#[test]
fn canvas_text_defaults_and_nested_state_restore_metrics_and_pixels() {
    check(
        r#"
        for(const offscreen of [false,true]) {
            const c=offscreen?new OffscreenCanvas(120,60):document.createElement('canvas');
            c.width=120;c.height=60;const x=c.getContext('2d');
            check(x.font==='10px sans-serif' && x.textAlign==='start' && x.textBaseline==='alphabetic','text defaults');
            x.font='20px Arial';x.textAlign='center';x.textBaseline='middle';x.fillStyle='red';x.globalAlpha=0.5;
            const values=m=>['width','actualBoundingBoxLeft','actualBoundingBoxRight','actualBoundingBoxAscent','actualBoundingBoxDescent','fontBoundingBoxAscent','fontBoundingBoxDescent'].map(k=>m[k]);
            const metrics=JSON.stringify(values(x.measureText('Hello')));x.fillText('Hello',60,30);
            const pixels=Array.from(x.getImageData(0,0,120,60).data);
            x.save();x.font='bold 32px serif';x.textAlign='right';x.textBaseline='bottom';
            x.fillStyle='blue';x.globalAlpha=0.25;
            x.save();x.font='12px monospace';x.textAlign='left';x.textBaseline='top';
            x.restore();
            check(x.font==='bold 32px serif' && x.textAlign==='right' && x.textBaseline==='bottom','inner text state');
            check(x.fillStyle==='#0000ff' && x.globalAlpha===0.25,'inner paint state');
            x.restore();x.restore();
            check(x.font==='20px Arial' && x.textAlign==='center' && x.textBaseline==='middle','outer text state');
            check(x.fillStyle==='#ff0000' && x.globalAlpha===0.5,'outer paint state');
            check(JSON.stringify(values(x.measureText('Hello')))===metrics,'restored metrics');
            x.clearRect(0,0,120,60);x.fillText('Hello',60,30);
            check(x.getImageData(0,0,120,60).data.every((v,i)=>v===pixels[i]),'restored pixels');
            for(const value of ['',null,undefined,'CENTER','invalid']) {x.textAlign=value;x.textBaseline=value;}
            check(x.textAlign==='center' && x.textBaseline==='middle','invalid enum assignment ignored');
            x.textAlign={toString(){return 'end'}};x.textBaseline={toString(){return 'ideographic'}};
            check(x.textAlign==='end' && x.textBaseline==='ideographic','string conversion');
            for(const key of ['textAlign','textBaseline']) {
                try {x[key]=Symbol();throw Error('accepted symbol')}catch(e){check(e instanceof TypeError,'symbol conversion')}
            }
        }
    "#,
    );
}

#[test]
fn worker_offscreen_text_matches_window_pixels() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body>",
        "https://fonts.test/",
        None,
    )
    .unwrap();
    let timeout = Duration::from_secs(3);
    page.evaluate(r#"
        function draw() {
            const c=new OffscreenCanvas(100,60),x=c.getContext('2d');
            x.fillStyle='rgba(10,40,70,0.3)';x.fillRect(0,0,100,60);
            x.fillStyle='red';x.globalAlpha=0.6;x.font='24px Arial';x.fillText('Oégy',-2.25,25.5,45);
            x.save();x.textAlign='center';x.textBaseline='middle';
            x.font='bold italic 16px Arial';x.fillText('AV 123',45.75,52.25);
            x.restore();x.fillText('O',75,30);
            return Array.from(x.getImageData(0,0,100,60).data);
        }
        const expected=draw();let actual,workerError;
        const url=URL.createObjectURL(new Blob(['postMessage(('+draw.toString()+')())'],{type:'text/javascript'}));
        const worker=new Worker(url);
        worker.onmessage=e=>{actual=e.data;worker.terminate();URL.revokeObjectURL(url)};
        worker.onerror=e=>{workerError=e.message;e.preventDefault()};
    "#, "worker-fonts.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(50), timeout)
        .unwrap();
    page.evaluate(r#"
        if(workerError || !actual)throw Error(workerError || 'worker did not send pixels');
        if(actual.length!==expected.length || actual.some((v,i)=>v!==expected[i]))throw Error('worker glyph pixels differ');
    "#, "check.js", timeout).unwrap();
}

const FONT_ASSIGNMENT_CHECKS: &str = r#"
    function check(v,m){if(!v)throw Error(m)}
    x.font='20px Arial';const initial=x.measureText('Hello').width;
    for(const invalid of ['',null,undefined,123,'bogus','20px','-1px Arial','20px Arial,','italic italic 20px Arial','1001 20px Arial','calc(1px * 1px) Arial']) {
        x.font=invalid;check(x.font==='20px Arial'&&x.measureText('Hello').width===initial,'invalid font '+invalid);
    }
    let calls=0;x.font={[Symbol.toPrimitive](hint){check(hint==='string','font conversion hint');calls++;return '12pt Arial'}};
    check(calls===1&&x.font==='16px Arial','font assignment conversion');
    try{x.font=Symbol();throw Error('accepted symbol')}catch(e){check(e instanceof TypeError,'font symbol')}
    check(x.font==='16px Arial','failed conversion preserves font');
    for(const [input,px] of [['12pt',16],['1pc',16],['1in',96],['2.54cm',96],['25.4mm',96],['101.6q',96],['.5px',.5],['1e1px',10],['+20PX',20],['calc(10px + 2px)',12],['min(20px,30px)',20],['0px',0]]) {
        x.font=px+'px Arial';const reference=x.measureText('Hello');x.clearRect(0,0,400,100);x.fillText('Hello',0,80);
        const pixels=Array.from(x.getImageData(0,0,400,100).data);
        x.font=input+' Arial';check(x.font===px+'px Arial','canonical '+input);
        check(Math.abs(x.measureText('Hello').width-reference.width)<1e-9,'metric unit '+input);
        x.clearRect(0,0,400,100);x.fillText('Hello',0,80);
        check(x.getImageData(0,0,400,100).data.every((v,i)=>v===pixels[i]),'paint unit '+input);
    }
    for(let pass=0;pass<2;pass++)for(let size=0;size<24;size++) {
        x.font=size+'px Arial';check(Math.abs(x.measureText('Hello').width-initial*size/20)<1e-8,'rotating font sizes');
    }
    x.font='0px Arial';check(x.measureText('Hello').width===0,'zero width');
    x.clearRect(0,0,400,100);x.fillText('Hello',0,80);check(x.getImageData(0,0,400,100).data.every(v=>v===0),'zero pixels');
    x.font='20px Arial';x.save();x.font='12pt monospace';x.save();x.font='0px Arial';x.restore();check(x.font==='16px monospace','inner font');x.restore();check(x.font==='20px Arial','outer font');
    const width=x.measureText('Hello').width;
    Object.defineProperty(x,'font',{configurable:true,value:'40px Arial'});
    check(x.measureText('Hello').width===width,'drawing uses internal font state');delete x.font;
    x.save();x.font='24px Arial';x.reset();x.restore();check(x.font==='10px sans-serif','reset discards font stack');
"#;

#[test]
fn canvas_font_assignment_resolves_units_and_preserves_invalid_state() {
    check(&format!(
        "for(const offscreen of [false,true]){{const x=(offscreen?new OffscreenCanvas(400,100):document.createElement('canvas')).getContext('2d');{FONT_ASSIGNMENT_CHECKS}}}"
    ));
}

#[test]
fn worker_canvas_font_assignment_resolves_units_and_preserves_invalid_state() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body>",
        "https://fonts.test/",
        None,
    )
    .unwrap();
    let script = format!(
        "try{{const x=new OffscreenCanvas(400,100).getContext('2d');{FONT_ASSIGNMENT_CHECKS};postMessage('ok')}}catch(e){{postMessage(String(e))}}"
    );
    page.evaluate(&format!("let result;const w=new Worker(URL.createObjectURL(new Blob([String.raw`{script}`],{{type:'text/javascript'}})));w.onmessage=e=>{{result=e.data;w.terminate()}}"),"worker.js",Duration::from_secs(5)).unwrap();
    page.advance_timers(Duration::from_millis(50), Duration::from_secs(5))
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "result.js", Duration::from_secs(5))
            .unwrap(),
        "ok"
    );
}

#[test]
fn canvas_font_relative_sizes_resolve_at_assignment_and_survive_style_changes() {
    check(
        r#"
        document.documentElement.style.fontSize='16px';c.style.fontSize='20px';c.style.fontFamily='Arial';
        ctx.font='2em Arial';check(ctx.font==='40px Arial','element em');const width=ctx.measureText('Hello').width;
        ctx.save();c.style.fontSize='30px';check(ctx.font==='40px Arial'&&ctx.measureText('Hello').width===width,'assignment snapshot');
        ctx.font='2em Arial';check(ctx.font==='60px Arial','reassignment observes style');ctx.restore();check(ctx.font==='40px Arial','restore does not resolve again');
        ctx.font='200% Arial';check(ctx.font==='60px Arial','percentage size');ctx.font='2rem Arial';check(ctx.font==='32px Arial','root size');
        document.documentElement.style.fontSize='24px';ctx.font='2rem Arial';check(ctx.font==='48px Arial','changed root size');
        c.style.fontSize='20px';ctx.font='1ex Arial';check(Math.abs(parseFloat(ctx.font)-10.5664)<.001,'font x-height');
        ctx.font='1ch Arial';check(Math.abs(parseFloat(ctx.font)-11.123)<.001,'font zero advance');
        ctx.font='1cap Arial';check(Math.abs(parseFloat(ctx.font)-13.7598)<.001,'font cap-height');
        const d=document.createElement('canvas').getContext('2d');d.font='2em Arial';check(d.font==='20px Arial','detached base');
        c.remove();ctx.font='2em Arial';check(ctx.font==='20px Arial','detachment invalidates style');
        const off=new OffscreenCanvas(1,1).getContext('2d');off.font='2em Arial';check(off.font==='20px Arial','offscreen em');
        off.font='2rem Arial';check(off.font==='20px Arial','offscreen rem');off.font='200% Arial';check(off.font==='0px Arial','offscreen percentage');
    "#,
    );
}

#[test]
fn canvas_font_uses_cascaded_shorthand_and_relative_weight() {
    check(
        r#"
        const sheet=document.createElement('style');document.head.appendChild(sheet);
        function expect(css, size, weight=400) {
            c.setAttribute('style',css);ctx.font='2em Arial';
            check(ctx.font===size*2+'px Arial','shorthand size '+css+': '+ctx.font);
            ctx.font='bolder 20px Arial';
            check(ctx.font===(weight<350?'':weight<550?'bold ':'900 ')+'20px Arial','relative weight '+css+': '+ctx.font);
        }
        expect('font:20px Arial',20);
        expect('font:italic bold 20px/1.5 Arial;font-size:30px',30,700);
        expect('font-size:30px;font:20px Arial',20);
        expect('font:20px Arial !important;font-size:30px',20);
        expect('font-size:30px !important;font:20px Arial',30);
        sheet.textContent='canvas{font:700 22px Arial !important}';
        expect('font:20px Arial',22,700);
        expect('font:20px Arial !important',20);
        sheet.textContent='canvas{font-size:28px !important}';
        expect('font:bold 20px Arial',28,700);
        sheet.textContent='canvas{font:var(--canvas-font)}';
        expect('--canvas-font:700 24px Arial',24,700);
        sheet.remove();
        document.body.style.font='700 26px Arial';
        expect('',26,700);expect('font:inherit',26,700);expect('font:initial',16);
        expect('font:20px Arial;font-size:2em',52);
        c.setAttribute('style','font:20px Arial');ctx.font='1lh Arial';check(ctx.font==='23px Arial','normal line height '+ctx.font);
        c.setAttribute('style','font:20px/1.5 Arial');ctx.font='1lh Arial';check(ctx.font==='30px Arial','explicit line multiplier');
        c.setAttribute('style','font:20px/40px Arial');ctx.font='1lh Arial';check(ctx.font==='40px Arial','explicit line length');
        ctx.font='lighter 20px Arial';check(ctx.font==='100 20px Arial','lighter weight');
        const detached=document.createElement('canvas').getContext('2d');
        detached.font='1lh Arial';check(detached.font==='11px Arial','detached line height '+detached.font);
    "#,
    );
}

#[test]
fn native_font_accessors_keep_shared_descriptors_and_reentrant_conversion() {
    check(
        r#"
        const p=CanvasRenderingContext2D.prototype,d=Object.getOwnPropertyDescriptor(p,'font');
        check(Object.getPrototypeOf(ctx)===p && !Object.hasOwn(ctx,'font'),'shared font accessor');
        check(d.enumerable && d.configurable && !d.writable && d.get.name==='get font' && d.set.name==='set font','font descriptor');
        check(d.get.length===0 && d.set.length===1,'accessor arity');
        check(ctx.save===p.save && ctx.restore===p.restore && p.save.length===0 && p.restore.length===0,'shared state methods');
        for(const receiver of [null,undefined,{},p,Object.create(ctx),new Proxy(ctx,{})]) {
            for(const call of [()=>d.get.call(receiver),()=>d.set.call(receiver,'20px Arial'),()=>p.save.call(receiver),()=>p.restore.call(receiver)]) {
                let error;try{call()}catch(e){error=e}check(error instanceof TypeError,'receiver conversion');
            }
        }
        for(const x of [ctx,new OffscreenCanvas(10,10).getContext('2d')]) {
            x.font='20px Arial';x.save();x.font='24px Arial';
            x.font={toString(){x.restore();return '20px Arial'}};
            check(x.font==='20px Arial','restore during conversion');
            x.save();x.font='24px Arial';
            x.font={toString(){x.reset();return '24px Arial'}};
            x.restore();check(x.font==='24px Arial','reset during conversion');
            try{x.font={toString(){x.font='16px Arial';throw Error('conversion')}}}catch(e){}
            check(x.font==='16px Arial','failed conversion preserves its side effects');
            for(let i=0;i<40;i++){x.save();x.font=(16+i)+'px Arial'}
            for(let i=39;i>=0;i--){x.restore();check(x.font===(i?15+i:16)+'px Arial','deep saved fonts '+i)}
            x.restore();check(x.font==='16px Arial','extra restore');
        }
    "#,
    );
}

const FONT_MATH_CHECKS: &str = r#"
        const cases=[
            ['calc(10px /*a*/ + 2px) Arial','12px Arial'],
            ['calc(10px/**/ + /**/2px) Arial','12px Arial'],
            ['calc(10px/*)*/ + 2px) Arial','12px Arial'],
            ['calc(10px/*(*/ + 2px) Arial','12px Arial'],
            ['calc(10px + /* ) ( */2px) Arial','12px Arial'],
            ['calc(2/**/ * 6px) Arial','12px Arial'],
            ['calc(1px + 2px)/*comment*/Arial','3px Arial'],
            ['min(10px/**/,20px) Arial','10px Arial'],
            ['clamp(1px,/*x*/2px,3px) Arial','2px Arial'],
            ['calc(10px / /*x*/2) Arial','5px Arial'],
            ['calc(10px /*x*/+ 2px) Arial','12px Arial'],
            ['calc(10px +/*x*/ 2px) Arial','12px Arial'],
            ['calc(/*x*/10px) Arial','10px Arial'],
            ['CALC(10PX /*x*/ + 2PX) Arial','12px Arial'],
            ['10px/calc(1 /*x*/ + 1) Arial','10px Arial'],
            ['calc(10px/**/+/**/2px) Arial','17px Arial'],
            ['calc(10px/**/+ 2px) Arial','17px Arial'],
            ['calc(10px +/**/2px) Arial','17px Arial'],
            ['calc(2/*x*/px) Arial','17px Arial'],
            ['calc(1px /*unterminated','17px Arial'],
        ];
        for(const x of [ctx,new OffscreenCanvas(100,40).getContext('2d')]) {
            for(const [font,expected] of cases) {
                x.font='17px Arial';x.font=font;
                check(x.font===expected,font+': '+x.font);
                const width=x.measureText('Oégy').width;
                x.clearRect(0,0,100,40);x.fillText('Oégy',2,20);
                const pixels=Array.from(x.getImageData(0,0,100,40).data);
                x.font=expected;
                check(x.measureText('Oégy').width===width,'equivalent metrics '+font);
                x.clearRect(0,0,100,40);x.fillText('Oégy',2,20);
                check(x.getImageData(0,0,100,40).data.every((v,i)=>v===pixels[i]),'equivalent paint '+font);
            }
        }
    "#;

#[test]
fn canvas_font_math_comments_match_css_token_and_whitespace_rules() {
    check(FONT_MATH_CHECKS);
}

#[test]
fn worker_font_math_comments_match_css_token_and_whitespace_rules() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<body>", "https://fonts.test/", None,
    ).unwrap();
    let script = format!(
        "try{{const ctx=new OffscreenCanvas(100,100).getContext('2d');function check(v,m){{if(!v)throw Error(m)}};{FONT_MATH_CHECKS};postMessage('ok')}}catch(e){{postMessage(String(e))}}"
    );
    page.evaluate(&format!("let result;const url=URL.createObjectURL(new Blob([String.raw`{script}`],{{type:'text/javascript'}}));const w=new Worker(url);w.onmessage=e=>{{result=e.data;w.terminate();URL.revokeObjectURL(url)}}"),"worker.js",Duration::from_secs(5)).unwrap();
    page.advance_timers(Duration::from_millis(50), Duration::from_secs(5)).unwrap();
    assert_eq!(page.evaluate_to_string("result", "result.js", Duration::from_secs(5)).unwrap(), "ok");
}

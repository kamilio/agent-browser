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

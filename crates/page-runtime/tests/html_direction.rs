use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn page() -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<!doctype html><body>",
        "https://direction.test/",
        None,
    )
    .unwrap()
}

fn check(source: &str) {
    page()
        .evaluate(source, "direction.js", Duration::from_secs(5))
        .unwrap();
}

#[test]
fn auto_direction_tracks_unicode_text_and_excluded_subtrees() {
    check(
        r#"
        const d=document.createElement('div');d.dir='auto';document.body.append(d);
        function check(v,m){if(!v)throw Error(m)}
        for(const [text,dir] of [['123 ! مرحبا','rtl'],['123 ! שלום','rtl'],['😀 123 Hello','ltr'],['123 !','ltr'],['𞤢','rtl'],['𝔸 אב','ltr']]){
            d.textContent=text;check(d.matches(':dir('+dir+')'),'unicode '+text);
            check(getComputedStyle(d).direction===dir,'computed '+text);
        }
        d.innerHTML='<bdi>Latin</bdi><script>Latin</script><style>Latin</style><textarea>Latin</textarea><span dir=ltr>Latin</span>שלום';
        check(d.matches(':dir(rtl)'),'excluded subtrees');
        d.querySelector('span').dir='invalid';check(d.matches(':dir(ltr)'),'invalid dir permits contents');
        d.firstChild.textContent='שלום';check(d.matches(':dir(ltr)'),'bdi remains excluded');
        d.style.direction='rtl';check(d.matches(':dir(ltr)') && getComputedStyle(d).direction==='rtl','CSS and HTML differ');
        const xml=new DOMParser().parseFromString('<div xmlns="http://www.w3.org/1999/xhtml" dir="auto"><![CDATA[A]]>שלום</div>','application/xhtml+xml');
        check(xml.documentElement.matches(':dir(ltr)'),'CDATA first strong');
        xml.documentElement.firstChild.data='123';check(xml.documentElement.matches(':dir(rtl)'),'CDATA mutation');
    "#,
    );
}

#[test]
fn direction_reflection_and_selector_argument_errors_follow_dom_rules() {
    check(
        r#"
        const root=document.documentElement;
        for(const [value,expected] of [['RTL','rtl'],['LtR','ltr'],['AUTO','auto'],[' auto ',''],['invalid',''],[null,''],[undefined,'']]){
            document.dir=value;
            if(root.dir!==expected || document.dir!==expected || root.getAttribute('dir')!==String(value)) throw Error('reflection '+value);
        }
        for(const selector of [':dir()',':dir(ltr,rtl)',':dir("ltr")',':dir(123)',':dir(-1)',':dir(-)',':dir(ltr rtl)']){
            for(const run of [()=>document.querySelector(selector),()=>root.querySelectorAll(selector),()=>root.matches(selector),()=>root.closest(selector)]){
                let e;try{run()}catch(error){e=error}
                if(!(e instanceof DOMException) || e.name!=='SyntaxError' || e.code!==12) throw Error('selector '+selector);
            }
        }
        if(document.querySelector(':dir(auto)')!==null || !root.matches(':dir( LTR )') || !root.matches(':dir(\\6c tr)')) throw Error('valid arguments');
    "#,
    );
}

#[test]
fn shadow_direction_tracks_moving_nodes_and_named_slot_precedence() {
    check(
        r#"
        function check(v,m){if(!v)throw Error(m)}
        const h=document.createElement('div');h.dir='auto';document.body.append(h);
        const s=h.attachShadow({mode:'open'}),text=document.createTextNode('שלום');s.append(text);
        check(h.matches(':dir(ltr)'),'shadow text excluded');
        h.append(text);check(h.matches(':dir(rtl)'),'move into light tree');
        s.append(text);check(h.matches(':dir(ltr)'),'move back into shadow tree');
        s.replaceChildren();
        const f=document.createDocumentFragment();f.append('שלום');s.append(f);
        check(h.matches(':dir(ltr)'),'fragment shadow insertion');
        s.innerHTML='<slot dir=auto></slot><slot dir=auto>שלום</slot>';
        const slots=s.querySelectorAll('slot'),light=document.createElement('span');light.textContent='Latin';h.append(light);
        check(slots[0].assignedNodes()[0]===light && slots[1].assignedNodes().length===0,'first named slot wins');
        check(slots[0].matches(':dir(ltr)') && slots[1].matches(':dir(rtl)'),'second slot fallback');
        slots[0].name='other';check(slots[1].assignedNodes()[0]===light && slots[1].matches(':dir(ltr)'),'rename first slot');
        light.slot='other';check(slots[0].assignedNodes()[0]===light && slots[1].matches(':dir(rtl)'),'rename assigned node');
        slots[0].dir='rtl';check(getComputedStyle(light).direction==='rtl' && light.matches(':dir(ltr)'),'CSS slot inheritance differs from HTML');
        light.remove();check(slots[0].assignedNodes().length===0,'removed assignment');
        s.textContent='שלום';check(s.textContent==='שלום' && h.matches(':dir(ltr)'),'shadow text replacement');
        h.append('Latin');s.textContent='';check(s.firstChild===null && h.matches(':dir(ltr)'),'clear only shadow text');
    "#,
    );
}

#[test]
fn declarative_shadow_text_stays_excluded_after_accessing_the_root() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><div id='host' dir='auto'>שלום<template shadowrootmode='open'>Latin</template></div>",
        "https://direction.test/", None,
    ).unwrap();
    page.evaluate(r#"
        const h=document.getElementById('host');
        if(!h.matches(':dir(rtl)'))throw Error('declarative direction');
        const root=h.shadowRoot;
        if(root.textContent!=='Latin' || !h.matches(':dir(rtl)'))throw Error('root access changed direction');
        root.textContent='Other';if(!h.matches(':dir(rtl)'))throw Error('shadow mutation');
    "#, "declarative-direction.js", Duration::from_secs(3)).unwrap();
}

#[test]
fn manual_slots_preserve_assignment_order_and_update_both_slots() {
    check(
        r#"
        function check(v,m){if(!v)throw Error(m)}
        const h=document.createElement('div');document.body.append(h);
        const s=h.attachShadow({mode:'open',slotAssignment:'manual'});
        s.innerHTML='<slot dir=auto></slot><slot dir=auto></slot>';
        const [a,b]=s.querySelectorAll('slot'),l=document.createTextNode('Latin'),r=document.createTextNode('שלום');h.append(l,r);
        check(a.assignedNodes().length===0 && a.matches(':dir(ltr)'),'initially unassigned');
        a.assign(r,l,r);check(a.assignedNodes().length===2 && a.assignedNodes()[0]===r && a.matches(':dir(rtl)'),'manual order and duplicates');
        b.assign(r);check(a.assignedNodes()[0]===l && a.matches(':dir(ltr)') && b.matches(':dir(rtl)'),'reassign updates both slots');
        r.remove();check(b.matches(':dir(ltr)'),'removed manual assignment');
        h.append(r);check(b.matches(':dir(rtl)'),'restored manual assignment');
        b.assign();check(b.assignedNodes().length===0 && b.matches(':dir(ltr)'),'clear assignment');
    "#,
    );
}

#[test]
fn assigned_slots_hide_fallback_styles_without_changing_html_direction() {
    check(
        r#"
        const h=document.createElement('div');h.textContent='Latin';document.body.append(h);
        const s=h.attachShadow({mode:'open'});s.innerHTML='<slot dir=auto><b>שלום</b></slot>';
        const fallback=s.querySelector('b');
        function hidden(){if(!fallback.matches(':dir(ltr)') || getComputedStyle(fallback).direction!=='')throw Error('active assignment fallback')}
        hidden();h.getBoundingClientRect();hidden();
        h.firstChild.remove();
        if(!fallback.matches(':dir(rtl)') || getComputedStyle(fallback).direction!=='rtl')throw Error('fallback restored');
        h.getBoundingClientRect();if(getComputedStyle(fallback).direction!=='rtl')throw Error('fallback after layout');
    "#,
    );
}

#[test]
fn canvas_inherits_live_auto_direction_and_transfer_captures_it() {
    check(
        r#"
        function check(v,m){if(!v)throw Error(m)}
        const c=document.createElement('canvas');c.dir='auto';c.textContent='שלום';document.body.append(c);
        const x=c.getContext('2d');x.font='24px Arial';
        function rtl(ctx){const m=ctx.measureText('Hello');return m.actualBoundingBoxLeft>m.actualBoundingBoxRight}
        check(rtl(x),'auto fallback text');c.firstChild.data='Latin';check(!rtl(x),'text changes direction');
        c.firstChild.data='שלום';x.save();x.direction='ltr';check(!rtl(x),'explicit context direction');x.restore();check(rtl(x),'restore inherited direction');
        c.style.direction='ltr';check(!rtl(x),'CSS overrides auto');c.style.direction='';check(rtl(x),'CSS removed');
        const h=document.createElement('div');document.body.append(h);const s=h.attachShadow({mode:'open'});s.innerHTML='<slot dir=auto></slot>';
        const next=document.createElement('canvas');next.textContent='שלום';h.append(next);
        const off=next.transferControlToOffscreen();next.textContent='Latin';
        const moved=structuredClone(off,{transfer:[off]}),y=moved.getContext('2d');y.font=x.font;
        check(rtl(y),'slot direction captured before transfer');y.reset();check(rtl(y),'reset retains captured direction');
        const explicit=document.createElement('canvas');explicit.dir='auto';explicit.textContent='שלום';explicit.style.direction='ltr';document.body.append(explicit);
        check(!rtl(explicit.transferControlToOffscreen().getContext('2d')),'transfer captures computed CSS');
    "#,
    );
}

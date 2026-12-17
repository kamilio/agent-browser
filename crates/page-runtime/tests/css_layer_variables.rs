use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn check(script: &str) {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<!doctype html><body><div id='parent' style='--x:parent'><canvas id='c'></canvas></div></body>",
        "https://layers.test/",
        None,
    ).unwrap();
    page.evaluate(&format!("const c=document.getElementById('c'),s=c.style,p=document.getElementById('parent'),sheet=document.createElement('style');document.head.appendChild(sheet);function check(v,m){{if(!v)throw Error(m)}};const value=()=>getComputedStyle(c).getPropertyValue('--x');{script}"), "layer-variables.js", Duration::from_secs(5)).unwrap();
}

#[test]
fn custom_properties_roll_back_layers_and_inline_styles() {
    check(
        r#"
        sheet.textContent='@layer a,b;@layer a {#c {--x:A}} @layer b {#c {--x:B} #c {--x:revert-layer}}';
        check(value()==='A','discard all declarations in layer b');
        s.setProperty('--x','inline');check(value()==='inline','inline wins');
        s.setProperty('--x','revert-layer');check(value()==='A','inline rollback continues through b');
        s.removeProperty('--x');
        sheet.textContent+=' #c {--x:unlayered} #c {--x:revert-layer}';
        check(value()==='A','unlayered rollback');
        sheet.textContent+=' #c {--x:later}';
        check(value()==='later','overridden rollback has no effect');
        sheet.textContent='@layer a {#c {--x:A}} @layer {#c {--x:B}} @layer {#c {--x:revert-layer}}';
        check(value()==='B','anonymous layers stay distinct');
    "#,
    );
}

#[test]
fn important_rollback_uses_layer_order_and_excludes_normal_declarations() {
    check(
        r#"
        for (const [css,expected] of [
            ['@layer a{#c{--x:A;--x:revert-layer!important}}','parent'],
            ['@layer a,b;@layer a{#c{--x:revert-layer!important}}@layer b{#c{--x:B!important}}','parent'],
            ['@layer a,b;@layer b{#c{--x:B;--x:revert-layer!important}}@layer a{#c{--x:A}}','A'],
            ['@layer a{#c{--x:A}}#c{--x:revert-layer!important}','A'],
            ['@layer a{#c{--x:A!important}@layer b{#c{--x:B;--x:revert-layer!important}}}','parent'],
            ['@layer a{#c{--x:A}@layer b{#c{--x:B}}#c{--x:revert-layer}}','B']
        ]) {sheet.textContent=css;check(value()===expected,css+' got '+value());}
        sheet.textContent='@layer a{#c{--x:A!important}} #c{--x:B!important}';
        s.setProperty('--x','inline');check(value()==='A','important sheet beats normal inline');
        s.setProperty('--x','revert-layer','important');check(value()==='A','important inline rolls back to sheet');
        s.setProperty('--x','winner','important');check(value()==='winner','important inline wins');
        c.setAttribute('style','--x:winner!important;--x:revert-layer');
        check(value()==='winner','normal rollback cannot override important inline value');
        c.setAttribute('style','--x:revert-layer!important;--x:loser');
        check(value()==='A','important rollback cannot be overridden by normal inline value');
    "#,
    );
}

#[test]
fn substituted_rollback_resolves_lower_declarations_and_preserves_cycles() {
    check(
        r#"
        sheet.textContent='@layer a{#c{--x:var(--other)}} @layer b{#c{--empty:;--x:var(--empty) revert-layer}} #c{--other:green}';
        check(value()==='green','lower declaration uses final sibling variable');
        s.setProperty('--other','orange');check(value()==='orange','sibling mutation');
        s.setProperty('--x','var(--empty) revert-layer');check(value()==='orange','substituted inline rollback');
        s.removeProperty('--x');
        sheet.textContent='@layer a{#c{--x:var(--x,fallback)}} @layer b{#c{--empty:;--x:var(--empty) revert-layer}}';
        check(value()==='','cycle exposed by rollback is invalid');
        sheet.textContent='@layer a{#c{--x:green}} @layer b{#c{--x:var(--x,revert-layer)}}';
        check(value()==='','cycle cannot activate rollback fallback');
        sheet.textContent='@layer a{#c{--x:green}} @layer b{#c{--x:var(--missing)}}';
        check(value()==='','invalid substitution does not roll back');
        sheet.textContent='@layer a{#c{--x:green}} @layer b{#c{--x:var(--missing,revert-layer)}}';
        check(value()==='green','valid fallback activates rollback');
        sheet.textContent='@layer a{#c{--x:green}} @layer b{#c{--x:r\\65 vert-layer/**/}}';
        check(value()==='green','escaped keyword');
    "#,
    );
}

#[test]
fn nested_layers_keep_declaration_order_and_selector_scope() {
    check(
        r#"
        sheet.textContent='#c {--empty:; @layer a {--x:green} @layer b {& {--x:var(--empty) revert-layer}} background:var(--x)}';
        check(value()==='green','nested group declarations and ampersand');
        check(getComputedStyle(c).backgroundColor==='rgb(0, 128, 0)','consumer after nested rule');
        sheet.textContent='#c {--x:before; & {--x:nested} --x:after}';
        check(value()==='after','declarations after nested rule retain source order');
        sheet.textContent='#parent { @layer a {& > canvas {--x:child}} @layer b {& > canvas {--x:revert-layer}} }';
        check(value()==='child','nested child selector');
        sheet.textContent='#c { @media(min-width:1px) { @layer a {--x:visible} @layer b {--x:revert-layer} } @media(max-width:1px) {--x:hidden} }';
        check(value()==='visible','conditional groups retain nesting scope');
        sheet.textContent='#c {@layer b,a; & {--unused:ignored}} @layer a,b; @layer a {#c {--x:A}} @layer b {#c {--x:B}}';
        check(value()==='B','invalid nested layer statement does not register layers');
        sheet.textContent='#c {@layer b,a; --x:valid}';
        check(value()==='valid','invalid nested statement does not consume following declaration');
        sheet.textContent='#c {--tokens:{a:b}; @layer a {--x:green} @layer b {--x:revert-layer}}';
        check(getComputedStyle(c).getPropertyValue('--tokens')==='{a:b}' && value()==='green','custom block is not a nested rule');
    "#,
    );
}

#[test]
fn nested_selectors_preserve_parent_specificity_and_literal_ampersands() {
    check(
        r#"
        c.setAttribute('data-label','&');
        sheet.textContent='#absent, canvas { & {--x:grouped} } canvas {--x:later}';
        check(value()==='grouped','nesting uses maximum parent-list specificity');
        sheet.textContent='#parent {canvas[data-label="&"] {--x:literal}}';
        check(value()==='literal','quoted ampersand is not a nesting selector');
        sheet.textContent='#parent { > canvas {--x:child} }';
        check(value()==='child','implicit nesting before combinator');
        sheet.textContent='#c {& {--x:first} & {--x:second}}';
        check(value()==='second','nested siblings preserve source order');
    "#,
    );
}

#[test]
fn rolled_back_variables_inherit_computed_values_and_drive_canvas_pixels() {
    check(
        r#"
        sheet.textContent='@layer a {#parent {--x:var(--base)}} @layer b {#parent {--empty:;--x:var(--empty) revert-layer}}';
        p.style.cssText='--base:orange';s.setProperty('--base','green');
        check(value()==='orange','inherit computed ancestor value');
        s.color='var(--x)';
        const ctx=c.getContext('2d');ctx.fillStyle=getComputedStyle(c).color;ctx.fillRect(0,0,4,4);
        check(Array.from(ctx.getImageData(1,1,1,1).data).join(',')==='255,165,0,255','rolled-back color paints');
        p.style.setProperty('--base','rebeccapurple');ctx.fillStyle=getComputedStyle(c).color;ctx.fillRect(0,0,4,4);
        check(Array.from(ctx.getImageData(1,1,1,1).data).join(',')==='102,51,153,255','ancestor mutation repaints');
    "#,
    );
}

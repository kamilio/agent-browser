use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn check(script: &str) {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><body><div id='parent' style='color:orange;font-size:30px'><div id='c'></div></div></body>",
        "https://layers.test/", None,
    ).unwrap();
    page.evaluate(&format!("const c=document.getElementById('c'),s=c.style,p=document.getElementById('parent'),sheet=document.createElement('style');document.head.appendChild(sheet);function check(v,m){{if(!v)throw Error(m)}};const css=()=>getComputedStyle(c);{script}"), "layer-properties.js", Duration::from_secs(5)).unwrap();
}

#[test]
fn ordinary_rollback_excludes_the_current_layer_and_preserves_defaults() {
    check(
        r#"
        sheet.textContent='@layer a {#c {color:green;width:40px}} @layer b {#c {color:red;width:80px} #c {color:revert-layer;width:revert-layer}}';
        check(css().color==='rgb(0, 128, 0)' && css().width==='40px','lower layer values');
        sheet.textContent='@layer a {#c {color:green}} @layer b {#c {color:revert-layer;color:blue}}';
        check(css().color==='rgb(0, 0, 255)','overridden rollback');
        sheet.textContent='#c {color:red;display:inline;opacity:.2;color:revert-layer;display:revert-layer;opacity:revert-layer}';
        check(css().color==='rgb(255, 165, 0)','no lower layer inherits color');
        check(css().display==='block' && css().opacity==='1','no lower layer retains UA and noninherited defaults');
        sheet.textContent='@layer a {#c {color:green}} @layer b {#c {color:revert-layer}} @layer c {#c {color:revert-layer}} #c {color:revert-layer}';
        check(css().color==='rgb(0, 128, 0)','rollback chain');
        sheet.textContent='@layer a {#c {color:green}} #c {color:revert}';
        check(css().color==='rgb(255, 165, 0)','revert discards all author layers');
    "#,
    );
}

#[test]
fn important_ordinary_rollback_uses_layer_order_and_inline_priority() {
    check(
        r#"
        for (const [rules, expected] of [
            ['@layer a{#c{color:red;color:revert-layer!important}}','rgb(255, 165, 0)'],
            ['@layer a,b;@layer a{#c{color:revert-layer!important}}@layer b{#c{color:red!important}}','rgb(255, 165, 0)'],
            ['@layer a,b;@layer a{#c{color:green}}@layer b{#c{color:red;color:revert-layer!important}}','rgb(0, 128, 0)'],
            ['@layer a{#c{color:green}}#c{color:revert-layer!important}','rgb(0, 128, 0)'],
            ['@layer a{#c{color:red!important}@layer b{#c{color:revert-layer!important}}}','rgb(255, 165, 0)']
        ]) {sheet.textContent=rules;check(css().color===expected,rules+' got '+css().color);}
        sheet.textContent='@layer a {#c {color:green!important}} #c {color:blue!important}';
        s.color='red';check(css().color==='rgb(0, 128, 0)','normal inline loses');
        s.setProperty('color','revert-layer','important');check(css().color==='rgb(0, 128, 0)','important inline rolls to stylesheet');
        c.setAttribute('style','color:red!important;color:revert-layer');
        check(css().color==='rgb(255, 0, 0)','normal rollback loses to important inline');
        c.setAttribute('style','color:revert-layer!important;color:red');
        check(css().color==='rgb(0, 128, 0)','normal inline cannot replace important rollback');
    "#,
    );
}

#[test]
fn box_shorthands_roll_back_each_longhand_independently() {
    check(
        r#"
        sheet.textContent='@layer a {#c {margin:1px 2px 3px 4px;padding:5px 6px}} @layer b {#c {margin:10px;padding:20px;margin-left:revert-layer;padding-right:revert-layer}}';
        check(css().marginLeft==='4px' && css().marginRight==='10px','longhand rollback finds lower shorthand');
        check(css().paddingRight==='6px' && css().paddingLeft==='20px','padding longhands remain independent');
        sheet.textContent='@layer a {#c {margin-left:4px;margin-top:1px}} @layer b {#c {margin:revert-layer;margin-right:7px}}';
        check(css().marginLeft==='4px' && css().marginTop==='1px' && css().marginRight==='7px','shorthand rollback finds lower longhands');
        sheet.textContent='@layer a {#c {margin:1px 2px 3px 4px}} #c {margin:40px}';
        s.margin='revert-layer';s.marginTop='9px';
        check(css().marginTop==='9px' && css().marginLeft==='40px','inline shorthand rollback and longhand override');
        s.cssText='margin-left:revert-layer!important';
        check(css().marginLeft==='40px','important inline longhand rollback');
    "#,
    );
}

#[test]
fn font_rollback_handles_shorthands_longhands_and_retained_pending_values() {
    check(
        r#"
        sheet.textContent='@layer a {#c {font:italic bold 18px/2 Arial}} @layer b {#c {font:normal 24px serif;font-size:revert-layer}}';
        check(css().fontSize==='18px' && css().fontStyle==='normal' && css().fontWeight==='400','font-size rolls back independently');
        sheet.textContent='@layer a {#c {font:italic bold 18px/2 Arial}} @layer b {#c {font:revert-layer;font-weight:normal}}';
        check(css().fontSize==='18px' && css().fontStyle==='italic' && css().fontWeight==='400','font rollback with longhand override');
        s.cssText='--empty: ;';s.font='var(--empty) revert-layer';
        check(css().fontSize==='18px' && css().fontStyle==='italic','CSSOM pending font rollback');
        s.fontWeight='900';check(css().fontWeight==='900' && css().fontSize==='18px','pending longhand overridden');
        s.removeProperty('font-size');check(css().fontSize==='18px','pending component removal');
        s.cssText='font:revert-layer!important;font-style:normal!important';
        check(css().fontSize==='18px' && css().fontStyle==='normal','important font with independent style');
    "#,
    );
}

#[test]
fn substitution_and_invalid_values_keep_cascade_time_distinctions() {
    check(
        r#"
        sheet.textContent='@layer a {#c {color:green;margin:2px 4px}} @layer b {#c {--empty:;color:var(--empty) revert-layer;margin:var(--missing,revert-layer)}}';
        check(css().color==='rgb(0, 128, 0)' && css().marginLeft==='4px','substituted keyword and fallback rollback');
        sheet.textContent+=' @layer b {#c {color:bogus;margin:bogus}}';
        check(css().color==='rgb(0, 128, 0)' && css().marginLeft==='4px','invalid literal ignored');
        sheet.textContent+=' @layer b {#c {color:var(--missing);margin:var(--missing)}}';
        check(css().color==='rgb(255, 165, 0)' && css().marginLeft==='0px','invalid substituted value wins and becomes unset');
        s.color='r\\65 vert-layer';check(css().color==='rgb(255, 165, 0)','escaped inline rollback reaches invalid stylesheet winner');
        sheet.textContent='@layer a {#c {color:green}} #c {color:r\\65 vert-layer/**/}';s.cssText='';
        check(css().color==='rgb(0, 128, 0)','escaped rollback keyword');
    "#,
    );
}

#[test]
fn all_rollback_excludes_custom_properties_and_direction() {
    check(
        r#"
        sheet.textContent='@layer a {#c {width:40px;height:20px;color:green;margin:3px}} @layer b {#c {width:80px;height:90px;color:red;margin:10px;direction:rtl;unicode-bidi:bidi-override;--keep:yes;all:revert-layer}}';
        check(css().width==='40px' && css().height==='20px' && css().color==='rgb(0, 128, 0)' && css().marginLeft==='3px','all rolls back individual properties');
        check(css().direction==='rtl' && css().unicodeBidi==='bidi-override' && css().getPropertyValue('--keep')==='yes','all exceptions');
        sheet.textContent='#c {display:inline;color:red;all:revert-layer}';
        check(css().display==='block' && css().color==='rgb(255, 165, 0)','all reaches defaults and inheritance');
    "#,
    );
}

#[test]
fn common_shorthand_families_recover_lower_components() {
    check(
        r#"
        sheet.textContent='@layer a {#c {background:green;overflow:hidden scroll;gap:3px 5px;outline:2px solid green;border-radius:2px 4px}} @layer b {#c {background:red;overflow:visible;gap:10px;outline:6px solid red;border-radius:8px;background-color:revert-layer;overflow-x:revert-layer;column-gap:revert-layer;outline-width:revert-layer;border-top-left-radius:revert-layer}}';
        check(css().backgroundColor==='rgb(0, 128, 0)','background color');
        check(css().overflowX==='hidden','overflow');
        check(css().columnGap==='5px' && css().rowGap==='10px','gap');
        check(css().outlineWidth==='2px','outline');
        check(css().borderTopLeftRadius==='2px','radius');
        sheet.textContent='@layer a {#c {border:3px solid green}} @layer b {#c {border:8px solid red;border-left-width:revert-layer;border-top:revert-layer}}';
        check(css().borderLeftWidth==='3px' && css().borderRightWidth==='8px' && css().borderTopWidth==='3px','border shorthand components');
        check(css().borderTopColor==='rgb(0, 128, 0)' && css().borderLeftColor==='rgb(255, 0, 0)','border colors remain independent');
    "#,
    );
}

#[test]
fn logical_and_physical_longhands_compete_after_direction_is_final() {
    check(
        r#"
        sheet.textContent='@layer a {#c {margin:1px 2px 3px 4px;padding:5px 6px 7px 8px}} @layer b {#c {margin:10px;padding:20px;margin-inline-start:revert-layer;padding-block-end:revert-layer;direction:rtl}}';
        check(css().marginRight==='2px' && css().marginLeft==='10px','rtl logical start rolls back physical right');
        check(css().paddingBottom==='7px' && css().paddingTop==='20px','block axis rollback');
        s.direction='ltr';
        check(css().marginLeft==='4px' && css().marginRight==='10px','direction mutation remaps rollback');
        sheet.textContent='@layer a {#c {margin-inline:2px 4px}} @layer b {#c {margin-left:revert-layer;direction:rtl}}';s.cssText='';
        check(css().marginLeft==='4px','physical rollback finds lower logical shorthand');
        sheet.textContent='@layer a {#c {border:3px solid green}} @layer b {#c {border:8px solid red;border-inline-start:revert-layer;direction:rtl}}';
        check(css().borderRightWidth==='3px' && css().borderLeftWidth==='8px','logical border shorthand rollback');
    "#,
    );
}

#[test]
fn selected_border_components_use_final_color_and_border_style() {
    check(
        r#"
        sheet.textContent='@layer a {#c {border:3px solid}} @layer b {#c {border:8px solid red;border-top:revert-layer;color:green}}';
        check(css().borderTopColor==='rgb(0, 128, 0)','currentColor uses final color');
        sheet.textContent='@layer a {#c {border-width:3px;border-style:none}} @layer b {#c {border:8px solid red;border-top:revert-layer}}';
        check(css().borderTopWidth==='0px' && css().borderRightWidth==='8px','none style suppresses width');
        p.style.marginLeft='15px';
        sheet.textContent='@layer a {#c {margin:inherit}} @layer b {#c {margin:10px;margin-left:revert-layer}}';
        check(css().marginLeft==='15px','inherit from lower shorthand');
        sheet.textContent='@layer a {#c {border:3px solid rgb(1, 20, 30);outline:2px solid hsl(120 100% 25%)}} @layer b {#c {border-top:revert-layer;outline-width:revert-layer}}';
        check(css().borderTopColor==='rgb(1, 20, 30)' && css().borderTopWidth==='3px','color function remains one shorthand token');
        check(css().outlineWidth==='2px','functional color does not invalidate outline');
        sheet.textContent='@layer a {#c {border:3px solid;border-top-color:inherit}} @layer b {#c {border:8px solid red;border-top:revert-layer;color:green}}';
        check(css().borderTopColor==='rgb(0, 128, 0)','inherited currentColor uses the child color');
        p.style.borderTopColor='purple';check(css().borderTopColor==='rgb(128, 0, 128)','explicit parent border color inherits');
    "#,
    );
}

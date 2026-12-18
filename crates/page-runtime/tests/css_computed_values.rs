use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn check(script: &str) {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<!doctype html><body><div id='parent'><canvas id='c'></canvas></div></body>",
        "https://styles.test/",
        None,
    )
    .unwrap();
    page.evaluate(&format!("const c=document.getElementById('c'),s=c.style,p=document.getElementById('parent');function check(v,m){{if(!v)throw Error(m)}};{script}"), "computed-values.js", Duration::from_secs(5)).unwrap();
}

#[test]
fn substituted_lengths_remain_separate_tokens_and_invalid_values_inherit() {
    check(
        r#"
        p.style.cssText='border-spacing:7px 9px;text-indent:11px;color:orange';
        s.cssText='--a:23px;--b:59px;border-spacing:var(--a)var(--b)';
        check(getComputedStyle(c).borderSpacing==='23px 59px','adjacent substituted lengths');
        s.borderSpacing='var(--missing,var(--a)var(--b))';
        check(getComputedStyle(c).borderSpacing==='23px 59px','adjacent fallback lengths');
        s.cssText='--a:20;border-spacing:var(--a)px;text-indent:var(--a)%';
        check(getComputedStyle(c).borderSpacing==='7px 9px','split dimension inherits');
        check(getComputedStyle(c).textIndent==='11px','split percentage inherits');
        s.color='var(--missing) pink';check(getComputedStyle(c).color==='rgb(255, 165, 0)','invalid color inherits');
        s.setProperty('--a','4px');s.borderSpacing='var(--a)';s.textIndent='var(--a)';
        check(getComputedStyle(c).borderSpacing==='4px' && getComputedStyle(c).textIndent==='4px','variables recover');
    "#,
    );
}

#[test]
fn spacing_units_compute_after_font_size_and_before_inheritance() {
    check(
        r#"
        s.cssText='border-spacing:2em 1em;text-indent:-2em;font-size:30px';
        check(getComputedStyle(c).borderSpacing==='60px 30px','font-size order');
        check(getComputedStyle(c).textIndent==='-60px','negative indent');
        p.style.cssText='border-spacing:2em;text-indent:3em;font-size:20px';
        s.cssText='font-size:40px';
        check(getComputedStyle(c).borderSpacing==='40px' && getComputedStyle(c).textIndent==='60px','computed values inherit');
        s.cssText='border-spacing:72pt 1in;text-indent:10%';
        check(getComputedStyle(c).borderSpacing==='96px','absolute units and equal pair serialization');
        check(getComputedStyle(c).textIndent==='10%','percentage stays relative');
        s.borderSpacing='0 0';check(getComputedStyle(c).borderSpacing==='0px','unitless zero');
    "#,
    );
}

#[test]
fn invalid_variable_values_override_earlier_rules_but_invalid_literals_do_not() {
    check(
        r#"
        const sheet=document.createElement('style');sheet.textContent='#c {color:green;border-spacing:8px 9px;text-indent:6px}';document.head.appendChild(sheet);
        p.style.cssText='color:orange;border-spacing:17px 19px;text-indent:21px';
        c.setAttribute('style','color:not-a-color;border-spacing:bad;text-indent:bad');
        check(getComputedStyle(c).color==='rgb(0, 128, 0)','invalid literal color ignored');
        check(getComputedStyle(c).borderSpacing==='8px 9px' && getComputedStyle(c).textIndent==='6px','invalid literal lengths ignored');
        s.cssText='--bad:bad;color:var(--bad);border-spacing:var(--bad);text-indent:var(--bad)';
        check(getComputedStyle(c).color==='rgb(255, 165, 0)','invalid substituted color overrides rule');
        check(getComputedStyle(c).borderSpacing==='17px 19px' && getComputedStyle(c).textIndent==='21px','invalid substituted lengths override rule');
        s.cssText='color:initial;border-spacing:initial;text-indent:initial';
        check(getComputedStyle(c).color==='rgb(0, 0, 0)' && getComputedStyle(c).borderSpacing==='0px' && getComputedStyle(c).textIndent==='0px','initial values');
        s.cssText='color:unset;border-spacing:unset;text-indent:unset';
        check(getComputedStyle(c).color==='rgb(255, 165, 0)' && getComputedStyle(c).borderSpacing==='17px 19px' && getComputedStyle(c).textIndent==='21px','unset values');
    "#,
    );
}

#[test]
fn computed_lengths_keep_math_comment_and_sign_rules() {
    check(
        r#"
        s.cssText='font-size:20px;border-spacing:calc(1em + 4px) calc(2 * 3px);text-indent:calc(2px - 1em)';
        check(getComputedStyle(c).borderSpacing==='24px 6px','dimension-aware math');
        check(getComputedStyle(c).textIndent==='-18px','signed math');
        s.borderSpacing='calc(2px - 1em)';check(getComputedStyle(c).borderSpacing==='0px','nonnegative computed spacing');
        s.borderSpacing='2px/**/3px';check(getComputedStyle(c).borderSpacing==='2px 3px','comment separates tokens');
        s.cssText='--bad:2/**/px;border-spacing:var(--bad)';
        check(getComputedStyle(c).borderSpacing==='0px','comment does not create dimension');
    "#,
    );
}

#[test]
fn computed_colors_share_control_parsing_and_paint_after_variable_changes() {
    check(
        r#"
        for(const [source,expected] of [['Canvas','rgb(255, 255, 255)'],['CanvasText','rgb(0, 0, 0)'],['rebeccapurple','rgb(102, 51, 153)'],['ORANGE','rgb(255, 165, 0)'],['#369','rgb(51, 102, 153)'],['hsl(120 100% 25%)','rgb(0, 128, 0)'],['rgb(10 20 30 / .5)','rgba(10, 20, 30, 0.5)']]) {
            s.color=source;check(getComputedStyle(c).color===expected,'computed color '+source);
        }
        p.style.color='orange';s.color='var(--missing)';
        const ctx=c.getContext('2d');ctx.fillStyle=getComputedStyle(c).color;ctx.fillRect(0,0,4,4);
        check(Array.from(ctx.getImageData(1,1,1,1).data).join(',')==='255,165,0,255','inherited color paints');
        s.setProperty('--missing','rebeccapurple');ctx.fillStyle=getComputedStyle(c).color;ctx.fillRect(0,0,4,4);
        check(Array.from(ctx.getImageData(1,1,1,1).data).join(',')==='102,51,153,255','resolved color paints after mutation');
    "#,
    );
}

#[test]
fn root_relative_spacing_and_borders_follow_the_document_font_and_later_edits() {
    check(
        r#"
        const root=document.documentElement;
        root.style.cssText='font-size:40px;border:2rem solid black;text-indent:1rem';
        p.style.cssText='font-size:20px;border-spacing:2rem';
        s.cssText='font-size:10px;border:2rem solid black;text-indent:-1.5rem';
        check(getComputedStyle(root).borderTopWidth==='80px','root border uses its own final font');
        check(getComputedStyle(root).textIndent==='40px','root indentation');
        check(getComputedStyle(c).borderSpacing==='80px','inherited root-relative spacing');
        check(getComputedStyle(c).borderTopWidth==='80px','descendant border');
        check(getComputedStyle(c).textIndent==='-60px','descendant indent');
        root.style.fontSize='24px';
        check(getComputedStyle(c).borderSpacing==='48px','spacing updates with root');
        check(getComputedStyle(c).borderTopWidth==='48px','border updates with root');
        check(getComputedStyle(c).textIndent==='-36px','indent updates with root');
        root.style.fontSize='2rem';
        check(getComputedStyle(root).fontSize==='32px','root font rem uses initial font');
        check(getComputedStyle(c).borderSpacing==='64px','spacing uses computed root font');
    "#,
    );
}

#[test]
fn mixed_percentage_indents_compute_relative_lengths_without_resolving_percentages() {
    check(
        r#"
        document.documentElement.style.fontSize='40px';
        s.fontSize='20px';
        for(const [source,expected] of [
            ['calc(10% + 2em)','calc(10% + 40px)'],
            ['calc((10% + 2em) * 2)','calc(20% + 80px)'],
            ['calc(10% - 1rem)','calc(10% - 40px)'],
            ['min(10%, 2em)','min(10%, 40px)'],
            ['max(10%, calc(2rem - 1em))','max(10%, 60px)'],
            ['clamp(1em, 10%, 2rem)','clamp(20px, 10%, 80px)'],
            ['calc(10% * 2px / 1px)','20%'],
            ['calc(5% + 0px)','5%'],
            ['calc(0% + 10px)','calc(0% + 10px)'],
            ['calc(10% - 10% + 10px)','calc(0% + 10px)'],
            ['calc(0px + 0%)','0%'],
            ['calc(1px * 10% / 2px)','5%'],
            ['calc(5% - 5%)','0%'],
            ['min(10% + 1em, 20%)','min(10% + 20px, 20%)'],
        ]) {
            s.textIndent=source;
            check(getComputedStyle(c).textIndent===expected,source+' computed as '+getComputedStyle(c).textIndent);
        }
        p.style.cssText='font-size:20px;text-indent:calc(10% + 2em)';
        s.cssText='font-size:30px';
        check(getComputedStyle(c).textIndent==='calc(10% + 40px)','computed expression inherits');
    "#,
    );
}

#[test]
fn spacing_changes_update_geometry_and_hit_testing() {
    check(
        r#"
        document.body.style.margin='0';
        p.style.cssText='width:200px;font-size:20px;line-height:0;text-indent:calc(10% + 2em)';
        p.innerHTML='<span id="mark" style="display:inline-block;vertical-align:top;width:40px;height:20px;background:green"></span>';
        const marker=document.getElementById('mark');
        const offset=()=>marker.getBoundingClientRect().x-p.getBoundingClientRect().x;
        check(offset()===60,'computed indent reaches layout');
        let r=marker.getBoundingClientRect();
        check(document.elementFromPoint(r.x+2,r.y+2)===marker,'indented content hit testing');
        p.style.width='100px';
        check(offset()===50,'percentage indent follows width');
        p.style.textIndent='10px';
        check(offset()===10,'indent edit invalidates layout');
        p.style.cssText='';
        p.innerHTML='<table id="t" style="padding:0;border-spacing:10px 7px;border-collapse:separate"><tr><td id="a" style="padding:0;width:40px;height:20px"></td><td id="b" style="padding:0;width:40px;height:20px"></td></tr></table>';
        const table=document.getElementById('t'),a=document.getElementById('a'),b=document.getElementById('b');
        const gap=()=>b.getBoundingClientRect().left-a.getBoundingClientRect().right;
        check(gap()===10 && table.getBoundingClientRect().width===110,'table spacing reaches layout');
        r=b.getBoundingClientRect();
        check(document.elementFromPoint(r.x+2,r.y+2)===b,'spaced table cell hit testing');
        table.style.borderSpacing='4px 3px';
        check(gap()===4 && table.getBoundingClientRect().width===92,'table spacing edit invalidates layout');
    "#,
    );
}

#[test]
fn caption_side_size_and_display_changes_update_geometry_and_hits() {
    check(
        r#"
        document.body.style.margin='0';
        p.innerHTML='<table id="t" style="border-spacing:10px 7px;background:yellow"><caption id="cap" style="height:10px;margin:3px 0 6px;background:cyan"></caption><tr><td style="width:40px;height:20px;padding:0"></td><td style="width:40px;height:20px;padding:0"></td></tr></table><div id="after" style="height:5px"></div>';
        const table=document.getElementById('t'),cap=document.getElementById('cap'),after=document.getElementById('after');
        check(getComputedStyle(cap).display==='table-caption','caption display');
        check(getComputedStyle(cap).captionSide==='top','initial caption side');
        check(table.getBoundingClientRect().height===53 && after.getBoundingClientRect().y===53,'wrapper includes caption margins');
        check(getComputedStyle(table).width==='110px' && getComputedStyle(table).height==='53px','resolved table size');
        check(getComputedStyle(cap).width==='110px' && getComputedStyle(cap).height==='10px','resolved caption size');
        check(document.elementFromPoint(2,4)===cap,'caption hit');
        check(document.elementFromPoint(2,1)!==table,'caption margin does not hit table grid');
        table.style.captionSide='bottom';
        check(getComputedStyle(cap).captionSide==='bottom','caption side inherits');
        check(cap.getBoundingClientRect().y===37,'bottom caption moves');
        cap.style.captionSide='initial';
        check(getComputedStyle(cap).captionSide==='top' && cap.getBoundingClientRect().y===3,'initial caption side');
        cap.style.captionSide='unset';
        check(getComputedStyle(cap).captionSide==='bottom' && cap.getBoundingClientRect().y===37,'unset caption side inherits');
        cap.style.captionSide='var(--missing)';
        check(getComputedStyle(cap).captionSide==='bottom','invalid substitution inherits');
        cap.style.removeProperty('caption-side');
        check(document.elementFromPoint(2,1)===table,'table hit after side change');
        cap.style.width='180px';
        check(table.getBoundingClientRect().width===180,'caption widens grid');
        cap.style.display='none';
        check(table.getBoundingClientRect().width===110 && table.getBoundingClientRect().height===34,'hidden caption leaves grid');
        cap.style.display='table-caption';cap.style.height='20px';
        check(table.getBoundingClientRect().height===63 && cap.getBoundingClientRect().height===20,'caption restored and resized');
        table.style.captionSide='top';
        check(cap.getBoundingClientRect().y===3 && after.getBoundingClientRect().y===63,'top caption restored');
    "#,
    );
}

#[test]
fn anonymous_tables_regroup_after_display_changes_without_dom_mutations() {
    check(
        r#"
        document.body.style.margin='0';
        p.innerHTML='<style>#t{display:block;width:240px;border-spacing:10px 7px}.row{display:table-row}.cell{display:table-cell;width:40px;height:20px;padding:0}</style><div id=t><div id=r class=row><div id=a class=cell></div><div class=cell></div></div><div id=sep style="height:5px"></div><div id=s class=row><div id=b class=cell style="width:80px"></div><div class=cell style="width:20px"></div></div></div>';
        const t=document.getElementById('t'),a=document.getElementById('a'),b=document.getElementById('b'),sep=document.getElementById('sep');
        const observer=new MutationObserver(()=>{});observer.observe(t,{childList:true,subtree:true});
        const before=t.innerHTML;
        check(a.getBoundingClientRect().width===40 && b.getBoundingClientRect().width===80,'separate anonymous grids');
        check(t.getBoundingClientRect().height===73 && b.getBoundingClientRect().y===46,'separate grid heights');
        check(t.innerHTML===before && observer.takeRecords().length===0,'layout leaves DOM unchanged');
        sep.style.display='none';
        check(a.getBoundingClientRect().width===80 && b.getBoundingClientRect().width===80,'hidden separator merges grid tracks');
        check(t.getBoundingClientRect().height===61 && b.getBoundingClientRect().y===34,'merged grid height');
        check(document.elementFromPoint(11,35)===b,'merged grid hit');
        t.style.direction='rtl';
        check(a.getBoundingClientRect().right===230 && b.getBoundingClientRect().right===230,'anonymous grid aligns right in RTL');
        t.style.display='table';
        check(getComputedStyle(t).display==='table' && a.getBoundingClientRect().right===230,'explicit table retains RTL geometry');
        t.style.display='block';t.style.direction='ltr';sep.style.display='block';
        check(a.getBoundingClientRect().width===40 && t.getBoundingClientRect().height===73,'anonymous grids split again');
        check(observer.takeRecords().length===0,'display changes create no DOM wrappers');
    "#,
    );
}

#[test]
fn computed_style_views_keep_property_names_and_follow_later_element_edits() {
    check(
        r#"
        s.cssText='width:40px;height:20px;border:3px solid red;float:left;--MixedCase:green';
        const view=getComputedStyle(c),other=getComputedStyle(p);
        check(view.borderTopWidth==='3px' && view['border-top-width']==='3px','camel and kebab names');
        check(view.cssFloat==='left' && view.getPropertyValue('float')==='left','float alias');
        check('borderTopWidth' in view && 'border-top-width' in view,'property membership');
        check(view.getPropertyValue('--MixedCase')==='green','custom-property case');
        check(view.getPropertyValue('--mixedcase')==='','different custom property');
        check(view.width==='40px','initial used width');
        s.width='60px';s.borderTopWidth='5px';s.setProperty('--MixedCase','blue');
        check(view.width==='60px' && view.borderTopWidth==='5px','retained view is live');
        check(view.getPropertyValue('--MixedCase')==='blue','live custom property');
        p.style.width='100px';check(other.width==='100px' && view.width==='60px','independent elements');
        const read=view.getPropertyValue;view.getPropertyValue=()=> 'overridden';
        check(view.width==='60px' && view.getPropertyValue('width')==='overridden','method override leaves property reads intact');
        s.width='80px';check(read.call(view,'width')==='80px' && view.width==='80px','borrowed reader remains live');
        check(read.call(other,'width')==='100px','borrowed reader uses its receiver');
        let error;try{read('width')}catch(e){error=e.name}
        check(error==='TypeError','unbound reader requires a declaration receiver');
        "#,
    );
}

#[test]
fn used_sizes_follow_formatting_context_and_transform_changes() {
    check(
        r#"
        document.body.style.margin='0';p.style.cssText='width:200px;position:relative';
        p.innerHTML='<div id=box style="padding:4px;border:3px solid red"><div id=child style="width:60px;height:8px"></div></div>';
        const box=document.getElementById('box'),child=document.getElementById('child'),view=getComputedStyle(box);
        check(box.getBoundingClientRect().width===200 && view.width==='186px','ordinary block size');
        box.style.display='inline-block';
        check(box.getBoundingClientRect().width===74 && view.width==='60px','inline shrink-to-fit');
        box.style.display='block';p.style.display='flex';
        check(box.getBoundingClientRect().width===74 && view.width==='60px','flex intrinsic contribution');
        child.style.width='100px';
        check(box.getBoundingClientRect().width===114 && view.width==='100px','changed descendant size');
        p.style.display='block';box.style.position='absolute';box.style.left='0';
        check(box.getBoundingClientRect().width===114 && view.width==='100px','positioned shrink-to-fit');
        p.style.transform='translate(8px, 10px)';
        let r=box.getBoundingClientRect();check(r.x===8 && r.y===10 && r.width===114,'new transform');
        p.style.removeProperty('transform');
        r=box.getBoundingClientRect();check(r.x===0 && r.y===0 && view.width==='100px','removed transform');
        "#,
    );
}

use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn border_computed_values_follow_stylesheet_inline_and_variable_edits() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<!doctype html><style id='sheet'></style><div id='c'></div>",
        "https://border.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const c=document.getElementById('c'),sheet=document.getElementById('sheet');
        function check(value,message){if(!value)throw Error(message)}
        const css=()=>getComputedStyle(c);
        check(css().borderTopWidth==='0px' && css().borderTopStyle==='none','initial width/style');
        sheet.textContent='#c{border:solid rgb(1, 20, 30)}';
        check(css().borderTopWidth==='3px' && css().borderTopColor==='rgb(1, 20, 30)','default medium and functional color');
        check(css().borderWidth==='3px' && css().borderStyle==='solid' && css().borderColor==='rgb(1, 20, 30)','computed shorthand readback');
        check(css().border==='3px solid rgb(1, 20, 30)' && css().borderTop===css().border,'full shorthand readback');
        c.style.borderTopStyle='none';check(css().borderTopWidth==='0px','none suppresses width');
        c.style.borderTopStyle='solid';check(css().borderTopWidth==='3px','visible style restores width');
        c.style.cssText='border:.5em solid;font-size:20px';
        check(css().borderTopWidth==='10px','final font size');
        c.style.fontSize='30px';check(css().borderTopWidth==='15px','font mutation');
        c.style.cssText='border:7px solid;border-width:var(--w)';
        check(css().borderTopWidth==='3px','missing width resets medium');
        c.style.setProperty('--w','2px');check(css().borderTopWidth==='2px','custom property mutation');
        c.style.setProperty('--w','invalid');check(css().borderTopWidth==='3px','invalid substituted width');
        c.style.cssText='border:7px solid;border:var(--missing)';
        check(css().borderTopWidth==='0px' && css().borderTopStyle==='none','invalid shorthand resets style');
        c.style.cssText='border:7px solid!important;border-top-width:9px';
        check(css().borderTopWidth==='7px','important shorthand');
        c.style.cssText='border-top-width:9px!important;border:7px solid';
        check(css().borderTopWidth==='9px' && css().borderRightWidth==='7px','important longhand');
        c.style.cssText='border:7px solid;border-top-width:-1px';
        check(css().borderTopWidth==='7px','invalid literal width');
        c.style.cssText='border:7px solid;border-top:unset';
        check(css().borderTopWidth==='0px' && css().borderRightWidth==='7px','wide keyword shorthand');
        document.body.style.color='green';
        c.style.cssText='border:3px solid red;color:blue;border-left-color:InHeRiT';
        check(css().borderLeftColor==='rgb(0, 0, 255)','inherited currentColor resolves on child');
        document.body.style.borderLeftColor='green';
        check(css().borderLeftColor==='rgb(0, 128, 0)','explicit parent border color inherits');
        c.style.borderLeftColor='currentColor';
        c.style.color='purple';
        check(css().borderLeftColor==='rgb(128, 0, 128)','currentColor edit follows final element color');
        c.style.cssText='border:3px solid green;color:blue';
        Object.defineProperty(c.style,'getPropertyValue',{value(){throw Error('computed style must not call an overridden inline getter')}});
        check(css().borderTopWidth==='3px' && css().borderTopColor==='rgb(0, 128, 0)' && css().color==='rgb(0, 0, 255)','computed reads use native styles');
    "#, "border-computation.js", Duration::from_secs(5)).unwrap();
}

#[test]
fn shared_stylesheet_borders_keep_element_values_and_invalidate_after_edits() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><style id='sheet'>.shared {border:.5em solid currentColor}</style><div id='p'><div id='a' class='shared' style='font-size:10px;color:red'></div><div id='b' class='shared' style='font-size:20px;color:blue'></div></div>",
        "https://border.test/", None,
    ).unwrap();
    page.evaluate(r#"
        const a=document.getElementById('a'),b=document.getElementById('b'),p=document.getElementById('p'),sheet=document.getElementById('sheet');
        function check(element,width,color){const css=getComputedStyle(element);if(css.borderTopWidth!==width||css.borderTopColor!==color)throw Error(element.id+': '+css.borderTopWidth+' '+css.borderTopColor)}
        check(a,'5px','rgb(255, 0, 0)');check(b,'10px','rgb(0, 0, 255)');
        a.style.fontSize='30px';b.style.color='purple';
        check(a,'15px','rgb(255, 0, 0)');check(b,'10px','rgb(128, 0, 128)');
        sheet.textContent='.shared{border:var(--edge)}';
        a.style.setProperty('--edge','3px solid green');b.style.setProperty('--edge','7px solid blue');
        check(a,'3px','rgb(0, 128, 0)');check(b,'7px','rgb(0, 0, 255)');
        b.style.setProperty('--edge','.5em solid currentColor');
        check(a,'3px','rgb(0, 128, 0)');check(b,'10px','rgb(128, 0, 128)');
        sheet.textContent='.shared{border:4px solid hsl(120 100% 25%);border:bogus}';
        check(a,'4px','rgb(0, 128, 0)');check(b,'4px','rgb(0, 128, 0)');
        p.style.cssText='border:6px solid purple';sheet.textContent='.shared{border:inherit}';
        check(a,'6px','rgb(128, 0, 128)');check(b,'6px','rgb(128, 0, 128)');
        p.style.borderTopWidth='8px';check(a,'8px','rgb(128, 0, 128)');check(b,'8px','rgb(128, 0, 128)');
        sheet.textContent='.shared{border:2px solid rgb(1 20 30)!important}';a.style.borderTopWidth='9px';
        check(a,'2px','rgb(1, 20, 30)');check(b,'2px','rgb(1, 20, 30)');
        a.style.setProperty('border-top-width','9px','important');check(a,'9px','rgb(1, 20, 30)');
        sheet.textContent='.shared{border:initial}';a.style.removeProperty('border-top-width');
        check(a,'0px','rgb(255, 0, 0)');check(b,'0px','rgb(128, 0, 128)');
    "#, "shared-border-computation.js", Duration::from_secs(5)).unwrap();
}

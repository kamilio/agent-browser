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
    "#, "border-computation.js", Duration::from_secs(5)).unwrap();
}

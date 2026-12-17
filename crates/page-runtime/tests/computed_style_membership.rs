use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn computed_style_membership_uses_supported_names_independently_of_values() {
    assert!(agent_browser_layout::evaluate_css_supports(
        "(border-top-width:1px)",
        false
    ));
    assert!(!agent_browser_layout::evaluate_css_supports(
        "(unknown-property:green)",
        false
    ));
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<!doctype html><div id='c'></div>",
        "https://style.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const c=document.getElementById('c'),css=getComputedStyle(c);
        function check(value,message){if(!value)throw Error(message)}
        for(const name of ['border','border-width','borderWidth','border-style','borderStyle','borderTopWidth','border-left-style','borderRightColor','font','fontStyle','font-variant-caps','color','direction','cssFloat','getPropertyValue','toString']) {
            check(name in css,'supported property '+name);
        }
        c.style.cssText='border:2px solid red;border-left-width:4px;float:left;--custom:blue;unknown-property:green';
        check(css.border==='' && 'border' in css,'empty shorthand still exists');
        check(css.cssFloat==='left' && css.getPropertyValue('float')==='left','float alias readback');
        check(css.getPropertyValue('--custom')==='blue' && !('--custom' in css),'custom values are not named CSSOM properties');
        for(const name of ['unknown-property','unknownProperty','Color','BORDER-WIDTH',' border-width','border-width ','borderTopNonsense','--missing','4294967295']) {
            check(!(name in css),'unsupported property '+name);
        }
        check(!(Symbol('color') in css),'symbol is not a CSS name');
        Object.defineProperty(c.style,'getPropertyValue',{value(){throw Error('membership must not read inline values')}});
        check('color' in css && !('unknownProperty' in css),'membership ignores inline getter');
        const detached=getComputedStyle(document.createElement('div'));
        check('borderTopWidth' in detached && !('unknownProperty' in detached),'detached elements retain supported names');
        Object.defineProperty(css,'customMember',{value:42});
        check('customMember' in css && css.customMember===42,'ordinary object members remain visible');
    "#, "computed-style-membership.js", Duration::from_secs(5)).unwrap();
}

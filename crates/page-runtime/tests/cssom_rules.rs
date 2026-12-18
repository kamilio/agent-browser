use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn live_rule_edits_preserve_dom_rule_identity_and_nested_cascade() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 2 << 20,
        },
        "<!doctype html><head></head><body></body>",
        "https://cssom.test/",
        None,
    )
    .unwrap();
    page.evaluate(
        include_str!("fixtures/cssom-rules.js"),
        "cssom-rules.js",
        Duration::from_secs(5),
    )
    .unwrap();
}

#[test]
fn fetched_sheets_expose_rules_and_edits_without_changing_link_dom() {
    let mut page = PageRuntime::load_html_with_setup(
        Limits { memory_bytes: 32 << 20, stack_bytes: 1 << 20, source_bytes: 2 << 20 },
        "<!doctype html><link id='sheet' rel='stylesheet' href='/rules.css'><div id='target'>Text</div>",
        "https://cssom.test/", None, Duration::from_secs(5), |page| {
            page.register_virtual_response_with_headers("/rules.css", 200,
                vec![("content-type".into(), "text/css".into())], b"#target{color:red;width:30px}")
        },
    ).unwrap();
    page.evaluate(r#"(() => {
        const link=document.getElementById('sheet'),target=document.getElementById('target');
        const sheet=link.sheet,rule=sheet.cssRules[0],sheets=document.styleSheets;
        if(sheets[0]!==sheet || rule.style.color!=='red')throw Error('linked rule source');
        rule.style.width='70px';rule.style.color='blue';
        if(getComputedStyle(target).width!=='70px' || getComputedStyle(target).color!=='rgb(0, 0, 255)')throw Error('linked rule edit');
        if(link.textContent!=='' || link.getAttribute('href')!=='/rules.css')throw Error('link DOM changed');
        link.setAttribute('disabled','');
        if(link.sheet!==null || getComputedStyle(target).color==='rgb(0, 0, 255)')throw Error('disabled link must detach its sheet');
        link.removeAttribute('disabled');
        if(link.sheet===sheet || getComputedStyle(target).width!=='30px')throw Error('reenabled link must restore its source');
        rule.style.width='120px';if(getComputedStyle(target).width!=='30px')throw Error('disabled sheet changed a new association');
        const group=document.createElement('section');document.head.appendChild(group);group.appendChild(link);
        const moved=link.sheet;group.remove();document.head.appendChild(group);
        if(moved===link.sheet || link.sheet.cssRules[0].style.width!=='30px')throw Error('subtree reconnection retained old edits');
        link.remove();if(sheets.length!==0)throw Error('stylesheet list is not live');
    })()"#, "linked-cssom.js", Duration::from_secs(5)).unwrap();
}

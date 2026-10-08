use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn translation_rectangles_hits_and_offset_coordinates_stay_consistent() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 * 1024 * 1024, stack_bytes: 512 * 1024, source_bytes: 1024 * 1024 },
        r#"<style>body{margin:0}#skip{position:absolute;left:0;top:0;width:180px;height:26px;z-index:10;transform:translateX(-10000%)}#target{display:block;width:180px;height:30px}</style><a id="skip">Accessibility</a><a id="target">Find a Store</a>"#,
        "https://example.test", None,
    ).unwrap();
    page.evaluate(r#"
        const skip=document.getElementById('skip'),target=document.getElementById('target');
        if(skip.getBoundingClientRect().x!==-18000)throw Error('Missing visual translation');
        if(skip.offsetLeft!==0||skip.offsetTop!==0)throw Error('Translation changed layout offsets');
        if(document.elementFromPoint(90,20)!==target)throw Error('Offscreen link intercepted input');
        skip.style.transform='translate(25px,10px)';
        if(skip.getBoundingClientRect().x!==25||skip.getBoundingClientRect().y!==10)throw Error('Stale transform geometry');
        if(skip.offsetLeft!==0||skip.offsetTop!==0)throw Error('Updated transform changed offsets');
        if(document.elementFromPoint(90,20)!==skip)throw Error('Hit testing missed translated link');
        skip.style.transform='none';
        if(skip.getBoundingClientRect().x!==0||skip.getBoundingClientRect().y!==0)throw Error('Translation accumulated');
    "#, "translation-geometry.js", Duration::from_secs(2)).unwrap();
}

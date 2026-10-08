use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn measuring_a_covered_element_does_not_change_the_hit_target() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 * 1024 * 1024, stack_bytes: 512 * 1024, source_bytes: 1024 * 1024 },
        "<body><a id='link' href='/next' style='position:absolute;left:20px;top:20px;width:100px;height:40px'>Covered link</a><div id='cover' style='position:absolute;left:20px;top:20px;width:100px;height:40px;z-index:5;background:red'></div></body>",
        "https://hit.example/", None,
    ).unwrap();
    page.evaluate(r#"
        const link = document.getElementById('link'), cover = document.getElementById('cover');
        if (document.elementFromPoint(70,40) !== cover) throw Error('Initial hit did not find cover');
        const rect = link.getBoundingClientRect();
        if (document.elementFromPoint(rect.x+rect.width/2,rect.y+rect.height/2) !== cover)
            throw Error('Reading bounds made a covered link clickable');
        cover.style.pointerEvents = 'none';
        if (document.elementFromPoint(70,40) !== link) throw Error('Hit did not update after pointer-events change');
        cover.style.pointerEvents = 'auto';
        link.getBoundingClientRect();
        if (document.elementFromPoint(70,40) !== cover) throw Error('Measured link bypassed restored cover');
    "#, "hit-testing.js", Duration::from_secs(2)).unwrap();
}

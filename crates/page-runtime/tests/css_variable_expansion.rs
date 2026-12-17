use agent_browser_layout::render_page_to_framebuffer;
use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn oversized_substitution_preserves_fallbacks_inheritance_paint_and_later_edits() {
    let timeout = Duration::from_secs(5);
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 64 << 20, stack_bytes: 1 << 20, source_bytes: 4 << 20 },
        "<!doctype html><body style='margin:0;background:white'><div style='--v31:42px;color:rgb(1,2,3)'><div id='target'></div></div></body>",
        "https://variables.example/", None,
    ).unwrap();
    page.evaluate(r#"
        globalThis.target = document.getElementById('target');
        let declarations = '--v0: "Something really really really long";';
        for (let i = 0; i < 31; i++) declarations += `--v${i+1}:var(--v${i}) var(--v${i});`;
        target.style.cssText = declarations + '--alias:var(--v31,fallback);width:var(--v31,100px);height:40px;background-color:var(--v31,green);color:var(--v31)';
        globalThis.inspect = () => {
            const style = getComputedStyle(target), rect = target.getBoundingClientRect();
            return [style.getPropertyValue('--v31'), style.getPropertyValue('--alias'),
                style.width, style.color, style.backgroundColor, rect.width, rect.height].join('|');
        };
    "#, "variable-expansion.js", timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("inspect()", "inspect.js", timeout)
            .unwrap(),
        "|fallback|100px|rgb(1, 2, 3)|rgb(0, 128, 0)|100|40"
    );
    assert_eq!(
        page.evaluate_to_string(
            "target.style.getPropertyValue('--v31')",
            "authored.js",
            timeout
        )
        .unwrap(),
        "var(--v30) var(--v30)"
    );
    let image = page
        .with_layout(160., 100., render_page_to_framebuffer)
        .unwrap();
    assert_eq!(
        image
            .pixels
            .iter()
            .filter(|pixel| **pixel == [0, 128, 0, 255])
            .count(),
        4000
    );
    assert_eq!(image.pixels[20 * 160 + 20], [0, 128, 0, 255]);
    assert_eq!(image.pixels[50 * 160 + 110], [255, 255, 255, 255]);

    page.evaluate(
        "target.style.setProperty('--v31','80px');target.style.backgroundColor='blue'",
        "edit.js",
        timeout,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("inspect()", "inspect.js", timeout)
            .unwrap(),
        "80px|80px|80px|rgb(1, 2, 3)|rgb(0, 0, 255)|80|40"
    );
    let image = page
        .with_layout(160., 100., render_page_to_framebuffer)
        .unwrap();
    assert_eq!(
        image
            .pixels
            .iter()
            .filter(|pixel| **pixel == [0, 0, 255, 255])
            .count(),
        3200
    );

    page.evaluate("target.style.removeProperty('--v31')", "remove.js", timeout)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("getComputedStyle(target).width", "inspect.js", timeout)
            .unwrap(),
        "42px"
    );
    page.evaluate(
        "target.style.setProperty('--v31','var(--v30) var(--v30)')",
        "restore.js",
        timeout,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("getComputedStyle(target).width", "inspect.js", timeout)
            .unwrap(),
        "100px"
    );
}

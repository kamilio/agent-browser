use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn computed_style_enumeration_is_live_and_read_only() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<!doctype html><body>",
        "https://styles.test/",
        None,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            include_str!("fixtures/computed-style-enumeration.js"),
            "computed-style-enumeration.js",
            Duration::from_secs(5),
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn guaranteed_invalid_custom_properties_are_not_enumerated() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><body style='--keep:green;--empty:;--mask:parent'><div id='child' style='--mask:initial;--missing:var(--absent);--cycle:var(--cycle)'></div>",
        "https://styles.test/", None,
    ).unwrap();
    assert_eq!(page.evaluate_to_string(
        "JSON.stringify(Array.from(getComputedStyle(document.getElementById('child'))).filter(n=>n.startsWith('--')).sort())",
        "invalid-custom-properties.js", Duration::from_secs(5),
    ).unwrap(), r#"["--empty","--keep"]"#);
}

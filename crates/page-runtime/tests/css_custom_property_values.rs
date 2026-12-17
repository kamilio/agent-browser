use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn custom_property_tokens_round_trip_and_invalid_edits_preserve_the_cascade() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><style id='sheet'></style><div id='parent' style='--x:green'><div id='target'></div></div>",
        "https://variables.test/",
        None,
    ).unwrap();
    page.evaluate(
        include_str!("fixtures/custom-property-values.js"),
        "custom-property-values.js",
        Duration::from_secs(5),
    )
    .unwrap();
}

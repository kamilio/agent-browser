use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn match_media_and_styles_agree_on_negation_and_fractional_breakpoints() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 * 1024 * 1024, stack_bytes: 512 * 1024, source_bytes: 1024 * 1024 },
        "<style>@media not all and (min-width:0px){#content{display:none!important}}</style><div id='content'>Content</div>",
        "https://media.example/", None,
    ).unwrap();
    page.evaluate(r#"
        for (const [query, expected] of [
            ['not all and (min-width:0px)', false],
            ['not all and (min-width:560px)', false],
            ['not all and (min-width:0px) and (max-width:559.98px)', true],
            ['not all and (max-width:-0.02px)', true],
            ['not print', true],
            ['projection', false],
            ['not all and (missing-feature: 2)', false],
            ['(orientation: landscape) and (400px < width <= 2000px)', true],
            ['(width: 1px) or (orientation: landscape)', true],
            ['(width: 1px) or (orientation: landscape) and (color)', false],
            ['not ((width: 1px) or (orientation: portrait))', true],
            ['not all, (max-width:500px)', false],
        ]) {
            if (matchMedia(query).matches !== expected) throw Error(query);
        }
        if (getComputedStyle(document.getElementById('content')).display === 'none') throw Error('Content hidden');
        globalThis.innerWidth = 559.99;
        if (matchMedia('(max-width:559.98px)').matches) throw Error('Fractional breakpoint rounded');
        globalThis.innerWidth = 400;
        if (!matchMedia('not all and (min-width:560px)').matches) throw Error('Stale viewport');
    "#, "media-query.js", Duration::from_secs(2)).unwrap();
}

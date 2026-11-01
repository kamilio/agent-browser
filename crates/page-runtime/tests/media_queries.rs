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
            ['(width >= 10in) and (1cm < height)', true],
            ['(aspect-ratio: 128000/72001)', false],
            ['not (aspect-ratio: -1/1)', false],
            ['(resolution: 96dpi) and (min-resolution: 37dpcm)', true],
            ['not (resolution: -1dpi)', false],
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
        const retained = matchMedia('(min-width:1000px)');
        globalThis.innerWidth = 1;
        if (!retained.matches) throw Error('Window expando changed the viewport');
        for (let i = 0; i < 70; i++) matchMedia('(width:' + i + 'px)');
        __setViewportSize(559.99, 720);
        if (retained.matches) throw Error('evicted query did not follow the resize');
        if (matchMedia('(max-width:559.98px)').matches) throw Error('Fractional breakpoint rounded');
        __setViewportSize(400, 720);
        if (!matchMedia('not all and (min-width:560px)').matches) throw Error('Stale viewport');
        const pointer = matchMedia('(any-pointer: coarse)'), root = document.documentElement;
        if (pointer.matches) throw Error('unexpected coarse pointer');
        root.setAttribute('data-touch-emulation', 'true');
        if (!pointer.matches) throw Error('retained pointer did not update');
        root.removeAttribute('data-touch-emulation');
        if (pointer.matches) throw Error('stale coarse pointer');
        const narrow = matchMedia('(width: 333px)'), notices = [];
        narrow.onchange = e => notices.push(e.matches);
        __setViewportSize(333, 720);
        if (!narrow.matches || notices.length) throw Error('top viewport notification timing');
    "#, "media-query.js", Duration::from_secs(2)).unwrap();
    page.advance_timers(Duration::from_millis(16), Duration::from_secs(2)).unwrap();
    page.evaluate("if (notices.join() !== 'true') throw Error(notices)", "render.js", Duration::from_secs(2)).unwrap();
}

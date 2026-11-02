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
            ['(width: calc(100vw / 1em * 16px))', true],
            ['not (min-width: calc(1px + 10%))', false],
            ['not (width: calc(10px * 2em))', false],
            ['(aspect-ratio: 128000/72001)', false],
            ['not (aspect-ratio: -1/1)', false],
            ['(resolution: 96dpi) and (min-resolution: 37dpcm)', true],
            ['(resolution: calc((2dppx * 96dpi) / 2x))', true],
            ['(resolution <= max(96dpi, .5x))', true],
            ['not (resolution: calc(1px + 2x))', false],
            ['not (resolution: calc(2x * 3x))', false],
            ['not (unknown(width) and (height: 0px))', true],
            ['not (unknown(width) or (height: 0px))', false],
            ['(grid: 0) and (not (scan: interlace))', true],
            ['not (grid: 2)', false],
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
        const box = document.getElementById('content');
        box.style.width = 'calc((50vw / 2em) * 4px)';
        if (box.getBoundingClientRect().width !== 25 || !matchMedia('(width: calc(25px * 16))').matches)
            throw Error('used length disagrees with the media viewport');
        if (CSS.supports('width', 'calc(1px * 2em)') || CSS.supports('width', 'calc(1px + 3)'))
            throw Error('invalid dimensional arithmetic accepted');
        box.style.display = 'none';
        box.style.width = '2vw';
        box.style.height = '25%';
        const hiddenStyle = getComputedStyle(box);
        if (hiddenStyle.width !== '8px' || hiddenStyle.height !== '25%')
            throw Error('boxless dimensions lost their computed values');
        __setViewportSize(500, 720);
        if (hiddenStyle.width !== '10px') throw Error('boxless length missed viewport resize');
        box.style.width = 'auto';
        if (hiddenStyle.width !== 'auto') throw Error('boxless auto width became definite');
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

#[test]
fn screen_changes_reach_retained_queries_and_sheets_in_each_window() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 * 1024 * 1024, stack_bytes: 512 * 1024, source_bytes: 1024 * 1024 },
        r#"<style media="(device-width: 1600px)">body{color:red}</style><iframe width=200 height=100></iframe>"#,
        "https://media.example/", None,
    ).unwrap();
    page.evaluate(r#"
        const el = document.querySelector('iframe');
        el.srcdoc = '<style>@media (8/5 = device-aspect-ratio) and (1dppx < resolution <= 2dppx){body{color:blue}}</style>';
        const w = el.contentWindow, childScreen = w.screen;
        const parentList = matchMedia('(1500px < device-width <= 1600px)');
        const childList = w.matchMedia('(device-height: 1000px) and (width: 200px)');
        const events = [];
        parentList.onchange = e => events.push(e.matches);
        childList.onchange = e => events.push(e.matches);
        if (childScreen === screen || childScreen !== w.screen || parentList.matches || childList.matches)
            throw Error('initial screen state');
        getComputedStyle(document.body).color;
        w.getComputedStyle(w.document.body).color;
        __setViewportSize(1280, 720, 1600, 1000, 2);
        if (!parentList.matches || !childList.matches || events.length ||
            w.devicePixelRatio !== 2 || childScreen.height !== 1000 || screen.width !== 1600 ||
            getComputedStyle(document.body).color !== 'rgb(255, 0, 0)' ||
            w.getComputedStyle(w.document.body).color !== 'rgb(0, 0, 255)')
            throw Error('screen-only change was not visible immediately');
        __setViewportSize(640, 400);
        if (!parentList.matches || !childList.matches || screen.width !== 1600)
            throw Error('viewport resize changed the device');
    "#, "screen.js", Duration::from_secs(2)).unwrap();
    page.advance_timers(Duration::from_millis(16), Duration::from_secs(2)).unwrap();
    page.evaluate("if (events.join() !== 'true,true') throw Error(events)", "screen-events.js", Duration::from_secs(2)).unwrap();
}

use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

// Public-domain WPT font (fonts/Ahem.ttf, upstream b05966edb580).
const FONT: &[u8] = include_bytes!("fixtures/Ahem.ttf");
const LIMITS: Limits = Limits {
    memory_bytes: 32 << 20,
    stack_bytes: 1 << 20,
    source_bytes: 2 << 20,
};
const TIMEOUT: Duration = Duration::from_secs(3);

#[test]
fn stylesheet_font_changes_layout_before_load_without_reading_the_font_api() {
    let mut page = PageRuntime::load_html_with_setup(
        LIMITS,
        r#"<link rel="stylesheet" href="/assets/fonts.css"><span id="probe">AAAA</span>
           <script>onload = () => globalThis.atLoad = probe.offsetWidth</script>"#,
        "https://doc.test/page",
        None,
        TIMEOUT,
        |page| {
            page.register_virtual_response_with_headers(
                "/assets/fonts.css",
                200,
                vec![("Content-Type".into(), "text/css".into())],
                br#"@font-face {font-family:example; src:url(bad.otf),url(good.ttf)}
                #probe {font:20px/1 example}"#,
            )?;
            page.register_virtual_response_with_headers(
                "/assets/bad.otf",
                200,
                vec![],
                b"invalid font",
            )?;
            page.register_virtual_response_with_headers("/assets/good.ttf", 200, vec![], FONT)
        },
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(20), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "[atLoad, probe.offsetWidth, [...document.fonts][0].status].join(',')",
            "font.js",
            TIMEOUT
        )
        .unwrap(),
        "80,80,loaded"
    );
}

#[test]
fn cross_origin_fonts_require_cors_and_redirects_must_satisfy_font_src() {
    let mut page = PageRuntime::load_html_with_setup(
        LIMITS,
        "<body>",
        "https://doc.test/",
        None,
        TIMEOUT,
        |page| {
            page.set_csp_header("font-src 'self' https://cdn.test; connect-src 'none'")?;
            page.register_virtual_response_with_headers(
                "https://cdn.test/allowed",
                200,
                vec![(
                    "Access-Control-Allow-Origin".into(),
                    "https://doc.test".into(),
                )],
                FONT,
            )?;
            page.register_virtual_response_with_headers(
                "https://cdn.test/no-cors",
                200,
                vec![],
                FONT,
            )?;
            page.register_virtual_response_with_headers(
                "/redirect",
                302,
                vec![("Location".into(), "https://other.test/blocked".into())],
                b"",
            )?;
            page.register_virtual_response_with_headers(
                "https://other.test/blocked",
                200,
                vec![("Access-Control-Allow-Origin".into(), "*".into())],
                FONT,
            )
        },
    )
    .unwrap();
    page.evaluate(
        r#"
        const urls = ['https://cdn.test/allowed','https://cdn.test/no-cors','/redirect'];
        const requests = urls.map(url => {
            const f = new FontFace('sample', 'url("'+url+'")');
            if (f.load() !== f.loaded || f.status !== 'loading') throw Error('unstable load');
            return f.loaded.then(() => f.status, e => f.status + ':' + e.name);
        });
        Promise.all(requests).then(r => globalThis.result = r.join(','));
    "#,
        "font.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(40), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "font.js", TIMEOUT)
            .unwrap(),
        "loaded,error:NetworkError,error:NetworkError"
    );
}

#[test]
fn inherited_style_and_font_query_choose_the_same_woff2_face() {
    // The WOFF2 fixture is the same public-domain Ahem font as FONT.
    let mut page = PageRuntime::load_html_with_setup(
        LIMITS,
        r#"<style>
          @font-face {font-family:sample; src:url(missing.ttf)}
          @font-face {font-family:sample; font-style:italic; src:url(a.woff2) format(woff2)}
          body {font:italic 20px sample}
          </style><span id="probe">AAAA</span>"#,
        "https://doc.test/",
        None,
        TIMEOUT,
        |page| {
            page.register_virtual_response_with_headers(
                "/a.woff2",
                200,
                vec![],
                include_bytes!("fixtures/Ahem.woff2"),
            )
        },
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(30), TIMEOUT)
        .unwrap();
    page.evaluate(r#"
        document.fonts.load('italic 20px sample').then(matches => {
            globalThis.selection = [matches.length, matches[0].style, document.fonts.check('20px sample'),
                [...document.fonts][0].status, probe.offsetWidth].join(',');
        });
        fetch('/a.woff2').then(res => res.arrayBuffer()).then(buffer => {
            const src = new Uint8Array(buffer);
            const loads = [new FontFace('binary',src).loaded.then(f => f.status)];
            // Leave the compressed stream intact, but claim a reconstructed size over quota.
            new DataView(src.buffer).setUint32(16, 0xffffffff);
            loads.push(new FontFace('oversized',src).loaded.catch(e => e.name));
            loads.push(new FontFace('truncated',src.subarray(0,12)).loaded.catch(e => e.name));
            return Promise.all(loads);
        }).then(values => globalThis.binary = values.join(','));
    "#, "font.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(40), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("selection + ';' + binary", "font.js", TIMEOUT)
            .unwrap(),
        "1,italic,false,unloaded,80;loaded,SyntaxError,SyntaxError"
    );
}

#[test]
fn a_small_sfnt_header_cannot_bypass_the_transformed_table_limit() {
    let mut font = include_bytes!("fixtures/Ahem.woff2").to_vec();
    font[16..20].copy_from_slice(&1u32.to_be_bytes());
    // The compressed source fits, and the header advertises one byte, but
    // the Brotli stream needs more space than the caller allows.
    assert!(agent_browser_layout::font_face::decode_woff2(&font, font.len()).is_none());
}

#[test]
fn dedicated_workers_load_fonts_relative_to_their_scripts_in_separate_sets() {
    let mut page = PageRuntime::load_html_with_setup(
        LIMITS,
        r#"<span id="label" style="font:medium parent;font:large initial">AAAA</span>"#,
        "https://doc.test/pages/index.html",
        None,
        TIMEOUT,
        |page| {
            page.register_virtual_response_with_headers("/workers/a.ttf", 200, vec![], FONT)?;
            page.register_module(
                "/workers/reader.js",
                r#"
                const FontFaceSetLoadEvent = 'shadowed';
                if (typeof self.FontFaceSetLoadEvent !== 'function') throw Error('shadowed global');
                self.onmessage = async ({data: family}) => {
                    const face = new FontFace(family, 'url(a.ttf)');
                    if (self.fonts !== fonts || !(fonts instanceof self.FontFaceSet) ||
                        !(face instanceof globalThis.FontFace) || fonts.size) throw Error('global');
                    fonts.add(face);
                    const load = fonts.load('medium ' + family);
                    const ready = fonts.ready;
                    const wasLoading = fonts.status === 'loading';
                    const matched = (await load)[0];
                    postMessage([family,wasLoading,matched === face,(await ready) === fonts,
                        fonts.size,fonts.status,fonts.check('20px ' + family)].join(','));
                };
            "#,
            )
        },
    )
    .unwrap();
    page.evaluate(
        r#"
        globalThis.results = [];
        const parentFace = new FontFace('parent', 'url(/workers/a.ttf)');
        document.fonts.add(parentFace);
        parentFace.load().then(() => results.push('document:' + document.fonts.size + ':' + label.offsetWidth));
        for (const name of ['first','second']) {
            const w = new Worker('/workers/reader.js');
            w.onmessage = e => results.push(e.data);
            w.onerror = e => results.push(e.message);
            w.postMessage(name);
        }
    "#,
        "worker-fonts.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(100), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("results.sort().join(';')", "worker-fonts.js", TIMEOUT)
            .unwrap(),
        "document:1:64;first,true,true,true,1,loaded,true;second,true,true,true,1,loaded,true"
    );
}

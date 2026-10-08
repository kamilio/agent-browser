use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn limits() -> Limits {
    Limits {
        memory_bytes: 32 * 1024 * 1024,
        stack_bytes: 512 * 1024,
        source_bytes: 1024 * 1024,
    }
}

#[test]
fn inner_text_tracks_viewport_and_dom_style_changes() {
    let mut page = PageRuntime::from_html(
        limits(),
        r#"<style>#mobile{display:none}@media(max-width:600px){#desktop{display:none}#mobile{display:block}}</style>
        <body><p id="desktop">Desktop label</p><p id="mobile">Mobile label</p><span id="value">Original</span></body>"#,
        "https://text.example/",
        None,
    ).unwrap();
    page.evaluate(r#"
        __setViewportSize(500, 700);
        if (!document.body.innerText.includes('Mobile label') || document.body.innerText.includes('Desktop label'))
            throw Error('innerText ignored the narrow viewport');
        __setViewportSize(900, 700);
        if (!document.body.innerText.includes('Desktop label') || document.body.innerText.includes('Mobile label'))
            throw Error('innerText retained the previous viewport');
        document.getElementById('value').textContent = 'Updated';
        if (!document.body.innerText.includes('Updated') || document.body.innerText.includes('Original'))
            throw Error('innerText retained old text');
        document.getElementById('value').style.display = 'none';
        if (document.body.innerText.includes('Updated')) throw Error('innerText retained hidden text');
    "#, "inner-text-viewport.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn reading_many_control_names_stays_within_the_page_script_budget() {
    let mut html = String::from("<body><main>");
    for index in 0..1200 {
        html.push_str(&format!("<a href='/article/{index}'>Article {index}</a>"));
    }
    html.push_str("</main></body>");
    let mut page = PageRuntime::from_html(limits(), &html, "https://text.example/", None).unwrap();
    // The Automations snapshot reads innerText on hundreds of controls. A
    // separate whole-page layout for every name formerly exhausted this budget.
    page.evaluate(
        r#"
        const labels = Array.from(document.querySelectorAll('a'), element => element.innerText);
        if (labels.length !== 1200 || labels[0] !== 'Article 0' || labels[1199] !== 'Article 1199')
            throw Error('Incomplete control names');
    "#,
        "inner-text-control-names.js",
        Duration::from_secs(3),
    )
    .unwrap();
}

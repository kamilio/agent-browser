use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn nested_rule_edits_change_layout_without_changing_style_text() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        r#"<style id="s">@media screen { @supports (display:grid) {
        .tile {width:42px; --label:"} ; /*keep*/";} } }</style><div class="tile"></div>"#,
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        const tile = document.querySelector('.tile'), el = document.querySelector('#s');
        const text = el.textContent, sheet = el.sheet, media = sheet.cssRules[0];
        const group = media.cssRules[0], list = group.cssRules, old = list[0];
        if (sheet !== document.styleSheets.item(0) || tile.offsetWidth !== 42 ||
            old.parentRule !== group || old.parentStyleSheet !== sheet ||
            !old.cssText.includes('"} ; /*keep*/"')) throw Error('initial rule tree');
        const ruleMedia = media.media, sheetMedia = sheet.media;
        media.media = 'PRINT';
        if (media.media !== ruleMedia || media.conditionText !== 'print' || tile.offsetWidth === 42)
            throw Error('rule media edit ignored');
        ruleMedia.appendMedium('screen');
        if (tile.offsetWidth !== 42 || !media.cssText.startsWith('@media print, screen {'))
            throw Error('media edit did not restore applied rule');
        sheet.media = 'print';
        if (tile.offsetWidth === 42 || el.hasAttribute('media') || sheetMedia[0] !== 'print')
            throw Error('sheet edit reflected or failed to update layout');
        el.media = 'screen';
        if (tile.offsetWidth !== 42 || sheet.media !== sheetMedia || sheetMedia[0] !== 'screen')
            throw Error('owner did not update retained media');
        el.removeAttribute('media');
        if (sheetMedia.length) throw Error('removed owner media still visible');
        group.insertRule('.tile {width:57px}', 1);
        if (list.length !== 2 || tile.offsetWidth !== 57 || text !== el.textContent)
            throw Error('CSSOM insert must affect layout only');
        list[1].style.width = '61px';
        if (tile.offsetWidth !== 61 || el.sheet !== sheet) throw Error('rule declaration edit');
        sheet.disabled = true;
        if (!el.disabled || tile.offsetWidth === 61) throw Error('disabled sheet still applies');
        el.disabled = false;
        if (tile.offsetWidth !== 61) throw Error('failed to re-enable modified rules');
        group.deleteRule(1);
        if (tile.offsetWidth !== 42) throw Error('delete failed to restore cascade');
        el.firstChild.data = '.tile {width:23px}';
        const fresh = el.sheet;
        group.insertRule('.tile {width:90px}', 1);
        if (sheet.ownerNode !== null || fresh === sheet || tile.offsetWidth !== 23 ||
            old.parentStyleSheet !== sheet) throw Error('stale sheet still affects owner');
        sheetMedia.mediaText = 'print';
        if (fresh.media.length || sheetMedia[0] !== 'print' || tile.offsetWidth !== 23)
            throw Error('detached media affected replacement');
        const fromList = new CSSStyleSheet({media:ruleMedia});
        if (fromList.media.mediaText !== 'print, screen') throw Error('constructor media');
        fresh.insertRule('.tile {width:51px}', 1);
        el.remove(); document.head.appendChild(el);
        if (el.sheet === fresh || tile.offsetWidth !== 23 || fresh.ownerNode !== null)
            throw Error('reinserted style retained edited sheet');
        const constructed = new CSSStyleSheet(), retained = constructed.cssRules;
        constructed.replaceSync('@media all {b {left:0}}');
        const nested = retained[0];
        constructed.replaceSync('i {display:inline}');
        nested.insertRule('span {color:red}', 0);
        if (nested.cssRules[0].parentStyleSheet !== null || retained[0].selectorText !== 'i' ||
            retained !== constructed.cssRules) throw Error('replacing rules broke retained references');
        "#,
        "stylesheet-rules.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

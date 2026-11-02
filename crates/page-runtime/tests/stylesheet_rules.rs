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

#[test]
fn declaration_edits_preserve_tokens_and_notify_only_for_actual_property_changes() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<style>div { --label: 'a;b'; }</style><div></div>",
        "about:blank",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const div = document.querySelector('div'), style = div.style;
        const obs = new MutationObserver(() => {});
        obs.observe(div, {attributes: true, attributeOldValue: true});
        div.setAttribute('style', '--label:"a;b"; /* x;y */ color:red ! IMPORTANT; color:green');
        obs.takeRecords();
        if (style.color !== 'red' || style.getPropertyPriority('color') !== 'important' ||
            style.getPropertyValue('--label') !== '"a;b"') throw Error('did not parse attribute');
        style.setProperty('color', 'red', 'important');
        style.setProperty('color', 'blue', 'invalid');
        style.removeProperty('width');
        if (obs.takeRecords().length) throw Error('notified without changing a declaration');
        style.setProperty('color', 'red');
        if (obs.takeRecords().length !== 1 || style.getPropertyPriority('color')) throw Error('priority edit lost');
        style.cssText = style.cssText;
        if (obs.takeRecords().length !== 1) throw Error('missing cssText notification');
        div.setAttribute('style', 'left:20px');
        style.removeProperty('left');
        if (div.getAttribute('style') !== '') throw Error('stale declarations or missing attribute');
        const rule = document.styleSheets[0].cssRules[0], live = getComputedStyle(div);
        rule.style.color = 'blue';
        if (rule.style.getPropertyValue('--label') !== "'a;b'" ||
            live.color !== 'rgb(0, 0, 255)') throw Error('stylesheet edit lost tokens');
    "#, "declarations.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn declaration_lists_and_pseudo_styles_track_live_cascade_changes() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<style>div::before { color: red; --pseudo: yes }</style><main><div></div></main>",
        "about:blank",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const d = document.querySelector('div'), parent = d.parentElement;
        const plain = getComputedStyle(d), before = getComputedStyle(d, '::before');
        const rule = document.styleSheets[0].cssRules[0];
        if (!(d.style instanceof CSSStyleDeclaration) || rule.style.parentRule !== rule || plain.parentRule !== null)
            throw Error('declaration identity');
        const original = plain.length;
        parent.style.setProperty('--ancestor', 'x');
        if (plain.length !== original+1 || plain.item(original) !== '--ancestor' ||
            plain[original] !== '--ancestor' || !(original in plain)) throw Error('custom property not listed live');
        if (plain.color === before.color || before.color !== 'rgb(255, 0, 0)' ||
            ![...before].includes('--pseudo') || [...plain].includes('--pseudo')) throw Error('pseudo leaked into host');
        rule.style.color = 'blue'; rule.style.removeProperty('--pseudo');
        if (before.color !== 'rgb(0, 0, 255)' || [...before].includes('--pseudo')) throw Error('stale rule edit');
        d.style.width = '30px'; d.style.height = '40px';
        const iter = d.style[Symbol.iterator]();
        if (iter.next().value !== 'width') throw Error('initial index');
        d.style.removeProperty('height');
        if (!iter.next().done || '1' in d.style || d.style[1] !== undefined || d.style.item(1) !== '') throw Error('stale index');
        for (const write of [()=>plain.color='red', ()=>plain.cssText='', ()=>plain.removeProperty('width')]) {
            try { write(); throw Error('accepted computed write'); }
            catch (e) { if (e.name !== 'NoModificationAllowedError') throw e; }
        }
        d.remove();
        if (plain.length || plain.width || before.length || before.color) throw Error('detached style');
    "#, "declaration-list.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn box_shorthands_keep_side_priorities_order_and_geometry() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<style>#tile {padding-left: 9px !important; padding: 2px 4px}</style><div id=tile></div>",
        "about:blank",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const e = document.querySelector('#tile'), s = e.style, c = getComputedStyle(e);
        if (c.padding !== '2px 4px 2px 9px') throw Error('sheet shorthand discarded side priority: ' + c.padding);
        const rule = document.styleSheets[0].cssRules[0];
        rule.style.removeProperty('padding-left');
        if (c.paddingLeft !== '0px') throw Error('removed side still applied');
        s.padding = '1px 2px 3px 4px';
        if (s.length !== 4 || s[1] !== 'padding-right' || s.paddingBottom !== '3px')
            throw Error('packed assignment did not expose four longhands');
        s.setProperty('padding-left', '5px', 'important');
        if (s.padding !== '' || s.cssText.includes('padding:')) throw Error('merged mixed priorities');
        s.cssText = 'padding: 1em 2px; font-size: 12px; width: 50px; height: 20px;';
        const rect = e.getBoundingClientRect();
        if (c.paddingTop !== '12px' || rect.width !== 54 || rect.height !== 44)
            throw Error('font-relative edges did not reach geometry: ' + [c.paddingTop, rect.width, rect.height]);
        s.cssText = 'direction: rtl; writing-mode: vertical-rl; --m: 1px 3px; margin-inline: var(--m);';
        if (s.marginInline !== 'var(--m)' || s.marginInlineStart !== '' ||
            c.marginBottom !== '1px' || c.marginTop !== '3px') throw Error('variable or logical mapping');
        s.margin = '7px'; s.marginInlineStart = '9px';
        if (c.marginBottom !== '9px') throw Error('logical side failed to override physical side');
        s.marginBottom = '7px';
        if (c.marginBottom !== '7px' || Array.from(s).at(-1) !== 'margin-bottom') throw Error('side was not reordered');
        s.padding = '10px 20px'; s.padding = '-1px';
        if (s.padding !== '10px 20px') throw Error('invalid value replaced previous shorthand');
        s.cssText = 'color: red; padding: 1px; width: 8px;';
        s.padding = '2px'; s.padding = '3px';
        if (s.cssText !== 'color: red; padding: 3px; width: 8px;' || s.paddingLeft !== '3px')
            throw Error('repeated shorthand edit changed neighbors or left stale sides');
        e.setAttribute('style', 'padding: 7px; color: blue;');
        s.padding = '5px';
        if (s.color !== 'blue' || s.width !== '') throw Error('reused stale declaration positions');
    "#,"box-shorthands.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn percentage_spacing_uses_the_laid_out_containing_block() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>
          #container { position: relative; width: 200px; padding: 10px; }
          #tile { width: 80px; margin-left: 10%; padding-top: calc(10% - 5px); }
          #child { margin-left: inherit; }
          #overlay { position: absolute; left: 0; padding-left: 10%; padding-right: 10%; width: 10px; }
          #hidden { display: none; padding-left: 10%; }
        </style><div id=container><div id=tile><div id=child></div><div id=overlay></div></div>
        <div id=hidden></div></div>"#, "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const get = id => document.getElementById(id);
        const tile = get('tile'), t = getComputedStyle(tile);
        const check = (actual, expected) => { if (actual !== expected) throw Error(actual + ' != ' + expected); };
        check(t.marginLeft, '20px');
        check(t.paddingTop, '15px');
        check(tile.getBoundingClientRect().height, 15);
        check(getComputedStyle(get('child')).marginLeft, '8px');
        check(get('overlay').getBoundingClientRect().width, 54);
        check(getComputedStyle(get('hidden')).paddingLeft, '10%');
        get('container').style.width = '300px';
        check(t.marginLeft, '30px');
        check(t.paddingTop, '25px');
        check(get('overlay').getBoundingClientRect().width, 74);
        get('container').style.display = 'grid';
        get('container').style.gridTemplateColumns = '1fr 1fr';
        get('container').style.columnGap = '20px';
        check(t.marginLeft, '14px');
        get('container').style.display = 'block';
        get('container').style.writingMode = 'vertical-rl';
        get('container').style.height = '100px';
        check(t.marginLeft, '10px');
        check(get('overlay').getBoundingClientRect().width, 34);
    "#, "percentage-spacing.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn grid_column_sizes_drive_offsets_spacing_and_resolved_style() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>
          #grid {display:grid;position:relative;width:410px;column-gap:10px;
                 grid-template-columns:[Start] repeat(2, [a] 50px [b]) 25% 1fr;}
          #second { padding-left:10%; }
        </style><div id=grid><div></div><div id=second></div><div></div><div id=last></div></div>"#,
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const grid = document.getElementById('grid'), second = document.getElementById('second'),
              last = document.getElementById('last'), style = getComputedStyle(grid);
        const check = (a, b) => { if (a !== b) throw Error(a + ' != ' + b); };
        check(style.gridTemplateColumns, '[Start a] 50px [b a] 50px [b] 102.5px 177.5px');
        check(second.offsetLeft, 60); check(second.offsetWidth, 50);
        check(getComputedStyle(second).paddingLeft, '5px');
        check(last.getBoundingClientRect().width, 177.5);
        grid.style.width = '210px'; check(last.getBoundingClientRect().width, 27.5);
        grid.style.direction = 'rtl'; check(second.offsetLeft, 100);
        grid.style.gridTemplateColumns = '0px 0.5fr';
        check(style.gridTemplateColumns, '0px 100px');
        check(second.offsetWidth, 100);
        grid.style.direction = 'ltr';
        grid.style.gridTemplateColumns = '50px 60px 70px';
        last.style.gridColumn = '-3 / -1';
        last.style.width = '10px'; last.style.justifySelf = 'end';
        check(last.offsetLeft, 190);
        grid.style.gridTemplateColumns = '50px 10px 30px';
        check(last.offsetLeft, 100);
        grid.style.gridTemplateColumns = '25vw';
        // With one explicit track, -3 places the start before line 1.
        // Its leading auto track takes the space left after the 10px gap.
        __setViewportSize(800, 600);
        check(style.gridTemplateColumns, '0px 200px'); check(second.offsetLeft, 10);
        __setViewportSize(400, 600);
        check(style.gridTemplateColumns, '100px 100px'); check(second.offsetLeft, 110);
        last.style.gridColumn = 'auto';
        check(style.gridTemplateColumns, '100px');
        __setViewportSize(800, 600);
        check(style.gridTemplateColumns, '200px');
    "#, "used-grid-columns.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn font_face_descriptors_stay_attached_across_rule_edits() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>@font-face {font-width:75%;src:url("foo;bar.woff2")}</style>"#,
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const sheet = document.styleSheets[0], rule = sheet.cssRules[0], style = rule.style;
        function check(a, b) { if (a !== b) throw Error(a + ' != ' + b); }
        check(style instanceof CSSFontFaceDescriptors, true);
        check(style.parentRule, rule);
        check('color' in style, false);
        check(style.fontStretch, '75%');
        style.fontWidth = '-5%';
        check(style.fontWidth, '75%');
        style.fontWidth = '120%';
        check(style.src, 'url("foo;bar.woff2")');
        check(rule.cssText.includes('font-stretch: 120%;'), true);
        rule.style = 'src: local(Example); ascent-override: 20%';
        check(rule.style, style);
        check(style.length, 2);
        check(style.removeProperty('ascent-override'), '20%');
        sheet.deleteRule(0);
        style.fontDisplay = 'swap';
        check(style.parentRule.parentStyleSheet, null);
        check(style.fontDisplay, 'swap');
        check(sheet.cssRules.length, 0);
    "#, "font-face-edits.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn subgrid_named_tracks_follow_parent_edits_and_reject_invalid_declarations() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>body{margin:0} #grid{display:grid;grid-template-columns:20px [middle] 70px 110px [end];grid-template-rows:35px 85px;gap:10px}
        #sub{display:grid;grid-column:middle / end;grid-row:1 / 3;grid-template-columns:subgrid [first] [second];grid-template-rows:subgrid;padding:4px 6px;gap:18px 2px}
        #a{grid-column:middle / second;grid-row:1} #b{grid-column:second / end;grid-row:2}</style>
        <div id="grid"><div id="sub"><div id="a"></div><div id="b"></div></div></div>"#,
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const grid = document.querySelector('#grid'), sub = document.querySelector('#sub');
        const used = getComputedStyle(sub);
        function check(id, x, y, w, h) {
            const r = document.querySelector(id).getBoundingClientRect();
            const got = [r.x, r.y, r.width, r.height].join(',');
            if (got !== [x,y,w,h].join(',')) throw Error(id + ': ' + got);
        }
        check('#a',36,4,68,27);
        check('#b',106,49,108,77);
        if (used.gridTemplateColumns !== 'subgrid [first] [second] []') throw Error(used.gridTemplateColumns);
        sub.style.gridTemplateRows = 'subgrid repeat(2, [ok])';
        for (const value of ['subgrid 1px', 'subgrid [auto]', 'subgrid [1px]', 'subgrid repeat(auto-fit, [a])']) {
            sub.style.gridTemplateRows = value;
            if (CSS.supports('grid-template-rows', value) || sub.style.gridTemplateRows !== 'subgrid repeat(2, [ok])')
                throw Error('accepted ' + value);
        }
        grid.style.gridTemplateColumns = '30px [middle] 80px 100px [end]';
        grid.style.columnGap = '20px';
        check('#a',56,4,83,27);
        check('#b',141,49,103,77);
    "#, "subgrid.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn legacy_grid_gap_edits_share_the_modern_longhands() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>#g {display:grid;grid-template-columns:20px 20px;grid-row-gap:7px!important;grid-gap:3px 5px}
        body{margin:0}</style><div id="g"><div></div><div id="b"></div></div>"#, "about:blank", None).unwrap();
    page.evaluate(r#"
        const g = document.querySelector('#g'), b = document.querySelector('#b');
        const computed = getComputedStyle(g);
        if (computed.gridGap !== '7px 5px' || b.offsetLeft !== 25) throw Error(computed.gridGap);
        g.style.gridGap = '8px 12px';
        g.style.setProperty('grid-column-gap', '9px');
        if (g.style.gridGap !== '8px 9px' || g.style.columnGap !== '9px' ||
            computed.rowGap !== '7px' || b.offsetLeft !== 29) throw Error(g.style.cssText);
        if (g.style.removeProperty('grid-column-gap') !== '9px' || g.style.gap || b.offsetLeft !== 25)
            throw Error('removing the alias did not remove its longhand');
    "#, "gap.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn grid_track_grammar_is_shared_by_supports_stylesheets_and_inline_edits() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>#g{display:grid;grid-template-columns:25px;grid-template-columns:repeat(auto-fit, 20px) auto;grid-auto-rows:7px;grid-auto-rows:[x] auto}</style><div id=g><i></i></div>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const g = document.querySelector('#g'), s = g.style, c = getComputedStyle(g);
        const check = (x,m) => {if (!x) throw Error(m)};
        check(c.gridTemplateColumns === '25px' && c.gridAutoRows === '7px', 'invalid rule masked the previous value');
        s.gridTemplateColumns = '[Name] minmax(5px, 1fr)';
        s.gridTemplateColumns = 'repeat(2, repeat(2, 1px))';
        check(s.gridTemplateColumns === '[Name] minmax(5px, 1fr)', 'invalid inline edit replaced the list');
        check(!CSS.supports('grid-auto-rows', 'repeat(2, 3px)') &&
              CSS.supports('grid-auto-rows', 'minmax(3px, 1fr) auto') &&
              CSS.supports('grid-template-rows', 'repeat(10000000, 1px)') &&
              CSS.supports('grid-template-columns', 'repeat(auto-fill, [x] max-content)') &&
              CSS.supports('grid-template-columns', 'var(--tracks)'), 'track grammar');
        s.setProperty('--tracks','37px');
        s.gridTemplateColumns = 'var(--tracks)';
        check(c.gridTemplateColumns === '37px', 'variable did not resolve');
        g.style.display = 'block';
        s.setProperty('--tracks', '-5px');
        check(c.gridTemplateColumns === 'none', 'invalid substitution did not reset the computed value');
    "#, "grid-declarations.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn named_grid_areas_validate_rectangles_and_preserve_names_after_substitution() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>body {grid-template-areas:'X...x'}</style><div></div>"#, "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const el = document.querySelector('div'), s = el.style, c = getComputedStyle(el);
        s.gridTemplateAreas = 'inherit';
        if (c.gridTemplateAreas !== '"X . x"') throw Error('inherited case-sensitive areas');
        s.gridTemplateAreas = "'a\u00a0b..c'";
        for (const bad of ['"a a" "a ."', '"a" ". ."']) {
            s.gridTemplateAreas = bad;
            if (CSS.supports('grid-template-areas', bad) || s.gridTemplateAreas !== '"a\u00a0b . c"')
                throw Error('invalid edit replaced previous areas');
        }
        s.setProperty('--areas', "'X...x'");
        s.gridTemplateAreas = 'var(--areas)';
        if (c.gridTemplateAreas !== '"X . x"') throw Error('specified variable');
        s.setProperty('--areas', '"a.a"');
        if (c.gridTemplateAreas !== 'none') throw Error('invalid computed rectangle');
    "#, "grid-areas.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn grid_shorthand_areas_place_items_and_template_edits_keep_implicit_tracks() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>#g{display:grid;grid:'A B' 30px / 20px 40px;grid:'broken' / none} i{grid-area:B}</style><div id=g><i></i></div>"#,
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const g = document.querySelector('#g'), s = g.style, c = getComputedStyle(g);
        const rule = document.styleSheets[0].cssRules[0];
        if (!rule.cssText.includes('grid: "A B" 30px / 20px 40px;')) throw Error(rule.cssText);
        const box = g.firstElementChild.getBoundingClientRect();
        if (box.x - g.getBoundingClientRect().x !== 20 || box.width !== 40 || box.height !== 30)
            throw Error('named item geometry: ' + [box.x,box.width,box.height]);
        s.setProperty('--layout','auto-flow dense 7px / 12px');
        s.grid = 'var(--layout)';
        if (s.grid !== 'var(--layout)' || s.gridAutoFlow !== '' || c.gridAutoFlow !== 'dense')
            throw Error('pending shorthand: '+s.cssText);
        s.gridTemplate = '12px / 13px';
        s.cssText = s.cssText;
        if (s.grid || s.gridTemplate !== '12px / 13px' || c.gridAutoRows !== '7px' || c.gridAutoFlow !== 'dense')
            throw Error('lost pending implicit tracks: '+s.cssText);
        s.cssText = 'grid-template-rows: 33px !important; grid: auto-flow 7px / auto';
        if (s.grid || s.gridTemplateRows !== '33px' || s.gridAutoRows !== '7px') throw Error('priority');
        s.grid = 'none';
        if (s.grid !== 'none' || s.getPropertyPriority('grid-template-rows')) throw Error('atomic replacement');
        s.setProperty('--layout','auto / nonsense');
        s.grid = 'var(--layout)';
        if (c.gridAutoRows !== 'auto' || c.gridTemplateAreas !== 'none') throw Error('invalid substitution');
    "#, "grid-shorthand.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn grid_line_edits_preserve_priorities_and_place_escaped_lines() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>#g{display:grid;grid-template-columns:10px [\31st] 20px 30px;grid-template-rows:25px}i{grid-column:2;grid-column:0 / 3}</style><div id=g><i></i></div>"#,
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const g = document.querySelector('#g'), i = g.firstElementChild, s = i.style, c = getComputedStyle(i);
        const check = (ok, label) => {if (!ok) throw Error(label)};
        check(c.gridColumn === '2', 'invalid rule masked a valid column');
        s.gridColumn = '\\31 st / span 2';
        s.gridColumn = '2 span name / 4';
        check(s.gridColumn === '\\31 st / span 2', 'invalid setter replaced escaped start');
        const box = i.getBoundingClientRect();
        check(box.x - g.getBoundingClientRect().x === 10 && box.width === 50, 'escaped column geometry');
        s.cssText = 'grid-row-start: 2 !important; grid-area: a / b / c / d';
        check(!s.gridArea && s.gridRowStart === '2' && s.gridColumn === 'b / d', 'mixed priorities');
        s.gridRow = 'span 2 / 4';
        check(s.gridArea === 'span 2 / b / 4 / d', 'stale area shorthand');
        s.removeProperty('grid-column');
        check(s.length === 2 && !s.gridArea && s.gridRow === 'span 2 / 4', 'overlapping shorthand removal');
        s.setProperty('--line','word +2');
        s.gridRowStart = 'var(--line)';
        check(c.gridRowStart === '2 word', 'substituted occurrence');
        s.setProperty('--line','span -4');
        check(c.gridRowStart === 'auto', 'invalid substitution');
    "#, "grid-line-placement.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn vertical_grid_tracks_preserve_logical_order_and_reverse_physical_offsets() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<style>body{margin:0}#g{display:grid;width:80px;height:60px;writing-mode:vertical-rl;direction:rtl;grid-template:20px 50px / 10px 30px;gap:5px 3px}i{grid-area:2 / 2;width:10px;height:50%;writing-mode:horizontal-tb;direction:ltr;align-self:self-start;justify-self:self-end}</style><div id=g><i></i></div>"#,
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const g=document.querySelector('#g'), i=g.firstElementChild, c=getComputedStyle(g);
        const check=(x,y)=>{const r=i.getBoundingClientRect();
            if (r.x!==x || r.y!==y || r.width!==10 || r.height!==15) throw Error([r.x,r.y,r.width,r.height]);};
        check(5,32);
        if (c.gridTemplateRows!=='20px 50px' || c.gridTemplateColumns!=='10px 30px') throw Error('swapped tracks');
        g.style.direction='ltr'; check(5,28);
        g.style.writingMode='vertical-lr'; check(25,28);
    "#, "grid-vertical-tracks.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn inline_resize_still_updates_children_with_explicit_inheritance() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>#p{width:100px;opacity:.25}i{display:block;width:50%;opacity:inherit}b{opacity:var(--a,inherit)}</style><div id=p><i></i><b></b></div>",
        "about:blank",None,
    ).unwrap();
    page.evaluate(r#"
        const p=document.querySelector('#p'), i=p.firstElementChild, b=p.lastElementChild;
        const check=(w,n)=>{if (i.offsetWidth!==w || getComputedStyle(i).opacity!==n || getComputedStyle(b).opacity!==n) throw Error('stale child');};
        check(50,'0.25'); p.style.width='80px'; check(40,'0.25'); p.style.opacity='.75'; check(40,'0.75');
        p.style.color='blue';
        if (getComputedStyle(i).color!=='rgb(0, 0, 255)') throw Error('stale inherited color');
    "#,"resize-inheritance.js",Duration::from_secs(2)).unwrap();
}

#[test]
fn class_edits_rematch_outside_the_edited_subtree_and_observe_changed_sheets() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<style>b{display:block;width:10px}section:has(.on) + b{width:50px}</style><section><i></i></section><b></b>",
        "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const i=document.querySelector('i'), b=document.querySelector('b'), sheet=document.styleSheets[0];
        const check=w=>{ if (b.offsetWidth!==w) throw Error('Expected width '+w+'; got '+b.offsetWidth); };
        check(10);
        i.className='on'; i.style.opacity='.5'; check(50);
        b.style.height='2px'; i.removeAttribute('class'); check(10);
        i.className='on'; sheet.cssRules[1].style.width='70px'; i.className='on other'; check(70);
        sheet.disabled=true; i.className='off'; if (b.offsetWidth===10) throw Error('stale stylesheet');
    "#, "class-edit-rematch.js", Duration::from_secs(2)).unwrap();
}

(() => {
    const target = document.getElementById('target'), s = target.style;
    const sheet = document.getElementById('sheet');
    const computed = () => getComputedStyle(target).getPropertyValue('--x');
    const equal = (actual, expected, label) => {
        if (actual !== expected) throw Error(label + ': ' + JSON.stringify(actual) + ' !== ' + JSON.stringify(expected));
    };
    for (const [source, expected] of [
        [' /* leading */ green /* trailing */ ', 'green'],
        ['red/**/blue /* trailing */', 'red/**/blue'],
        ['green\\ ', 'green\\ '],
        ['"/* literal */"/**/', '"/* literal */"'],
        ['green/* open', 'green'],
        ['/**/ /* empty */', ' '],
        ['', ' '],
        ['  ', ' '],
        ['url(a/**/b)', 'url(a/**/b)'],
        ['url(a\\ b)', 'url(a\\ b)'],
        ['url("a b")/**/', 'url("a b")'],
        ['u\\72 l(a)', 'u\\72 l(a)'],
        ['url(a\\29 b)', 'url(a\\29 b)'],
        ['#url(a b)', '#url(a b)'],
        ['[a {b:(c)}]', '[a {b:(c)}]'],
    ]) {
        s.cssText = '--x:' + source;
        equal(s.getPropertyValue('--x'), expected, 'specified ' + source);
        equal(computed(), expected, 'computed ' + source);
        if (source !== '') {
            s.setProperty('--x', source);
            equal(s.getPropertyValue('--x'), expected, 'assignment ' + source);
        }
        sheet.textContent = '#target {--x:' + source + '}';
        s.removeProperty('--x');
        equal(computed(), expected, 'stylesheet ' + source);
    }
    for (const [source, keyword, expected] of [
        ['INHERIT', 'inherit', 'green'],
        ['i\\6e herit/**/', 'inherit', 'green'],
        ['UNSET', 'unset', 'green'],
        ['\\69nitial', 'initial', ''],
        ['ReVeRt', 'revert', 'green'],
        ['revert-\\6c ayer', 'revert-layer', 'green'],
    ]) {
        sheet.textContent = '';
        s.setProperty('--x', source);
        equal(s.getPropertyValue('--x'), keyword, 'keyword serialization');
        equal(computed(), expected, 'keyword cascade');
    }
    for (const source of ['url(a b)', 'url(a"b)', "url(a'b)", 'url(a(b))',
        'url(a\\\nb)', 'u\\72 l(a b)', 'url(a\u0007b)', 'url(a\u007fb)',
        'outer(url(a b))', '(])', '[)]', ']', '"a\nb"']) {
        sheet.textContent = '';
        s.cssText = '--x:green';
        s.setProperty('--x', source);
        equal(s.getPropertyValue('--x'), 'green', 'rejected assignment ' + source);
        s.cssText = '--x:green;--x:' + source;
        equal(computed(), 'green', 'rejected declaration ' + source);
        s.cssText = '';
        sheet.textContent = '#target {--x:green;--x:' + source + '}';
        equal(computed(), 'green', 'rejected stylesheet ' + source);
    }
    sheet.textContent = '';
    s.cssText = '--x:; width:var(--x) 20px; color:var(--x,red) green';
    equal(s.getPropertyValue('--x'), ' ', 'empty serialization');
    s.setProperty('--x', s.getPropertyValue('--x'));
    equal(s.getPropertyValue('--x'), ' ', 'empty round trip');
    equal(getComputedStyle(target).width, '20px', 'empty substitution');
    equal(getComputedStyle(target).color, 'rgb(0, 128, 0)', 'empty is not missing');
    equal(s.removeProperty('--x'), ' ', 'remove empty');
    equal(s.getPropertyValue('--x'), '', 'missing serialization');
    s.setProperty('--x', ' ');
    s.setProperty('--x', '');
    equal(s.getPropertyValue('--x'), '', 'empty string removes');
    const units=String.fromCharCode(0xd800);
    s.setProperty('--units', ' /* edge */ '+units+'/**/');
    equal(s.getPropertyValue('--units'), units, 'UTF-16 source slice');
    s.setProperty('--units', 'url('+units+' invalid)');
    equal(s.getPropertyValue('--units'), units, 'UTF-16 invalid URL');
    s.cssText='';
    sheet.textContent='#target {color:/* edge */green/**/; border-spacing:2px/**/3px}';
    equal(getComputedStyle(target).color,'rgb(0, 128, 0)','ordinary edge comments');
    equal(getComputedStyle(target).borderSpacing,'2px 3px','ordinary comment token boundaries');
})();

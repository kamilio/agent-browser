use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(3);
const SETUP: &str = r#"
    const f = document.createElement('iframe');
    document.body.append(f);
    const w = f.contentWindow;
    const child = w.document.body;
    child.style.color = 'rgb(12, 34, 56)';
    const style = w.getComputedStyle(child);
    function check(value, message) { if (!value) throw Error(message); }
"#;

fn page() -> PageRuntime {
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 64 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html><body>",
        "https://frames.test/",
        None,
        TIMEOUT,
    )
    .unwrap();
    page.evaluate(SETUP, "setup.js", TIMEOUT).unwrap();
    page
}

#[test]
fn computed_style_functions_objects_and_iterators_belong_to_their_realm() {
    let mut page = page();
    page.evaluate(r#"
        check(w.getComputedStyle.length === 1, 'optional argument length');
        check(w.getComputedStyle instanceof w.Function, 'function owner');
        check(!(w.getComputedStyle instanceof Function), 'parent function leaked');
        check(w.getComputedStyle.constructor('return globalThis')() === w, 'function global');
        check(w.CSSStyleDeclaration !== CSSStyleDeclaration, 'shared interface');
        check(w.CSSStyleDeclaration instanceof w.Function, 'constructor owner');
        check(style instanceof w.CSSStyleDeclaration && !(style instanceof CSSStyleDeclaration), 'object owner');
        check(style.getPropertyValue instanceof w.Function, 'method owner');
        check(style.getPropertyValue.constructor('return globalThis')() === w, 'method global');
        check(style.constructor.constructor('return globalThis')() === w, 'object constructor global');
        check(Object.getOwnPropertyDescriptor(w.CSSStyleDeclaration.prototype, 'length').get instanceof w.Function, 'getter owner');
        const iterator = style[Symbol.iterator]();
        check(iterator.next instanceof w.Function, 'iterator owner');
        check(iterator.next() instanceof w.Object, 'iterator result owner');
        check(style.color === 'rgb(12, 34, 56)', 'computed value');
        check(style[0] === style.item(0) && 0 in style, 'indexed values');
        check(Object.getOwnPropertyDescriptor(style, '0').value === style.item(0), 'indexed descriptor');
        check(Object.keys(style).includes('0'), 'indexed enumeration');
        const nested = w.document.createElement('iframe');child.append(nested);
        const v = nested.contentWindow;
        check(v.getComputedStyle !== w.getComputedStyle, 'nested method reused');
        check(v.getComputedStyle(v.document.body) instanceof v.CSSStyleDeclaration, 'nested object owner');
        check(v.getComputedStyle.constructor('return globalThis')() === v, 'nested function global');
    "#, "ownership.js", TIMEOUT).unwrap();
}

#[test]
fn borrowed_style_methods_use_the_method_realm_and_accept_foreign_objects() {
    let mut page = page();
    page.evaluate(r#"
        const parentStyle = getComputedStyle(document.body);
        check(w.getComputedStyle.call(window, child) instanceof CSSStyleDeclaration, 'explicit parent receiver');
        check(getComputedStyle.call(w, document.body) instanceof w.CSSStyleDeclaration, 'explicit child receiver');
        check(w.getComputedStyle.call(null, child) instanceof w.CSSStyleDeclaration, 'null receiver');
        const unbound = w.getComputedStyle;
        check(unbound(child) instanceof w.CSSStyleDeclaration, 'unbound method');
        check(w.getComputedStyle(document.body) instanceof w.CSSStyleDeclaration, 'foreign element changes result realm');
        check(getComputedStyle(child) instanceof CSSStyleDeclaration, 'child element changes result realm');
        check(CSSStyleDeclaration.prototype.getPropertyValue.call(style, 'color') === 'rgb(12, 34, 56)', 'parent method rejects child');
        check(w.CSSStyleDeclaration.prototype.getPropertyValue.call(parentStyle, 'display') === 'block', 'child method rejects parent');
        w.CSSStyleDeclaration.prototype.setProperty.call(document.body.style, 'color', 'rgb(65, 43, 21)');
        check(parentStyle.color === 'rgb(65, 43, 21)', 'borrowed setter');
        const cases = [
            [() => w.getComputedStyle.call({}, child), w.TypeError, 'TypeError'],
            [() => getComputedStyle.call({}, child), TypeError, 'TypeError'],
            [() => w.getComputedStyle(null), w.TypeError, 'TypeError'],
            [() => new w.CSSStyleDeclaration(), w.TypeError, 'TypeError'],
            [() => w.CSSStyleDeclaration.prototype.item.call({}, 0), w.TypeError, 'TypeError'],
            [() => style.item(), w.TypeError, 'TypeError'],
            [() => { style.color = 'red'; }, DOMException, 'NoModificationAllowedError'],
            [() => w.Function('style', "style.color = 'red'")(style), w.DOMException, 'NoModificationAllowedError'],
            [() => { style.cssText = 'color:red'; }, w.DOMException, 'NoModificationAllowedError'],
            [() => style.setProperty('color', 'red'), w.DOMException, 'NoModificationAllowedError'],
            [() => style.removeProperty('color'), w.DOMException, 'NoModificationAllowedError'],
            [() => CSSStyleDeclaration.prototype.setProperty.call(style, 'color', 'red'), DOMException, 'NoModificationAllowedError'],
            [() => w.CSSStyleDeclaration.prototype.removeProperty.call(parentStyle, 'color'), w.DOMException, 'NoModificationAllowedError'],
        ];
        for (let i = 0; i < cases.length; ++i) {
            const [run, C, name] = cases[i];let error;
            try { run(); } catch (e) { error = e; }
            check(error instanceof C && error.name === name, 'wrong error realm: '+i);
        }
    "#, "borrowed.js", TIMEOUT).unwrap();
}

#[test]
fn computed_styles_remain_live_and_preserve_pseudo_and_custom_properties() {
    let mut page = page();
    page.evaluate(r#"
        const sheet = w.document.createElement('style');
        sheet.textContent = 'body::before { content:"child"; color:rgb(7, 8, 9) }';
        w.document.head.append(sheet);
        const pseudo = w.getComputedStyle(child, '::before');
        check(pseudo instanceof w.CSSStyleDeclaration, 'pseudo owner');
        check(pseudo.color === 'rgb(7, 8, 9)', 'pseudo value');
        const empty = w.getComputedStyle(child, '::unknown-pseudo');
        check(empty instanceof w.CSSStyleDeclaration && empty.length === 0, 'invalid pseudo');
        child.style.color = 'rgb(90, 80, 70)';
        child.style.setProperty('--frame-value', 'present');
        check(style.color === 'rgb(90, 80, 70)', 'stale value');
        check(style.getPropertyValue('--frame-value') === 'present', 'custom property value');
        check([...style].includes('--frame-value'), 'custom property missing from iterator');
        child.style.removeProperty('--frame-value');
        check(![...style].includes('--frame-value'), 'stale custom property names');
        const sibling = document.createElement('iframe');document.body.append(sibling);
        check(sibling.contentWindow.CSSStyleDeclaration !== w.CSSStyleDeclaration, 'siblings share interface');
        w.CSSStyleDeclaration.prototype.pageExpando = true;
        check(!sibling.contentWindow.getComputedStyle(sibling.contentDocument.body).pageExpando, 'prototype mutation escaped');
        check(!getComputedStyle(document.body).pageExpando, 'prototype mutation reached parent');
    "#, "live.js", TIMEOUT).unwrap();
}

#[test]
fn lazy_style_bindings_preserve_csp_and_survive_navigation() {
    let mut page = page();
    page.evaluate(r#"
        const original = w.CSSStyleDeclaration;
        f.srcdoc = '<meta http-equiv="Content-Security-Policy" content="script-src \'none\'"><body style="color:rgb(1, 2, 3)">';
        const next = f.contentWindow;
        const nextStyle = next.getComputedStyle(next.document.body);
        check(nextStyle.color === 'rgb(1, 2, 3)', 'trusted binding blocked by CSP');
        check(nextStyle instanceof next.CSSStyleDeclaration && !(nextStyle instanceof original), 'new document reused old bindings');
        let error;try { next.Function('return 1')(); } catch(e) { error = e; }
        check(error && error.name === 'EvalError', 'factory disabled page CSP');
    "#, "navigation.js", TIMEOUT).unwrap();
}

#[test]
fn lazy_css_interfaces_do_not_consult_page_modified_parent_name_helpers() {
    let mut page = page();
    page.evaluate(r#"
        const fresh = document.createElement('iframe');document.body.append(fresh);
        const realm = fresh.contentWindow;
        const element = realm.document.body;
        element.style.backgroundColor = 'rgb(11, 22, 33)';
        // Materialize the realm while leaving its CSS interfaces untouched.
        const OwnFunction = realm.Function;
        const iterator = Array.prototype[Symbol.iterator], concat = Array.prototype.concat;
        const replace = String.prototype.replace;
        let failure, result;
        try {
            Array.prototype[Symbol.iterator] = Array.prototype.concat = String.prototype.replace = function() {
                throw Error('parent name helper called by child CSS setup');
            };
            result = realm.getComputedStyle(element);
        } catch (error) { failure = error; }
        finally {
            Array.prototype[Symbol.iterator] = iterator;Array.prototype.concat = concat;
            String.prototype.replace = replace;
        }
        if (failure) throw failure;
        check(result instanceof realm.CSSStyleDeclaration, 'wrong style realm');
        check(result.getPropertyValue instanceof OwnFunction, 'wrong method realm');
        check(result.backgroundColor === 'rgb(11, 22, 33)', 'camel-case alias lost');
        check(result['background-color'] === result.backgroundColor, 'alias values differ');
    "#, "private-names.js", TIMEOUT).unwrap();
}

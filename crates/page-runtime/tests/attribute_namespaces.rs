use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn namespaced_svg_attributes_survive_replacement_cloning_and_parsing() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        r##"<body><svg><use xlink:href="#initial" href="#ordinary"/></svg></body>"##,
        "https://attributes.example/",
        None,
    )
    .unwrap();
    page.evaluate(r##"
        const ns = 'http://www.w3.org/1999/xlink', use = document.querySelector('use');
        if (use.getAttributeNS(ns, 'href') !== '#initial') throw Error('Parsed XLink namespace missing');
        const observer = new MutationObserver(() => {});
        observer.observe(use, {attributes:true, attributeOldValue:true});
        use.setAttributeNS(ns, 'xlink:href', '#changed');
        const record = observer.takeRecords()[0];
        if (record.attributeNamespace !== ns || record.attributeName !== 'href' || record.oldValue !== '#initial') throw Error('Mutation lost namespace');
        observer.disconnect();
        if (use.getAttributeNS(null, 'href') !== '#ordinary' || use.getAttributeNS(ns, 'href') !== '#changed') throw Error('Namespaces collided');
        use.setAttributeNS('urn:one', 'a:value', 'one');
        use.setAttributeNS('urn:one', 'b:value', 'updated');
        use.setAttributeNS('urn:two', 'a:value', 'two');
        if (use.getAttributeNS('urn:one', 'value') !== 'updated' || use.getAttributeNS('urn:two', 'value') !== 'two') throw Error('Namespace replacement failed');
        if (!use.matches('*|use[*|value="two"]') || !use.matches('[*|value="updated"]') ||
            use.matches('[|value], |use') || !use.matches('[|href="#ordinary"]'))
            throw Error('Selector matched the wrong attribute or element namespace');
        const plain = document.createElementNS(null, 'use');
        if (!plain.matches('|use') || !plain.matches('|*')) throw Error('Missing empty-namespace type');
        const clone = use.cloneNode(true);
        if (!use.isEqualNode(clone) || clone.getAttributeNS(ns, 'href') !== '#changed') throw Error('Clone lost namespaces');
        clone.removeAttributeNS(ns, 'href');
        if (clone.hasAttributeNS(ns, 'href') || clone.getAttribute('href') !== '#ordinary' || use.isEqualNode(clone)) throw Error('Namespace removal failed');
        const x = document.createElementNS('http://www.w3.org/2000/svg', 'use');
        const prefixed = document.createElementNS('urn:one', 'a:b:c');
        const copy = prefixed.cloneNode(false);
        if (copy.prefix !== 'a' || copy.localName !== 'b:c' || copy.outerHTML !== '<a:b:c></a:b:c>' ||
            !copy.isEqualNode(prefixed) || copy.isEqualNode(document.createElementNS('urn:one', 'b:b:c')))
            throw Error('Clone lost qualified name');
        const literal = document.createElement('a:b');
        if (literal.prefix !== null || literal.cloneNode(false).localName !== 'a:b') throw Error('Spurious prefix');
        literal.innerHTML = '<x:y></x:y><a\0b></a\0b>';
        if (literal.firstChild.prefix !== null || literal.firstChild.localName !== 'x:y' ||
            literal.lastChild.localName !== 'a\ufffdb') throw Error('Parser reinterpreted local name');
        literal.appendChild(prefixed);
        if (literal.getElementsByTagName('a:b:c')[0] !== prefixed) throw Error('Lost qualified name in tag lookup');
        const y = x.cloneNode(false);
        x.setAttributeNS('urn:one', 'a:value', 'v'); y.setAttributeNS('urn:one', 'b:value', 'v');
        if (!x.isEqualNode(y)) throw Error('Attribute prefixes affected equality');
        y.removeAttributeNS('urn:one', 'value'); y.setAttributeNS('urn:two', 'a:value', 'v');
        if (x.isEqualNode(y)) throw Error('Attribute namespaces ignored by equality');
        const attr = use.attributes.getNamedItemNS(ns, 'href');
        if (attr.namespaceURI !== ns || attr.localName !== 'href' || attr.prefix !== 'xlink' || attr.value !== '#changed') throw Error('Attribute metadata missing');
        let invalid = false; try { use.setAttributeNS(null, 'x:value', 'no'); } catch(e) { invalid = e.name === 'NamespaceError'; }
        if (!invalid) throw Error('Invalid namespace accepted');
        use.setAttributeNS(ns, 'a:1ok', 'yes');
        if (use.getAttributeNS(ns, '1ok') !== 'yes') throw Error('Valid numeric local name rejected');
        invalid = false; try { use.setAttributeNS(ns, 'a:', 'no'); } catch(e) { invalid = e.name === 'InvalidCharacterError'; }
        if (!invalid) throw Error('Invalid qualified local name accepted');
        const html = document.createElement('div'); html.setAttributeNS(null, 'UPPER', 'yes');
        if (html.getAttributeNS(null, 'UPPER') !== 'yes' || html.getAttributeNames()[0] !== 'UPPER') throw Error('Namespace API lowercased names');
        html.setAttribute('xmlns', 'ordinary'); html.setAttribute('a:value', 'colon');
        const htmlClone = html.cloneNode(true);
        if (!html.isEqualNode(htmlClone) || htmlClone.getAttributeNS(null, 'UPPER') !== 'yes' || htmlClone.getAttributeNS(null, 'a:value') !== 'colon') throw Error('Ordinary attribute clone changed names');
        const parsed = new DOMParser().parseFromString('<svg><use xlink:href="#copied"/></svg>', 'text/html').querySelector('use');
        if (parsed.getAttributeNS(ns, 'href') !== '#copied') throw Error('Cross-tree parsing lost namespace');
    "##, "attribute-namespaces.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn content_attributes_preserve_utf16_while_hyperlinks_parse_scalar_values() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body></body>",
        "https://attributes.example/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        for (const tag of ['a', 'area']) {
            const el = document.createElement(tag), value = '/\ud800"&\udfff';
            el.setAttribute('earlier', '1');
            el.setAttribute('HREF', value);
            el.setAttributeNS('urn:test', 'p:title', '\udfff');
            if (el.getAttribute('HrEf') !== value || el.getAttributeNS(null, 'href') !== value ||
                el.attributes.getNamedItem('href').nodeValue !== value) throw Error('lost DOMString');
            if (el.href !== 'https://attributes.example/%EF%BF%BD%22&%EF%BF%BD') throw Error('URL: '+el.href);
            el.removeAttribute('earlier');
            const clone = el.cloneNode(true);
            if (!clone.isEqualNode(el) || !clone.outerHTML.includes('href="/\ud800&quot;&amp;\udfff"'))
                throw Error('clone/serialization');
            if (clone.getAttributeNS('urn:test','title') !== '\udfff') throw Error('namespace');
            clone.setAttributeNS('urn:test', 'x:title', '\ud800');
            if (clone.isEqualNode(el)) throw Error('compared replacement characters');
            clone.setAttribute('href', value.toWellFormed());
            if (clone.getAttribute('href') !== value.toWellFormed()) throw Error('stale original units');
            el.href = value;
            if (el.getAttribute('href') !== value.toWellFormed()) throw Error('IDL setter');
            clone.removeAttributeNS('urn:test', 'title');
            clone.setAttributeNS('urn:test', 'x:new', 'ok');
            if (clone.getAttributeNS('urn:test', 'new') !== 'ok') throw Error('stale namespace value');
        }
    "#, "attribute-utf16.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn native_removal_detaches_the_original_attribute_even_after_reinsertion() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<details open title='kept'><summary>Toggle</summary></details>",
        "https://attributes.example/",
        None,
    )
    .unwrap();
    let summary = page.query_selector("summary").unwrap().unwrap();
    page.evaluate(
        r#"
        const details = document.querySelector('details'), attrs = details.attributes;
        const old = attrs.open, kept = attrs.title;
        old.value = '\ud800x';
    "#,
        "hold-attributes.js",
        timeout,
    )
    .unwrap();
    page.click(summary, timeout).unwrap();
    page.click(summary, timeout).unwrap();
    page.evaluate(r#"
        if (old.ownerElement !== null || old.value !== '\ud800x') throw Error('lost detached value');
        if (attrs.open === old || attrs.open.ownerElement !== details) throw Error('reused removed node');
        if (attrs[0] !== kept || attrs[1] !== attrs.open) throw Error('lost order or sibling identity');
    "#, "check-attributes.js", timeout).unwrap();
}

#[test]
fn detached_document_ownership_survives_moves_without_activating_the_page() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<title>active</title><body></body>",
        "https://primary.example/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const doc = document.implementation.createHTMLDocument('inert');
        const base = doc.createElement('base');
        base.href = 'https://secondary.example/';
        doc.head.appendChild(base);
        const link = doc.body.appendChild(doc.createElement('a'));
        link.href = 'relative';
        if (link.href !== 'https://secondary.example/relative' || document.baseURI !== 'https://primary.example/')
            throw Error('base URL crossed documents');
        const script = doc.createElement('script');
        script.textContent = 'globalThis.inertScriptRan=true';
        doc.body.appendChild(script);
        if (!script.isConnected || globalThis.inertScriptRan || document.title !== 'active') throw Error('inert document became active');
        const xml = new Document(), attr = doc.createAttribute('test');
        link.setAttributeNode(attr);
        xml.adoptNode(link);
        link.removeAttribute('test');
        document.body.appendChild(link);
        if (attr.ownerDocument !== xml || attr.ownerElement !== null || link.ownerDocument !== document)
            throw Error('removed attribute followed its former owner');
    "#, "detached-document.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn ordinary_attribute_writes_convert_in_order_before_observing_the_change() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<div></div>", "https://attributes.example/", None,
    ).unwrap();
    page.evaluate(r#"
        const el = document.querySelector('div'), order = [];
        const observer = new MutationObserver(() => {});
        const name = { [Symbol.toPrimitive](hint) { order.push('name:'+hint); return 'data-x' } };
        const value = { [Symbol.toPrimitive](hint) {
            order.push('value:'+hint);
            el.setAttribute('data-x', 'during conversion');
            observer.observe(el, {attributes:true, attributeOldValue:true});
            return 12.5;
        }};
        el.setAttribute(name, value);
        const records = observer.takeRecords();
        if (order.join() !== 'name:string,value:string' || records.length !== 1 ||
            records[0].oldValue !== 'during conversion' || el.getAttribute('data-x') !== '12.5')
            throw Error('Mutation observed before DOMString conversion');
        observer.disconnect();
        for (const n of [-0, 1.5, NaN, Infinity, -2147483648]) {
            el.setAttribute('data-x', n);
            if (el.getAttribute('data-x') !== String(n)) throw Error('numeric value');
        }
        for (const args of [[], ['x'], ['x', Symbol()], [Symbol(), 'x']]) {
            let threw = false;
            try { el.setAttribute(...args) } catch (e) { threw = e instanceof TypeError }
            if (!threw) throw Error('Expected TypeError');
        }
    "#, "attribute-conversion.js", Duration::from_secs(2)).unwrap();
}

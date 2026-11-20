use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn run(source: &str) {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html><body><iframe sandbox='allow-same-origin'></iframe>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(source, "stream.js", Duration::from_secs(3))
        .unwrap();
}

#[test]
fn writes_mutate_live_nodes_and_preserve_split_tokens() {
    run(r#"
        const f = document.querySelector('iframe'), d = f.contentDocument, old = d.body;
        const foreign = document.createElement('iframe');
        foreign._mockHtml = '<p>foreign</p>';
        foreign.src = 'https://other.test/';
        document.body.appendChild(foreign);
        if (foreign.contentDocument) throw Error('exposed a writable cross-origin document');
        if (d.open() !== d || d.firstChild || d.readyState !== 'loading') throw Error('open');
        d.write('<!doc'); d.write('type html><p>one');
        const p = d.body.firstChild, text = p.firstChild;
        if (text.data !== 'one' || old.isConnected) throw Error('not synchronous');
        text.data = '\ud800';
        p.setAttribute('test', 'preserved');
        d.write('&am'); d.write('p;\r'); d.write('\n\ud83d'); d.write('\ude00');
        if (p !== d.body.firstChild || text !== p.firstChild || text.data !== '\ud800&\n😀' ||
            p.getAttribute('test') !== 'preserved') throw Error('lost node or data');
        d.write('</p><svg><![CDA'); d.writeln('TA[<&]]>', '</svg>');
        if (d.querySelector('svg').textContent !== '<&') throw Error('foreign tokens');
        const events = [];
        d.onreadystatechange = () => events.push(d.readyState);
        d.addEventListener('DOMContentLoaded', () => events.push('dom'));
        f.onload = () => events.push('load');
        d.close(); d.close();
        if (events.join() !== 'interactive,dom,complete,load') throw Error(events);
        d.write('<button onclick="globalThis.escaped = true">click</button><script>globalThis.escaped = true</script><iframe srcdoc="<script>parent.window.escaped=true</script>"></iframe>');
        if (d.querySelector('button').onclick || d.querySelector('iframe').contentDocument || globalThis.escaped)
            throw Error('ran written content outside its sandbox');
        f.remove(); d.close();
        if (events.join() !== 'interactive,dom,complete,load') throw Error('stale load');
    "#);
}

#[test]
fn unfinished_input_is_bounded_and_an_aborted_stream_can_reopen() {
    run(r#"
        const doc = document.implementation.createHTMLDocument();
        doc.open();
        doc.write('<x attr="' + 'a'.repeat(600000));
        let failed = false;
        try { doc.write('a'.repeat(600000)); } catch { failed = true; }
        if (!failed) throw Error('unbounded incomplete attribute');
        for (let i = 0; i < 30; ++i) {
            doc.open(); doc.write('<x incomplete');
        }
        doc.open(); doc.write('<p>ok'); doc.close();
        if (doc.body.textContent !== 'ok') throw Error('failed to recover');
        const docs = Array.from({length: 17}, () => document.implementation.createHTMLDocument());
        for (const d of docs.slice(0,16)) d.open();
        failed = false;
        try { docs[16].open(); } catch { failed = true; }
        if (!failed || !docs[16].body) throw Error('open limit was destructive');
        docs[0].close(); docs[16].open(); docs[16].close();
    "#);
}

#[test]
fn parser_form_links_follow_removal_between_writes() {
    run(r#"
        const doc = document.querySelector('iframe').contentDocument;
        doc.open(); doc.write('<table><form><tr><td><input>');
        const form = doc.querySelector('form'), first = doc.querySelector('input');
        const controls = form.elements;
        if (first.form !== form || controls[0] !== first) throw Error('missing parser association');
        const table = form.parentNode;
        table.remove();
        if (first.form !== form || controls.length !== 1) throw Error('lost together');
        doc.body.appendChild(table);
        form.remove();
        doc.write('<input></table>'); doc.close();
        if (controls.length || Array.from(doc.querySelectorAll('input')).some(el => el.form))
            throw Error('retained removed parser form');
        doc.body.appendChild(form);
        if (first.form || controls.length) throw Error('revived old parser association');
    "#);
}

#[test]
fn replacing_a_frame_document_clears_the_old_window_load_handler() {
    run(r#"
        const f = document.createElement('iframe');
        document.body.append(f);
        const w = f.contentWindow, d = w.document, seen = [];
        w.onload = () => seen.push('old');
        d.open();
        if (w.onload !== null) throw Error('retained the old handler');
        w.onload = e => seen.push(e.target === d && e.currentTarget === w && e.isTrusted);
        d.write('<p>replacement</p>');
        d.close();
        if (seen.join() !== 'true') throw Error('replacement load: ' + seen);
    "#);
}

#[test]
fn writes_attach_shadow_roots_at_the_template_token_and_preserve_both_trees() {
    run(r#"
        const doc = document.querySelector('iframe').contentDocument;
        doc.open();
        doc.write('<div id=h>light<template shadowroot');
        const h = doc.querySelector('#h');
        if (h.shadowRoot) throw Error('unfinished start tag attached');
        doc.write('mode=OpEn shadowrootserializable shadowrootcustomelementregistry>one');
        const r = h.shadowRoot, first = r?.firstChild;
        if (first?.data !== 'one' || first.parentNode !== r) throw Error('not visible during write');
        first.data = 'edited';
        doc.write('two<span>');
        if (r.lastChild.customElementRegistry !== null) throw Error('lost registry between writes');
        doc.write('<template shadowrootmode=closed>secret</template></span></template>end');
        doc.write('<template shadowrootmode=open><i></i></template></div>');
        doc.close();
        if (h.textContent !== 'lightend' || first !== r.firstChild || first.data !== 'editedtwo' ||
            r.innerHTML !== 'editedtwo<span></span>' || h.lastChild.content.firstChild.localName !== 'i')
            throw Error('mixed trees or replaced a live parser node');
        const inert = new DOMParser().parseFromString('', 'text/html');
        inert.open(); inert.write('<div><template shadowrootmode=open>x</template></div>'); inert.close();
        if (inert.body.firstChild.shadowRoot || !inert.querySelector('template')) throw Error('opted inert document in');
    "#);
}

#[test]
fn cloned_documents_keep_the_sources_declarative_shadow_setting() {
    run(r#"
        const frame = document.querySelector('iframe').contentDocument;
        const inert = new DOMParser().parseFromString('', 'text/html');
        for (const [source, enabled] of [[document,true], [frame,true],
                [Document.parseHTMLUnsafe(''),true], [inert,false]]) {
            for (const deep of [true,false]) {
                const doc = source.cloneNode(deep).cloneNode(false);
                doc.write('<div><template shadowrootmode=open>x</template></div>');
                doc.close();
                if (!!doc.body.firstChild.shadowRoot !== enabled) throw Error('clone changed parser opt-in');
            }
        }
    "#);
}

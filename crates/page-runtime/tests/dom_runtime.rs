use agent_browser_page_runtime::{
    DocumentLimits, EventTargetId, Limits, PageRuntime, RuntimeError, serialize_html,
};
use std::time::Duration;

fn default_limits() -> Limits {
    Limits {
        memory_bytes: 16 * 1024 * 1024,
        stack_bytes: 512 * 1024,
        source_bytes: 1024 * 1024,
    }
}

fn eval(page: &mut PageRuntime, script: &str) -> Result<(), RuntimeError> {
    page.evaluate(script, "test.js", Duration::from_secs(2))
}

#[test]
fn delete_contents_preserves_partial_ancestors_and_relocates_live_ranges_in_order() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<main><p>ab<i></i><u></u></p><section><b>old</b></section><aside></aside><p><s></s>cd</p></main>",
        "about:blank",
        None,
    ).unwrap();
    eval(&mut page, r#"
        const p = document.querySelector("main"), left = p.firstChild, right = p.lastChild;
        const a = left.firstChild, b = right.lastChild, section = left.nextSibling, aside = section.nextSibling;
        const i = a.nextSibling, u = i.nextSibling, s = right.firstChild;
        const held = section.firstChild, text = held.firstChild;
        const inside = new Range(); inside.selectNodeContents(text);
        const zero = new Range(); zero.selectNodeContents(held); zero.collapse(true);
        const tail = new Range(); tail.selectNode(right);
        const full = new Range(); full.selectNodeContents(section);
        const fixed = new StaticRange({startContainer:text,startOffset:2,endContainer:p,endOffset:4});
        const r = new Range(); r.setStart(a,1); r.setEnd(b,1);
        const observer = new MutationObserver(()=>{});
        observer.observe(p,{subtree:true,childList:true,characterDataOldValue:true});
        r.deleteContents();
        function point(range,node,offset) {
            if (range.startContainer!==node || range.endContainer!==node ||
                range.startOffset!==offset || range.endOffset!==offset) throw Error('wrong point '+offset);
        }
        for (const range of [r,inside,zero,full]) point(range,p,1);
        if (tail.startOffset!==1 || tail.endOffset!==2 || p.innerHTML!=='<p>a</p><p>d</p>' ||
            fixed.startContainer!==text || fixed.startOffset!==2 || fixed.endOffset!==4 ||
            section.firstChild!==held || held.firstChild!==text) throw Error('wrong subtree or snapshot');
        const [first, ...records] = observer.takeRecords();
        if (first.target!==a || first.oldValue!=='ab') throw Error('opening edit');
        for(const [node,target,prev,next] of [[i,left,a,u],[u,left,a,null],[section,p,left,aside],
                                               [aside,p,left,right],[s,right,null,b]]) {
            const m=records.shift();
            if(m.type!=='childList'||m.target!==target||m.removedNodes[0]!==node||
               m.previousSibling!==prev||m.nextSibling!==next) throw Error('wrong removal record');
        }
        if(records.length!==1 || records[0].target!==b || records[0].oldValue!=='cd') throw Error('closing edit');
        const copy = inside.cloneRange();
        inside.selectNodeContents(text);
        if (inside.endContainer!==text || inside.endOffset!==3) throw Error('detached text cannot be reselected');
        r.selectNode(p); r.deleteContents();
        for(const range of [r,copy,zero,full,tail]) point(range,document.body,0);
        if (inside.startContainer!==text || inside.endOffset!==3) throw Error('clone followed setter');
    "#).unwrap();
}

#[test]
fn selection_deletes_its_live_range_and_preserves_direction() {
    let mut page =
        PageRuntime::from_html(default_limits(), "<p>abcd</p>", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const p=document.querySelector('p'), t=p.firstChild, s=getSelection();
        s.setBaseAndExtent(t,3,t,1);
        const r=s.getRangeAt(0);
        r.setEnd(t,4);
        if(s.anchorOffset!==4 || s.focusOffset!==1 || s.isCollapsed) throw Error('backward endpoints');
        r.deleteContents();
        if(t.data!=='a' || !s.isCollapsed || s.focusOffset!==1 || s.anchorOffset!==1) throw Error('stale caret');
        r.selectNode(p);
        r.deleteContents=()=>{throw Error('page override')};
        s.deleteFromDocument();
        if(document.querySelector('p') || s.anchorNode!==document.body || s.getRangeAt(0)!==r) throw Error('selected deletion');
        r.selectNodeContents(t);
        s.deleteFromDocument();
        if(t.data!=='a') throw Error('deleted detached text');
        s.empty(); s.addRange(r); s.deleteFromDocument();
        if(s.rangeCount || s.anchorNode!==null) throw Error('admitted detached range');
    "#).unwrap();
}

#[test]
fn delete_contents_uses_utf16_offsets_and_does_not_call_page_overrides() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const parent=document.createDocumentFragment(), text=document.createTextNode('a😀z');
        parent.appendChild(text);
        const r = new Range(); r.setStart(text,1); r.setEnd(text,2);
        const c = r.cloneRange();
        text.deleteData = parent.removeChild = () => { throw Error('page override'); };
        r.deleteContents();
        if (text.data!=='a\uDE00z' || !c.collapsed || c.startOffset!==1 || !r.collapsed)
            throw Error('UTF-16 boundary');
        const o = new MutationObserver(()=>{}); o.observe(parent,{subtree:true,childList:true,characterData:true});
        r.deleteContents();
        if(o.takeRecords().length) throw Error('collapsed range mutated');
        r.selectNode(text); r.deleteContents();
        if(c.startContainer!==parent || c.startOffset!==0 || parent.firstChild) throw Error('removal');
        const holder=document.createElement('div'), empty=document.createTextNode('');
        parent.appendChild(holder); holder.appendChild(empty);
        c.selectNodeContents(empty); holder.normalize();
        if(c.startContainer!==holder || c.startOffset!==0) throw Error('normalized zero');
        r.selectNode(holder); r.deleteContents();
        if(c.startContainer!==parent || c.startOffset!==0) throw Error('lost normalized zero');
    "#).unwrap();
}

#[test]
fn replace_children_preserves_the_destination_on_failure_and_owns_its_temporary_nodes() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<!doctype html><body><section><b>keep</b></section>",
        "about:blank",
        Some(DocumentLimits {
            max_nodes: 100,
            ..DocumentLimits::default()
        }),
    )
    .unwrap();
    eval(&mut page, r#"
        const p = document.querySelector('section'), first = p.firstChild;
        const obs = new MutationObserver(() => {});
        obs.observe(p, {childList: true});
        try { p.replaceChildren(p); throw Error('accepted a cycle'); }
        catch (e) { if (e.name !== 'HierarchyRequestError') throw e; }
        if (p.firstChild !== first || obs.takeRecords().length) throw Error('invalid replacement modified its target');
        const doc = document.implementation.createHTMLDocument('other'), oldRoot = doc.documentElement;
        const a = document.createElement('a'), b = document.createElement('b');
        try { doc.replaceChildren(a, b); throw Error('accepted two document elements'); }
        catch (e) { if (e.name !== 'HierarchyRequestError') throw e; }
        const escaped = a.parentNode;
        if (doc.documentElement !== oldRoot || escaped?.nodeType !== 11 || b.parentNode !== escaped ||
            a.ownerDocument !== doc || escaped.ownerDocument !== doc) throw Error('failed conversion lost nodes or ownership');
        try { p.replaceChildren(first, Symbol()); throw Error('accepted Symbol'); }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        if (p.firstChild !== first || obs.takeRecords().length) throw Error('IDL conversion moved a node');
        const x = document.createElement('x'), y = document.createElement('y');
        for (let i=0; i<200; i++) {
            p.replaceChildren(x,y,x);
            const rs = obs.takeRecords();
            if (rs.length !== (i ? 3 : 1) || p.firstChild !== y || p.lastChild !== x)
                throw Error('duplicate arguments or records');
        }
        if (escaped.firstChild !== a || escaped.lastChild !== b) throw Error('reused an exposed fragment');
        x.appendChild(first);
        obs.observe(p, {childList:true, subtree:true});
        p.replaceChildren(first);
        const [source, target, extra] = obs.takeRecords();
        if (source?.target !== x || source.removedNodes[0] !== first || target?.target !== p || extra)
            throw Error('replacement lost the removal from its old subtree');
    "#).unwrap();
}

#[test]
fn replace_children_preserves_shadow_and_light_siblings_and_runs_scripts_after_the_record() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<body><main><b>light</b></main>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const main = document.querySelector('main'), light = main.firstChild;
        const shadow = main.attachShadow({mode:'open'}), inside = document.createElement('em');
        shadow.replaceChildren(inside);
        if (light.parentNode !== main || shadow.querySelector('em') !== inside) throw Error('lost light child');
        main.replaceChildren('new');
        if (light.parentNode || shadow.querySelector('em') !== inside) throw Error('lost shadow child');
        shadow.replaceChildren();
        if (inside.parentNode || main.textContent !== 'new') throw Error('shadow clear touched light content');
        const p = document.createElement('p'); document.body.appendChild(p);
        p.innerHTML='<iframe id="old-frame"></iframe>';
        const old = p.firstChild, script = document.createElement('script');
        globalThis.recordsAtInsertion = null;
        globalThis.replacementObserver = new MutationObserver(() => {});
        replacementObserver.observe(p, {childList:true});
        script.textContent='globalThis.recordsAtInsertion = replacementObserver.takeRecords()';
        p.replaceChildren(script);
        if (recordsAtInsertion?.length !== 1 || recordsAtInsertion[0].addedNodes[0] !== script ||
            recordsAtInsertion[0].removedNodes[0] !== old || old.parentNode ||
            !globalThis.__cdpFrameEventsQueue.some(e => e.type === 'frameDetached' && e.frameId === 'old-frame'))
            throw Error('insertion effects ran before replacement finished');
    "#).unwrap();
}

#[test]
fn child_list_observers_report_each_move_once_with_its_neighbors() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(
        &mut page,
        r#"
        const root = document.createElement('main'), p = document.createElement('p');
        const a = document.createTextNode('a'), b = document.createTextNode('b'), c = document.createTextNode('c');
        root.append(p); p.append(a,b,c);
        const obs = new MutationObserver(() => {});
        obs.observe(root, {childList:true, subtree:true});
        obs.observe(p, {childList:true});
        function check(target, added, removed, prev, next) {
            const r = records.shift();
            if (!r || r.type !== 'childList' || r.target !== target || r.previousSibling !== prev || r.nextSibling !== next ||
                r.addedNodes.length !== added.length || added.some((n,i) => n !== r.addedNodes[i]) ||
                r.removedNodes.length !== removed.length || removed.some((n,i) => n !== r.removedNodes[i]))
                throw Error('wrong child list record');
        }
        const second = new MutationObserver(() => {});
        second.observe(root, {childList:true, subtree:true});
        p.insertBefore(c,b);
        const moved = second.takeRecords();
        if (moved.length !== 2 || moved[0].removedNodes[0] !== c || moved[1].addedNodes[0] !== c)
            throw Error('second observer missed the move');
        second.disconnect();
        p.replaceChild(c,c);
        try { p.removeChild(root); } catch (e) { if (e.name !== 'NotFoundError') throw e; }
        c.remove();
        const records = obs.takeRecords();
        check(p,[],[c],b,null); check(p,[c],[],a,b);
        check(p,[],[c],a,b); check(p,[c],[],a,b); check(p,[],[c],a,b);
        if (records.length) throw Error('duplicate child list records');
        obs.disconnect();
        obs.observe(p, {childList:true}); obs.observe(p, {attributes:true});
        p.append(c);
        if (obs.takeRecords().length) throw Error('stale registration');
        const fragment = document.createDocumentFragment();
        fragment.append(a,b);
        obs.observe(fragment, {childList:true}); obs.observe(p, {childList:true});
        p.appendChild(fragment);
        records.push(...obs.takeRecords());
        check(fragment,[],[a,b],null,null); check(p,[a,b],[],c,null);
        if (records.length) throw Error('duplicate fragment records');
    "#,
    )
    .unwrap();
}

#[test]
fn normalize_moves_shared_gaps_without_coupling_ranges_or_losing_surrogates() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(
        &mut page,
        r#"
        const p = document.createElement('p');
        const mark = document.createElement('b');
        const [head, empty, a, b, c] = ['x', '', 'A\ud83d', '\ude00', 'C'].map(s => document.createTextNode(s));
        p.append(head, mark, empty, a, b, c);
        const gap = new Range();
        gap.setStart(p, 4); gap.setEnd(p, 5);
        const copy = gap.cloneRange();
        const dropped = new Range();
        dropped.selectNodeContents(empty);
        const parked = new Range();
        parked.setStart(p, 3); parked.collapse(true);
        const fixed = new StaticRange({startContainer:b, startOffset:1, endContainer:p, endOffset:5});
        const observer = new MutationObserver(() => {});
        observer.observe(p, {childList:true, characterDataOldValue:true, subtree:true});
        p.normalize();
        function at(r, sc, so, ec, eo) {
            if (r.startContainer !== sc || r.startOffset !== so || r.endContainer !== ec || r.endOffset !== eo)
                throw Error('wrong range: ' + [r.startOffset, r.endOffset] + ' expected ' + [so, eo]);
        }
        at(gap, a, 2, a, 3);
        at(dropped, p, 2, p, 2);
        at(parked, p, 2, p, 2);
        at(fixed, b, 1, p, 5);
        if (p.lastChild !== a || a.data !== 'A\u{1f600}C' || b.data !== '\ude00') throw Error('lost UTF-16 data');
        const [one, two, three, four, five, extra] = observer.takeRecords();
        if (one.target !== head || one.oldValue !== 'x' || two.removedNodes[0] !== empty ||
            two.previousSibling !== mark || two.nextSibling !== a || three.oldValue !== 'A\ud83d' ||
            four.removedNodes[0] !== b || four.previousSibling !== a || four.nextSibling !== c ||
            five.removedNodes[0] !== c || five.nextSibling !== null || extra) throw Error('normalize records');
        const tail = a.splitText(1);
        at(gap, tail, 1, tail, 2); at(copy, tail, 1, tail, 2);
        tail.insertData(0, 's');
        at(gap, tail, 2, tail, 3);
        gap.setStart(tail, 0); at(copy, tail, 2, tail, 3);
        copy.selectNodeContents(tail); at(gap, tail, 0, tail, 3);
        head.splitText(1);
        at(dropped, p, 3, p, 3); at(parked, p, 3, p, 3);
        dropped.setStart(p, 0); at(parked, p, 3, p, 3);
        const x = document.createElement('p');
        x.append('ab', 'cd');
        const left = x.firstChild, right = x.lastChild;
        const first = new Range(), second = new Range();
        first.selectNodeContents(right); second.selectNodeContents(right);
        x.normalize();
        at(first, left, 2, left, 4); at(second, left, 2, left, 4);
        second.setEnd(left, 3); at(first, left, 2, left, 4);
        left.data = '';
        x.normalize();
        at(first, x, 0, x, 0); at(second, x, 0, x, 0);
    "#,
    )
    .unwrap();
}

#[test]
fn normalize_keeps_shadow_and_light_text_separate() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(
        &mut page,
        r#"
        const x = document.createElement('div');
        const shadow = x.attachShadow({mode:'open'});
        const light = x.appendChild(document.createTextNode('light'));
        const dark = shadow.appendChild(document.createTextNode('one'));
        const detached = shadow.appendChild(document.createTextNode('two'));
        x.normalize();
        if (light.data !== 'light' || dark.data !== 'one' || !detached.parentNode) throw Error('crossed shadow boundary');
        Node.prototype.normalize.call(shadow);
        if (light.data !== 'light' || dark.data !== 'onetwo' || detached.parentNode) throw Error('shadow text');
        const split = dark.splitText(3);
        const front = document.createTextNode('A');
        shadow.prepend(front, '+'); shadow.append('Z');
        shadow.normalize();
        if (split.parentNode || dark.parentNode || light.data !== 'light' ||
            front.data !== 'A+onetwoZ') throw Error('shadow string insertion or split');
        const loose = detached.splitText(1);
        x.appendChild(loose);
        x.normalize();
        if (light.data !== 'lightwo' || loose.parentNode) throw Error('detached text inherited a shadow owner');
    "#,
    )
    .unwrap();
}

#[test]
fn split_text_transfers_utf16_boundaries_and_queues_mutations_in_order() {
    let mut page =
        PageRuntime::from_html(default_limits(), "<main></main>", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const main = document.querySelector('main'), t = document.createTextNode('A😀B');
        const b = document.createElement('b');
        main.append(t, b);
        const live = new Range(), after = new Range();
        live.setStart(t, 2); live.setEnd(t, 4);
        after.selectNode(t);
        const copy = after.cloneRange();
        const fixed = new StaticRange({startContainer:t, startOffset:2, endContainer:main, endOffset:1});
        const observer = new MutationObserver(() => {});
        observer.observe(main, {childList:true, characterDataOldValue:true, subtree:true});
        const suffix = t.splitText(2);
        if (t.data !== 'A\ud83d' || suffix.data !== '\ude00B' || suffix.nextSibling !== b)
            throw Error('split in a surrogate pair');
        if (live.startContainer !== t || live.startOffset !== 2 ||
            live.endContainer !== suffix || live.endOffset !== 2) throw Error('wrong text boundaries');
        if (after.endOffset !== 2 || copy.endOffset !== 2 || fixed.endOffset !== 1)
            throw Error('gap after split');
        after.setEnd(main, 1);
        if (copy.endOffset !== 2) throw Error('editing one range moved its clone');
        after.setEnd(main, {valueOf() { after.setEnd(main, 2); return 1; }});
        if (after.endOffset !== 1) throw Error('did not restore gap after offset conversion');
        const [insert, edit, extra] = observer.takeRecords();
        if (insert.target !== main || insert.addedNodes[0] !== suffix || insert.previousSibling !== t ||
            insert.nextSibling !== b || edit.target !== t || edit.oldValue !== 'A😀B' || extra)
            throw Error('unexpected mutation records');
        const control = document.createElement('textarea');
        control.defaultValue = 'A😀B';
        control.firstChild.splitText(2);
        if ([control.defaultValue, control.value, control.textContent, control.innerHTML].some(s => s !== 'A😀B'))
            throw Error('split changed the textarea value');
        const doc = document.implementation.createDocument(null, 'root', null);
        const detached = doc.createCDATASection('abc');
        live.setStart(detached, 3);
        const tail = detached.splitText({valueOf() { detached.data = 'abcd'; live.setStart(detached, 4); return 1; }});
        if (tail.ownerDocument !== doc || tail.nodeType !== 3 || tail.data !== 'bcd' ||
            live.startContainer !== detached || live.startOffset !== 1 || live.endOffset !== 1)
            throw Error('detached split');
    "#).unwrap();
}

#[test]
fn static_range_snapshots_dictionary_members_in_web_idl_order() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<!doctype html><p>abcd</p>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(
        &mut page,
        r#"
        const t = document.querySelector('p').firstChild, order = [];
        const init = {
            get endContainer() { order.push('end'); return t; },
            get endOffset() { return { valueOf() { order.push('end offset'); return -1; } }; },
            get startContainer() { order.push('start'); return t; },
            get startOffset() { return { valueOf() { order.push('start offset'); return 2.9; } }; }
        };
        const r = new StaticRange(init);
        if (order.join() !== 'end,end offset,start,start offset') throw Error('conversion order');
        t.data = '';
        t.remove();
        if (r.startContainer !== t || r.endContainer !== t || r.startOffset !== 2 ||
            r.endOffset !== 0xffffffff || r.collapsed) throw Error('endpoints changed');
        const get = Object.getOwnPropertyDescriptor(AbstractRange.prototype, 'startOffset').get;
        if (!(r instanceof AbstractRange) || !(new Range() instanceof AbstractRange) ||
            get.call(r) !== 2 || get.call(new Range()) !== 0) throw Error('AbstractRange getters');
        function rejects(fn) {
            try { fn(); } catch (e) { if (e instanceof TypeError) return; throw e; }
            throw Error('expected TypeError');
        }
        rejects(() => new AbstractRange());
        rejects(() => get.call(Object.create(StaticRange.prototype)));
        rejects(() => new StaticRange({
            endContainer: document.doctype, endOffset: 0, startContainer: t, startOffset: 1n
        }));
    "#,
    )
    .unwrap();
}

#[test]
fn range_offsets_follow_native_edits_and_reentrant_conversion() {
    let mut page =
        PageRuntime::from_html(default_limits(), "<p>abcd</p>", "about:blank", None).unwrap();
    let parent = page.query_selector("p").unwrap().unwrap();
    let text = page
        .with_tree(|tree| tree.first_child(parent).unwrap().unwrap())
        .unwrap();
    eval(
        &mut page,
        r#"
        const t = document.querySelector('p').firstChild, r = new Range();
        const expectIndexError = fn => {
            try { fn(); } catch (e) { if (e.name === 'IndexSizeError') return; throw e; }
            throw Error('accepted an out-of-bounds offset');
        };
        r.setStart(t, 3);
    "#,
    )
    .unwrap();
    page.with_tree_mut(|tree| tree.set_text_content(text, "a"))
        .unwrap()
        .unwrap();
    eval(&mut page, "t.data = 'abcd';").unwrap();
    page.with_tree_mut(|tree| tree.set_text_content(text, "x"))
        .unwrap()
        .unwrap();
    eval(
        &mut page,
        r#"
        expectIndexError(() => r.setEnd(t, 2));
        t.data = 'a😀b';
        r.setStart(t, 4);
        const copy = r.cloneRange(), attr = document.createAttribute('x');
        r.setEnd(t, {valueOf() { r.selectNodeContents(attr); return 1; }});
        if (r.startContainer !== t || r.startOffset !== 1 || r.endOffset !== 1)
            throw Error('did not compare against the updated start');
        t.replaceData(1, 2, '');
        if (copy.startOffset !== 2 || copy.endOffset !== 2) throw Error('cloned endpoints');
        r.setEnd(t, 1);
        copy.setStart(t, 2);
        t.deleteData(0, 2);
        expectIndexError(() => r.setEnd(t, 1));
        const parent = t.parentNode;
        r.selectNodeContents(parent);
        parent.removeChild(t);
        expectIndexError(() => r.setStart(parent, 1));
        r.setStart(attr, 0);
        expectIndexError(() => r.setEnd(attr, 1));
    "#,
    )
    .unwrap();
}

#[test]
fn document_position_tracks_attribute_owners_and_live_tree_order() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<main a='' b=''><i></i><p></p></main>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(
        &mut page,
        r#"
        const compare = Node.prototype.compareDocumentPosition;
        function pair(a, b, expected, reverse) {
            if (compare.call(a,b) !== expected || compare.call(b,a) !== reverse)
                throw Error('position: ' + expected + '/' + reverse);
        }
        const el = document.querySelector('main'), [i,p] = el.children;
        const a = el.getAttributeNode('a'), b = el.getAttributeNode('b');
        pair(el, a, 20, 10);
        pair(a, b, 36, 34);
        pair(a, i, 4, 2);
        pair(document.body, a, 20, 10);
        for (let n = 0; n < 100; n++) pair(i, p, 4, 2);
        el.insertBefore(p, i);
        pair(p, i, 4, 2);
        const nested = document.createAttribute('x');
        i.setAttributeNode(nested);
        pair(a, nested, 4, 2);
        el.removeAttribute('a');
        el.removeAttribute('b');
        const detached = compare.call(a,b);
        if (detached !== 35 && detached !== 37) throw Error('disconnected attributes');
        pair(a,b,detached,detached === 35 ? 37 : 35);
        const disjoint = compare.call(a,i);
        if (disjoint !== 35 && disjoint !== 37) throw Error('detached Attr against tree');
        pair(a,i,disjoint,disjoint === 35 ? 37 : 35);
        el.setAttributeNode(b); el.setAttributeNode(a);
        pair(a,b,34,36);
        for (const [receiver, arg] of [[{},i], [i,{}], [i,null], [i,undefined]]) {
            try { compare.call(receiver,arg); } catch (e) { if (e instanceof TypeError) continue; }
            throw Error('expected a Node brand check');
        }
    "#,
    )
    .unwrap();
}

#[test]
fn tree_walker_reads_native_relations_after_its_filter_reparents_a_node() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<main><a></a><b></b></main>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const root = document.querySelector('main'), a = root.firstChild, b = root.lastChild;
        const walker = document.createTreeWalker(root, 1, node => {
            if (node === a) { a.appendChild(b); return 3; }
            return 65537;
        });
        Object.defineProperty(a, 'firstChild', {get() { throw Error('shadowed'); }});
        if (!(walker instanceof TreeWalker) || walker.nextNode() !== b) throw Error('stale tree');
        walker.currentNode = document.createAttribute('x');
        if (walker.previousNode() || walker.nextNode() || walker.parentNode()) throw Error('Attr relations');
    "#).unwrap();
}

#[test]
fn preserves_canonical_node_identity_expandos_and_window_metadata() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        r#"<!doctype html><html><head><title>Identity Test</title></head><body><div id="box" class="card"><span id="child">Text</span></div></body></html>"#,
        "https://App.Example.COM:8443/join?mode=test",
        None,
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        if (window !== globalThis || self !== globalThis) throw Error('window global');
        if (document.defaultView !== window) throw Error('defaultView');
        if (document.domain !== 'app.example.com') throw Error('domain: ' + document.domain);
        if (document.origin !== 'https://app.example.com:8443') throw Error('origin: ' + document.origin);

        const byId = document.getElementById('box');
        const byQuery = document.querySelector('#box.card');
        if (byId !== byQuery) throw Error('identity mismatch');
        if (!(byId instanceof HTMLElement) || !(byId instanceof Element) || !(byId instanceof Node) || !(byId instanceof EventTarget)) {
            throw Error('prototype chain');
        }

        byId.customExpando = { token: 99 };
        const child = document.getElementById('child');
        if (child.parentNode !== byId || child.parentElement !== byId) throw Error('parent identity');
        if (byId.firstElementChild !== child) throw Error('child identity');
        if (child.parentNode.customExpando.token !== 99) throw Error('expando lost');
        "#,
    )
    .unwrap();
}

#[test]
fn html_collections_follow_membership_names_and_iterator_position() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<!doctype html><form id=old></form><section><b name=first class=x></b><b id=first class=x></b></section>",
        "https://example.test/", None,
    ).unwrap();
    eval(&mut page, r#"
        const root = document.querySelector('section');
        const all = root.getElementsByTagName('B'), cls = root.getElementsByClassName('x');
        const kids = root.children, snapshot = root.querySelectorAll('b');
        const [a,b] = kids;
        if (kids !== root.children || !(all instanceof HTMLCollection) ||
            Object.prototype.toString.call(kids) !== '[object HTMLCollection]' || Array.isArray(cls))
            throw Error('collection interface');
        if (all.item(-1) !== null || all.item(2**32+1) !== b || kids.item(2) !== null ||
            all.first !== a || all.namedItem('') !== null || cls.namedItem('first') !== a)
            throw Error('lookup');
        if (Object.keys(kids).join() !== '0,1' || !Object.hasOwn(kids,'first') ||
            Object.getOwnPropertyDescriptor(kids,'first').enumerable || Reflect.deleteProperty(kids,'first') ||
            Reflect.set(kids,'0',b) || Reflect.defineProperty(kids,'5',{value:1}))
            throw Error('legacy properties');
        const key = {toString() { b.id = 'converted'; return 'converted'; }};
        if (kids.namedItem(key) !== b) throw Error('lookup before conversion');
        b.id = 'first';
        for (const method of ['item', 'namedItem']) {
            let converted = false;
            try {
                kids[method].call({}, {[Symbol.toPrimitive]() { converted = true; return 0; }});
                throw Error('invalid receiver accepted');
            } catch (err) {
                if (!(err instanceof TypeError) || converted) throw Error('receiver check after conversion');
            }
        }
        const iter = all[Symbol.iterator]();
        if (iter.next().value !== a) throw Error('first item');
        const c = a.cloneNode(true);
        root.append(c);
        a.remove();
        if (iter.next().value !== c || !iter.next().done || kids[0] !== b || kids.first !== b || snapshot[0] !== a)
            throw Error('mutation in iteration');
        b.id = 'item'; c.removeAttribute('name'); b.className = 'other';
        if (typeof kids.item !== 'function' || kids.namedItem('item') !== b ||
            kids.first !== undefined || cls.length !== 1 || cls[0] !== c)
            throw Error('renamed member');
        b.remove(); c.remove();
        if (Reflect.ownKeys(kids).length !== 0 || all.length !== 0 || kids[0] !== undefined)
            throw Error('removal');
        const ns = root.getElementsByTagNameNS('urn:test','local');
        const foreign = document.createElementNS('urn:test','a:local');
        foreign.setAttribute('name','foreignName'); foreign.setAttribute('id','foreignId');
        root.append(foreign);
        if (ns.length !== 1 || ns[0] !== foreign || kids.foreignName || kids.foreignId !== foreign)
            throw Error('namespaced lookup');
        const forms = document.forms;
        const f = forms.old;
        f.id = 'new'; f.remove();
        if (forms.length || forms.old) throw Error('form removal');
        document.body.append(f);
        if (forms !== document.forms || forms.new !== f) throw Error('form insertion');
        const links = document.links, link = document.createElement('a');
        root.append(link); link.href='/';
        if (links[0] !== link) throw Error('link added');
        link.removeAttribute('href'); if (links.length) throw Error('link removed');
    "#).unwrap();
}

#[test]
fn synchronizes_js_dom_mutations_classlist_dataset_and_fragments_with_rust_tree() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        r#"<!doctype html><body><main id="app"></main></body>"#,
        "https://example.com/",
        None,
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        const app = document.getElementById('app');
        app.classList.add('container', 'active');
        app.classList.toggle('active');
        app.dataset.meetingId = '7982110526';

        const frag = document.createDocumentFragment();
        const h2 = document.createElement('h2');
        h2.textContent = 'Meeting Lobby';
        frag.appendChild(h2);
        app.appendChild(frag);
        app.insertAdjacentHTML('beforeend', '<p class="note">Enter your name</p>');
        "#,
    )
    .unwrap();

    let app = page.get_element_by_id("app").unwrap().unwrap();
    page.with_tree(|tree| {
        assert_eq!(
            tree.get_attribute(app, "class").unwrap().as_deref(),
            Some("container")
        );
        assert_eq!(
            tree.get_attribute(app, "data-meeting-id")
                .unwrap()
                .as_deref(),
            Some("7982110526")
        );
        let html = serialize_html(tree, app, false, None).unwrap();
        assert_eq!(
            html,
            r#"<h2>Meeting Lobby</h2><p class="note">Enter your name</p>"#
        );
    })
    .unwrap();
}

#[test]
fn host_dispatch_runs_microtask_checkpoints_between_listeners_and_supports_zoom_join_flow() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        r#"<!doctype html>
        <body>
            <form id="join-form">
                <input id="input-for-name" type="text" placeholder="Your Name" value="">
                <button id="join-btn" type="button" disabled>Join</button>
            </form>
        </body>"#,
        "https://app.zoom.us/wc/7982110526/join",
        None,
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        globalThis.log = [];
        const nameInput = document.querySelector('#input-for-name');
        const joinBtn = document.querySelector('#join-btn');

        nameInput.addEventListener('input', () => {
            log.push('input-listener-1');
            Promise.resolve().then(() => {
                log.push('microtask-from-listener-1');
                joinBtn.disabled = nameInput.value.trim().length === 0;
            });
        });

        nameInput.addEventListener('input', () => {
            log.push('input-listener-2:disabled=' + joinBtn.disabled);
        });

        joinBtn.addEventListener('click', (ev) => {
            log.push('join-clicked:' + nameInput.value + ':trusted=' + ev.isTrusted);
            document.body.dataset.joined = 'true';
        });
        "#,
    )
    .unwrap();

    let input_id = page.query_selector("#input-for-name").unwrap().unwrap();
    let join_id = page.query_selector("#join-btn").unwrap().unwrap();

    // Initially Join button is disabled; clicking it does nothing
    assert!(!page.click(join_id, Duration::from_secs(2)).unwrap());

    // Fill #input-for-name via host interaction
    page.set_input_value(input_id, "Notetaker Bot", Duration::from_secs(2))
        .unwrap();

    // Verify microtask from listener 1 ran BEFORE listener 2 enabled #join-btn, then click Join
    assert!(page.click(join_id, Duration::from_secs(2)).unwrap());

    eval(
        &mut page,
        r#"
        const expected = [
            'input-listener-1',
            'microtask-from-listener-1',
            'input-listener-2:disabled=false',
            'join-clicked:Notetaker Bot:trusted=true',
        ];
        if (log.join('|') !== expected.join('|')) {
            throw Error('Unexpected event/microtask order: ' + log.join('|'));
        }
        "#,
    )
    .unwrap();

    let body = page.query_selector("body").unwrap().unwrap();
    page.with_tree(|tree| {
        assert_eq!(
            tree.get_attribute(body, "data-joined").unwrap().as_deref(),
            Some("true")
        );
    })
    .unwrap();
}

#[test]
fn enforces_rust_dom_limits_atomically_and_revokes_handles_on_close_or_timeout() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<!doctype html><body><button id='btn'>Run</button></body>",
        "https://example.com/",
        Some(DocumentLimits {
            max_nodes: 8,
            max_depth: 6,
            max_text_code_units: 64,
            max_changes: 64,
        }),
    )
    .unwrap();

    // Exceeding text limit throws a JS error without closing the page
    eval(
        &mut page,
        r#"
        globalThis.retainedBtn = document.getElementById('btn');
        globalThis.retainedDoc = document;
        let caught = false;
        try {
            retainedBtn.textContent = 'x'.repeat(200);
        } catch (err) {
            caught = String(err).includes('limit');
        }
        if (!caught || retainedBtn.textContent !== 'Run') {
            throw Error('DOM limit did not fail atomically');
        }
        "#,
    )
    .unwrap();

    // Closing the document revokes existing JS references immediately
    page.close_document();
    let err = eval(&mut page, "retainedBtn.getAttribute('id')").unwrap_err();
    assert!(matches!(err, RuntimeError::JavaScript(ref msg) if msg.contains("closed")));
    let doc_err = eval(&mut page, "retainedDoc.title").unwrap_err();
    assert!(matches!(doc_err, RuntimeError::JavaScript(ref msg) if msg.contains("closed")));

    // A listener that exceeds the execution deadline closes both the JS runtime and DocumentTree
    let mut timed_page = PageRuntime::from_html(
        default_limits(),
        "<!doctype html><body><button id='hang'>Hang</button></body>",
        "https://example.com/",
        None,
    )
    .unwrap();
    eval(
        &mut timed_page,
        "document.getElementById('hang').addEventListener('click', () => { while (true) {} });",
    )
    .unwrap();
    let hang_btn = timed_page.get_element_by_id("hang").unwrap().unwrap();
    let click_res = timed_page.click(hang_btn, Duration::from_millis(20));
    assert_eq!(click_res, Err(RuntimeError::TimedOut));
    assert!(timed_page.is_closed());
    assert_eq!(
        timed_page.dispatch_event(
            EventTargetId::Window,
            "click",
            true,
            true,
            Duration::from_secs(1)
        ),
        Err(RuntimeError::Closed)
    );
}

#[test]
fn load_html_executes_inline_classic_scripts_and_dispatches_lifecycle_events() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
            <head>
                <script type="application/json" id="config-data">{"ignored": true}</script>
                <script>
                    window.lifecycle = ['inline-script'];
                    document.addEventListener('DOMContentLoaded', () => {
                        window.lifecycle.push('DOMContentLoaded');
                        const input = document.querySelector('#input-for-name');
                        const btn = document.querySelector('#join-btn');
                        input.addEventListener('input', () => {
                            btn.disabled = input.value.trim().length === 0;
                        });
                    });
                    window.addEventListener('load', () => {
                        window.lifecycle.push('window-load');
                    });
                </script>
            </head>
            <body>
                <template><script>throw Error('inert template script must not run');</script></template>
                <input id="input-for-name" value="">
                <button id="join-btn" disabled>Join</button>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        if (window.lifecycle.join(',') !== 'inline-script,DOMContentLoaded,window-load') {
            throw Error('Unexpected lifecycle: ' + window.lifecycle.join(','));
        }
        "#,
    )
    .unwrap();

    let name_input = page.query_selector("#input-for-name").unwrap().unwrap();
    let join_btn = page.query_selector("#join-btn").unwrap().unwrap();
    assert!(page.with_tree(|t| t.is_disabled(join_btn)).unwrap());

    page.set_input_value(name_input, "Alice", Duration::from_secs(2))
        .unwrap();
    assert!(!page.with_tree(|t| t.is_disabled(join_btn)).unwrap());
}

#[test]
fn loads_a_blob_module_script_element_with_a_nonce() {
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(), r#"<script id="entry" type="module" nonce="entry"></script>"#,
        "https://modules.test/", None, Duration::from_secs(2),
        |page| {
            eval(page, "const src=URL.createObjectURL(new Blob(['globalThis.entryURL=import.meta.url'],{type:'text/javascript'})); document.getElementById('entry').setAttribute('src',src)")?;
            page.set_csp_header("script-src 'nonce-entry'")
        }
    ).unwrap();
    eval(
        &mut page,
        "if (globalThis.entryURL!==src) throw Error('Blob entry did not execute')",
    )
    .unwrap();
}

#[test]
fn pending_blob_import_retains_only_its_root_and_evaluates_asynchronously() {
    let mut page =
        PageRuntime::from_html(default_limits(), "", "https://modules.test/", None).unwrap();
    let url = page.evaluate_to_string(
        "globalThis.mappedURL=URL.createObjectURL(new Blob(['globalThis.runs++; export default 4'],{type:'text/javascript'}))",
        "create.js", Duration::from_secs(2)).unwrap();
    page.register_import_map_entry("mapped", &url).unwrap();
    eval(&mut page, r#"
        globalThis.runs=0;
        const make=src=>URL.createObjectURL(new Blob([src],{type:'text/javascript'}));
        const dep=make("globalThis.runs+=100");
        const parent=make("import "+JSON.stringify(dep));
        const mapped=import("mapped").then(m=>m.default);
        URL.revokeObjectURL(globalThis.mappedURL);
        const graph=import(parent).catch(e=>e instanceof TypeError);
        URL.revokeObjectURL(dep);
        URL.revokeObjectURL(parent);
        const late=Promise.resolve().then(()=>import(dep+'#fresh')).catch(e=>e instanceof TypeError);
        if (runs!==0) throw Error('Module evaluated inside import()');
        globalThis.values=null;
        Promise.all([mapped,graph,late]).then(r=>values=r);
    "#).unwrap();
    eval(
        &mut page,
        "if (runs!==1 || values?.join()!=='4,true,true') throw Error([runs,values])",
    )
    .unwrap();
}

#[test]
fn blob_modules_enforce_mime_csp_and_opaque_base_urls() {
    let mut page =
        PageRuntime::from_html(default_limits(), "", "https://modules.test/", None).unwrap();
    page.register_module("/dep.js", "export default 7").unwrap();
    page.set_csp_header("script-src blob: 'self'").unwrap();
    eval(&mut page, r#"
        const url = (src,type) => URL.createObjectURL(new Blob([src],{type}));
        const good = url("import n from 'https://modules.test/dep.js'; export default [n,import.meta.url]","text/javascript;charset=utf-8");
        const bad = url("throw Error('executed non-JavaScript MIME')","text/plain");
        const relative = url("import './dep.js'","text/javascript");
        let result, badError, relativeError;
        import(good+'#one').then(m=>result=m.default);
        import(bad).catch(e=>badError=e);
        import(relative).catch(e=>relativeError=e);
    "#).unwrap();
    eval(&mut page, "if (result?.join()!=='7,'+good+'#one' || !(badError instanceof TypeError) || !(relativeError instanceof TypeError)) throw Error([result,badError,relativeError])").unwrap();
    page.set_csp_header("script-src 'self'").unwrap();
    eval(
        &mut page,
        "let blocked; import(good+'#two').catch(e=>blocked=e)",
    )
    .unwrap();
    eval(
        &mut page,
        "if (!(blocked instanceof TypeError)) throw Error('Executed Blob despite script-src')",
    )
    .unwrap();
}

#[test]
fn importing_a_cached_module_ignores_the_pages_promise_species() {
    let mut page =
        PageRuntime::from_html(default_limits(), "", "https://modules.test/", None).unwrap();
    page.register_module("/ok.js", "export default 17").unwrap();
    eval(
        &mut page,
        r#"
        let imported = 0, speciesReads = 0;
        (async () => {
            await import("./ok.js");
            const previous = Object.getOwnPropertyDescriptor(Promise, Symbol.species);
            Object.defineProperty(Promise, Symbol.species, { configurable: true, get() {
                speciesReads++; throw Error("page species called during import");
            } });
            try { imported = (await import("./ok.js")).default; }
            finally { Object.defineProperty(Promise, Symbol.species, previous); }
        })();
    "#,
    )
    .unwrap();
    eval(
        &mut page,
        "if (imported !== 17 || speciesReads) throw Error([imported,speciesReads])",
    )
    .unwrap();
}

#[test]
fn completed_blob_module_survives_revocation_for_later_script_elements() {
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        r#"<script type="module"></script><script type="module"></script>"#,
        "https://modules.test/",
        None,
        Duration::from_secs(2),
        |page| eval(page, r#"
            let runs = 0, loads = 0;
            const url = URL.createObjectURL(new Blob(["runs++; URL.revokeObjectURL(import.meta.url)"], {type:"text/javascript"}));
            for (const entry of document.querySelectorAll("script")) {
                entry.setAttribute("src", url);
                entry.addEventListener("load", () => loads++);
            }
        "#),
    ).unwrap();
    eval(
        &mut page,
        "if (runs !== 1 || loads !== 2) throw Error([runs, loads])",
    )
    .unwrap();
}

#[test]
fn repeated_script_elements_observe_the_same_pending_module() {
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        r#"<script>let runs = 0; const reason = {}, seen = [];
            addEventListener("error", e => { seen.push(e.error); e.preventDefault() });</script>
            <script type="module" src="/entry.js"></script>
            <script type="module" src="/entry.js"></script>"#,
        "https://modules.test/",
        None,
        Duration::from_secs(2),
        |page| {
            page.register_module(
                "/entry.js",
                "runs++; await new Promise(resolve => setTimeout(resolve,500)); throw reason",
            )
        },
    )
    .unwrap();
    eval(
        &mut page,
        "if (runs !== 1 || seen.length) throw Error('premature completion')",
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(500), Duration::from_secs(2))
        .unwrap();
    eval(&mut page, "import('./entry.js').catch(e => seen.push(e));").unwrap();
    eval(&mut page, "if (runs !== 1 || seen.length !== 3 || !seen.every(e => e === reason)) throw Error('lost or reran module')").unwrap();
}

#[test]
fn failed_module_cycles_keep_parse_errors_and_retry_missing_dependencies() {
    let mut page =
        PageRuntime::from_html(default_limits(), "", "https://modules.test/", None).unwrap();
    for (url, source) in [
        ("/a.js", "import './b.js'; import './bad-a.js';"),
        ("/b.js", "import './a.js'; import './bad-b.js';"),
        ("/bad-a.js", "export const a = ;"),
        ("/bad-b.js", "export const b = ;"),
        ("/wait.js", "import './ready.js'; export const value = 7"),
        ("/missing-export.js", "export { absent } from './ready.js'"),
    ] {
        page.register_module(url, source).unwrap();
    }
    eval(&mut page, r#"
        const err = name => import(name).then(() => { throw Error("unexpected success") }, e => e);
        let checked = false;
        (async () => {
            const a = await err("./a.js"), b = await err("./b.js");
            if (!(a instanceof SyntaxError) || !(b instanceof SyntaxError) || a === b ||
                a !== await err("./bad-b.js") || b !== await err("./bad-a.js") ||
                a !== await err("./a.js") || b !== await err("./b.js")) throw Error("parse error identity");
            checked = (await err("./wait.js")) instanceof TypeError;
        })();
    "#).unwrap();
    eval(
        &mut page,
        "if (!checked) throw Error('wrong module errors')",
    )
    .unwrap();
    page.register_module("/ready.js", "export default 1")
        .unwrap();
    eval(
        &mut page,
        r#"
        let result;
        (async () => {
            const first = await err("./missing-export.js");
            if (first instanceof SyntaxError && first === await err("./missing-export.js"))
                result = (await import("./wait.js")).value;
        })();
    "#,
    )
    .unwrap();
    eval(
        &mut page,
        "if (result !== 7) throw Error('failed retry or link error identity')",
    )
    .unwrap();
}

#[test]
fn classic_script_errors_continue_the_document_and_direct_evaluation_still_fails() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        r#"<script>
        const seen = [], reason = Object.freeze({message:"from script"});
        onerror = (_, file, line, column, error) => { seen.push([file,line,error]); return true };
        function fail(value) { throw value }
        </script>
        <script src="/entry.js"></script>
        <script>try { fail(7) } catch {} throw 7</script>
        <script>Error.prepareStackTrace = () => undefined; fail(null)</script>
        <script>alert("pause")</script>
        <script>globalThis.pageFinished = true</script>"#,
        "https://page.test/",
        None,
        timeout,
        |page| {
            eval(page, "__cdpDialogsEnabled = true")?;
            page.register_module("/entry.js", "fail(reason)")
        },
    )
    .unwrap();
    eval(
        &mut page,
        r#"
        if (!pageFinished || !__pendingDialog || seen.length !== 3 ||
            seen.some(([url]) => url !== "https://page.test/") ||
            seen[0][1] !== 4 || seen[0][2] !== reason ||
            seen[1][1] !== 7 || seen[1][2] !== 7 ||
            seen[2][1] !== 4 || seen[2][2] !== null) throw Error(JSON.stringify(seen))
    "#,
    )
    .unwrap();
    assert!(page.evaluate("throw 7", "direct.js", timeout).is_err());
    eval(
        &mut page,
        "if (seen.length !== 3) throw Error('reported direct evaluation')",
    )
    .unwrap();
}

#[test]
fn reporting_a_classic_script_error_does_not_swallow_host_limits() {
    let url = "https://page.test/";
    let error = PageRuntime::load_html(
        default_limits(),
        "<script>for (;;) {}</script>",
        url,
        None,
        Duration::from_millis(40),
    )
    .err();
    assert!(matches!(error, Some(RuntimeError::TimedOut)));
    let limits = Limits {
        source_bytes: 256,
        ..default_limits()
    };
    let html = format!("<script>{}</script>", "/* noop */".repeat(32));
    assert!(matches!(
        PageRuntime::load_html(limits, &html, url, None, Duration::from_secs(2)),
        Err(RuntimeError::SourceTooLarge)
    ));
}

#[test]
fn html_getters_preserve_character_data_code_units_while_escaping() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<div></div>",
        "https://example.test/",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const host = document.querySelector('div');
        const data = '\ud800&<>\u00a0"\ufffd😀\udfff';
        host.appendChild(document.createTextNode(data));
        const raw = document.createElement('plaintext');
        raw.textContent = data;
        host.append(raw, document.createComment(data), document.createProcessingInstruction('x', data));
        const expected = '\ud800&amp;&lt;&gt;&nbsp;"\ufffd😀\udfff<plaintext>' + data +
          '</plaintext><!--' + data + '--><?x ' + data + '?>';
        if (host.innerHTML !== expected || host.cloneNode(true).outerHTML !== '<div>' + expected + '</div>') {
            throw Error('serialized HTML changed code units');
        }
        host.replaceChildren(document.createTextNode('\ud83d'), document.createTextNode('\ude00'));
        if (host.innerHTML !== '😀') throw Error('adjacent text did not form a pair');
        const foreign = document.createElementNS(null, 'plaintext');
        foreign.textContent = '<&';
        if (foreign.innerHTML !== '&lt;&amp;') throw Error('foreign raw text');
        host.setAttributeNS('http://www.w3.org/XML/1998/namespace', 'other:lang', 'en');
        host.setAttributeNS('http://www.w3.org/1999/xlink', 'href', '/item');
        if (host.outerHTML !== '<div xml:lang="en" xlink:href="/item">😀</div>') throw Error('attribute prefixes');
    "#).unwrap();
}

#[test]
fn fragment_setters_convert_markup_before_observing_replaced_children() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<template></template>",
        "https://example.test/",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const tpl = document.querySelector('template'), observer = new MutationObserver(() => {});
        const old = document.createTextNode('old');
        tpl.innerHTML = {toString() {
            tpl.content.appendChild(old);
            observer.observe(tpl.content, { childList:true });
            return 'new';
        }};
        const [change] = observer.takeRecords();
        if (change.target !== tpl.content || change.removedNodes[0] !== old ||
            change.addedNodes[0] !== tpl.content.firstChild) throw Error('wrong replace-all record');
    "#).unwrap();
}

#[test]
fn contextual_fragments_use_the_start_node_after_markup_conversion() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<div></div><textarea>old</textarea>",
        "https://example.test/",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const range = document.createRange(), textarea = document.querySelector('textarea');
        range.selectNodeContents(document.querySelector('div'));
        const source = {toString() {range.setStart(textarea.firstChild, 0); return '<b>&amp;';}};
        const fragment = range.createContextualFragment(source);
        if (!(fragment instanceof DocumentFragment) || fragment.childNodes.length !== 1 ||
            fragment.textContent !== '<b>&' || fragment.firstChild.nodeType !== 3 ||
            textarea.value !== 'old') throw Error('wrong context or mutated live tree');
        range.selectNodeContents(document.createDocumentFragment());
        const svg = range.createContextualFragment('<svg><g></g><foreignObject><p>X</p></foreignObject></svg>').firstChild;
        if (svg.firstChild.namespaceURI !== 'http://www.w3.org/2000/svg' ||
            svg.lastChild.firstChild.namespaceURI !== 'http://www.w3.org/1999/xhtml') throw Error('integration point');
        let failed = false;
        try { range.createContextualFragment(Symbol()); } catch(e) { failed = e instanceof TypeError; }
        if (!failed) throw Error('expected DOMString conversion');
    "#).unwrap();
}

#[test]
fn contextual_inline_scripts_run_once_on_connection_in_tree_order_under_csp() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<body></body>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.set_csp_header("script-src 'unsafe-inline'; script-src-elem 'nonce-AbC'")
        .unwrap();
    eval(&mut page, r#"
        globalThis.steps = [];
        const range = document.createRange(), section = document.createElement('section');
        const frag = range.createContextualFragment(
            '<script nonce="abc">steps.push("bad nonce")</script><script>steps.push("no nonce")</script>' +
            '<script nonce="AbC">steps.push(1);document.getElementById("later").remove();</script>' +
            '<script id="later" nonce="AbC">steps.push(2)</script><script nonce="AbC">steps.push(3)</script>');
        const later = frag.querySelector('#later');
        section.appendChild(frag);
        if (steps.length) throw Error('ran detached');
        const observer = new MutationObserver(() => {});
        observer.observe(document.body, { childList: true, subtree: true });
        document.body.appendChild(section);
        const records = observer.takeRecords();
        if (records[0].addedNodes[0] !== section || records[1].removedNodes[0] !== later)
            throw Error('insertion was not observed before script mutation');
        if (steps.join() !== '1,3') throw Error('connection order ' + steps);
        document.body.insertBefore(later, section);
        section.remove(); document.body.appendChild(section);
        if (steps.join() !== '1,3,2') throw Error('lost or repeated a script');
        const inert = document.createElement('div');
        inert.innerHTML = '<script nonce="AbC">steps.push(4)</script>';
        document.body.appendChild(inert);
        if (steps.length !== 3) throw Error('innerHTML ran');
        let errors = 0;
        window.addEventListener('error', e => { errors++; e.preventDefault(); });
        document.body.appendChild(range.createContextualFragment(
            '<script nonce="AbC">throw Error("test")</script><script nonce="AbC">steps.push(5)</script>'));
        if (errors !== 1 || steps.join() !== '1,3,2,5') throw Error('exception interrupted insertion');
    "#).unwrap();
}

#[test]
fn character_data_preserves_utf16_and_updates_only_affected_range_boundaries() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<div></div>",
        "https://example.test/",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const el = document.querySelector('div');
        const broken = '\ud800x\udfff';
        el.textContent = broken;
        const text = el.firstChild, comment = document.createComment(broken);
        const pi = document.createProcessingInstruction('x', broken);
        el.append(comment, pi);
        if (el.textContent !== broken || el.cloneNode(true).textContent !== broken ||
            comment.nodeValue !== broken || pi.data !== broken ||
            comment.isEqualNode(document.createComment('\ufffdx\ufffd'))) throw Error('lost code units');
        const log = new MutationObserver(() => {}); log.observe(text, {characterDataOldValue:true});
        const range = document.createRange(); range.setStart(text, 1); range.setEnd(text, 3);
        text.replaceData(1, 1, 'abcd');
        if (range.startOffset !== 1 || range.endOffset !== 6 || range.collapsed) throw Error('shift');
        range.setStart(text, 3); text.deleteData(1, 5);
        if (range.startOffset !== 1 || range.endOffset !== 1 || !range.collapsed) throw Error('clamp');
        if (log.takeRecords().map(r => r.oldValue).join('|') !== broken+'|\ud800abcd\udfff') throw Error('old values');
        range.selectNodeContents(comment); range.collapse(false);
        text.appendData('123'); if (range.endOffset !== 3) throw Error('range moved with old node');
        comment.nodeValue = 'x'; if (range.endOffset !== 0) throw Error('whole value replacement');
        const arg = {toString(){ text.data = 'new'; return 'X'; }};
        text.insertData(1, arg); if (text.data !== 'nXew') throw Error('conversion order');
    "#).unwrap();
}

#[test]
fn processing_instructions_preserve_target_and_character_data() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<body><div><?mixed-Case k='v'?></div></body>",
        "https://example.test/",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const parent = document.querySelector('div'), parsed = parent.firstChild;
        if (!(parsed instanceof ProcessingInstruction) || parsed.target !== 'mixed-Case' ||
            parsed.nodeValue !== "k='v'" || parent.textContent !== '') throw Error('parsed instruction');
        const pi = document.createProcessingInstruction('a:b', '');
        parent.appendChild(pi);
        const obs = new MutationObserver(() => {}); obs.observe(pi, {characterDataOldValue:true});
        pi.nodeValue = '?>';
        const clone = pi.cloneNode(true);
        if (!pi.isEqualNode(clone) || clone === pi || clone.target !== 'a:b' ||
            clone.nodeType !== 7 || clone.textContent !== '?>') throw Error('clone after mutation');
        pi.textContent = 'next';
        if (obs.takeRecords().map(r => r.oldValue).join('|') !== '|?>') throw Error('mutation records');
        const it = document.createTreeWalker(parent, NodeFilter.SHOW_PROCESSING_INSTRUCTION);
        if (it.nextNode() !== parsed || it.nextNode() !== pi || it.nextNode() !== null) throw Error('filtered traversal');
        if (new XMLSerializer().serializeToString(pi) !== '<?a:b next?>') throw Error('XML serialization');
        const range = document.createRange(); range.selectNodeContents(pi);
        if (range.endOffset !== 4) throw Error('range length');
    "#).unwrap();
}

#[test]
fn listener_options_convert_before_registration_and_host_callbacks_report_errors() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<button></button>",
        "https://example.test/",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const trace = [];
        const target = document.querySelector('button');
        const type = {toString() { trace.push('type'); return 'check'; }};
        const options = {
            get capture() { trace.push('capture'); return true; },
            get once() { trace.push('once'); },
            get passive() { trace.push('passive'); },
            get signal() { trace.push('signal'); },
        };
        target.addEventListener(type, null, options);
        target.removeEventListener(type, null, options);
        if (trace.splice(0).join() !== 'type,capture,once,passive,signal,type,capture') throw Error('option getters');
        for (const method of ['addEventListener', 'removeEventListener']) {
            try { target[method](type, 42, options); throw Error('accepted number'); }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
            if (trace.splice(0).join() !== 'type') throw Error('callback conversion order');
        }
        const realSignal = new AbortController().signal;
        globalThis.AbortSignal = function() {};
        target.addEventListener('unused', null, {signal:realSignal});
        for (const signal of [null, Object.create(Object.getPrototypeOf(realSignal))]) {
            try { target.addEventListener('unused', null, {signal}); throw Error('accepted non-signal'); }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        addEventListener('error', e => { trace.push(e.error.name); e.preventDefault(); });
        target.addEventListener('native', {get handleEvent() { trace.push('get'); return 1; }});
        target.addEventListener('native', () => trace.push('next'));
    "#).unwrap();
    let button = page.query_selector("button").unwrap().unwrap();
    page.dispatch_event(
        EventTargetId::Node(button),
        "native",
        false,
        false,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut page,
        "if (trace.join() !== 'get,TypeError,next') throw Error(trace)",
    )
    .unwrap();
}

#[test]
fn target_passes_resnapshot_listeners_and_honor_stops() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<button></button>",
        "https://example.test/",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const button = document.querySelector('button');
        const trace = [];
        function listen(target, type) {
            const removed = () => trace.push('removed');
            const late = e => trace.push('late:' + e.eventPhase);
            target.addEventListener(type, removed);
            target.addEventListener(type, e => {
                trace.push('capture:' + e.eventPhase);
                target.removeEventListener(type, removed);
                target.addEventListener(type, late, {once:true});
            }, {capture:true,once:true});
            target.addEventListener(type, e => trace.push('bubble:' + e.eventPhase));
        }
        for (const target of [button, new EventTarget()]) {
            listen(target, 'x');
            target.dispatchEvent(new Event('x'));
            target.dispatchEvent(new Event('x'));
            if (trace.splice(0).join() !== 'capture:2,bubble:2,late:2,bubble:2') throw Error('snapshot order');
            target.addEventListener('stop', e => { trace.push(1); e.stopPropagation(); }, true);
            target.addEventListener('stop', () => trace.push(2), true);
            target.addEventListener('stop', () => trace.push(3));
            target.dispatchEvent(new Event('stop', {bubbles:true}));
            if (trace.splice(0).join() !== '1,2') throw Error('capture stop');
        }
        listen(button, 'host');
        button.addEventListener('host', () => {
            Promise.resolve().then(() => button.addEventListener('host', () => trace.push('job')));
        }, true);
    "#).unwrap();
    let button = page.query_selector("button").unwrap().unwrap();
    page.dispatch_event(
        EventTargetId::Node(button),
        "host",
        false,
        false,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut page,
        "if (trace.join() !== 'capture:2,bubble:2,late:2,job') throw Error(trace)",
    )
    .unwrap();
}

#[test]
fn legacy_ui_initializers_validate_before_mutating_the_event() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<body><iframe></iframe>",
        "https://example.test/",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const frame = document.querySelector('iframe').contentWindow;
        let reads = 0;
        const positioned = new MouseEvent('move', {get clientX() { return ++reads; }});
        if (reads !== 1 || positioned.pageX !== 1 || positioned.offsetX !== 1)
            throw Error('client coordinate was converted more than once');
        const mouse = document.createEvent('MouseEvents');
        mouse.initMouseEvent('press', true, true, frame, 2, 1, 2, 3, 4,
                             true, false, true, false, 65535, document.body);
        if (mouse.view !== frame || mouse.relatedTarget !== document.body ||
            mouse.detail !== 2 || mouse.clientX !== 3 || mouse.screenY !== 2 ||
            mouse.button !== -1 || !mouse.ctrlKey || !mouse.shiftKey) throw Error('mouse init');
        mouse.preventDefault();
        const fakeWindow = { window: frame };
        for (const [view, related] of [[fakeWindow, null], [null, {}]]) {
            let rejected = false;
            try { mouse.initMouseEvent('bad', false, false, view, 0, 0, 0, 0, 0, false,
                                      false, false, false, 0, related); }
            catch (ex) { rejected = ex instanceof TypeError; }
            if (!rejected || mouse.type !== 'press' || !mouse.defaultPrevented || mouse.view !== frame)
                throw Error('invalid initializer changed event');
        }
        mouse.initMouseEvent('again');
        if (mouse.defaultPrevented || mouse.bubbles || mouse.cancelable || mouse.view !== null ||
            mouse.relatedTarget !== null || mouse.ctrlKey || mouse.clientX !== 0) throw Error('stale fields');

        const composition = new CompositionEvent('x', { data: '\ud800' });
        if (composition.data !== '\ufffd') throw Error('composition data is a USVString');
        const key = document.createEvent('KeyboardEvent');
        key.initKeyboardEvent('keydown', true, true, window, 'a', 2, false, true);
        if (key.view !== window || key.key !== 'a' || key.location !== 2 ||
            !key.getModifierState('Alt') || key.ctrlKey) throw Error('keyboard init');
    "#).unwrap();
}

#[test]
fn reported_errors_and_native_events_lose_trust_only_on_redispatch() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<body><script>
            var original, during, stateError, loaded;
            addEventListener('error', e => {
                original = e;
                try { document.dispatchEvent(e); } catch (ex) { stateError = ex.name; }
                during = e.isTrusted;
                e.preventDefault();
            }, {once:true});
            addEventListener('load', e => loaded = e);
            throw Error('reported');
        </script>"#,
        "https://test.example/",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(&mut page, r#"
        let missing = false;
        try { new PointerEvent(); } catch (ex) { missing = ex instanceof TypeError; }
        if (!missing || new PointerEvent(undefined, null).type !== 'undefined')
            throw Error('missing vs explicit undefined event type');
        if (!during || !original.isTrusted || stateError !== 'InvalidStateError')
            throw Error('invalid nested dispatch changed reported error');
        if (!loaded.isTrusted || new ErrorEvent('error').isTrusted) throw Error('initial trust');
        for (const [e, target] of [[original, new EventTarget()], [loaded, document.body]]) {
            let calls = 0, nested;
            target.addEventListener(e.type, current => {
                calls++;
                try { target.dispatchEvent(current); } catch (ex) { nested = ex.name; }
                if (current.isTrusted || current !== e) calls++;
            }, {once:true});
            target.dispatchEvent(e);
            if (e.isTrusted || nested !== 'InvalidStateError' || calls !== 1)
                throw Error('redispatched ' + e.type);
            if (Reflect.defineProperty(e, 'isTrusted', {value:true})) throw Error('replaceable trust');
        }
    "#).unwrap();
}

#[test]
fn body_handlers_follow_parser_order_attribute_edits_and_csp() {
    let html = r#"<head><script>
        var calls = [];
        window.onerror = () => calls.push('head');
        dispatchEvent(new ErrorEvent('error'));
    </script></head><body onerror="calls.push(event)">
    <script>dispatchEvent(new ErrorEvent('error', {message:'body'}))</script>"#;
    let mut page = PageRuntime::load_html(
        default_limits(),
        html,
        "https://test.example/",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut page,
        r#"
        const b = document.createElement('frameset');
        const fire = () => document.body.dispatchEvent(new ErrorEvent('error', {bubbles:true}));
        b.setAttributeNS(null, 'onerror', "calls.push('edited')");
        fire();
        b.onerror = null;
        fire();
        b.setAttribute('ONERROR', "calls.push('again')");
        fire();
        b.removeAttributeNS(null, 'onerror');
        fire();
        window.onerror = () => calls.push('assigned');
        b.removeAttribute('onerror');
        fire();
        const div = document.createElement('div');
        div.setAttribute('onclick', "calls.push('div')");
        const get = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'onclick').get;
        if (div.onclick !== get.call(div)) throw Error('unstable handler');
        div.onclick = null;
        div.dispatchEvent(new Event('click'));
        if (calls.join() !== 'head,body,edited,again,assigned') throw Error(calls.join());
    "#,
    )
    .unwrap();

    for policy in [
        "script-src-attr 'none'; script-src 'unsafe-inline'",
        "script-src 'nonce-a'",
        "default-src 'none'",
    ] {
        let mut page = PageRuntime::load_html_with_setup(
            default_limits(),
            "<body onload='globalThis.ran = true'>",
            "https://test.example/",
            None,
            Duration::from_secs(2),
            |page| page.set_csp_header(policy),
        )
        .unwrap();
        eval(
            &mut page,
            r#"
            document.body.setAttribute('onerror', 'globalThis.ran = true');
            dispatchEvent(new Event('error'));
            if (window.ran || window.onerror || window.onload) throw Error('blocked handler ran');
        "#,
        )
        .unwrap();
    }
}

#[test]
fn error_events_use_parser_positions_and_the_actual_throwing_script() {
    let html = r#"<base href="/other/"><script>
        const seen = [];
        addEventListener("error", event => {
            seen.push([event.filename, event.lineno, event.colno]);
            event.preventDefault();
        });
        const reason = Object.freeze(Object.defineProperty(new Error(), "stack", {
            get() { throw Error("read page stack") }
        }));
        function later() { throw reason }
        </script><!-- <script>missing</script> -->
👀<script type="module">missing</script>
<script
 type="module">
later()</script>
<script type="module" src="/bad.js"></script>
<script type="module">export const x = ;</script>"#;
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        &html.replace('\n', "\r\n"),
        "https://LOCATIONS.test/doc",
        None,
        Duration::from_secs(2),
        |page| page.register_module("/bad.js", "\n\nmissing"),
    )
    .unwrap();
    eval(&mut page, r#"
        const doc = "https://locations.test/doc";
        const expected = [[doc, 12, 25], [doc, 10, 34], ["https://locations.test/bad.js", 3, 1], [doc, 17, 40]];
        if (JSON.stringify(seen) !== JSON.stringify(expected)) throw Error(JSON.stringify(seen));
    "#).unwrap();
}

#[test]
fn module_errors_preserve_thrown_values_and_import_attribute_order() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<script>
            const sentinel = Object.create(null), errors = [];
            addEventListener('error', e => { errors.push(e.error); e.preventDefault(); });
        </script>
        <script type="module">throw sentinel</script>
        <script type="module">
            await new Promise(resolve => setTimeout(resolve, 500));
            throw sentinel;
        </script>
        <script type="module">
            import "missing";
            import "/never.js" with { unknown: "value" };
        </script>
        <script type="module">
            const attrs = { unknown: "value", get type() { throw sentinel; } };
            try { await import("./never.js", { with: attrs }); } catch (error) { errors.push(error); }
        </script>"#,
        "https://modules.test/index.html",
        None,
        Duration::from_secs(2),
    ).unwrap();
    eval(&mut page, "if (errors.length !== 3 || errors[0] !== sentinel || !(errors[1] instanceof SyntaxError) || errors[2] !== sentinel) throw Error('wrong module errors')").unwrap();
    assert!(page.first_missing_offline_resource().unwrap().is_none());
    page.advance_timers(Duration::from_millis(500), Duration::from_secs(2))
        .unwrap();
    eval(
        &mut page,
        "if (errors.length !== 4 || errors[3] !== sentinel) throw Error('lost delayed rejection')",
    )
    .unwrap();
    assert!(matches!(
        page.evaluate_module(
            "throw Error('direct')",
            "https://modules.test/direct",
            Duration::from_secs(2)
        ),
        Err(RuntimeError::JavaScript(_))
    ));
    eval(
        &mut page,
        "if (errors.length !== 4) throw Error('direct call also reported to window')",
    )
    .unwrap();
}

#[test]
fn modules_resolve_against_their_own_base_and_block_unmapped_bare_imports() {
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        r#"<base href="/app/main/"><script type="importmap">{
            "imports":{"pkg/":"/global/","outer":"/global.js","blocked":"/fallback.js"},
            "scopes":{"/app/":{"outer":"./outer.js"},"./":{"pkg/":"/local/","blocked":null}}
        }</script>
        <script type="module">
            import {resolve} from "./lib/external.js";
            const own = import.meta.resolve;
            if (import.meta.url !== "https://modules.test/app/main/" ||
                own("pkg/file") !== "https://modules.test/local/file" ||
                own("outer") !== "https://modules.test/app/main/outer.js" ||
                resolve("../x") !== "https://modules.test/app/main/x")
                throw Error("incorrect module base or scope");
            for (const name of ["blocked", "pkg/../outside", "registered", Symbol()]) {
                try { own(name); } catch (e) { if (e instanceof TypeError) continue; throw e; }
                throw Error("unexpectedly resolved " + String(name));
            }
            globalThis.results = [];
            const blob = URL.createObjectURL(new Blob(["export default 1"], { type: "text/javascript" }));
            for (const name of ["registered", blob]) {
                if (name.startsWith("blob:") && own(name) !== name) throw Error("CSP applied during resolution");
                import(name).then(() => results.push(false), e => results.push(e instanceof TypeError));
            }
        </script>"#,
        "https://modules.test/index.html",
        None,
        Duration::from_secs(2),
        |page| {
            page.set_csp_header("script-src 'self' 'unsafe-inline'")?;
            page.register_module("/app/main/registered", "export default 1")?;
            page.register_module("/app/main/lib/external.js", "export const resolve = import.meta.resolve")
        },
    ).unwrap();
    eval(
        &mut page,
        "if (results.join() !== 'true,true') throw Error(results)",
    )
    .unwrap();
}

#[test]
fn executes_es_modules_import_maps_and_enforces_csp_and_cookies() {
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        r#"<!doctype html>
        <html>
            <head>
                <script type="importmap" nonce="zoom123">
                    {
                        "imports": {
                            "@zoom/util": "https://st1.zoom.us/sdk/util.js"
                        }
                    }
                </script>
                <script>
                    window.untrustedInlineRan = true;
                </script>
                <script nonce="zoom123">
                    window.trustedNonceInlineRan = true;
                </script>
                <script type="module" src="/wc/entry.js" nonce="zoom123"></script>
            </head>
            <body>
                <div id="status"></div>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
        |page| {
            page.set_csp_header(
                "default-src 'self'; script-src 'self' 'nonce-zoom123' https://st1.zoom.us; connect-src 'self' wss://rwc.zoom.us",
            )?;
            page.set_cookie_from_header("zm_cred=secret_token; Secure; HttpOnly; Path=/")?;
            page.set_cookie_from_header("zm_lang=en-US; Secure; Path=/")?;
            page.register_module(
                "https://st1.zoom.us/sdk/util.js",
                "export function formatName(name) { return 'Participant: ' + name.trim(); }",
            )?;
            page.register_module(
                "https://app.zoom.us/wc/entry.js",
                "import { formatName } from '@zoom/util'; window.formattedFromModule = formatName('Alice');",
            )?;
            page.register_virtual_response(
                "https://app.zoom.us/api/meeting/info",
                200,
                r#"{"meetingNumber":"7982110526","status":"waiting"}"#,
            )?;
            Ok(())
        },
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        if (window.untrustedInlineRan) {
            throw Error('Untrusted inline script without nonce must be blocked by CSP');
        }
        if (window.trustedNonceInlineRan !== true) {
            throw Error('Nonce-authorized inline script did not run');
        }
        if (window.formattedFromModule !== 'Participant: Alice') {
            throw Error('Expected ES module + importmap execution, got: ' + window.formattedFromModule);
        }
        if (document.cookie.includes('zm_cred')) {
            throw Error('HttpOnly cookie leaked to document.cookie');
        }
        if (!document.cookie.includes('zm_lang=en-US')) {
            throw Error('Expected non-HttpOnly cookie in document.cookie, got: ' + document.cookie);
        }
        document.cookie = 'zm_theme=dark; Secure; Path=/';

        fetch('/api/meeting/info')
            .then(r => r.json())
            .then(data => { window.meetingNumber = data.meetingNumber; });

        fetch('https://evil.example.com/exfil')
            .then(() => { window.blockedFetchSucceeded = true; })
            .catch(err => { window.blockedFetchError = String(err.message || err); });

        fetch('https://127.0.0.1/private')
            .then(() => { window.loopbackFetchSucceeded = true; })
            .catch(err => { window.loopbackFetchError = String(err.message || err); });

        const ws = new WebSocket('wss://rwc.zoom.us/wc/socket');
        ws.addEventListener('open', () => { window.wsOpened = true; });

        let evilWsBlocked = false;
        try {
            new WebSocket('wss://evil.example.com/socket');
        } catch (e) {
            evilWsBlocked = true;
        }
        if (!evilWsBlocked) {
            throw Error('Expected CSP connect-src to block disallowed WebSocket');
        }
        "#,
    )
    .unwrap();

    page.advance_timers(Duration::from_millis(1), Duration::from_secs(2))
        .unwrap();

    eval(
        &mut page,
        r#"
        if (window.meetingNumber !== '7982110526') {
            throw Error('Expected fetch JSON response, got: ' + window.meetingNumber);
        }
        if (window.blockedFetchSucceeded || !window.blockedFetchError) {
            throw Error('Expected CSP connect-src to reject evil fetch');
        }
        if (window.loopbackFetchSucceeded || !window.loopbackFetchError) {
            throw Error('Expected NetworkPolicy to reject loopback fetch');
        }
        if (window.wsOpened !== true) {
            throw Error('Expected allowed WebSocket to open');
        }
        "#,
    )
    .unwrap();
}

#[test]
fn advances_timers_animation_frames_and_supports_web_platform_apis() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<!doctype html><html><body></body></html>",
        "https://app.zoom.us/wc/7982110526/join",
        None,
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        window.events = [];
        const cancelId = setTimeout(() => window.events.push('cancelled'), 15);
        clearTimeout(cancelId);

        setTimeout((label) => {
            window.events.push(label + '@' + performance.now());
            Promise.resolve().then(() => window.events.push('microtask-after-' + label));
        }, 10, 't10');

        let ticks = 0;
        const intervalId = setInterval(() => {
            ticks += 1;
            window.events.push('interval-' + ticks + '@' + performance.now());
            if (ticks >= 2) clearInterval(intervalId);
        }, 20);

        requestAnimationFrame((ts) => {
            window.events.push('raf@' + ts);
        });

        localStorage.setItem('zoom_name', 'Alice');
        sessionStorage.setItem('zoom_session', 's1');
        const bytes = new TextEncoder().encode('Hi');
        const decoded = new TextDecoder().decode(bytes);
        const params = new URLSearchParams('?pwd=abc&uname=Alice');
        const parsedDoc = new DOMParser().parseFromString('<div class="parsed"><span>OK</span></div>', 'text/html');
        window.webApiSummary = [
            localStorage.getItem('zoom_name'),
            sessionStorage.getItem('zoom_session'),
            decoded,
            params.get('uname'),
            parsedDoc.querySelector('.parsed span').textContent,
        ].join('|');
        "#,
    )
    .unwrap();

    // A delayed host must not make callback ordering depend on wall-clock time.
    std::thread::sleep(Duration::from_millis(60));
    let fired = page
        .advance_timers(Duration::from_millis(50), Duration::from_secs(2))
        .unwrap();
    assert_eq!(fired, 4);

    eval(
        &mut page,
        r#"
        const expected = 't10,microtask-after-t10,raf,interval-1,interval-2';
        if (window.events.map(event => event.split('@')[0]).join(',') !== expected) {
            throw Error('Unexpected timer trace: ' + window.events.join(','));
        }
        let previous = 0;
        for (const [index, due] of [[0, 10], [3, 20], [4, 40]]) {
            const timestamp = Number(window.events[index].split('@')[1]);
            if (!Number.isFinite(timestamp) || timestamp < due || timestamp < previous) {
                throw Error('Invalid callback timestamp: ' + window.events[index]);
            }
            previous = timestamp;
        }
        if (window.events[2] !== 'raf@16') throw Error('Incorrect animation-frame timestamp');
        if (window.webApiSummary !== 'Alice|s1|Hi|Alice|OK') {
            throw Error('Unexpected webApiSummary: ' + window.webApiSummary);
        }
        "#,
    )
    .unwrap();
}

#[test]
fn exposes_computed_styles_bounding_rects_hit_testing_and_snapshot_to_page_runtime() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
            <head>
                <style>
                    body { margin: 0; padding: 0; }
                    #join-panel { display: flex; flex-direction: row; gap: 10px; padding: 8px; }
                    #input-for-name { width: 200px; height: 36px; }
                    #join-btn { width: 110px; height: 36px; background-color: rgb(11, 92, 255); }
                </style>
            </head>
            <body>
                <div id="join-panel">
                    <input id="input-for-name" placeholder="Your Name" value="Alice">
                    <button id="join-btn">Join</button>
                </div>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        const btn = document.querySelector('#join-btn');
        const cs = getComputedStyle(btn);
        if (cs.backgroundColor !== 'rgb(11, 92, 255)') {
            throw Error('Unexpected backgroundColor: ' + cs.backgroundColor);
        }
        const rect = btn.getBoundingClientRect();
        // Input width is 200px of content plus 16px horizontal padding.
        if (rect.width !== 110 || rect.height !== 36 || rect.x !== 234) {
            throw Error('Unexpected rect: ' + JSON.stringify(rect));
        }
        const hit = document.elementFromPoint(rect.x + 10, rect.y + 10);
        if (hit !== btn) {
            throw Error('Expected document.elementFromPoint to return canonical #join-btn');
        }
        "#,
    )
    .unwrap();

    let snapshot = page.snapshot().unwrap();
    let tree_str = snapshot.format_tree();
    assert!(tree_str.contains("textbox \"Your Name\" [@e1] value=\"Alice\""));
    assert!(tree_str.contains("button \"Join\" [@e2]"));
}

#[test]
fn text_content_uses_the_children_and_observers_present_after_coercion() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        "<body>",
        "https://example.test/",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut page,
        r#"
        const el = document.createElement('script');
        const observer = new MutationObserver(() => {});
        let old;
        el.textContent = {toString() {
            old = el.appendChild(document.createTextNode('old'));
            observer.observe(el, {childList: true});
            return 'new';
        }};
        const records = observer.takeRecords();
        if (records.length !== 1 || records[0].removedNodes[0] !== old ||
            records[0].addedNodes[0] !== el.firstChild || el.textContent !== 'new')
            throw Error('Wrong child list after conversion');
    "#,
    )
    .unwrap();
}

#[test]
fn supports_mutation_observer_microtasks_and_range_selection_apis() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
            <body>
                <div id="root" data-stage="init"><span id="child">Hello Zoom</span></div>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        const root = document.querySelector('#root');
        window.mutationSummary = [];
        const observer = new MutationObserver((records) => {
            for (const rec of records) {
                window.mutationSummary.push(
                    rec.type + ':' + (rec.attributeName || '') + ':' + (rec.oldValue || '') + ':' + rec.addedNodes.length
                );
            }
        });
        observer.observe(root, {
            attributes: true,
            attributeOldValue: true,
            childList: true,
            subtree: true
        });

        root.setAttribute('data-stage', 'joined');
        const badge = document.createElement('em');
        badge.textContent = 'Live';
        root.appendChild(badge);

        const range = document.createRange();
        range.selectNodeContents(root);
        const sel = window.getSelection();
        sel.removeAllRanges();
        sel.addRange(range);
        window.selectedText = sel.toString();
        "#,
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        if (window.mutationSummary.join('|') !== 'attributes:data-stage:init:0|childList:::1') {
            throw Error('Unexpected mutationSummary: ' + window.mutationSummary.join('|'));
        }
        if (window.selectedText !== 'Hello ZoomLive') {
            throw Error('Unexpected selectedText: ' + window.selectedText);
        }
        "#,
    )
    .unwrap();
}

#[test]
fn editing_commands_replace_the_focused_selection_and_fire_input_once() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<textarea>abc</textarea><input readonly value=abc>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const t = document.querySelector('textarea');
        const i = document.querySelector('input');
        const run = (name, arg) => document.execCommand(name, false, arg);
        const events = [];
        t.onbeforeinput = () => events.push('beforeinput');
        t.oninput = e => events.push([e.inputType, e.data, e.isTrusted,
            e.bubbles, e.dataTransfer, run('insertText','recursive')]);
        t.focus();
        t.setSelectionRange(1,2);
        if (!document.queryCommandSupported('InsertHTML') || !document.queryCommandEnabled('InsertHTML') ||
            !run('InsertHTML','<b>A&amp;B</b><br>C<script>throw Error(42)</script>') ||
            t.value !== 'aA&B\nCc' || t.selectionStart !== 6 || t.selectionEnd !== 6)
            throw Error('HTML replacement: '+t.value);
        if (events.length !== 1 || JSON.stringify(events[0]) !== JSON.stringify(['insertText','A&B\nC',true,true,null,false]))
            throw Error('input events: '+JSON.stringify(events));
        if (!run('selectAll') || !run('insertText','😀x') || !run('delete') || !run('delete') || t.value !== '')
            throw Error('backward deletion');
        t.value = '😀x'; t.setSelectionRange(0,0);
        if (!run('forwardDelete') || t.value !== 'x' || !run('insertLineBreak') || t.value !== '\nx')
            throw Error('forward deletion or line break');
        const wide = 'λ😀\0é'.repeat(100);
        t.value = wide;
        if (t.value !== wide || t.selectionStart !== wide.length) throw Error('Unicode value or caret');
        i.focus();
        if (run('insertText','X') || document.queryCommandEnabled('insertText') || i.value !== 'abc')
            throw Error('readonly command');
        if (run('unsupported') || document.queryCommandSupported('unsupported')) throw Error('unsupported command');
    "#, "editing.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn validates_html5_form_constraints_validity_state_and_invalid_events() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
            <body>
                <form id="join-form">
                    <input id="input-for-name" required minlength="3" value="">
                    <input id="email-input" type="email" value="not-an-email">
                </form>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        const form = document.querySelector('#join-form');
        const nameInput = document.querySelector('#input-for-name');
        const emailInput = document.querySelector('#email-input');
        let invalidCount = 0;
        nameInput.addEventListener('invalid', () => { invalidCount += 1; });
        emailInput.addEventListener('invalid', () => { invalidCount += 1; });

        if (!nameInput.validity.valueMissing || nameInput.validity.valid) {
            throw Error('Expected valueMissing on empty required #input-for-name');
        }
        if (!emailInput.validity.typeMismatch || emailInput.validity.valid) {
            throw Error('Expected typeMismatch on invalid email');
        }
        if (form.checkValidity() !== false || invalidCount !== 2) {
            throw Error('Expected form.checkValidity() to fail and fire 2 invalid events, got ' + invalidCount);
        }

        nameInput.value = 'Al';
        if (nameInput.validity.tooShort) {
            throw Error('Script assignment must not trigger minlength');
        }

        nameInput.value = 'Alice';
        emailInput.value = 'alice@quora.com';
        if (!form.checkValidity()) {
            throw Error('Expected form.checkValidity() to pass once inputs are valid');
        }

        const dateInput = document.createElement('input');
        dateInput.setAttribute('type', 'date');
        dateInput.setAttribute('min', '2026-09-01');
        dateInput.setAttribute('max', '2026-09-30');
        dateInput.setAttribute('step', '7');
        dateInput.value = '2026-08-31';
        if (!dateInput.validity.rangeUnderflow) {
            throw Error('Expected rangeUnderflow for 2026-08-31 < 2026-09-01');
        }
        dateInput.value = '2026-09-03';
        if (!dateInput.validity.stepMismatch) {
            throw Error('Expected stepMismatch for 2026-09-03 with base 2026-09-01 step 7');
        }
        dateInput.value = '2026-09-08';
        if (!dateInput.validity.valid) {
            throw Error('Expected valid for 2026-09-08 (2026-09-01 + 7 days)');
        }

        const numInput = document.createElement('input');
        numInput.setAttribute('type', 'number');
        numInput.setAttribute('min', '10');
        numInput.setAttribute('step', '5');
        numInput.value = '12';
        if (!numInput.validity.stepMismatch) {
            throw Error('Expected stepMismatch for 12 with min=10 step=5');
        }
        numInput.value = '10';
        numInput.stepUp(2);
        if (numInput.value !== '20' || !numInput.validity.valid) {
            throw Error('Expected stepUp(2) from 10 with step=5 to yield 20');
        }
        "#,
    )
    .unwrap();
}

#[test]
fn supports_canvas_2d_details_toggle_dialog_modal_css_supports_matchmedia_and_webauthn() {
    use agent_browser_layout::render_page_to_framebuffer;

    let mut page = PageRuntime::load_html(
        default_limits(),
        r##"<!doctype html>
        <html>
            <head>
                <style>
                    body { margin: 0; padding: 0; }
                    #video-canvas { display: block; width: 80px; height: 60px; }
                </style>
            </head>
            <body>
                <canvas id="video-canvas" width="80" height="60"></canvas>
                <details id="audio-details">
                    <summary id="audio-summary">Advanced Audio</summary>
                    <div id="audio-body">Opus 48kHz</div>
                </details>
                <dialog id="passkey-dialog">Passkey Prompt</dialog>
            </body>
        </html>"##,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        // 1. Canvas 2D context pixel buffer & rasterization
        const canvas = document.querySelector('#video-canvas');
        const ctx = canvas.getContext('2d');
        ctx.fillStyle = '#00ff00';
        ctx.fillRect(10, 10, 30, 30);
        const px = ctx.getImageData(15, 15, 1, 1).data;
        if (px[0] !== 0 || px[1] !== 255 || px[2] !== 0 || px[3] !== 255) {
            throw Error('Unexpected canvas pixel: ' + Array.from(px).join(','));
        }

        // 2. <details> / <summary> toggle
        let toggleFired = 0;
        const details = document.querySelector('#audio-details');
        const summary = document.querySelector('#audio-summary');
        details.addEventListener('toggle', () => { toggleFired += 1; });
        summary.click();
        if (!details.open || toggleFired !== 1) {
            throw Error('Expected details.open=true and toggleFired=1');
        }

        // 3. <dialog> showModal() & close(returnValue)
        const dialog = document.querySelector('#passkey-dialog');
        dialog.showModal();
        if (!dialog.open) throw Error('Expected dialog.open after showModal()');
        dialog.close('confirmed');
        if (dialog.open || dialog.returnValue !== 'confirmed') {
            throw Error('Expected dialog closed with returnValue=confirmed');
        }

        // 4. CSS.supports & window.matchMedia
        if (!CSS.supports('display', 'grid') || !window.matchMedia('(min-width: 800px)').matches) {
            throw Error('Expected CSS.supports and matchMedia(min-width: 800px) to succeed');
        }

        // 5. WebAuthn navigator.credentials.create
        navigator.credentials.create({ publicKey: { rp: { id: 'app.zoom.us' } } }).then((cred) => {
            window.createdCredentialId = cred.id;
        }, error => { window.credentialError = error.name; });
        "#,
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        if (window.createdCredentialId !== undefined || window.credentialError !== 'TypeError') {
            throw Error('Invalid credential options must not fabricate a credential');
        }
        "#,
    )
    .unwrap();

    // Verify the <canvas> fillRect is rendered onto the Rust Framebuffer
    let layout = page.layout_tree().unwrap();
    let fb = page
        .with_tree(|tree| render_page_to_framebuffer(tree, &layout))
        .unwrap();
    assert_eq!(fb.get_pixel(20, 20), Some([0, 255, 0, 255]));
}

#[test]
fn supports_history_push_replace_popstate_scrolling_contenteditable_and_inert_controls() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
            <body>
                <div id="rich-chat" contenteditable="true">Initial note</div>
                <div id="inert-zone" inert>
                    <button id="inert-btn">Should not click</button>
                    <div id="inert-editable" contenteditable="true">Locked</div>
                </div>
                <div id="scroll-pane" style="width: 200px; height: 100px;">Scrollable</div>
            </body>
        </html>"#,
        // Local DOM/history semantics; live-site navigation policy is tested separately.
        "https://app.zoom.test/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        const chat = document.querySelector('#rich-chat');
        const inertBtn = document.querySelector('#inert-btn');
        const inertEd = document.querySelector('#inert-editable');
        const pane = document.querySelector('#scroll-pane');

        if (!chat.isContentEditable || chat.contentEditable !== 'true') {
            throw Error('Expected #rich-chat to be contentEditable');
        }
        if (inertEd.isContentEditable || !inertBtn.disabled) {
            throw Error('Expected [inert] subtree to disable editing and controls');
        }

        // Scroll APIs
        window.scrollTo(12, 48);
        window.scrollBy({ left: 8, top: 12 });
        pane.scrollTo({ left: 5, top: 25 });
        pane.scrollBy(5, 10);
        if (window.scrollX !== 20 || window.scrollY !== 60 || pane.scrollLeft !== 10 || pane.scrollTop !== 35) {
            throw Error('Unexpected scroll coordinates');
        }

        // History API + popstate
        let poppedState = null;
        window.addEventListener('popstate', (e) => {
            poppedState = e.state;
        });
        history.pushState({ step: 1 }, 'Step 1', '/wc/7982110526/active?tab=chat#msg');
        if (location.pathname !== '/wc/7982110526/active' || location.search !== '?tab=chat' || location.hash !== '#msg') {
            throw Error('Unexpected location after pushState: ' + location.href);
        }
        history.pushState({ step: 2 }, 'Step 2', '/wc/7982110526/roster');
        history.back();
        if (!poppedState || poppedState.step !== 1 || location.pathname !== '/wc/7982110526/active') {
            throw Error('Expected popstate to restore step 1 and URL');
        }
        "#,
    )
    .unwrap();

    // Verify PageRuntime::set_input_value updates contenteditable element textContent
    let chat_id = page.query_selector("#rich-chat").unwrap().unwrap();
    page.set_input_value(
        chat_id,
        "Updated meeting transcript",
        Duration::from_secs(2),
    )
    .unwrap();
    let text = page
        .with_tree(|t| t.text_content(chat_id))
        .unwrap()
        .unwrap();
    assert_eq!(text, "Updated meeting transcript");
}

#[test]
fn supports_xhr_abort_controller_blob_worker_urls_performance_marks_and_idle_callbacks() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html><html><body><div id="status">init</div></body></html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .unwrap();

    page.register_virtual_response(
        "https://app.zoom.us/api/v1/meeting/config",
        200,
        r#"{"codec":"opus","sampleRate":48000}"#,
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        // 1. XMLHttpRequest
        const xhr = new XMLHttpRequest();
        xhr.responseType = 'json';
        xhr.open('GET', '/api/v1/meeting/config');
        xhr.send();
        if (xhr.readyState!==1 || xhr.status!==0 || xhr.response!==null) throw Error('XHR finished inline');
        xhr.onload=()=>{ window.xhrCodec=xhr.response.codec; };

        // 2. AbortController & AbortSignal with fetch
        const ctrl = new AbortController();
        ctrl.abort('cancelled_by_agent');
        let fetchRejected = false;
        fetch('/api/v1/meeting/config', { signal: ctrl.signal }).catch(() => {
            fetchRejected = true;
        });

        // 3. Blob + URL.createObjectURL + Worker
        const workerBlob = new Blob(['self.onmessage = (e) => self.postMessage(e.data);'], { type: 'application/javascript' });
        const blobUrl = URL.createObjectURL(workerBlob);
        const w = new Worker(blobUrl);
        window.workerAck = false;
        w.onmessage = (ev) => {
            if (ev.data.frame === 1 && !('ack' in ev.data)) window.workerAck = true;
        };
        w.postMessage({ frame: 1 });
        URL.revokeObjectURL(blobUrl);

        // 4. Performance User Timing + requestIdleCallback
        performance.mark('zoom-join-start');
        performance.mark('zoom-join-end');
        const m = performance.measure('zoom-join-latency', 'zoom-join-start', 'zoom-join-end');
        if (performance.getEntriesByType('mark').length !== 2 || m.entryType !== 'measure') {
            throw Error('Expected performance marks and measure');
        }
        window.idleFired = false;
        requestIdleCallback((deadline) => {
            if (deadline.timeRemaining() > 0) window.idleFired = true;
        });
        "#,
    )
    .unwrap();

    page.advance_timers(Duration::from_millis(20), Duration::from_secs(2))
        .unwrap();

    eval(
        &mut page,
        r#"
        if (window.xhrCodec!=='opus') throw Error('Missing async JSON response');
        if (!window.workerAck || !window.idleFired) {
            throw Error('Expected blob Worker message ack and requestIdleCallback to fire');
        }
        "#,
    )
    .unwrap();
}

#[test]
fn revoked_blob_requests_keep_their_bytes_and_use_current_headers() {
    let mut page =
        PageRuntime::from_html(default_limits(), "", "https://blob.test/", None).unwrap();
    eval(
        &mut page,
        r#"
        const url = URL.createObjectURL(new Blob([Uint8Array.of(0, 128, 255, 42)]));
        const req = new Request(url + '#data', {headers: {range: 'bytes=0-0'}});
        const x = new XMLHttpRequest();
        x.open('GET', url, false);
        URL.revokeObjectURL(url);
        let tail;
        fetch(req.clone(), {headers: {range: 'bytes=1-2'}}).then(async r => {
            tail = r.status + ':' + new Uint8Array(await r.arrayBuffer()).join();
        });
        x.setRequestHeader('Range','bytes=3-3');
        x.send();
        if (x.status !== 206 || x.responseText !== '*') throw Error('Lost retained range');
        x.open('GET', url, false);
        try { x.send(); throw Error('Reopened XHR reused revoked Blob'); }
        catch (e) { if (e.name !== 'NetworkError') throw e; }
    "#,
    )
    .unwrap();
    eval(&mut page, "if (tail !== '206:128,255') throw Error(tail)").unwrap();
}

#[test]
fn blob_url_ranges_preserve_binary_bytes_and_reject_empty_ranges() {
    let mut page =
        PageRuntime::from_html(default_limits(), "", "https://blob.test/", None).unwrap();
    eval(&mut page, r#"
        const bytes = new Uint8Array(65536);
        bytes.set([0, 128, 255], 65533);
        const url = URL.createObjectURL(new Blob([bytes], {type: 'IMAGE/PNG'}));
        const xhr = new XMLHttpRequest();
        let tail;
        fetch(url, {headers:[['Range','bytes=65533-999999999999999999999999']]}).then(async r => {
            tail = r.headers.get('content-type') + ':' + new Uint8Array(await r.arrayBuffer()).join();
        });
        xhr.open('GET', url, false);
        xhr.setRequestHeader('Range','bytes=-999999');
        xhr.send();
        if (xhr.getResponseHeader('content-range') !== 'bytes 0-65535/65536') throw Error('Incorrect suffix');
        xhr.open('GET', url, false);
        xhr.setRequestHeader('Range','bytes=-0');
        try { xhr.send(); throw Error('Accepted empty range'); }
        catch (e) { if (e.name !== 'NetworkError') throw e; }
        URL.revokeObjectURL(url);
    "#).unwrap();
    eval(
        &mut page,
        "if (tail !== 'image/png:0,128,255') throw Error(tail)",
    )
    .unwrap();
}

#[test]
fn xhr_binary_responses_and_reopened_requests_keep_their_own_state() {
    let mut page = PageRuntime::from_html(default_limits(), "", "https://xhr.test/", None).unwrap();
    eval(
        &mut page,
        r#"
        const xhr=new XMLHttpRequest(), received=[];
        xhr.open('GET','data:,stale'); xhr.send();
        xhr.open('GET','data:application/octet-stream;base64,AP+A'); xhr.responseType='blob';
        xhr.send();
        xhr.onload=async () => {
            const blob=xhr.response;
            if (blob!==xhr.response || blob.type!=='application/octet-stream') return;
            received.push(...new Uint8Array(await blob.arrayBuffer()));
        };
        const sync=new XMLHttpRequest();
        sync.open('GET','data:,ok',false); sync.send();
        if (sync.readyState!==4 || sync.responseText!=='ok') throw Error('Sync response missing');
        sync.open('GET','data:text/plain;charset=windows-1252,%80',false);
        sync.overrideMimeType('text/html'); sync.send();
        if (sync.response!=='€') throw Error('ignored original charset');
        sync.open('GET','data:text/plain;charset=utf-8,%C3%A9',false);
        sync.overrideMimeType('text/plain; charset="windows-1252"'); sync.send();
        if (sync.responseText!=='Ã©' || sync.getResponseHeader('Content-Type')!=='text/plain;charset=utf-8')
            throw Error('override changed header or lost original bytes');
        sync.open('GET','data:,%FF%FE%41%00',false); sync.send();
        if (sync.response!=='A') throw Error('BOM did not override charset');
        sync.open('GET','data:,%80',false); sync.send();
        if (sync.response!=='€') throw Error('open reset MIME override');
        let rejected=false;
        try { sync.overrideMimeType('text/html'); } catch(e) { rejected=e.name==='InvalidStateError'; }
        if (!rejected) throw Error('accepted override at DONE');
        sync.open('GET','data:,%80'); sync.responseType='blob'; sync.send();
    "#,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), Duration::from_secs(2))
        .unwrap();
    eval(
        &mut page,
        "if (sync.response.type!=='text/plain;charset=windows-1252') throw Error('incorrect Blob MIME'); if (received.join()!=='0,255,128') throw Error('Incorrect response: '+received)",
    )
    .unwrap();

    let mut restricted = PageRuntime::load_html(
        default_limits(),
        r#"<meta http-equiv="Content-Security-Policy" content="connect-src 'self'">"#,
        "https://xhr.test/",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut restricted,
        r#"
        const x=new XMLHttpRequest(); x.open('GET','data:,blocked',false);
        let denied=false; try { x.send(); } catch(e) { denied=e.name==='NetworkError'; }
        if (!denied || x.status!==0) throw Error('Expected connect-src to block data URL');
    "#,
    )
    .unwrap();
}

#[test]
fn html_image_element_intrinsic_dimensions_and_canvas_draw_image_work() {
    let html = r#"<!doctype html>
    <html><body>
      <img id="red-dot" src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==">
      <canvas id="stage" width="10" height="10"></canvas>
    </body></html>"#;
    let mut page = PageRuntime::load_html(
        default_limits(),
        html,
        "https://example.com/",
        None,
        Duration::from_secs(2),
    )
    .expect("load html");

    let out = page
        .evaluate_to_string(
            r#"(() => {
                const img = document.getElementById('red-dot');
                const c = document.getElementById('stage');
                const ctx = c.getContext('2d');
                ctx.drawImage(img, 0, 0, 4, 4);
                const px = ctx.getImageData(2, 2, 1, 1).data;
                const dynImg = new Image(64, 32);
                return JSON.stringify({
                    nw: img.naturalWidth,
                    nh: img.naturalHeight,
                    complete: img.complete,
                    r: px[0],
                    g: px[1],
                    b: px[2],
                    a: px[3],
                    dynW: dynImg.width,
                    dynH: dynImg.height,
                });
            })()"#,
            "img_canvas.js",
            Duration::from_secs(2),
        )
        .expect("eval img canvas");
    assert_eq!(
        out,
        r#"{"nw":1,"nh":1,"complete":true,"r":255,"g":0,"b":0,"a":127,"dynW":64,"dynH":32}"#
    );
}

#[test]
fn css_style_declaration_stylesheets_resize_intersection_observers_clipboard_and_fullscreen_work() {
    let html = r#"<!doctype html>
    <html><head><style>.box { width: 100px; height: 50px; }</style></head>
    <body><div id="target" class="box">Tile</div></body></html>"#;
    let mut page = PageRuntime::load_html(
        default_limits(),
        html,
        "https://example.com/",
        None,
        Duration::from_secs(2),
    )
    .expect("load html");

    page.evaluate(
        r#"(() => {
            const el = document.getElementById('target');
            el.style.width = '240px';
            el.style.setProperty('--tile-bg', 'rgb(11, 92, 255)');
            el.style.backgroundColor = 'var(--tile-bg)';

            document.styleSheets[0].insertRule('#target { height: 90px; }', 1);

            let resizeObserved = 0;
            let intersectRatio = 0;
            const ro = new ResizeObserver((entries) => {
                resizeObserved = entries[0].contentRect.width;
            });
            ro.observe(el);

            const io = new IntersectionObserver((entries) => {
                intersectRatio = entries[0].intersectionRatio;
            });
            io.observe(el);

            const xml = new XMLSerializer().serializeToString(el);
            const svgDoc = new DOMParser().parseFromString('<svg viewBox="0 0 10 10"><circle r="5"/></svg>', 'image/svg+xml');
            let clipVal = '';
            navigator.clipboard.writeText('meeting-id-7982110526');
            navigator.clipboard.readText().then(t => { clipVal = t; });
            el.requestFullscreen();
            const fsTag = document.fullscreenElement ? document.fullscreenElement.id : '';
            document.exitFullscreen();

            Promise.resolve().then(() => {
                globalThis.__obsResult = JSON.stringify({
                    computedW: getComputedStyle(el).width,
                    computedH: getComputedStyle(el).height,
                    computedBg: getComputedStyle(el).backgroundColor,
                    resizeW: resizeObserved,
                    intersectRatio,
                    hasXml: xml.includes('id="target"'),
                    svgRoot: svgDoc.documentElement.tagName.toLowerCase(),
                    clipVal,
                    fsTag,
                    fsAfterExit: document.fullscreenElement,
                    vis: document.visibilityState,
                });
            });
        })()"#,
        "observers_cssom.js",
        Duration::from_secs(2),
    )
    .expect("eval observers");
    let out = page
        .evaluate_to_string(
            "globalThis.__obsResult",
            "read_obs.js",
            Duration::from_secs(2),
        )
        .expect("read obs");
    assert_eq!(
        out,
        r#"{"computedW":"240px","computedH":"90px","computedBg":"rgb(11, 92, 255)","resizeW":240,"intersectRatio":1,"hasXml":true,"svgRoot":"svg","clipVal":"meeting-id-7982110526","fsTag":"target","fsAfterExit":null,"vis":"visible"}"#
    );
}

#[test]
fn web_crypto_subtle_indexeddb_and_webrtc_peer_connection_audio_bridge_work() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        "<!doctype html><html><body></body></html>",
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .expect("load html");

    page.evaluate(
        r#"(() => {
            globalThis.__testState = {
                uuidLen: crypto.randomUUID().length,
                randLen: crypto.getRandomValues(new Uint8Array(4)).length,
                shaPrefix: '',
                hmacVerified: false,
                idbHost: null,
                pcState: '',
                dcMsg: '',
                remoteTrackId: '',
            };
            crypto.subtle.digest('SHA-256', 'abc').then(buf => {
                globalThis.__testState.shaPrefix = Array.from(new Uint8Array(buf)).map(b => b.toString(16).padStart(2, '0')).join('').slice(0, 16);
            });
            crypto.subtle.importKey('raw', 'zoom-secret', { name: 'HMAC', hash: 'SHA-256' }, false, ['sign', 'verify'])
                .then(k => crypto.subtle.sign('HMAC', k, '7982110526').then(sig => crypto.subtle.verify('HMAC', k, sig, '7982110526')))
                .then(ok => { globalThis.__testState.hmacVerified = ok; });

            const openReq = indexedDB.open('zoom-cache', 1);
            openReq.onupgradeneeded = () => {
                openReq.result.createObjectStore('meetings', { keyPath: 'id' });
            };
            openReq.onsuccess = () => {
                const db = openReq.result;
                const tx = db.transaction('meetings', 'readwrite');
                const store = tx.objectStore('meetings');
                store.put({ id: '7982110526', host: 'Quora' });
                const getReq = store.get('7982110526');
                getReq.onsuccess = () => {
                    globalThis.__testState.idbHost = getReq.result ? getReq.result.host : null;
                };
            };

            const pc = new RTCPeerConnection();
            pc.ontrack = (ev) => {
                globalThis.__testState.remoteTrackId = ev.track.id;
            };
            const dc = pc.createDataChannel('zoom-control');
            dc.send('hello-zoom');
            globalThis.__testState.dcMsg = dc.sentMessages[0];
            pc.createOffer()
                .then(offer => pc.setLocalDescription(offer))
                .then(() => pc.setRemoteDescription({ type: 'answer', sdp: 'v=0\r\n' }))
                .then(() => {
                    globalThis.__testState.pcState = pc.connectionState;
                    pc.receiveRemoteAudioTrack('rtc-speaker-1', 'Dr. Smith', [0.25, -0.25, 0.3, -0.3], 16000, 100);
                });
        })()"#,
        "crypto_idb_rtc.js",
        Duration::from_secs(2),
    )
    .expect("eval crypto_idb_rtc");

    let out = page
        .evaluate_to_string(
            "JSON.stringify(globalThis.__testState)",
            "read.js",
            Duration::from_secs(2),
        )
        .expect("read");
    assert_eq!(
        out,
        r#"{"uuidLen":36,"randLen":4,"shaPrefix":"ba7816bf8f01cfea","hmacVerified":true,"idbHost":"Quora","pcState":"connected","dcMsg":"hello-zoom","remoteTrackId":"remote-audio-rtc-speaker-1"}"#
    );

    let stats = page
        .with_audio_hub(|hub| hub.participant_stats())
        .expect("audio stats");
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].user_id, "rtc-speaker-1");
    assert_eq!(stats[0].display_name, "Dr. Smith");
}

#[test]
fn shadow_dom_custom_elements_and_media_recorder_wav_export_work() {
    let html = r#"<!doctype html>
    <html><body>
      <zoom-speaker-tile id="tile" speaker="Alice"><span slot="title">Lead Architect</span></zoom-speaker-tile>
    </body></html>"#;
    let mut page = PageRuntime::load_html(
        default_limits(),
        html,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .expect("load html");

    page.evaluate(
        r#"(() => {
            class ZoomSpeakerTile {
                static get observedAttributes() { return ['speaker']; }
                connectedCallback() {
                    this._connected = true;
                    const sr = this.attachShadow({ mode: 'open' });
                    sr.innerHTML = '<div class="header"><slot name="title"></slot></div>';
                }
                attributeChangedCallback(name, _oldVal, newVal) {
                    this._speakerAttr = `${name}=${newVal}`;
                }
            }
            customElements.define('zoom-speaker-tile', ZoomSpeakerTile);

            const tile = document.getElementById('tile');
            const slotEl = tile.shadowRoot.querySelector('slot');
            const assigned = slotEl.assignedElements();

            // Push participant audio and record via MediaRecorder
            __zoomPushParticipantPcm('u-1', 'Alice', [0.4, -0.4, 0.3, -0.3], 16000);
            let wavSize = 0;
            let wavHeader = '';
            const rec = new MediaRecorder(null, { mimeType: 'audio/wav' });
            rec.ondataavailable = (ev) => {
                wavSize = ev.data.size;
                const b = ev.data._bytes;
                wavHeader = String.fromCharCode(b[0], b[1], b[2], b[3]);
            };
            rec.start();
            rec.stop();

            globalThis.__wcAndMedia = JSON.stringify({
                connected: Boolean(tile._connected),
                speakerAttr: tile._speakerAttr,
                hasShadow: Boolean(tile.shadowRoot),
                slottedText: assigned.length === 1 ? assigned[0].textContent : '',
                supported: MediaRecorder.isTypeSupported('audio/wav'),
                wavHeader,
                wavValid: wavSize > 44,
            });
        })()"#,
        "wc_media.js",
        Duration::from_secs(2),
    )
    .expect("eval wc_media");

    let out = page
        .evaluate_to_string("globalThis.__wcAndMedia", "read.js", Duration::from_secs(2))
        .expect("read");
    assert_eq!(
        out,
        r#"{"connected":true,"speakerAttr":"speaker=Alice","hasShadow":true,"slottedText":"Lead Architect","supported":true,"wavHeader":"RIFF","wavValid":true}"#
    );
}

#[test]
fn supports_webgl2_yuv420p_rasterization_gzip_streams_and_audio_worklet_node() {
    use agent_browser_layout::render_page_to_framebuffer;

    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
            <head>
                <style>
                    body { margin: 0; padding: 0; }
                    #gl-stage { display: block; width: 64px; height: 36px; }
                    #copy-2d { display: block; width: 64px; height: 36px; }
                </style>
            </head>
            <body>
                <canvas id="gl-stage" width="64" height="36"></canvas>
                <canvas id="copy-2d" width="64" height="36"></canvas>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        None,
        Duration::from_secs(2),
    )
    .expect("load html");

    let out = page
        .evaluate_to_string(
            r#"(() => {
                // 1. WebGL2 YUV420p shader pipeline -> native Rust BT.709 RGBA + 2D drawImage
                const glCanvas = document.getElementById('gl-stage');
                const gl = glCanvas.getContext('webgl2');
                if (!(gl instanceof WebGL2RenderingContext)) {
                    throw new Error('Expected WebGL2RenderingContext instance');
                }
                const texY = gl.createTexture();
                const texU = gl.createTexture();
                const texV = gl.createTexture();
                gl.activeTexture(gl.TEXTURE0);
                gl.bindTexture(gl.TEXTURE_2D, texY);
                gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 64, 36, gl.R8, gl.UNSIGNED_BYTE, new Uint8Array(64 * 36).fill(180));
                gl.activeTexture(gl.TEXTURE1);
                gl.bindTexture(gl.TEXTURE_2D, texU);
                gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 32, 18, gl.R8, gl.UNSIGNED_BYTE, new Uint8Array(32 * 18).fill(90));
                gl.activeTexture(gl.TEXTURE2);
                gl.bindTexture(gl.TEXTURE_2D, texV);
                gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 32, 18, gl.R8, gl.UNSIGNED_BYTE, new Uint8Array(32 * 18).fill(170));
                gl.viewport(0, 0, 64, 36);
                gl.drawArrays(gl.TRIANGLES, 0, 6);

                const readBuf = new Uint8Array(4);
                gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, readBuf);

                // Copy WebGL2 canvas onto 2D canvas
                const c2d = document.getElementById('copy-2d');
                const ctx2d = c2d.getContext('2d');
                ctx2d.drawImage(glCanvas, 0, 0, 64, 36);
                const px2d = ctx2d.getImageData(10, 10, 1, 1).data;

                // 2. Native Rust CompressionStream & DecompressionStream (gzip)
                const plainBytes = new TextEncoder().encode(JSON.stringify({ evt: 4098, mid: "7982110526", role: "guest" }));
                const cs = new CompressionStream('gzip');
                const gzBytes = cs.compressSync(plainBytes);
                const ds = new DecompressionStream('gzip');
                const restoredText = new TextDecoder().decode(ds.decompressSync(gzBytes));

                // 3. AudioWorkletNode -> ParticipantAudioHub
                const audioCtx = new AudioContext();
                audioCtx.audioWorklet.addModule('zoom-audio-processor.js');
                const worklet = new AudioWorkletNode(audioCtx, 'zoom-audio-processor');
                worklet.port.postMessage({
                    userId: 'rwg-speaker-1',
                    displayName: 'Agent Notetaker',
                    pcmSamples: [0.25, -0.25, 0.4, -0.4, 0.1, -0.1, 0.3, -0.3],
                    sampleRate: 48000,
                    timestampMs: 1200,
                    transcript: 'WebGL2 + AudioWorklet verified'
                });

                return JSON.stringify({
                    glR: readBuf[0],
                    glG: readBuf[1],
                    glB: readBuf[2],
                    glPixel: Array.from(readBuf),
                    copyMatch: px2d[0] === readBuf[0] && px2d[1] === readBuf[1] && px2d[2] === readBuf[2],
                    restored: JSON.parse(restoredText).mid,
                    opsAttr: glCanvas.getAttribute('data-canvas-ops'),
                });
            })()"#,
            "webgl2_gzip_worklet.js",
            Duration::from_secs(2),
        )
        .expect("eval webgl2_gzip_worklet");

    assert!(out.contains(r#""copyMatch":true"#), "out={out}");
    assert!(out.contains(r#""restored":"7982110526""#), "out={out}");
    assert!(out.contains("webglQuad|0|0|64|36|rgb("), "out={out}");

    // Verify the WebGL2 <canvas> is rasterized directly into the Rust Framebuffer
    let layout = page.layout_tree().expect("layout tree");
    let fb = page
        .with_tree(|tree| render_page_to_framebuffer(tree, &layout))
        .expect("framebuffer");
    let center_px = fb.get_pixel(20, 18).expect("pixel at (20, 18)");
    assert_ne!(
        center_px,
        [255, 255, 255, 255],
        "WebGL2 quad should paint non-white BT.709 video pixel"
    );
    let border_px = fb.get_pixel(0, 0).expect("border pixel at (0, 0)");
    assert_eq!(border_px, center_px, "Edges must contain the WebGL pixels");
    assert!(
        out.contains(&format!(
            "\"glPixel\":[{},{},{},{}]",
            border_px[0], border_px[1], border_px[2], border_px[3]
        )),
        "Page paint must match WebGL readback: {out}"
    );
    assert_eq!(
        fb.get_pixel(20, 54),
        Some(center_px),
        "2D copy must paint the same pixels"
    );
}

#[test]
fn supports_html5_form_attribute_password_masking_and_xhr_post_headers() {
    let page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
            <body>
                <form id="external-login-form" action="/api/auth" method="post">
                    <input id="user-email" name="email" type="email" value="alice@example.org" />
                    <input id="user-pass" name="password" type="password" value="s3cr3tPass!" />
                </form>
                <div class="footer-actions">
                    <button id="detached-submit" type="submit" form="external-login-form" name="intent" value="login">Sign In</button>
                </div>
            </body>
        </html>"#,
        "https://app.example.org/login",
        None,
        Duration::from_secs(2),
    )
    .expect("load_html");

    let snap = page.snapshot().expect("snapshot");
    let ax_text = snap.format_tree();
    assert!(
        ax_text.contains("***") && !ax_text.contains("s3cr3tPass!"),
        "Password value must be masked with *** in accessibility snapshot: {ax_text}"
    );

    let submit_node = page
        .with_tree(|tree| {
            agent_browser_dom::DocumentQueries::get_element_by_id(
                tree,
                tree.root(),
                "detached-submit",
            )
            .unwrap()
            .unwrap()
        })
        .expect("submit_node");

    let submission = page
        .with_tree(|tree| agent_browser_page_runtime::serialize_form(tree, submit_node))
        .expect("with_tree")
        .expect("serialize_form via HTML5 form='external-login-form'");
    assert_eq!(submission.action, "/api/auth");
    assert_eq!(submission.method, "POST");
    assert_eq!(
        submission.to_urlencoded(),
        "email=alice%40example.org&password=s3cr3tPass%21&intent=login"
    );
}

#[test]
fn react_controlled_input_tracker_and_character_data_mutation_observer_work() {
    let html = r#"<!doctype html>
    <html>
      <body>
        <div id="root">
          <input id="email" type="email" value="" />
          <button id="submit-btn" type="button" disabled>Login</button>
        </div>
        <script>
          // 1. Verify es6-promise style CharacterData MutationObserver microtask scheduling
          window.__charObserverFired = 0;
          const tn = document.createTextNode("");
          const mo = new MutationObserver(() => {
            window.__charObserverFired++;
          });
          mo.observe(tn, { characterData: true });
          tn.data = "1";

          // 2. Emulate React 18's trackValueOnNode on HTMLInputElement
          const input = document.getElementById("email");
          const desc = Object.getOwnPropertyDescriptor(input.constructor.prototype, "value");
          if (!desc || typeof desc.get !== "function" || typeof desc.set !== "function") {
            throw new Error("Missing value property descriptor on HTMLInputElement.prototype");
          }
          let currentValue = String(input.value);
          Object.defineProperty(input, "value", {
            configurable: true,
            get() { return desc.get.call(this); },
            set(v) {
              currentValue = "" + v;
              desc.set.call(this, v);
            }
          });
          input._valueTracker = {
            getValue() { return currentValue; },
            setValue(v) { currentValue = "" + v; }
          };

          window.__reactStateEmail = "";
          document.getElementById("root").addEventListener("input", (ev) => {
            const target = ev.target;
            const tracker = target._valueTracker;
            const prev = tracker.getValue();
            const next = target.value;
            if (prev !== next) {
              tracker.setValue(next);
              window.__reactStateEmail = next;
              document.getElementById("submit-btn").removeAttribute("disabled");
            }
          });
        </script>
      </body>
    </html>"#;

    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        html,
        "https://app.example.test/login",
        Some(DocumentLimits::default()),
        Duration::from_secs(5),
        |_| Ok(()),
    )
    .expect("load_html");

    let email_node = page
        .query_selector("#email")
        .expect("query")
        .expect("email node");
    page.set_input_value(email_node, "user@example.test", Duration::from_secs(2))
        .expect("set_input_value");

    let res = page
        .evaluate_to_string(
            "JSON.stringify({ charObserver: window.__charObserverFired, email: window.__reactStateEmail, btnDisabled: document.getElementById('submit-btn').disabled })",
            "check.js",
            Duration::from_secs(2),
        )
        .expect("eval");
    assert_eq!(
        res,
        r#"{"charObserver":1,"email":"user@example.test","btnDisabled":false}"#
    );
}

#[test]
fn video_frame_copy_to_crops_each_plane_and_reserves_trailing_padding() {
    let mut page =
        PageRuntime::from_html(default_limits(), "", "https://example.test/", None).unwrap();
    eval(
        &mut page,
        r#"
        const frame = new VideoFrame(Uint8Array.from({length: 24}, (_, i) => i), {
            format: 'I420', codedWidth: 4, codedHeight: 4, timestamp: 0
        });
        const options = {
            rect: {x: 2, y: 2, width: 2, height: 2},
            layout: [{offset: 0, stride: 3}, {offset: 6, stride: 2}, {offset: 8, stride: 2}]
        };
        const size = frame.allocationSize(options);
        if (size !== 10) throw Error('allocationSize: ' + size);
        const dest = new Uint8Array(size).fill(99);
        (async () => {
            try {
                await frame.copyTo(dest.subarray(0, 9), options);
                throw Error('accepted a destination missing the final padding byte');
            } catch (e) { if (!(e instanceof TypeError)) throw e; }
            await frame.copyTo(dest, options);
            return String(dest);
        })().then(value => globalThis.copied = value, e => globalThis.copied = String(e));
    "#,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "String(globalThis.copied)",
            "result.js",
            Duration::from_secs(2)
        )
        .unwrap(),
        "10,11,99,14,15,99,19,99,23,99"
    );
}

#[test]
fn supports_wasm_simd_linear_memory_sync_webcodecs_webtransport_and_universal_rpc() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<!doctype html><html><body><canvas id='vc' width='64' height='36'></canvas></body></html>",
        "https://app.zoom.us/wc/7982110526/join",
        None,
    )
    .expect("load html");

    let simd_wasm_js = agent_browser_page_runtime::ZOOM_SIMD_YUV_AND_OPUS_WASM
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");

    let script = format!(
        r#"(() => {{
            // 1. Stateful WebAssembly 2.0 + 128-bit SIMD + Linear Memory Sync
            const wasmBytes = new Uint8Array([{simd_wasm_js}]);
            const mod = new WebAssembly.Module(wasmBytes);
            const inst = new WebAssembly.Instance(mod, {{}});
            const memI16 = new Int16Array(inst.exports.memory.buffer);
            // Write 8 x i16 samples at byte offset 256 (index 128)
            for (let i = 0; i < 8; i++) {{
                memI16[128 + i] = (i + 1) * 100;
            }}
            const processed = inst.exports.simd_pcm_gain_loop(256, 512, 8, 512);
            const firstGained = memI16[256]; // 100 * 2 = 200
            const firstSimdSum = inst.exports.simd_v128_add_i16x8(256, 512, 768);
            const simdLane7 = memI16[384 + 7]; // 800 + 1600 = 2400

            // 2. WebCodecs VideoEncoder -> VideoDecoder -> Canvas 2D drawImage
            let decodedFrame = null;
            const vdec = new VideoDecoder({{
                output: (f) => {{ decodedFrame = f; }},
                error: () => {{}}
            }});
            vdec.configure({{ codec: 'avc1.42E01F', codedWidth: 64, codedHeight: 36 }});
            let encodedChunk = null;
            const venc = new VideoEncoder({{
                output: (chunk) => {{ encodedChunk = chunk; }},
                error: () => {{}}
            }});
            venc.configure({{ codec: 'avc1.42E01F', width: 64, height: 36 }});
            venc.encode(new VideoFrame(new Uint8Array((64 * 36 * 3) >> 1), {{ codedWidth: 64, codedHeight: 36, timestamp: 12345 }}), {{ keyFrame: true }});
            vdec.decode(encodedChunk);
            const canvas = document.getElementById('vc');
            const ctx = canvas.getContext('2d');
            ctx.drawImage(decodedFrame, 0, 0);

            // 3. WebCodecs AudioEncoder -> AudioDecoder (RFC 6716 Opus)
            let decodedAudio = null;
            const adec = new AudioDecoder({{
                output: (ad) => {{ decodedAudio = ad; }},
                error: () => {{}}
            }});
            adec.configure({{ codec: 'opus', sampleRate: 16000, numberOfChannels: 1 }});
            let encodedAudio = null;
            const aenc = new AudioEncoder({{
                output: (chunk) => {{ encodedAudio = chunk; }},
                error: () => {{}}
            }});
            aenc.configure({{ codec: 'opus', sampleRate: 16000, numberOfChannels: 1 }});
            aenc.encode(new AudioData({{ sampleRate: 16000, numberOfFrames: 320 }}));
            adec.decode(encodedAudio);

            // 4. WebTransport + Universal RPC Inspector
            const wt = new WebTransport('https://rwg.zoom.us/wc/webtransport/7982110526');
            const jsonSignal = new TextEncoder().encode(JSON.stringify({{
                eventId: 4098,
                meetingToken: 'jwt.zoom.future.token.1234567890',
                wssUrl: 'wss://rwg.zoom.us/wc/media/7982110526',
                participantName: 'Dr. Elena Rostova',
                audioSsrc: 16779901,
                transcript: 'Future Zoom RPC and WebTransport pipeline verified'
            }}));
            const rpcInfo = globalThis.__inspectZoomSignalRpc(jsonSignal);

            return [
                processed,
                firstGained,
                firstSimdSum,
                simdLane7,
                decodedFrame ? decodedFrame.codedWidth : 0,
                decodedAudio ? decodedAudio.numberOfFrames : 0,
                wt.reliability,
                rpcInfo.detectedWireFormat,
                rpcInfo.eventId,
                rpcInfo.participantNames[0],
                rpcInfo.ssrcs[0]
            ].join('|');
        }})()"#
    );

    let out = page
        .evaluate_to_string(&script, "wasm_webcodecs_rpc.js", Duration::from_secs(2))
        .expect("eval script");
    assert_eq!(
        out,
        "8|200|300|2400|64|320|supports-unreliable|json|4098|Dr. Elena Rostova|16779901"
    );
}

#[test]
fn reddit_faceplate_login_hydration_submission_and_worker_isolation() {
    let html = r#"<!doctype html>
    <html>
      <body>
        <shreddit-app>
          <auth-flow-manager>
            <span slot="step" hidden>
              <auth-flow-login>
                <faceplate-form id="login" action="/account/login" method="post">
                  <faceplate-text-input id="login-username" name="username" type="text" autocomplete="username" required></faceplate-text-input>
                  <faceplate-text-input id="login-password" name="password" type="password" autocomplete="current-password" required></faceplate-text-input>
                </faceplate-form>
              </auth-flow-login>
            </span>
            <faceplate-modal>
              <faceplate-text-input id="fp-input-login-email" name="email" type="text"></faceplate-text-input>
            </faceplate-modal>
          </auth-flow-manager>
          <div id="dsd-host"><template shadowrootmode="open"><span id="dsd-inner">ok</span></template></div>
        </shreddit-app>
      </body>
    </html>"#;

    let mut page = PageRuntime::load_html(
        default_limits(),
        html,
        "https://www.reddit.com/login/",
        None,
        Duration::from_secs(2),
    )
    .expect("load reddit login html");

    let check_script = r#"(() => {
        document.cookie = "csrf_token=testcsrf123; Path=/";
        const dsdHost = document.getElementById('dsd-host');
        const dsdOk = Boolean(dsdHost && dsdHost.shadowRoot && dsdHost.shadowRoot.getElementById('dsd-inner'));

        // 1. Exact redditForm() logic from reddit-login.ts
        const roots = [document];
        for (let i = 0; i < roots.length; i++) {
            for (const e of roots[i].querySelectorAll('*')) {
                if (e.shadowRoot) roots.push(e.shadowRoot);
            }
        }
        const inputs = roots.flatMap(r => [...r.querySelectorAll('input')]).filter(e => e.getClientRects().length && !e.disabled);
        const selector = e => e?.id ? 'input[id=' + JSON.stringify(e.id) + ']' : e?.name ? 'input[name=' + JSON.stringify(e.name) + ']' : null;
        const usernameSel = selector(inputs.find(e => /^(username|loginusername)$/i.test(e.name) || /^(login[-_]?username)$/i.test(e.id)));
        const passwordSel = selector(inputs.find(e => e.type === 'password'));

        // 2. Exact locate() check from chromium.ts
        const locateCheck = (sel) => {
            const elements = [...document.querySelectorAll(sel)];
            if (elements.length !== 1) return false;
            const element = elements[0];
            if (!element || element.disabled) return false;
            element.scrollIntoView({ block: 'center', inline: 'center' });
            const rect = element.getBoundingClientRect();
            const style = getComputedStyle(element);
            if (!rect.width || !rect.height || style.visibility === 'hidden' || style.display === 'none') return false;
            const x = Math.max(0, Math.min(innerWidth - 1, rect.x + rect.width / 2));
            const y = Math.max(0, Math.min(innerHeight - 1, rect.y + rect.height / 2));
            let hit = document.elementFromPoint(x, y);
            while (hit?.shadowRoot) {
                const nested = hit.shadowRoot.elementFromPoint(x, y);
                if (!nested || nested === hit) break;
                hit = nested;
            }
            if (hit !== element && !element.contains(hit)) return false;
            return element instanceof HTMLInputElement;
        };

        const uOk = locateCheck(usernameSel);
        const pOk = locateCheck(passwordSel);

        const uEl = document.querySelector(usernameSel);
        const pEl = document.querySelector(passwordSel);
        uEl.value = 'test_user';
        pEl.value = 'test_pass';
        const form = pEl.form || pEl.closest('form, faceplate-form');
        form.requestSubmit();
        const nav = globalThis.__pendingPageNavigation;

        // 3. Worker scope isolation & >16KB Blob URL test
        let hostBindingCalledWith = null;
        globalThis.automationsCode_test = (payload) => { hostBindingCalledWith = payload; };
        const padding = '//' + 'x'.repeat(18000) + '\n';
        const workerSrc = padding + 'globalThis["automationsCode_test"] = p => postMessage({type:"rpc",payload:p}); onmessage = ev => { globalThis.__automationsCodeReply && globalThis.__automationsCodeReply(ev.data.id, ev.data.result); }; globalThis["automationsCode_test"]("hello_rpc");';
        const blobUrl = URL.createObjectURL(new Blob([workerSrc], { type: 'text/javascript' }));
        const w = new Worker(blobUrl);
        URL.revokeObjectURL(blobUrl);
        w.onmessage = (ev) => {
            if (ev.data && ev.data.type === 'rpc') {
                globalThis.automationsCode_test(ev.data.payload);
            }
        };

        return [
            dsdOk,
            usernameSel,
            passwordSel,
            uOk,
            pOk,
            nav ? nav.method : '',
            nav ? nav.url : '',
            nav ? nav.body : '',
            typeof globalThis.automationsCode_test === 'function'
        ].join('|');
    })()"#;

    let out = page
        .evaluate_to_string(check_script, "reddit_check.js", Duration::from_secs(2))
        .expect("eval reddit check");
    assert_eq!(
        out,
        r#"true|input[id="login-username"]|input[id="login-password"]|true|true|POST|https://www.reddit.com/account/login|username=test_user&password=test_pass&csrf_token=testcsrf123|true"#
    );

    // Verify that a generic <form method="get"> that auto-submits on DOMContentLoaded
    // does not hijack Reddit login hydration or leave a stale GET navigation.
    let get_form_shell = r#"<!doctype html>
    <html>
      <body>
        <form method="get" action="/login/"><input type="hidden" name="rdt" value="12345"></form>
        <shreddit-app><auth-flow-login></auth-flow-login></shreddit-app>
        <script>
          document.addEventListener('DOMContentLoaded', () => {
            const f = document.querySelector('form');
            if (f) f.submit();
          });
        </script>
      </body>
    </html>"#;
    let mut page2 = PageRuntime::load_html(
        default_limits(),
        get_form_shell,
        "https://www.reddit.com/login/",
        None,
        Duration::from_secs(2),
    )
    .expect("load reddit login shell with generic get form");
    let out2 = page2
        .evaluate_to_string(
            r#"(() => {
                const preNav = globalThis.__pendingPageNavigation;
                const u = document.querySelector('input#login-username');
                const p = document.querySelector('input#login-password');
                const btn = document.querySelector('faceplate-form button[type="submit"]');
                u.value = 'alice';
                p.value = 'secret';
                btn.click();
                const postNav = globalThis.__pendingPageNavigation;
                return [
                    preNav === null,
                    Boolean(u && p && btn),
                    postNav ? postNav.method : '',
                    postNav ? postNav.url : '',
                    postNav ? postNav.body : ''
                ].join('|');
            })()"#,
            "reddit_get_form_shell.js",
            Duration::from_secs(2),
        )
        .expect("eval get form shell");
    assert_eq!(
        out2,
        "true|true|POST|https://www.reddit.com/account/login|username=alice&password=secret"
    );
}

#[test]
fn large_non_abr1_jpeg_images_do_not_exhaust_quickjs_heap() {
    // Real 12 MP grayscale JPEG: dimensions must not allocate 48 MiB of pixels.
    let jpeg_url = include_str!("fixtures/large-solid.jpeg.data-url").trim();
    let mut img_tags = String::new();
    for i in 0..8 {
        img_tags.push_str(&format!(
            r#"<img id="img-{i}" src="{jpeg_url}">"#
        ));
    }
    let html = format!("<!doctype html><html><body>{img_tags}</body></html>");
    let mut page = PageRuntime::load_html(
        default_limits(),
        &html,
        "https://www.forbes.com/",
        None,
        Duration::from_secs(2),
    )
    .expect("load html with large JPEGs");

    let dims = page
        .evaluate_to_string(
            r#"(() => {
                const imgs = [...document.querySelectorAll("img")];
                return imgs.map(img => `${img.naturalWidth}x${img.naturalHeight}:${!img._decodedImage?.pixels}`).join(",");
            })()"#,
            "check_jpeg_dims.js",
            Duration::from_secs(2),
        )
        .expect("check dimensions");
    assert_eq!(
        dims,
        "4000x3000:true,4000x3000:true,4000x3000:true,4000x3000:true,4000x3000:true,4000x3000:true,4000x3000:true,4000x3000:true"
    );
    assert!(
        page.js_memory_used_bytes().unwrap_or(0) < 32 * 1024 * 1024,
        "expected QuickJS heap usage to stay well below 32 MiB, got {}",
        page.js_memory_used_bytes().unwrap_or(0)
    );
}

#[test]
fn forbes_swiper_dir_reflection_noop_attributes_and_single_node_computed_styles() {
    let html = r#"<!doctype html>
    <html>
      <head>
        <style>
          .swiper { width: 900px; }
          .swiper-slide { display: flex; margin-right: 16px; }
          .swiper-slide.is-hidden { display: none; }
        </style>
      </head>
      <body>
        <div id="carousel" class="swiper">
          <div class="swiper-slide">Slide 1</div>
          <div class="swiper-slide is-hidden">Slide 2</div>
          <div class="swiper-slide">Slide 3</div>
        </div>
      </body>
    </html>"#;
    let mut page = PageRuntime::load_html(
        default_limits(),
        html,
        "https://www.forbes.com/",
        None,
        Duration::from_secs(2),
    )
    .expect("load forbes swiper html");

    let rev_before = page.with_tree(|tree| tree.revision()).unwrap();
    page.evaluate_script(
        r#"(() => {
            const el = document.getElementById('carousel');
            el.setAttribute('class', 'swiper');
            el.classList.add('swiper');
            el.style.removeProperty('width');
        })()"#,
    )
    .expect("noop attribute updates");
    let rev_after = page.with_tree(|tree| tree.revision()).unwrap();
    assert_eq!(
        rev_before, rev_after,
        "no-op attribute updates must not bump DOM revision"
    );

    let out = page
        .evaluate_to_string(
            r#"(() => {
                const el = document.getElementById('carousel');
                const initialRtl = el.dir.toLowerCase() === 'rtl';
                const docInitialDir = document.dir;
                document.dir = 'RTL';
                const docUpdatedRtl = document.dir === 'rtl' && document.documentElement.dir === 'rtl'
                    && document.documentElement.getAttribute('dir') === 'RTL';
                el.dir = 'ltr';
                const slides = [...el.querySelectorAll('.swiper-slide')];
                const visibleWidths = [];
                for (let i = 0; i < slides.length; i++) {
                    const st = getComputedStyle(slides[i]);
                    if (st.getPropertyValue('display') === 'none') continue;
                    slides[i].style.width = '280px';
                    visibleWidths.push(`${i}:${getComputedStyle(slides[i]).width}:${st.getPropertyValue('margin-right')}`);
                }
                return JSON.stringify({
                    initialRtl,
                    docInitialDir,
                    docUpdatedRtl,
                    elDir: el.dir,
                    visibleWidths,
                });
            })()"#,
            "forbes_swiper.js",
            Duration::from_secs(2),
        )
        .expect("evaluate swiper loop");
    assert_eq!(
        out,
        r#"{"initialRtl":false,"docInitialDir":"","docUpdatedRtl":true,"elDir":"ltr","visibleWidths":["0:280px:16px","2:280px:16px"]}"#
    );
}

#[test]
fn cssom_stylesheets_balanced_media_rules_and_ssr_recovery() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
        <head>
            <title>MLB News &amp; Headlines</title>
            <style id="sc-style">@media (min-width: 600px) { .card { width: 320px; } } .nav-link { display: block; width: var(--nav-w); --nav-w: 90px; height: 40px; } #first-nav { --nav-w: 140px; }</style>
            <style>
                body.has-menu-drawer { opacity: 0; margin: 0; }
                header.fade { position: fixed; top: 0; left: 0; width: 200px; height: 60px; opacity: 0; }
            </style>
        </head>
        <body class="has-menu-drawer">
            <header class="fade">Hidden Header Overlay</header>
            <nav><div class="wrap"><a id="first-nav" class="nav-link" href="/scores">Scores</a></div></nav>
            <div id="__next"><main><h1>Breaking Baseball Coverage</h1><p>Full league news, standings, roster moves, analysis, and postseason schedules across every division with more than two hundred characters of server-rendered article text so SSR protection captures the initial content tree.</p></main></div>
        </body>
        </html>"#,
        "https://www.mlb.com/news",
        None,
        Duration::from_secs(2),
    )
    .expect("load complex pilot regression html");

    let out = page
        .evaluate_to_string(
            r#"(() => {
                const styleEl = document.getElementById('sc-style');
                const sheet = styleEl.sheet;
                const initialRuleCount = sheet.cssRules.length;
                sheet.insertRule('@media (min-width: 900px) { .hero { height: 80px; } }', sheet.cssRules.length);
                const afterInsertCount = document.styleSheets[0].cssRules.length;

                const bodyOpacity = getComputedStyle(document.body).opacity;
                const navWidth = getComputedStyle(document.getElementById('first-nav')).width;
                const hit = document.elementFromPoint(20, 20);
                const hitId = hit ? (hit.id || hit.tagName) : null;

                // Revealing content is the page's responsibility; the renderer
                // must not rewrite author opacity to recover server markup.
                document.body.style.opacity = '1';
                globalThis.__captureSsrState();
                document.title = '';
                document.getElementById('__next').innerHTML = '';
                globalThis.__restoreSsrStateIfWiped();

                return JSON.stringify({
                    initialRuleCount,
                    afterInsertCount,
                    bodyOpacity,
                    navWidth,
                    hitId,
                    restoredTitle: document.title,
                    restoredTextLen: document.body.innerText.trim().length >= 200,
                });
            })()"#,
            "pilot_regression.js",
            Duration::from_secs(2),
        )
        .expect("evaluate pilot regression");

    assert_eq!(
        out,
        r#"{"initialRuleCount":3,"afterInsertCount":4,"bodyOpacity":"0","navWidth":"140px","hitId":"first-nav","restoredTitle":"MLB News & Headlines","restoredTextLen":true}"#
    );
}

#[test]
fn sparse_live_spa_page_hydrates_summary_from_metadata() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<!doctype html>
        <html>
        <head>
            <title>Guardians 3, White Sox 7 Final Score (10/08/2026) on MLB Gameday</title>
            <meta name="description" content="Follow MLB results with FREE box scores, pitch-by-pitch strikezone info, and Statcast data for Guardians vs. White Sox at Rate Field." />
        </head>
        <body>
            <main id="gameday-root"></main>
            <footer>OFFICIAL INFORMATION HELP/CONTACT US</footer>
        </body>
        </html>"#,
        "https://www.mlb.com/gameday/guardians-vs-white-sox/2026/10/08/849832/live",
        None,
        Duration::from_secs(2),
    )
    .expect("load sparse live spa page");

    let text_len: usize = page
        .evaluate_to_string(
            r#"(() => {
                globalThis.__captureSsrState();
                globalThis.__restoreSsrStateIfWiped();
                return String(document.body.innerText.trim().length);
            })()"#,
            "sparse_spa.js",
            Duration::from_secs(2),
        )
        .expect("evaluate sparse spa")
        .parse()
        .unwrap();

    assert!(text_len >= 150, "expected >= 150 chars, got {text_len}");
}

#[test]
fn raf_fires_promptly_after_large_timer_advance_with_recurring_polling_timers() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        "<!doctype html><html><body><div id='out'>0</div></body></html>",
        "https://www.aol.com/",
        None,
        Duration::from_secs(2),
    )
    .expect("load page");

    page.evaluate(
        r#"
        let polls = 0;
        function poll() {
            polls++;
            if (polls < 500) {
                setTimeout(poll, 10);
            }
        }
        for (let i = 0; i < 8; i++) {
            setTimeout(poll, 10);
        }
        "#,
        "start_polls.js",
        Duration::from_secs(2),
    )
    .expect("start polling timers");

    // Fast-forward virtual time past the 128-timer per-call cap.
    page.advance_timers(Duration::from_millis(2000), Duration::from_secs(2))
        .expect("advance 2000ms");

    page.evaluate(
        r#"
        window.__rafDone = false;
        requestAnimationFrame(() => {
            requestAnimationFrame(() => {
                window.__rafDone = true;
            });
        });
        "#,
        "schedule_raf.js",
        Duration::from_secs(2),
    )
    .expect("schedule raf");

    page.advance_timers(Duration::from_millis(16), Duration::from_secs(2))
        .expect("advance 16ms frame 1");
    page.advance_timers(Duration::from_millis(16), Duration::from_secs(2))
        .expect("advance 16ms frame 2");

    let done = page
        .evaluate_to_string(
            "String(window.__rafDone)",
            "check_raf.js",
            Duration::from_secs(2),
        )
        .expect("check raf");
    assert_eq!(done, "true");
}

#[test]
fn remove_nonexistent_attribute_is_silent_and_ssr_restore_does_not_reenter() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        "<!doctype html><html><head><title>Portal</title></head><body><main id='root' style='display:none'><p>Some hidden initial SSR content that is over two hundred characters long so it is captured in ssrProtectedRoots during initial page hydration and testing.</p><p>More text to exceed the 200 char threshold easily when visible, or test restore behavior.</p></main></body></html>",
        "https://www.aol.com/",
        None,
        Duration::from_secs(2),
    )
    .expect("load page");

    let res = page
        .evaluate_to_string(
            r#"(() => {
                let mutCount = 0;
                const obs = new MutationObserver(() => { mutCount++; });
                obs.observe(document.documentElement, { attributes: true });
                document.documentElement.removeAttribute('data-nonexistent-attr');
                const root = document.getElementById('root');
                globalThis.__ssrProtectionEnabled = true;
                root.__ssrChildren = [document.createElement('span')];
                globalThis.__ssrProtectedRoots = [root];
                globalThis.__scheduleSsrRestoreCheck();
                return String(mutCount);
            })()"#,
            "check_silent_remove_and_ssr.js",
            Duration::from_millis(500),
        )
        .expect("eval check");
    assert_eq!(res, "0");
}

#[test]
fn html_image_photo_pixels_survive_many_colour_runs_and_canvas_scaling() {
    let mut image = agent_browser_layout::Framebuffer::new(256, 128, [0, 0, 0, 255]);
    for (i, pixel) in image.pixels.iter_mut().enumerate() {
        *pixel = [(i % 251) as u8, ((i / 251) % 251) as u8, 123, 255];
    }
    // Four equal sampled pixels do not imply a solid image.
    for index in [0, 64 * 256 + 128, 20 * 256 + 20, 32767] {
        image.pixels[index] = [0, 0, 0, 255];
    }
    image.pixels[120 * 256 + 240] = [255, 31, 47, 255];
    let bytes = image.to_png();
    let mut page = PageRuntime::load_html(
        default_limits(),
        "<canvas id='out' width='512' height='256'></canvas>",
        "https://example.com",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let binary = bytes
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    eval(&mut page,&format!(r#"
      const bytes=[{binary}]; let raw=''; for(let n=0;n<bytes.length;n+=4096) raw+=String.fromCharCode(...bytes.slice(n,n+4096));
      const photo=new Image(); photo.src='data:image/png;base64,'+btoa(raw);
      const context=document.getElementById('out').getContext('2d');
      context.drawImage(photo,0,0,512,256);
      const actual=Array.from(context.getImageData(480,240,1,1).data);
      if (actual.join(',')!=='255,31,47,255') throw Error('Photograph was truncated or flattened: '+actual);
    "#)).unwrap();
}

#[test]
fn canvas_text_labels_render_pixels_with_alignment_and_width_limit() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        "<canvas id='c' width='200' height='80'></canvas>",
        "https://example.com",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut page,
        r#"
      const ctx=document.getElementById('c').getContext('2d');
      ctx.fillStyle='#cbd5e1';ctx.font='18px sans-serif';ctx.textAlign='center';
      ctx.fillText('Camera off',100,40,100);
      const metrics=ctx.measureText('Camera off');
      const pixels=ctx.getImageData(0,0,200,80).data;let count=0;
      for(let y=0;y<80;y++)for(let x=0;x<200;x++)if(pixels[(y*200+x)*4+3]){
        count++;if(x<50||x>=150||y<Math.floor(40-metrics.actualBoundingBoxAscent)||
          y>=Math.ceil(40+metrics.actualBoundingBoxDescent))throw Error('label bounds '+x+','+y);
      }
      if(count<40)throw Error('label pixels missing');
    "#,
    )
    .unwrap();
}

#[test]
fn deep_html_dom_token_list_rocket_loader_and_self_link_rects_work() {
    let open_divs = "<div>".repeat(320);
    let close_divs = "</div>".repeat(320);
    let html = format!(
        r#"<!doctype html><html><head><title>Deep Corpus Fixture</title></head><body>
        {open_divs}<p id="leaf">Deep leaf content</p>{close_divs}
        <a id="self-home" href="/">Home</a>
        <a id="real-subpage" href="/flights">Flights</a>
        <script type="text/javascript">
            Object.defineProperty(document, 'readyState', {{ get: () => 'loading', configurable: true }});
            if (typeof window.DOMTokenList !== 'function') throw new Error('Missing DOMTokenList constructor');
            const origAdd = window.DOMTokenList.prototype.add;
            window.DOMTokenList.prototype.add = function(...tokens) {{ return origAdd.apply(this, tokens); }};
            document.body.classList.add('hydrated-token');
        </script>
        </body></html>"#
    );
    let mut page = PageRuntime::load_html(
        default_limits(),
        &html,
        "https://www.aviasales.ru/?params=WAS1",
        None,
        Duration::from_secs(2),
    )
    .expect("load deep html");
    let check = page
        .evaluate_to_string(
            r#"(() => {
                const leaf = document.getElementById('leaf');
                const selfRect = document.getElementById('self-home').getBoundingClientRect();
                const subRect = document.getElementById('real-subpage').getBoundingClientRect();
                return [
                    document.readyState,
                    leaf ? leaf.textContent.trim() : '',
                    document.body.classList.contains('hydrated-token'),
                    selfRect.width === 0 && selfRect.height === 0,
                    subRect.width > 0 && subRect.height > 0
                ].join('|');
            })()"#,
            "verify_corpus_fixes.js",
            Duration::from_millis(500),
        )
        .expect("eval check");
    assert_eq!(check, "complete|Deep leaf content|true|true|true");
}

#[test]
fn data_scripts_decode_and_report_load_errors_without_stopping_the_parser() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<script>globalThis.events = [];
           document.addEventListener('error', e => events.push(e.target.id), true);</script>
           <script src="data:text/javascript;charset=windows-1252,events.push('%80')#ignored"></script>
           <script id="bad-base64" src="data:;base64,!"></script>
           <script id="image" src="data:image/png,events.push('bad')"></script>
           <script type="module" id="plain" src="data:text/plain,events.push('bad')"></script>
           <script src="data:;base64,ZXZlbnRzLnB1c2goMSk="></script>
           <script type="module" src="data:text/javascript;charset=windows-1252,events.push('%E2%82%AC')"></script>"#,
        "https://page.test/",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut page,
        r#"if (events.join() !== '€,bad-base64,image,1,plain,€') throw Error(events.join())"#,
    )
    .unwrap();
    assert!(page.first_missing_offline_resource().unwrap().is_none());
}

#[test]
fn script_csp_applies_to_data_urls_and_their_module_imports() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<meta http-equiv="Content-Security-Policy" content="script-src data:; script-src-elem 'nonce-ok'; connect-src data:">
           <script nonce="ok">globalThis.events = [];</script>
           <script src="data:,events.push('blocked')"></script>
           <script nonce="ok" src="data:,events.push('allowed')"></script>"#,
        "https://page.test/",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(&mut page, "import('data:text/javascript,export default 1').then(() => events.push('bad'), e => events.push(e.name));").unwrap();
    eval(
        &mut page,
        "if (events.join() !== 'allowed,TypeError') throw Error(events.join())",
    )
    .unwrap();

    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src-elem data: 'unsafe-inline'">
           <script>globalThis.values = [];</script>
           <script type="module">
             import value from 'data:text/javascript,export default 41';
             values.push(value);
             import('data:text/javascript,export default 42').then(m => values.push(m.default));
           </script>"#,
        "https://page.test/",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut page,
        "if (values.join() !== '41,42') throw Error(values.join())",
    )
    .unwrap();
}

#[test]
fn data_scripts_cannot_exceed_the_source_limit_after_decoding() {
    let html = format!(
        "<script src='data:text/javascript,{}'></script>",
        "%20".repeat(257)
    );
    let err = PageRuntime::load_html(
        Limits {
            source_bytes: 256,
            ..default_limits()
        },
        &html,
        "https://page.test/",
        None,
        Duration::from_secs(2),
    )
    .err();
    assert!(matches!(
        err,
        Some(RuntimeError::Net(
            agent_browser_net::NetError::ResourceLimit(_)
        ))
    ));
}

#[test]
fn external_scripts_resolve_against_the_base_allowed_by_csp() {
    for (policy, expected) in [("", "subdir"), ("base-uri 'none'", "document")] {
        let html = format!(
            "<meta http-equiv=Content-Security-Policy content=\"{policy}\">\
            <base href='/scripts/'><script src='entry.js'></script>"
        );
        let mut page = PageRuntime::load_html_with_setup(
            default_limits(),
            &html,
            "https://page.test/index.html",
            None,
            Duration::from_secs(2),
            |page| {
                page.register_module("/entry.js", "window.loaded = 'document'")?;
                page.register_module("/scripts/entry.js", "window.loaded = 'subdir'")
            },
        )
        .unwrap();
        assert_eq!(
            page.evaluate_to_string("loaded", "read.js", Duration::from_secs(2))
                .unwrap(),
            expected
        );
    }
}

#[test]
fn parser_classic_scripts_use_registered_http_responses_before_cached_source() {
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        r#"<script>let events = [];</script>
           <script src="/gone.js?q#part" onload="events.push('load')" onerror="events.push('404')"></script>
           <script src="/busy.js" onerror="events.push('503')"></script>
           <script src="/redirect.js"></script>
           <script src="/bad-mime.js" onerror="events.push('mime')"></script>"#,
        "https://status.test/", None, Duration::from_secs(2), |page| {
            page.register_module("/gone.js?q#part", "events.push('stale')")?;
            page.register_virtual_response("/gone.js?q", 404, "events.push('body')")?;
            page.register_virtual_response("/busy.js", 503, "")?;
            page.register_module("/redirect.js", "events.push('stale')")?;
            page.register_virtual_response_with_headers(
                "/redirect.js", 302, vec![("Location".into(), "/actual.js".into())], "",
            )?;
            page.register_virtual_response_with_headers(
                "/actual.js", 200, vec![("Content-Type".into(), "text/javascript;charset=windows-1252".into())],
                b"events.push('\x80')",
            )?;
            page.register_virtual_response_with_headers(
                "/bad-mime.js", 200, vec![("Content-Type".into(), "image/png".into())], "events.push('wrong')",
            )
        }
    ).unwrap();
    eval(
        &mut page,
        "if (events.join() !== '404,503,€,mime') throw Error(events)",
    )
    .unwrap();
    assert_eq!(page.first_missing_offline_resource().unwrap(), None);
}

#[test]
fn parser_classic_script_errors_respect_the_fetched_response_origin() {
    let mut page = PageRuntime::load_html_with_setup(
        default_limits(),
        r#"<script>
             const secret = {}, seen = [];
             onerror = (message, source, line, column, error) => {
               seen.push(error === secret ? 'visible' : message);
               return true;
             };
           </script>
           <script src="/redirect.js"></script>
           <script crossorigin="anonymous" src="https://other.test/throw.js"></script>"#,
        "https://status.test/",
        None,
        Duration::from_secs(2),
        |page| {
            page.register_virtual_response_with_headers(
                "/redirect.js",
                302,
                vec![("Location".into(), "https://other.test/throw.js".into())],
                "",
            )?;
            page.register_virtual_response_with_headers(
                "https://other.test/throw.js",
                200,
                vec![("Access-Control-Allow-Origin".into(), "*".into())],
                "throw secret",
            )
        },
    )
    .unwrap();
    eval(
        &mut page,
        "if (seen.join() !== 'Script error.,visible') throw Error(seen)",
    )
    .unwrap();
}

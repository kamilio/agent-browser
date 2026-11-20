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
fn typed_array_from_exhausts_string_iterators_before_constructing_and_mapping() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const it = 'abc'[Symbol.iterator](), source = {[Symbol.iterator]: () => it};
        it.next();
        class Words extends Uint16Array {
            constructor(n) {
                if (!it.next().done || n !== 2) throw Error('iterator still active at construction');
                super(n);
            }
        }
        const receiver = {offset: 1000};
        const out = Words.from(source, function(c, i) { return this.offset + c.charCodeAt(0) + i; }, receiver);
        if (!(out instanceof Words) || out.join() !== '1098,1100') throw Error('mapper or constructor lost');
        const unicode = Uint32Array.from('A😀', c => c.codePointAt(0));
        if (unicode.join() !== '65,128512') throw Error('split surrogate pair');
        const other = 'abc'[Symbol.iterator]();
        let done = false;
        other.next = () => done ? {done:true} : (done=true, {value:17});
        if (Uint8Array.from(other).join() !== '17') throw Error('ignored custom iterator next');
        let observed = false;
        try { Uint8Array.from.call({}, {get [Symbol.iterator]() { observed=true; }}); }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        if (observed) throw Error('read source before checking constructor');
    "#).unwrap();
}

#[test]
fn spread_uses_one_iterator_and_preserves_its_observable_state() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const values = [1,2,3], nextProto = Object.getPrototypeOf(values.values());
        const next = Object.getOwnPropertyDescriptor(nextProto, 'next');
        let iterator, reads = 0;
        Object.defineProperty(values, Symbol.iterator, {get() {
            if (++reads !== 1) throw Error('iterator getter called twice');
            return Array.prototype.values;
        }});
        Object.defineProperty(nextProto, 'next', {configurable:true, get() {
            iterator = this;
            next.value.call(this);
            return next.value;
        }});
        try {
            if (String([0,...values,4]) !== '0,2,3,4' || !next.value.call(iterator).done)
                throw Error('spread ignored iterator state');
        } finally { Object.defineProperty(nextProto, 'next', next); }
        const sparse = [1,,3], proto = Object.create(Array.prototype);
        Object.defineProperty(proto, 1, {get() { sparse[2] = 5; return 4; }});
        Object.setPrototypeOf(sparse, proto);
        if (Math.max(...sparse) !== 5) throw Error('skipped inherited index');
        let closed = false;
        const bad = { [Symbol.iterator]() { return this; }, next() { throw 42; },
            return() { closed = true; return {}; } };
        try { [...bad]; throw Error('missing exception'); } catch (e) { if (e !== 42 || closed) throw Error('iterator close'); }
    "#).unwrap();
}

#[test]
fn typed_array_set_observes_coercion_after_a_dense_integer_prefix() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        for (const Type of [Int16Array, Uint16Array]) {
            const dst = new Type(5);
            const input = [65537, { valueOf() {
                if (dst[1] !== 1) throw Error('prefix write was reordered');
                input[2] = -2;
                return 3;
            } }, 4];
            dst.set(input, 1);
            if (String(dst) !== String(new Type([0, 1, 3, -2, 0]))) throw Error('stale input');
            const rab = new ArrayBuffer(8, {maxByteLength: 16});
            const view = new Type(rab);
            let last = false;
            view.set([7, { valueOf() { rab.resize(4); return 8 } },
                { valueOf() { last = true; return 9 } }]);
            if (String(view) !== '7,8' || !last) throw Error('resize skipped conversion');
        }
    "#).unwrap();
}

#[test]
fn setting_an_existing_physical_size_supersedes_its_logical_peer() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<div style='width:12px;block-size:20px;writing-mode:vertical-rl'></div>",
        "about:blank",
        None,
    ).unwrap();
    eval(&mut page, r#"
        const el = document.querySelector('div');
        if (el.offsetWidth !== 20) throw Error('logical declaration should win');
        el.style.width = '12px';
        if (el.offsetWidth !== 12 || getComputedStyle(el).blockSize !== '12px')
            throw Error('resetting the physical property must change precedence');
        el.style.blockSize = '30px';
        if (el.offsetWidth !== 30) throw Error('logical setter must regain precedence');
    "#).unwrap();
}

#[test]
fn form_validation_snapshots_owned_controls_before_dispatching_invalid() {
    let mut page = PageRuntime::from_html(default_limits(), r#"<input required form=f>
        <form id=f><input required><input required form=other><input type=image></form>
        <input required form=f><form id=other></form>"#, "about:blank", None).unwrap();
    eval(&mut page, r#"
        const [first, second, foreign, image, removed] = document.querySelectorAll('input');
        const form = first.form, fired = [];
        image.setCustomValidity('image error');
        for (const el of [first, second, foreign, image, removed])
            el.addEventListener('invalid', e => {
                if (!e.isTrusted || !e.cancelable || e.bubbles) throw Error('invalid event flags');
                e.preventDefault();
                fired.push(el);
            });
        first.addEventListener('invalid', () => { second.value = 'fixed'; removed.remove(); });
        if (form.checkValidity() || fired.length !== 3 || fired[0] !== first ||
            fired[1] !== second || fired[2] !== image) throw Error('wrong invalid controls');
        first.value = 'ok'; image.setCustomValidity('');
        if (!form.reportValidity()) throw Error('included a control owned by another form');
    "#).unwrap();
}

#[test]
fn id_lookup_follows_shadow_boundaries_namespaces_and_exact_dom_strings() {
    let mut page =
        PageRuntime::from_html(default_limits(), "<body><div></div>", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const host = document.querySelector('div'), root = host.attachShadow({mode:'closed'});
        const light = document.createElement('b'), dark = document.createElement('i');
        const nested = document.createElement('u');
        root.append(dark); dark.attachShadow({mode:'open'}).append(nested); host.append(light);
        const key = 'a.b:0';
        nested.id = dark.id = light.id = key;
        if (root.getElementById(key) !== dark || document.getElementById(key) !== light)
            throw Error('duplicate punctuation across scopes');
        light.setAttributeNS('urn:test', 'id', 'foreign');
        light.removeAttributeNS(null, 'id');
        if (document.getElementById(key) || document.getElementById('foreign') || light.id !== '')
            throw Error('foreign ID or shadow descendant exposed');
        root.append(light);
        light.id = '\ud800';
        dark.id = '\ufffd';
        if (root.getElementById('\ud800') !== light || root.getElementById('\ufffd') !== dark ||
            light.getAttributeNS('urn:test','id') !== 'foreign') throw Error('DOMString or namespace');
        light.remove();
        const other = document.implementation.createHTMLDocument('');
        other.body.append(light);
        if (root.getElementById('\ud800') || other.getElementById('\ud800') !== light)
            throw Error('old scope after adoption');
        light.removeAttributeNS(null, 'id');
        if (other.getElementById('\ud800')) throw Error('stale key');
        document.body.innerHTML = '<input id=parsed>';
        const parsed = document.getElementById('parsed');
        const obs = new MutationObserver(() => {});
        obs.observe(parsed, {attributes:true, attributeOldValue:true});
        parsed.id = 'new';
        const records = obs.takeRecords();
        if (records.length !== 1 || records[0].oldValue !== 'parsed' ||
            document.getElementById('new') !== parsed || document.getElementById('parsed'))
            throw Error('parsed ID or rename notification');
        const imported = new DOMParser().parseFromString('<input id=late>', 'text/html');
        if (imported.getElementById('late') !== imported.body.firstChild || document.getElementById('late'))
            throw Error('ID on imported parser tree');
    "#).unwrap();
}

#[test]
fn document_append_converts_before_moving_and_validates_the_whole_fragment() {
    let mut page =
        PageRuntime::from_html(default_limits(), "<body></body>", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const doc = new Document(), root = doc.createElement('root');
        const comment = document.createComment('before');
        document.body.appendChild(comment);
        const error = {};
        try { doc.append(comment, {toString() { throw error; }}); throw Error('accepted'); }
        catch (e) { if (e !== error || comment.parentNode !== document.body) throw e; }
        doc.append(comment, root);
        if (doc.firstChild !== comment || doc.documentElement !== root || comment.ownerDocument !== doc)
            throw Error('ordered adoption');
        const extra = document.createElement('extra'), after = doc.createComment('after');
        try { doc.append(after, extra); throw Error('accepted two roots'); }
        catch (e) { if (e.name !== 'HierarchyRequestError') throw e; }
        if (doc.lastChild !== root || after.parentNode !== extra.parentNode ||
            after.parentNode.nodeType !== 11 || extra.ownerDocument !== doc)
            throw Error('failed insertion changed the document or lost the temporary fragment');
    "#).unwrap();
}

#[test]
fn label_targets_follow_tree_scope_and_exact_dom_strings() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<div></div><input id=x>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(
        &mut page,
        r#"
        const light = document.querySelector('input');
        const root = document.querySelector('div').attachShadow({mode:'open'});
        const label = document.createElement('label'), input = document.createElement('input');
        label.htmlFor = input.id = 'x';
        root.append(label, input);
        const list = input.labels;
        if (label.control !== input || list[0] !== label || light.labels.length)
            throw Error('shadow boundary');
        const fragment = document.createDocumentFragment(), first = document.createElement('span');
        fragment.append(label, first, input);
        label.htmlFor = input.id = '\ud800';
        first.id = '\ufffd';
        if (label.control !== input || list[0] !== label) throw Error('detached DOMString target');
        first.id = '\ud800';
        if (label.control || list.length) throw Error('non-labelable duplicate wins');
        first.remove();
        input.type = 'hidden';
        if (input.labels !== null || list.length) throw Error('retained hidden list');
        input.type = 'text';
        if (input.labels !== list || list[0] !== label) throw Error('live list identity');
    "#,
    )
    .unwrap();
}

#[test]
fn custom_control_constructors_use_the_inserted_nodes_and_destination_document() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<main><i></i></main>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const seen = new Set();
        class Field extends HTMLElement {
            static formAssociated = true;
            constructor() { super(); seen.add(this); this.internals = this.attachInternals(); }
        }
        customElements.define('my-field.v2', Field);
        const main = document.querySelector('main');
        main.firstChild.outerHTML = '<label><my-field.v2></my-field.v2></label>';
        const label = main.firstChild, field = label.firstChild;
        if (!seen.has(field) || field.internals.labels[0] !== label) throw Error('outerHTML');
        label.insertAdjacentHTML('afterend','<my-field.v2></my-field.v2>');
        if (!seen.has(main.lastChild) || seen.size !== 2) throw Error('adjacent');
        if (!seen.has(label.cloneNode(true).firstChild)) throw Error('clone');
        const inert = document.implementation.createHTMLDocument('');
        const copy = inert.importNode(label,true);
        if (seen.has(copy.firstChild) || !seen.has(document.importNode(copy,true).firstChild))
            throw Error('import into destination registry');
        if (seen.has(document.createElementNS('urn:foreign','my-field.v2'))) throw Error('foreign namespace');
    "#).unwrap();
}

#[test]
fn customized_builtins_keep_creation_identity_across_attribute_edits_and_moves() {
    let mut page =
        PageRuntime::from_html(default_limits(), "<main></main>", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const main = document.querySelector('main');
        const inert = document.implementation.createHTMLDocument('');
        const holder = inert.createElement('section');
        holder.innerHTML = '<p is="late-kind"></p><p></p>';
        const candidate = holder.firstChild, ordinary = holder.lastChild;
        candidate.removeAttribute('is');
        ordinary.setAttribute('is','late-kind');
        const singleton = document.createDocumentFragment(), copy = document.importNode(holder,true);
        singleton.append(copy);
        const log = [];
        class Kind extends HTMLParagraphElement {
            constructor() { super(); log.push(this); }
        }
        customElements.define('late-kind',Kind,{extends:'p'});
        main.replaceChildren(singleton);
        if (log.length !== 1 || log[0] !== copy.firstChild || !copy.firstChild.matches(':defined') ||
            copy.lastChild instanceof Kind || candidate instanceof Kind) throw Error('immutable creation name');
        document.adoptNode(holder);
        main.appendChild(holder);
        if (log.length !== 2 || log[1] !== candidate || ordinary instanceof Kind) throw Error('adopted subtree');
        const changed = document.createElement('p',{is:'\ud800"&'});
        if (changed.cloneNode().outerHTML !== '<p is="\ud800&quot;&amp;"></p>') throw Error('DOMString identity');
        class Auto extends HTMLElement {}
        customElements.define('x-auto', Auto);
        if (document.createElement('x-auto', {is:'late-kind'}).outerHTML !== '<x-auto></x-auto>')
            throw Error('autonomous definition takes precedence');
        const direct = Reflect.construct(HTMLParagraphElement, [], Kind);
        if (!(direct instanceof Kind) || direct.localName !== 'p') throw Error('active interface');
        try { Reflect.construct(HTMLElement, [], Kind); throw Error('wrong interface accepted'); }
        catch(e) { if (!(e instanceof TypeError)) throw e; }
    "#).unwrap();
}

#[test]
fn page_array_setters_cannot_intercept_event_paths_or_listener_snapshots() {
    let mut page =
        PageRuntime::from_html(default_limits(), "<button></button>", "about:blank", None).unwrap();
    let button = page.query_selector("button").unwrap().unwrap();
    eval(
        &mut page,
        r#"
        const b = document.querySelector('button');
        b.remove();
        const frame = document.createElement('iframe');
        document.body.append(frame);
        const win = frame.contentWindow;
        let hits = 0;
        win.document.addEventListener('x', e => { if (e.composedPath()[1] === win) hits++; });
        b.addEventListener('x', e => { if (e.composedPath()[0] === b) hits++; });
        const trap = {configurable: true, set() { throw Error('page setter called'); }};
        // A detached path has one node; the frame document also includes its window.
        Object.defineProperty(Array.prototype, 0, trap);
        Object.defineProperty(Array.prototype, 1, trap);
        b.dispatchEvent(new Event('x'));
        win.document.dispatchEvent(new Event('x'));
    "#,
    )
    .unwrap();
    page.dispatch_event(
        EventTargetId::Node(button),
        "x",
        false,
        false,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(
        &mut page,
        "delete Array.prototype[0]; delete Array.prototype[1]; if (hits !== 3) throw Error(hits)",
    )
    .unwrap();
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
fn stylesheet_index_uses_the_subject_selector_and_rechecks_mutations() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        r##"
        <!doctype html><style>
        .tile[data-key="#speaker.live"] { width: 21px }
        #\31 2.tile-* { height: 32px }
        .tile, :unknown { width: 99px }
        :where(:unknown, .fallback) { width: 17px }
        </style><div id="12" class="tile tile-video" data-key="#speaker.live"></div>"##,
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const tile = document.getElementById('12');
        const box = () => tile.getBoundingClientRect();
        if (box().width !== 21 || box().height !== 32) throw Error('Index lost escaped ID or attribute selector');
        tile.className = 'fallback tile--video';
        if (box().width !== 17 || box().height === 32) throw Error('Stale prefix or forgiving list match');
    "#).unwrap();
}

#[test]
fn escaped_ids_round_trip_and_shadow_id_lookup_stays_in_its_tree() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<main><b id='12.a'></b></main>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const host = document.querySelector('main'), light = host.firstChild;
        const shadow = host.attachShadow({mode:'open'}), inner = document.createElement('div');
        shadow.appendChild(inner);
        const nested = inner.attachShadow({mode:'closed'}), hidden = document.createElement('b');
        hidden.id = light.id;
        nested.appendChild(hidden);
        if (shadow.getElementById(light.id) !== null) throw Error('crossed tree boundary');
        const item = document.createElement('i');
        item.id = light.id;
        inner.appendChild(item);
        if (shadow.getElementById(item.id) !== item || document.querySelector('#' + CSS.escape(light.id)) !== light)
            throw Error('wrong element with the same ID');
        const alias = document.createElement('span');
        alias.setAttributeNS('urn:alias', 'id', light.id);
        if (alias.matches('#' + CSS.escape(light.id))) throw Error('namespaced attribute used as ID');
        for (const invalid of ['#12', '.-1', '#-', '#x\\\ny']) {
            try { light.matches(invalid); throw Error('accepted ' + invalid); }
            catch (e) { if (!(e instanceof DOMException) || e.name !== 'SyntaxError') throw e; }
        }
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
    eval(&mut page, r#"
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
    "#).unwrap();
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
fn contextual_fragment_uses_the_start_documents_registry_before_upgrade() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const doc = document.body.appendChild(document.createElement('iframe')).contentDocument;
        const scope = new CustomElementRegistry();
        class Scoped extends HTMLElement {}
        class Global extends HTMLElement {}
        scope.define('x-fragment', Scoped);
        customElements.define('x-fragment', Global);
        const range = document.createRange();
        const target = doc.createElement('div', {customElementRegistry:scope});
        range.selectNodeContents(target.appendChild(doc.createTextNode('start')));
        const fragment = range.createContextualFragment('<div><x-fragment></x-fragment></div>');
        const child = fragment.firstChild.firstChild;
        if (fragment.ownerDocument !== doc || child.ownerDocument !== doc ||
            fragment.firstChild.customElementRegistry !== scope || !(child instanceof Scoped))
            throw Error('wrong document or scoped upgrade');
        range.selectNodeContents(document.createElement('template', {customElementRegistry:scope}));
        const inert = range.createContextualFragment('<x-fragment></x-fragment>').firstChild;
        if (inert.customElementRegistry !== null || inert instanceof Scoped || inert instanceof Global)
            throw Error('upgraded in template context');
        range.selectNodeContents(doc);
        const ordinary = range.createContextualFragment('<span></span>');
        if (ordinary.ownerDocument !== doc || ordinary.firstChild.customElementRegistry !== doc.customElementRegistry)
            throw Error('fallback body belonged to the wrong document');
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

    let fired = page
        .advance_timers(Duration::from_millis(50), Duration::from_secs(2))
        .unwrap();
    assert_eq!(fired, 4);

    eval(
        &mut page,
        r#"
        const expected = 't10@10,microtask-after-t10,raf@16,interval-1@20,interval-2@40';
        if (window.events.join(',') !== expected) {
            throw Error('Unexpected timer trace: ' + window.events.join(','));
        }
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
        if (rect.width !== 110 || rect.height !== 36 || rect.x !== 218) {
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
fn supports_rules_and_script_select_the_same_layout() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        r#"<style>
            @media screen { @layer tiles {
                @SuPpOrTs selector(div > .tile) AnD (DISPLAY: grid) { .tile { width: 63px } }
                @supports (width: bogus) { .tile { width: 99px } }
                @supports (color: red) and (unimplemented: 1) { .tile { width: 81px } }
                @supportsselector(div) { .tile { width: 70px } }
            }}
        </style><div><div class="tile"></div></div>"#,
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const tile = document.querySelector('.tile');
        if (tile.getBoundingClientRect().width !== 63 ||
            !CSS.supports('selector(div > .tile) AnD (DISPLAY: grid)') ||
            CSS.supports('width', 'bogus') || CSS.supports('display: grid', 'inherit') ||
            CSS.supports('color', 'red; width: 10px') || CSS.supports('width', 'myvar(--x)') ||
            CSS.supports('width', undefined)) throw Error('condition disagrees with layout');
        let order = '';
        const arg = (v, n) => ({toString() { order += n; return v }});
        if (!CSS.supports(arg('width', 'a'), arg('12px', 'b')) || order !== 'ab' ||
            CSS.supports.length !== 1) throw Error('CSS.supports overload conversion');
        for (const args of [[], [Symbol()], ['width', Symbol()]]) {
            let error;
            try { CSS.supports(...args) } catch (e) { error = e }
            if (!(error instanceof TypeError)) throw Error('missing TypeError');
        }
        const computed = getComputedStyle(tile);
        tile.style.textDecorationLine = 'underline';
        if (computed.webkitTextDecorationLine !== 'underline' ||
            computed.getPropertyValue('-webkit-text-decoration-line') !== 'underline')
            throw Error('computed alias did not reflect the declaration');
        tile.style.cssFloat = 'left';
        tile.style.setProperty('--Theme', 'gold');
        for (const style of [tile.style, computed]) {
            for (const prop of ['backgroundColor', 'background-color', 'cssFloat', 'webkitTextDecorationLine', Symbol.iterator])
                if (!(prop in style)) throw Error('missing style attribute ' + String(prop));
            for (const prop of ['unknownThing', '--Theme', '-Theme'])
                if (prop in style) throw Error('unexpected style attribute ' + String(prop));
            if (style.cssFloat !== 'left' || style.getPropertyValue('--Theme') !== 'gold')
                throw Error('style attribute value');
        }
    "#).unwrap();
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
        });
        "#,
    )
    .unwrap();

    eval(
        &mut page,
        r#"
        if (window.createdCredentialId !== 'cred-app.zoom.us') {
            throw Error('Unexpected createdCredentialId: ' + window.createdCredentialId);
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
                <div id="scroll-pane" style="width: 200px; height: 100px; overflow: auto;"><div style="width:240px;height:150px">Scrollable</div></div>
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

            globalThis.__obsResult = () => JSON.stringify({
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
        })()"#,
        "observers_cssom.js",
        Duration::from_secs(2),
    )
    .expect("eval observers");
    page.advance_timers(Duration::from_millis(16), Duration::from_secs(2))
        .unwrap();
    let out = page
        .evaluate_to_string(
            "globalThis.__obsResult()",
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
    assert_eq!(
        border_px,
        [14, 114, 237, 255],
        "WebGL2 quad should stroke active Zoom blue border"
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
            agent_browser_dom::DocumentQueries::get_element_by_id(tree, tree.root(), "detached-submit")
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
    eval(&mut page, "if (seen.join() !== 'Script error.,visible') throw Error(seen)").unwrap();
}

#[test]
fn live_control_groups_follow_shadow_moves_and_native_attributes() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<form id='f'></form>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const form = document.querySelector('form'), controls = form.elements;
        const host = document.createElement('div');
        form.append(host);
        const shadow = host.attachShadow({mode:'closed'}), nested = document.createElement('form');
        nested.id = 'f';
        const a = document.createElement('input'), b = document.createElement('input');
        for (const el of [a,b]) { el.name = 'group'; el.setAttribute('form','f'); }
        const fragment = document.createDocumentFragment();
        fragment.append(a, nested, b);
        shadow.append(fragment);
        const group = nested.elements.group;
        if (controls.length || a.form !== nested || group.length !== 2 || group[0] !== a || group[1] !== b)
            throw Error('shadow tree leaked or lost a control');
        host.append(a);
        if (controls[0] !== a || a.form !== form || group.length !== 1 || group[0] !== b)
            throw Error('saved group did not follow reparenting');
        b.setAttributeNS('urn:test','id','ignored');
        Object.defineProperty(b, 'getAttribute', {value:()=>'wrong'});
        if (nested.elements.ignored || nested.elements.group !== b)
            throw Error('used a namespaced ID or a page getter');
        nested.remove();
        if (b.form || group.length || nested.elements.length) throw Error('removed form still owns controls');
    "#).unwrap();
}

#[test]
fn checked_radios_reassociate_on_id_changes_and_preserve_exact_domstrings() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<form><input type=radio name=n checked></form><input type=radio name=n checked form=f>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const [a,b] = document.querySelectorAll('input'), f = document.querySelector('form');
        if (!a.checked || !b.checked) throw Error('independent groups');
        f.id = 'f';
        if (a.checked || !b.checked || a.matches(':checked')) throw Error('new form ID');
        a.setAttribute('checked','still present');
        if (a.checked) throw Error('changing the value of an existing checked attribute selected it');
        a.removeAttribute('checked'); a.defaultChecked = true;
        if (!a.checked || b.checked) throw Error('clean checkedness did not track the content attribute');
        const blocker = document.createElementNS('http://www.w3.org/2000/svg','g');
        f.before(blocker);
        blocker.id = 'f'; b.checked = true;
        if (b.form || !a.checked || !b.checked) throw Error('first ID is not a form');
        blocker.removeAttribute('id');
        if (b.form !== f || a.checked) throw Error('ID removal did not restore the owner');
        f.id = '\uD800'; b.setAttribute('form','\uD801'); a.checked = true;
        if (b.form || !b.checked || f.elements.length !== 1) throw Error('lossy form ID match');
        f.id = '\uD801';
        if (b.form !== f || a.checked || f.elements.length !== 2) throw Error('owner did not update');
        a.name = '\uD800'; b.name = '\uD801'; a.checked = true;
        if (!b.checked) throw Error('lossy radio group name match');
        a.name = b.name;
        if (b.checked) throw Error('equal names failed to group');
        const copy = a.cloneNode(false);
        f.prepend(copy);
        if (a.checked || !copy.checked) throw Error('checked clone did not join the group');
        const host = document.createElement('div'), shadow = host.attachShadow({mode:'open'});
        f.append(host); host.append(copy); shadow.prepend(copy);
        if (copy.form || f.elements[0] === copy) throw Error('first child kept the light-tree form owner');
        a.checked = true;
        if (!copy.checked || !a.checked) throw Error('light radio affected its shadow peer');
        const container = document.createElement('div'), x = a.cloneNode(false), y = a.cloneNode(false);
        container.append(y, x);
        if (!x.checked || !y.checked) throw Error('disconnected, ownerless insertion changed checkedness');
        f.append(container);
        if (!y.checked || x.checked || a.checked) throw Error('subtree connection ignored tree order');

    "#).unwrap();
}

#[test]
fn autonomous_creation_validates_the_returned_node() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        let returned, calls = 0, traps = 0;
        class Example extends HTMLElement {
            constructor() { super(); calls++; return returned || this; }
        }
        customElements.define('x-example', Example);
        const ns = 'http://www.w3.org/1999/xhtml';
        returned = new Example();
        if (document.createElementNS(ns, 'p:x-example') !== returned || returned.prefix !== 'p')
            throw Error('alternative constructor result lost');
        if (document.createElement('X-EXAMPLE') !== returned || returned.prefix !== null)
            throw Error('old prefix retained');
        try { document.createElementNS(ns, 'xml:x-example'); throw Error('accepted prefix'); }
        catch (e) { if (e.name !== 'NamespaceError' || calls !== 3) throw e; }
        returned = new Proxy(returned, {getOwnPropertyDescriptor() { traps++; }});
        const failed = document.createElement('x-example');
        customElements.upgrade(failed);
        if (!(failed instanceof HTMLUnknownElement) || calls !== 4 || traps !== 0)
            throw Error('invalid constructor result upgraded or inspected');
    "#).unwrap();
}

#[test]
fn rendering_fixes_focus_after_frame_callbacks_even_without_a_requested_frame() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<div id=p><button id=b>button</button></div>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const seen = [];
        b.addEventListener('blur', e => seen.push(e instanceof FocusEvent && e.isTrusted && e.relatedTarget === null));
        document.addEventListener('focusout', e => seen.push(e.target === b && document.activeElement === document.body));
        b.focus();
        p.setAttribute('aria-hidden','true');
        b.style.opacity = '0';
    "#).unwrap();
    let frame = Duration::from_millis(16);
    page.advance_timers(frame, Duration::from_secs(2)).unwrap();
    eval(&mut page, r#"
        if (document.activeElement !== b || seen.length) throw Error('transparent content lost focus');
        requestAnimationFrame(() => {
            p.hidden = true;
            setTimeout(() => seen.push(document.activeElement === document.body), 0);
        });
        requestAnimationFrame(() => seen.push(document.activeElement === b));
    "#).unwrap();
    page.advance_timers(frame, Duration::from_secs(2)).unwrap();
    eval(
        &mut page,
        r#"
        if (seen.join() !== 'true,true,true,true') throw Error('frame sequence: '+seen);
        p.hidden = false;
        b.focus();
        p.inert = true;
    "#,
    )
    .unwrap();
    page.advance_timers(frame, Duration::from_secs(2)).unwrap();
    eval(&mut page, r#"
        p.inert = false;
        if (document.activeElement === b || seen.length !== 6) throw Error('focus returned after inert was removed');
    "#).unwrap();
}

#[test]
fn focus_tracks_stylesheet_order_and_text_without_refocusing_revealed_content() {
    let mut page = PageRuntime::from_html(default_limits(),
        "<style id=a>button{visibility:hidden}</style><style id=z>button{visibility:visible}</style><button id=b>B</button>",
        "about:blank", None).unwrap();
    let frame = Duration::from_millis(16);
    let timeout = Duration::from_secs(2);
    eval(&mut page, "b.focus()").unwrap();
    page.advance_timers(frame, timeout).unwrap();
    eval(&mut page, "if (document.activeElement !== b) throw Error('wrong initial style'); a.parentNode.moveBefore(z, a);").unwrap();
    page.advance_timers(frame, timeout).unwrap();
    eval(&mut page, "if (document.activeElement === b) throw Error('stale sheet order'); a.textContent = 'button{visibility:visible}'; b.focus()").unwrap();
    page.advance_timers(frame, timeout).unwrap();
    eval(&mut page, "if (document.activeElement !== b) throw Error('stale sheet text'); a.firstChild.data = 'button{visibility:hidden}';").unwrap();
    page.advance_timers(frame, timeout).unwrap();
    eval(
        &mut page,
        "a.remove(); if (document.activeElement === b) throw Error('focus came back')",
    )
    .unwrap();
}

#[test]
fn resize_observations_use_current_layout_and_respect_attribute_selector_changes() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<style>body:has([data-wide]) #p {width:100px}</style><div id=p style='height:20px'></div>",
        "about:blank",
        None,
    )
    .unwrap();
    let timeout = Duration::from_secs(2);
    let frame = Duration::from_millis(16);
    eval(&mut page, r#"
        let calls = 0, width = -1;
        const ro = new ResizeObserver(([entry]) => {
            if (!(entry instanceof ResizeObserverEntry) || !(entry.contentRect instanceof DOMRectReadOnly) ||
                !(entry.contentBoxSize[0] instanceof ResizeObserverSize)) throw Error('incorrect resize interfaces');
            calls++; width = entry.contentRect.width;
        });
        ro.observe(p);
        p.setAttribute('data-wide','');
        if (calls) throw Error('resize ran during observe');
    "#).unwrap();
    page.advance_timers(frame, timeout).unwrap();
    eval(&mut page, "if (calls !== 1 || width !== 100) throw Error('initial size'); p.removeAttribute('data-wide')").unwrap();
    page.advance_timers(frame, timeout).unwrap();
    eval(&mut page, "if (calls !== 2 || width === 100) throw Error('stale matching rule'); p.style.width = '200px'; p.setAttribute('data-log', 'x')").unwrap();
    page.advance_timers(frame, timeout).unwrap();
    eval(&mut page, "if (calls !== 3 || width !== 200) throw Error('metadata hid pending style change'); ro.disconnect()").unwrap();
}

#[test]
fn resize_border_box_tracks_inline_edits_and_container_changes() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<style>#p { width:20px;height:30px;padding:2px;border:1px solid;max-width:80px }</style><section id=parentBox><div id=p></div><div id=sibling></div></section>",
        "about:blank",
        None,
    ).unwrap();
    eval(&mut page, r#"
        let sizes = [];
        new ResizeObserver(([e]) => sizes.push([
            e.borderBoxSize[0].inlineSize, e.borderBoxSize[0].blockSize, e.contentRect.width
        ])).observe(p, {box:'border-box'});
    "#).unwrap();
    for (edit, border, height, content) in [
        ("", 26, 36, 20),
        ("p.style.width='100px'", 86, 36, 80),
        ("p.style.boxSizing='border-box'", 80, 30, 74),
        ("parentBox.style.width='120px'; p.style.width='50%'", 60, 30, 54),
        ("p.style.width='55px'", 55, 30, 49),
        ("parentBox.style.display='flex'; parentBox.style.width='40px'", 40, 30, 34),
        ("let sheet = document.createElement('style'); sheet.textContent='section:has([style*=\"77px\"]) {display:none}'; document.body.appendChild(sheet); parentBox.style.display=''; p.style.width='66px'", 66, 30, 60),
        ("p.style.width='77px'", 0, 0, 0),
    ] {
        eval(&mut page, edit).unwrap();
        page.advance_timers(Duration::from_millis(16), Duration::from_secs(2)).unwrap();
        eval(&mut page, &format!(r#"
            if (sizes.length !== 1 || sizes[0].join() !== [{border},{height},{content}].join())
                throw Error('entry: '+JSON.stringify(sizes));
            if (p.getBoundingClientRect().width !== {border} ||
                (parentBox.style.display !== 'flex' && sibling.getBoundingClientRect().top < p.getBoundingClientRect().bottom))
                throw Error('stale geometry');
            sizes = [];
        "#)).unwrap();
    }
}

#[test]
fn length_lookup_survives_property_compaction_and_large_shapes() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const proto = {get length() { return this.value; }};
        for (const count of [12, 253, 254, 310]) {
            const object = Object.create(proto);
            for (let i = 0; i < count; i++) object['p' + i] = i;
            Object.defineProperty(object, 'length', {value: count, configurable: true});
            for (let i = 0; i < count; i++) delete object['p' + i];
            if (object.length !== count) throw Error('compacted property');
            object.value = 3;
            delete object.length;
            if (object.length !== 3) throw Error('inherited getter');
            Object.defineProperty(object, 'length', {get() { return this.value + 1; }});
            if (object.length !== 4) throw Error('redefined getter');
        }
    "#).unwrap();
}

#[test]
fn typed_array_length_observes_the_view_and_current_getter() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const buffer = new ArrayBuffer(16, {maxByteLength:32});
        const view = new Float32Array(buffer), fixed = new Float32Array(buffer, 0, 4);
        const check = (a,b) => { if (a !== b) throw Error(a + ' != ' + b); };
        buffer.resize(8);
        check(view.length, 2);
        check(fixed.length, 0);
        buffer.resize(32);
        check(fixed.length, 4);
        Object.defineProperty(view, 'length', {value:77, configurable:true});
        check(view.length, 77);
        delete view.length;
        const proto = Object.getPrototypeOf(Float32Array.prototype);
        const desc = Object.getOwnPropertyDescriptor(proto, 'length');
        Object.defineProperty(proto, 'length', {configurable:true, get() {
            check(this, view); return 99;
        }});
        try { check(view.length, 99); } finally { Object.defineProperty(proto, 'length', desc); }
        check(view.length, 8);
        const original = Object.getPrototypeOf(view);
        const middle = Object.create(original, {length:{value:11}});
        Object.setPrototypeOf(view, middle);
        check(view.length, 11);
        Object.setPrototypeOf(view, new Proxy({}, {get(target, key, receiver) {
            check(receiver, view); return key === 'length' ? 13 : undefined;
        }}));
        check(view.length, 13);
        Object.setPrototypeOf(view, null);
        check(view.length, undefined);
        Object.setPrototypeOf(view, original);
        const proxy = new Proxy(view, {});
        let rejected = false;
        try { proxy.length; } catch(e) { rejected = e instanceof TypeError; }
        check(rejected, true);
        buffer.transfer();
        check(view.length, 0);
    "#).unwrap();
}

#[test]
fn float_sample_writes_preserve_coercion_resize_and_rounding() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const ab = new ArrayBuffer(8, {maxByteLength:16}), samples = new Float32Array(ab);
        samples[0] = -0; samples[1] = 1/3;
        if (!Object.is(samples[0],-0) || samples[1] !== Math.fround(1/3)) throw Error('rounding');
        const tail = new Float32Array(ab, 4, 1);
        if (tail[0] !== samples[1]) throw Error('view offset');
        ab.resize(4);
        if (tail[0] !== undefined || samples[1] !== undefined) throw Error('out of bounds read');
        ab.resize(8);
        tail[0] = NaN;
        if (!Number.isNaN(samples[1])) throw Error('NaN read');
        let calls = 0;
        samples[1] = { valueOf() { calls++; ab.resize(4); return 12; } };
        ab.resize(8);
        if (calls !== 1 || samples[1] !== 0) throw Error('stored after shrink');
        samples[1] = { valueOf() { ab.transfer(); return -1; } };
        if (samples.length || samples[1] !== undefined) throw Error('detached store');
        const frozen = new Float32Array(new Float32Array([17]).buffer.transferToImmutable());
        frozen[0] = 0.5;
        frozen[0] = { valueOf() { calls++; return 3; } };
        if (frozen[0] !== 17 || calls !== 2) throw Error('immutable store');
    "#).unwrap();
}

#[test]
fn indexed_reads_follow_accessors_prototypes_and_mapped_arguments() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const a = [1,2], read = (o,i) => o[i];
        Object.defineProperty(a, 0, {get: () => 13});
        Object.setPrototypeOf(a, {1:7});
        delete a[1];
        if (read(a,0) !== 13 || read(a,1) !== 7) throw Error('slow array');
        if (read(new Proxy(a,{get: () => 22}),1) !== 22) throw Error('proxy');
        Function('read', 'x', `
            x = 17;
            if (read(arguments,1) !== 17) throw Error('mapped');
            delete arguments[1];
            if (read(arguments,1) !== undefined) throw Error('deleted');
        `)(read,1);
    "#).unwrap();
}

#[test]
fn atomics_validate_buffer_mutability_before_and_after_coercion() {
    let runtime = rquickjs::Runtime::new().unwrap();
    let context = rquickjs::Context::full(&runtime).unwrap();
    context.with(|ctx| {
        let freeze = rquickjs::Function::new(ctx.clone(), |buffer: rquickjs::ArrayBuffer| {
            // The argument keeps this ArrayBuffer alive for the native call.
            unsafe { rquickjs::qjs::JS_SetImmutableArrayBuffer(buffer.as_value().as_raw(), true) }
        }).unwrap();
        ctx.globals().set("freezeBuffer", freeze).unwrap();
        ctx.eval::<(), _>(r#"
            for (const [Ctor, one] of [[Int32Array, 1], [BigInt64Array, 1n]]) {
                for (const name of ['store', 'add', 'compareExchange']) {
                    const view = new Ctor([one]);
                    const arg = {valueOf() { freezeBuffer(view.buffer); return one; }};
                    try { Atomics[name](view, 0, arg, one); throw Error('write succeeded'); }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                    const badIndex = {valueOf() { throw Error('read index before validating buffer'); }};
                    try { Atomics[name](view, badIndex, one, one); throw Error('accepted immutable view'); }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                    if (Atomics.load(view, 0) !== one) throw Error('lost immutable contents');
                }
            }
        "#).unwrap();
    });
}

#[test]
fn check_visibility_follows_live_slot_assignment_and_css_overrides() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<main><b></b></main>",
        "about:blank",
        None,
    )
    .unwrap();
    eval(&mut page, r#"
        const host = document.querySelector('main'), light = host.firstElementChild;
        const root = host.attachShadow({mode:'closed'});
        const slot = document.createElement('slot'), fallback = document.createElement('i');
        slot.append(fallback); root.append(slot);
        slot.style.visibility = 'hidden';
        if (!light.checkVisibility() || light.checkVisibility({visibilityProperty:true}) ||
            fallback.checkVisibility()) throw Error('assigned light child or suppressed fallback');
        light.style.visibility = 'visible';
        if (!light.checkVisibility({visibilityProperty:true})) throw Error('inherited visibility override');
        slot.name = 'speaker';
        if (light.checkVisibility() || !fallback.checkVisibility()) throw Error('reassignment');
        light.setAttribute('slot','speaker');
        slot.style.opacity = 'calc(50% - 50%)';
        if (light.checkVisibility({opacityProperty:true}) || !light.checkVisibility()) throw Error('slot opacity');
        let keys = [];
        const options = new Proxy({}, {get(_, name){keys.push(name); return true}});
        light.checkVisibility(options);
        if (keys.join() !== 'checkOpacity,checkVisibilityCSS,contentVisibilityAuto,opacityProperty,visibilityProperty')
            throw Error('dictionary members read out of order');
        host.remove();
        if (light.checkVisibility()) throw Error('detached child');
    "#).unwrap();
}

#[test]
fn token_lists_observe_reentrant_conversion_and_attribute_replacement() {
    let mut page = PageRuntime::from_html(
        default_limits(),
        "<div class='a b'></div>", "about:blank", None,
    ).unwrap();
    page.evaluate(r#"
        const el=document.querySelector('div'), list=el.classList, it=list.values();
        if (it.next().value!=='a') throw Error('first token');
        list.add({toString(){ el.setAttribute('class', 'c d'); return 'e'; }});
        if (it.next().value!=='d' || list.value!=='c d e') throw Error('stale tokens');
        el.classList='x\u00a0y z z';
        if (list.length!==2 || list[0]!=='x\u00a0y' || Object.keys(list).join()!=='0,1')
            throw Error('incorrect indexed properties');
        el.setAttributeNS('urn:test','class','foreign');
        const read=list.item({valueOf(){el.removeAttributeNS(null,'class');return 0;}});
        if (read!==null || list.length!==0) throw Error('stale index after argument conversion');
        list.add('own');
        if (el.getAttributeNS(null,'class')!=='own' || el.getAttributeNS('urn:test','class')!=='foreign')
            throw Error('token write used a namespaced attribute');
    "#, "dom-token-list.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn attribute_callbacks_keep_the_registered_method_and_the_attribute_namespace() {
    let mut page = PageRuntime::from_html(default_limits(), "<x-watch second='b' first='a'></x-watch>", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const calls=[];
        class Watch extends HTMLElement {
            static observedAttributes=['first','second','class'];
            attributeChangedCallback(key,old,value,ns) { calls.push([key,old,value,ns]); }
        }
        customElements.define('x-watch',Watch);
        Watch.prototype.attributeChangedCallback=()=>{throw Error('new method called')};
        const el=document.querySelector('x-watch');
        el.setAttributeNS('urn:test','a:first','n'); el.setAttribute('a:first','m');
        el.classList.add('z'); el.removeAttributeNS('urn:test','first');
        const expected=[['second',null,'b',null],['first',null,'a',null],['first',null,'n','urn:test'],
            ['first','n','m','urn:test'],['class',null,'z',null],['first','m',null,'urn:test']];
        if (JSON.stringify(calls)!==JSON.stringify(expected)) throw Error(JSON.stringify(calls));
    "#).unwrap();
}

#[test]
fn scoped_definitions_upgrade_a_snapshot_in_document_association_order() {
    let mut page = PageRuntime::from_html(default_limits(), "<body></body>", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const registry = new CustomElementRegistry();
        const other = document.implementation.createHTMLDocument('');
        const make = (doc, id) => {
            const el = doc.createElement('x-order', {customElementRegistry:registry});
            el.id = id;
            doc.body.appendChild(el);
            return el;
        };
        make(other, 'first');
        const last = make(document, 'last');
        const log = [];
        class Item extends HTMLElement {
            constructor() { super(); log.push(this.id); if (this.id === 'first') last.remove(); }
        }
        const waiter = registry.whenDefined('x-order');
        if (waiter !== registry.whenDefined('x-order')) throw Error('lost pending promise identity');
        class Broken extends HTMLElement {
            static get disabledFeatures() {
                registry.define('x-nested', Item);
            }
        }
        try { registry.define('x-order', Broken); throw Error('accepted recursive definition'); }
        catch (e) { if (e.name !== 'NotSupportedError') throw e; }
        customElements.define('x-order', class extends HTMLElement {});
        registry.define('x-order', Item);
        if (log.join() !== 'first,last' || !(last instanceof Item)) throw Error('upgrade order: ' + log);
        const root = document.createElement('div', {customElementRegistry:null});
        root.innerHTML = '<x-order></x-order>';
        registry.initialize(root);
        if (!(root.firstChild instanceof Item)) throw Error('failed to initialize null registry');
    "#).unwrap();
}

#[test]
fn imports_select_each_elements_registry_and_respect_shadow_cloning_rules() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const source = document.implementation.createHTMLDocument('');
        const own = new CustomElementRegistry(), fallback = new CustomElementRegistry();
        class Own extends HTMLElement {}
        class Other extends HTMLElement {}
        own.define('x-copy', Own);
        fallback.define('x-copy', Other);
        const container = source.createElement('div');
        const child = source.createElement('x-copy', {customElementRegistry:own});
        child.append(source.createElement('x-copy'));
        container.append(child);
        source.body.append(container);
        const clonedDoc = source.cloneNode(true);
        const clonedChild = clonedDoc.querySelector('x-copy');
        if (!(clonedChild instanceof Own) || clonedChild.ownerDocument !== clonedDoc)
            throw Error('document clone lost scoped element');
        const target = document.importNode(container, {customElementRegistry:fallback});
        if (!(target.firstChild instanceof Own) || !(target.firstChild.firstChild instanceof Other))
            throw Error('registry inherited from intermediate ancestor');
        if (target.firstChild.ownerDocument !== document || child.ownerDocument !== source)
            throw Error('wrong owner document');
        const host = document.createElement('section');
        const shadow = host.attachShadow({mode:'closed', clonable:true, customElementRegistry:own});
        shadow.innerHTML = '<x-copy></x-copy>';
        host.append(document.createElement('p'));
        const clone = host.cloneNode(false);
        if (clone.shadowRoot !== null) throw Error('exposed closed root');
        try { clone.attachShadow({mode:'open'}); throw Error('lost closed root'); }
        catch (e) { if (e.message === 'lost closed root') throw e; }
        const privateHost = document.createElement('div');
        privateHost.attachShadow({mode:'closed'}).innerHTML = '<input value="private">';
        if (privateHost.cloneNode(true).hasChildNodes() || document.importNode(privateHost, true).hasChildNodes())
            throw Error('non-clonable shadow contents escaped into light DOM');
    "#).unwrap();
}

#[test]
fn explicit_global_registry_must_belong_to_the_destination_document() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const frame = document.body.appendChild(document.createElement('iframe')).contentDocument;
        const source = document.createElement('span'), host = frame.createElement('div');
        const create = [
            opts => frame.createElement('span', opts),
            opts => frame.createElementNS('urn:test', 'span', opts),
            opts => frame.importNode(source, opts),
            opts => host.attachShadow({mode:'closed', ...opts}),
        ];
        for (const operation of create) {
            try { operation({customElementRegistry:customElements}); throw Error('accepted foreign registry'); }
            catch (error) { if (error.name !== 'NotSupportedError') throw error; }
            const local = frame.customElementRegistry;
            if (operation({customElementRegistry:local}).customElementRegistry !== local)
                throw Error('lost destination registry');
        }
    "#).unwrap();
}

#[test]
fn shadow_roots_move_with_their_hosts_between_documents() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const host = document.createElement('section'), scoped = new CustomElementRegistry();
        const outer = host.attachShadow({mode:'closed', customElementRegistry:scoped});
        const innerHost = document.createElement('div');
        outer.appendChild(innerHost);
        const inner = innerHost.attachShadow({mode:'closed', customElementRegistry:null});
        customElements.initialize(inner);
        const frame = document.body.appendChild(document.createElement('iframe')).contentDocument;
        const inert = document.implementation.createHTMLDocument('');
        scoped.initialize(inert);
        Object.defineProperty(host, 'nodeType', { get() { throw Error('read author getter'); } });
        for (const dest of [frame, inert, document]) {
            if (dest === inert) dest.adoptNode(host);
            else dest.body.appendChild(host);
            if (outer.ownerDocument !== dest || inner.ownerDocument !== dest || innerHost.ownerDocument !== dest)
                throw Error('adopted shadow tree retained its old document');
            if (outer.customElementRegistry !== scoped ||
                inner.customElementRegistry !== (dest.defaultView?.customElements ?? null))
                throw Error('wrong registry after adoption');
        }
    "#).unwrap();
}

#[test]
fn cloning_nested_declarative_roots_preserves_element_internals_access() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const container = document.createElement('div');
        container.setHTMLUnsafe('<section><template shadowrootmode=open shadowrootclonable>' +
            '<x-item><template shadowrootmode=closed shadowrootclonable>parsed</template></x-item>' +
            '<x-item></x-item></template></section>');
        const host = container.firstChild;
        host.shadowRoot.lastChild.attachShadow({mode:'closed', clonable:true}).textContent = 'private';
        const copies = [host.cloneNode(false), document.importNode(host, true)];
        class Item extends HTMLElement {
            constructor() { super(); this.root = this.attachInternals().shadowRoot; }
        }
        customElements.define('x-item', Item);
        for (const copy of copies) {
            customElements.upgrade(copy);
            const [parsed, scripted] = copy.shadowRoot.children;
            if (parsed.root?.host !== parsed || parsed.root.textContent !== 'parsed' || parsed.shadowRoot)
                throw Error('nested declarative root unavailable to its cloned host');
            if (scripted.root !== null || scripted.shadowRoot !== null)
                throw Error('pre-upgrade closed root exposed');
            try { scripted.attachShadow({mode:'closed'}); throw Error('lost script-created root'); }
            catch (e) { if (e.name !== 'NotSupportedError') throw e; }
            if (parsed.attachShadow({mode:'closed'}) !== parsed.root || parsed.root.firstChild)
                throw Error('cloned declarative root could not be reused');
        }
    "#).unwrap();
}

#[test]
fn sibling_markup_stays_in_its_closed_root_and_uses_its_registry() {
    let mut page = PageRuntime::from_html(default_limits(), "", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const host = document.createElement('section'), scope = new CustomElementRegistry();
        const root = host.attachShadow({mode:'closed', customElementRegistry:scope});
        const light = document.createElement('u');
        const anchor = document.createElement('i');
        root.appendChild(anchor);
        host.appendChild(light);
        const seen = [];
        scope.define('x-private', class extends HTMLElement {
            constructor() { super(); seen.push(this.getRootNode()); }
        });
        customElements.define('x-private', class extends HTMLElement {});
        const observer = new MutationObserver(() => {});
        observer.observe(root, {childList:true});
        observer.observe(host, {childList:true});
        anchor.insertAdjacentHTML('beforebegin', '<x-private></x-private>');
        anchor.insertAdjacentHTML('afterend', '<b><x-private></x-private></b>');
        anchor.outerHTML = '<x-private></x-private>';
        const [first, replacement, last] = root.children;
        if (seen.length !== 3 || seen.some(r => r !== root) || anchor.parentNode ||
            first.customElementRegistry !== scope || last.firstChild.customElementRegistry !== scope)
            throw Error('upgrade used the wrong tree or registry');
        if (host.innerHTML !== '<u></u>' || host.querySelector('x-private') || host.shadowRoot !== null)
            throw Error('markup escaped its closed root');
        const records = observer.takeRecords();
        if (records.length !== 3 || records.some(r => r.target !== root) ||
            records[0].nextSibling !== anchor || records[1].previousSibling !== anchor ||
            records[2].previousSibling !== first || records[2].nextSibling !== last ||
            records[2].removedNodes[0] !== anchor || records[2].addedNodes[0] !== replacement)
            throw Error('incorrect child-list mutation records');
    "#).unwrap();
}

#[test]
fn document_parser_requires_shadow_flags_and_preserves_nested_null_registries() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<div id="closed"><template shadowrootmode="closed">private</template></div>
           <div id="open"><template shadowrootmode="open"><b></b></template></div>
           <div id="outer"><template shadowrootmode="open" shadowrootclonable="false">
             <section><template shadowrootmode="open" shadowrootcustomelementregistry
                 shadowrootclonable shadowrootdelegatesfocus shadowrootserializable><b></b></template></section>
           </template></div>"#,
        "about:blank",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(&mut page, r#"
        const closed = document.getElementById('closed');
        if (closed.getHTML({serializableShadowRoots:true}) !== '') throw Error('serialized a private root');
        closed.cloneNode(true).attachShadow({mode:'open'});
        const open = document.getElementById('open').shadowRoot;
        if (open.clonable || open.serializable || open.delegatesFocus ||
            open.customElementRegistry !== customElements || open.firstChild.customElementRegistry !== customElements)
            throw Error('wrong defaults for an unmarked root');
        const outer = document.getElementById('outer');
        for (const host of [outer, outer.cloneNode(true)]) {
            const nested = host.shadowRoot.firstElementChild.shadowRoot;
            if (!nested.clonable || !nested.serializable || !nested.delegatesFocus ||
                nested.customElementRegistry !== null || nested.firstChild.customElementRegistry !== null)
                throw Error('lost nested registry or explicit flags');
        }
    "#).unwrap();
}

#[test]
fn shadow_markup_preserves_light_children_and_opt_in_boundaries() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<div id=h>a<template shadowrootmode=open><span>shadow</span></template>b</div>"#,
        "about:blank",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    eval(&mut page, r#"
        const el = document.getElementById('h'), root = el.shadowRoot;
        if (typeof __agentBrowserAttachParsedTemplate !== 'undefined') throw Error('exposed parser hook');
        if (el.textContent !== 'ab' || el.innerHTML !== 'ab' || root.textContent !== 'shadow')
            throw Error('mixed light and shadow children');
        if (root.firstChild.parentNode !== root || root.firstChild.parentElement ||
            el.querySelector('span') || root.firstChild.nextSibling ||
            el.getElementsByTagName('span').length || el.contains(root.firstChild) || !root.contains(root.firstChild))
            throw Error('crossed shadow boundary');
        if (new XMLSerializer().serializeToString(el).includes('shadow')) throw Error('XML exposed shadow');
        el.textContent = 'light';
        if (root.innerHTML !== '<span>shadow</span>') throw Error('light setter cleared shadow');
        root.setHTMLUnsafe('<div><template shadowrootmode=closed shadowrootserializable>nested</template></div>');
        if (root.innerHTML !== '<div></div>' || !root.getHTML({serializableShadowRoots:true}).includes('nested'))
            throw Error('nested shadow serialization');
        if (el.attachShadow({mode:'open'}) !== root || root.firstChild || el.innerHTML !== 'light')
            throw Error('declarative root reuse');
        const markup = '<div><template shadowrootmode=open></template></div>';
        el.innerHTML = markup;
        if (el.firstChild.shadowRoot || !el.querySelector('template')) throw Error('innerHTML opted in');
        el.setHTMLUnsafe(markup);
        if (!el.firstChild.shadowRoot || el.querySelector('template')) throw Error('unsafe setter did not opt in');
    "#).unwrap();
}

#[test]
fn parser_runs_shadow_scripts_only_after_their_root_attaches() {
    let mut page = PageRuntime::load_html(
        default_limits(),
        r#"<script>globalThis.seen = [];</script>
           <div id=h><template shadowrootmode=open><script>seen.push(!!h.shadowRoot)</script>
           <template><script>seen.push('inert')</script></template></template></div>
           <script>customElements.define('no-shadow', class extends HTMLElement {
               static disabledFeatures = ['shadow'];
           });</script>
           <no-shadow><template shadowrootmode=open><script>seen.push('disabled')</script></template></no-shadow>"#,
        "about:blank", None, Duration::from_secs(2),
    ).unwrap();
    eval(&mut page, "if (seen.join() !== 'true' || !document.querySelector('no-shadow template')) throw Error(seen)").unwrap();
}

#[test]
fn clone_and_import_use_internal_node_identity_and_attribute_state() {
    let mut page = PageRuntime::from_html(default_limits(), "<div a='hello'></div>", "about:blank", None).unwrap();
    eval(&mut page, r#"
        const el = document.querySelector('div'), attr = el.attributes[0];
        const target = document.implementation.createHTMLDocument();
        attr.cloneNode = () => { throw Error('called author code'); };
        Object.defineProperty(attr, 'ownerDocument', { get() { throw Error('read author getter'); } });
        el.setAttribute('a','updated');
        target.adoptNode(el);
        for (const [doc, copy] of [[target, Node.prototype.cloneNode.call(attr)], [document, document.importNode(attr)]]) {
            if (copy.ownerElement || copy.ownerDocument !== doc || copy.value !== 'updated')
                throw Error('attribute clone lost ownership or value');
        }
        for (const f of [() => Node.prototype.cloneNode.call(Object.create(el)),
                         () => target.importNode(Object.create(el))]) {
            try { f(); throw Error('accepted inherited identity'); } catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        let connected = 0;
        class Item extends HTMLElement {
            get isConnected() { throw Error('read author getter'); }
            connectedCallback() { connected++; }
        }
        customElements.define('x-cloned', Item);
        const copy = document.createElement('x-cloned').cloneNode();
        if (!(copy instanceof Item) || connected) throw Error('incorrect detached upgrade');
    "#).unwrap();
}

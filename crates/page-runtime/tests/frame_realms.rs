use agent_browser_page_runtime::{EventTargetId, Limits, PageRuntime};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);

fn page(html: &str) -> PageRuntime {
    PageRuntime::load_html(
        Limits {
            memory_bytes: 24 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        html,
        "https://frames.test/",
        None,
        TIMEOUT,
    )
    .unwrap()
}

#[test]
fn client_rect_snapshots_keep_their_geometry_and_clone_into_the_receiving_realm() {
    let mut page = page("<iframe srcdoc='<div style=width:30px></div>'></iframe>");
    page.evaluate(r#"
        const frame = document.querySelector('iframe').contentWindow;
        const target = frame.document.querySelector('div'), Rect = frame.DOMRect;
        frame.DOMRect = null;
        const r = target.getBoundingClientRect();
        if (!(r instanceof Rect) || r instanceof DOMRect || r.width !== 30)
            throw Error('wrong frame or dimensions');
        target.style.width = '40px';
        if (r.width !== 30 || target.getBoundingClientRect().width !== 40) throw Error('not a snapshot');
        Object.getOwnPropertyDescriptor(DOMRect.prototype, 'width').set.call(r, -8);
        const list = target.getClientRects();
        if (!(list instanceof frame.DOMRectList) || list[0] !== list.item(0) || [...list][0].width !== 40)
            throw Error('wrong list realm or entries');
        target.style.cssText = 'width:0;height:0';
        if (target.getClientRects().length !== 1 || list[0].width !== 40) throw Error('empty box or stale list');
        target.style.display = 'contents';
        if (target.getClientRects().length !== 0) throw Error('box for display:contents');
        const x = r.x;
        Object.defineProperty(r, 'x', {get() { throw Error('read an expando'); }});
        const copy = structuredClone(r);
        if (!(copy instanceof DOMRect) || copy.left !== x-8 || copy.right !== x ||
            DOMRectReadOnly.prototype.toJSON.call(r).x !== x) throw Error('lost geometry');
        const other = frame.structuredClone(new DOMRectReadOnly(1,2,3,4));
        if (!(other instanceof frame.DOMRectReadOnly) || other instanceof Rect || other.right !== 4)
            throw Error('lost read-only interface');
    "#, "client-rects.js", TIMEOUT).unwrap();
}

#[test]
fn geometry_clone_preserves_quad_point_identity_in_the_receiving_frame() {
    let mut page = page("<iframe srcdoc=''></iframe>");
    page.evaluate(r#"
        const w = document.querySelector('iframe').contentWindow;
        const q = DOMQuad.fromRect({x:2,y:3,width:4,height:-2});
        const p = q.p1;
        Object.defineProperty(p, 'x', {get() {throw Error('read point expando');}});
        Object.defineProperty(q, 'p2', {get() {throw Error('read quad expando');}});
        const Point = w.DOMPoint, Quad = w.DOMQuad;
        w.DOMPoint = w.DOMQuad = null;
        const [corner, copy, readonly] = w.structuredClone([p,q,new DOMPointReadOnly(1,2,3,0)]);
        if (!(copy instanceof Quad) || !(corner instanceof Point) || corner!==copy.p1 ||
            copy.toJSON().p1!==corner || corner.x!==2) throw Error('clone lost point identity');
        corner.x=-4;
        const bounds=copy.getBounds();
        if (!(bounds instanceof w.DOMRect) || bounds.left!==-4 || bounds.width!==10 || bounds.height!==2 ||
            q.getBounds().width!==4) throw Error('wrong bounds after corner mutation');
        const direction=readonly.matrixTransform({e:20,f:10});
        if (!(direction instanceof Point) || direction.x!==1 || direction.y!==2 || direction.w!==0 ||
            !(readonly instanceof w.DOMPointReadOnly) || readonly instanceof Point) throw Error('direction or realm lost');
    "#, "quad-clone.js", TIMEOUT).unwrap();
}

#[test]
fn matrix_operations_use_the_receiver_realm_and_do_not_mutate_readonly_objects() {
    let mut page = page("<iframe srcdoc='<canvas></canvas>'></iframe>");
    page.evaluate(r#"
        const w=document.querySelector('iframe').contentWindow, Matrix=w.DOMMatrix;
        const m=w.document.querySelector('canvas').getContext('2d').getTransform();
        if (!(m instanceof Matrix) || m instanceof DOMMatrix) throw Error('wrong canvas snapshot realm');
        const read=new w.DOMMatrixReadOnly([1,0,0,1,10,20]);
        const frozen=read.translate(2).scale(4,5).rotate(90);
        if (!(frozen instanceof Matrix) || read.e!==10 || frozen.e!==12) throw Error('mutable alias');
        try { Matrix.prototype.translateSelf.call(read,3); throw Error('mutated readonly'); }
        catch(e) { if (!(e instanceof w.TypeError)) throw e; }
        const projective=Matrix.fromFloat64Array(new Float64Array([0,1,0,0, 0,0,1,0, 0,0,0,1, 1,0,0,0]));
        const p=projective.transformPoint({x:1,y:2,z:3,w:4});
        if (!(p instanceof w.DOMPoint) || String([p.x,p.y,p.z,p.w])!=='4,1,2,3' ||
            !projective.multiply(projective.inverse()).isIdentity) throw Error('projective inverse');
        const copy=structuredClone(projective);
        if (!(copy instanceof DOMMatrix) || copy.is2D || copy.m34!==1) throw Error('matrix clone');
    "#, "matrix-operations.js", TIMEOUT).unwrap();
}

#[test]
fn css_transform_strings_compose_and_invalid_replacements_leave_the_matrix_intact() {
    let mut page = page("<iframe srcdoc=''></iframe>");
    page.evaluate(r#"
        const w=document.querySelector('iframe').contentWindow, m=new w.DOMMatrix();
        if (m.setMatrixValue('translate3d(1in, 2.54cm, 10px) rotateY(.25turn) scale3d(2,3,4)')!==m)
            throw Error('setMatrixValue receiver');
        const p=m.transformPoint({x:1,y:2,z:3});
        if (m.is2D || Math.abs(p.x-108)>1e-10 || Math.abs(p.y-102)>1e-10 || Math.abs(p.z-8)>1e-10)
            throw Error('3D composition');
        const before=m.toString();
        for(const invalid of ['rotate(1px)','translateX(0%)','scale(1 2)','perspective(-3px)','calc(1 + 2)']) {
            try {m.setMatrixValue(invalid);throw Error('accepted '+invalid);}
            catch(e) {if (!(e instanceof w.DOMException) || e.name!=='SyntaxError') throw e;}
            if (m.toString()!==before) throw Error('partial update');
        }
        m.setMatrixValue('translate(calc(1px + 0.000000001px),0) skewY(50grad)');
        if (!m.is2D || Math.abs(m.e-1.000000001)>1e-12 || Math.abs(m.b-1)>1e-12) throw Error('precision or reset');
        if (new DOMMatrix('perspective(2px)').m34!==-0.5 || new DOMMatrix('rotateZ(0deg)').is2D)
            throw Error('3D transform classification');
    "#,"css-matrix.js",TIMEOUT).unwrap();
}

#[test]
fn worker_matrices_keep_numeric_operations_and_do_not_expose_window_css_methods() {
    let mut page = page("");
    page.register_module("/matrix-worker.js",r#"
        'use strict';
        onmessage=({data:m})=>{
            if (self.DOMMatrix!==DOMMatrix || !(m instanceof DOMMatrix) || 'setMatrixValue' in m ||
                String(m)!=='[object DOMMatrix]' || 'WebKitCSSMatrix' in self)
                throw Error('worker matrix prototype');
            for (const C of [DOMMatrix,DOMMatrixReadOnly]) {
                for (const s of ['', 'matrix(1,0,0,1,0,0)']) {
                    try {new C(s);throw Error('accepted CSS');} catch(e) {if (!(e instanceof TypeError)) throw e;}
                }
            }
            const q=structuredClone(new DOMQuad(m.transformPoint({x:3,y:4})));
            if (!(q instanceof DOMQuad) || !(q.p1 instanceof DOMPoint) || q.p1.x!==6 || q.p1.y!==8)
                throw Error('worker clone');
            postMessage(m.inverse());
        };
    "#).unwrap();
    page.evaluate(
        r#"
        globalThis.workerResult='';
        const worker=new Worker('/matrix-worker.js');
        worker.onmessage=e=>workerResult=e.data instanceof DOMMatrix && e.data.toString();
        worker.onerror=e=>workerResult=e.message;
        worker.postMessage(new DOMMatrix('scale(2)'));
    "#,
        "matrix-window.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(100), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("workerResult", "result.js", TIMEOUT)
            .unwrap(),
        "matrix(0.5, 0, 0, 0.5, 0, 0)"
    );
}

#[test]
fn offsets_follow_changes_to_the_containing_block_in_the_elements_document() {
    let mut page = page(
        r#"<iframe srcdoc="<main style='position:relative;border:3px solid;padding:10px'><section style='padding:4px'><div></div></section></main>"></iframe>"#,
    );
    page.evaluate(r#"
        const f = document.querySelector('iframe'), d = f.contentDocument;
        const section = d.querySelector('section'), target = d.querySelector('div');
        if (target.offsetParent !== d.querySelector('main') || target.offsetLeft !== 14)
            throw Error('offset must skip static ancestors inside the frame');
        section.style.willChange = 'position';
        if (target.offsetParent !== section || target.offsetLeft !== 4) throw Error('stale parent');
        section.style.transform = 'translateX(50px)';
        if (target.offsetLeft !== 4) throw Error('translation changed offset');
        section.style.display = 'none';
        if (target.offsetParent !== null || target.offsetLeft || target.offsetWidth)
            throw Error('hidden frame descendant has a box');
        section.style.display = 'contents';
        if (section.offsetWidth || section.offsetHeight || target.offsetParent !== d.querySelector('main'))
            throw Error('display:contents generated a principal box');
        target.remove();
        if (target.offsetParent !== null || target.offsetTop) throw Error('detached offset');
    "#, "offset-frame.js", TIMEOUT).unwrap();
}

#[test]
fn client_metrics_use_each_documents_viewport_and_the_elements_padding_box() {
    let mut page = page(
        r#"<!doctype html><iframe style="width:90px;height:60px"
        srcdoc="<!doctype html><body style='height:200px'>"></iframe>"#,
    );
    page.evaluate(r#"
        const f = document.querySelector('iframe');
        let doc = f.contentDocument;
        if (doc.documentElement.clientWidth !== 90 || doc.documentElement.clientHeight !== 60)
            throw Error('child standards viewport');
        f.srcdoc = "<body style='height:200px'><div style='width:20px;height:15px;padding:3px;border:2px solid'></div>";
        doc = f.contentDocument;
        if (doc.compatMode !== 'BackCompat' || doc.body.clientWidth !== 90 || doc.body.clientHeight !== 60)
            throw Error('child quirks viewport');
        const inner = doc.querySelector('div');
        if (inner.offsetWidth !== 30 || inner.clientWidth !== 26 || inner.clientHeight !== 21 ||
            inner.clientLeft !== 2 || inner.clientTop !== 2) throw Error('wrong box edges');
        inner.remove();
        if (inner.clientWidth || inner.clientHeight || inner.clientLeft || inner.clientTop)
            throw Error('detached box');
    "#, "client-metrics.js", TIMEOUT).unwrap();
}

#[test]
fn named_window_access_follows_frame_and_element_lifetimes() {
    let mut page = page("<iframe name='first'></iframe><form name='group'></form><img id='group'>");
    page.evaluate(r#"
        'use strict';
        const f = document.querySelector('iframe'), old = f.contentWindow;
        const group = window.group, img = document.querySelector('img');
        if (first !== old || old.name !== 'first' || group.length !== 2) throw Error('initial names');
        try { absentName; throw Error('missing identifier resolved'); }
        catch (e) { if (!(e instanceof ReferenceError)) throw e; }
        window.group = 42;
        if (group[1] !== img || window.group !== 42) throw Error('shadow');
        delete window.group;
        document.body.prepend(img);
        if (group[0] !== img || window.group[0] !== img) throw Error('tree order');
        old.name = '\ud800';
        if ('first' in window || window['\ud800'] !== old || '\ufffd' in window ||
            f.name !== 'first' || old.name !== '\ud800') throw Error('independent DOMStrings');
        f.srcdoc = '<body>';
        const next = f.contentWindow;
        old.name = 'stale';
        if (next === old || next.name !== '\ud800' || 'stale' in window) throw Error('navigation');
        f.setAttribute('name', 'attr');
        if (window.attr !== next || '\ud800' in window || next.name !== 'attr') throw Error('attribute change');
        next.name = 'removed';
        f.remove();
        document.body.append(f);
        if ('removed' in window || f.contentWindow.name !== 'attr') throw Error('new browsing context');
    "#, "window-names.js", TIMEOUT).unwrap();
}

#[test]
fn named_properties_use_the_childs_intrinsics_and_only_enumerate_the_tag() {
    let mut page = page("<iframe></iframe>");
    page.evaluate(r#"
        'use strict';
        const w = document.querySelector('iframe').contentWindow, proto = w.EventTarget.prototype;
        w.EventTarget = null;
        const named = Object.getPrototypeOf(w.Window.prototype);
        const item = w.document.createElement('div');
        item.id = 'match'; w.document.body.append(item);
        if (!(w.Window instanceof w.Function) || Object.getPrototypeOf(named) !== proto || named.match !== item ||
            Reflect.ownKeys(named).length !== 1 || Reflect.ownKeys(named)[0] !== Symbol.toStringTag ||
            Reflect.defineProperty(named, 'match', {value: 1})) throw Error('descriptor');
        try { named.match = 1; throw Error('writable on named properties object'); }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        w.Object.prototype.match = 'inherited';
        if (Object.hasOwn(named, 'match') || named.match !== 'inherited') throw Error('child prototype');
        delete w.Object.prototype.match;
        if (named.match !== item) throw Error('hidden after delete');
    "#, "window-properties.js", TIMEOUT).unwrap();
}

#[test]
fn missing_frame_globals_recheck_both_dom_membership_and_the_observed_realm() {
    let mut page = page("<iframe></iframe><iframe></iframe>");
    page.evaluate(r#"
        const [a, b] = document.querySelectorAll('iframe');
        const w = a.contentWindow, other = b.contentWindow;
        if ('late' in w || other.late !== undefined) throw Error('initial lookup');
        const element = w.document.createElement('p'); element.id = 'late';
        if (w.late !== undefined) throw Error('detached element');
        w.document.body.append(element);
        if (w.late !== element || 'late' in other) throw Error('tree scope');
        b.contentDocument.body.append(element);
        if ('late' in w || other.late !== element) throw Error('adoption');
        if (other.afterInit !== undefined || w.afterInit !== undefined) throw Error('initial global');
        other.Object.prototype.afterInit = 42;
        if (other.afterInit !== 42 || w.afterInit !== undefined) throw Error('prototype visibility');
    "#, "frame-name-invalidation.js", TIMEOUT).unwrap();
}

#[test]
fn named_lookup_keeps_a_disconnected_prototype_alive_through_page_callbacks() {
    let mut page = page("<body>");
    page.evaluate(r#"
        for (const op of ['get', 'has', 'set']) {
            const f = document.createElement('iframe'); document.body.append(f);
            const w = f.contentWindow;
            const node = w.document.createElement('p'); node.id = 'needle'; w.document.body.append(node);
            const proto = w.Window.prototype;
            const receiver = Object.create(Object.getPrototypeOf(proto));
            Object.setPrototypeOf(proto, null);
            Object.setPrototypeOf(w.EventTarget.prototype, new Proxy({needle: 17}, {
                has(target, key) {
                    if (key === 'needle') Object.setPrototypeOf(receiver, null);
                    return Reflect.has(target, key);
                }
            }));
            const result = op === 'get' ? receiver.needle : op === 'has' ? 'needle' in receiver :
                Reflect.set(receiver, 'needle', 23) && receiver.needle === 23;
            if (result !== (op === 'get' ? 17 : true) || Object.getPrototypeOf(receiver) !== null)
                throw Error(op);
            f.remove();
        }
    "#, "disconnect-named-prototype.js", TIMEOUT).unwrap();
}

#[test]
fn child_event_targets_share_listener_registration_but_keep_their_own_realm() {
    let mut page = page("<iframe></iframe>");
    page.evaluate(r#"
        const frame = document.querySelector('iframe'), w = frame.contentWindow;
        const C = w.EventTarget, target = new C(), seen = [];
        w.EventTarget = w.Map = null;
        if (target instanceof EventTarget || Object.getPrototypeOf(C.prototype) !== w.Object.prototype ||
            !(C.prototype.dispatchEvent instanceof w.Function) ||
            Object.getPrototypeOf(w.MessagePort.prototype) !== C.prototype) throw Error('wrong realm');
        try { target.dispatchEvent(null); throw Error('accepted null'); }
        catch (e) { if (!(e instanceof w.TypeError)) throw e; }
        EventTarget.prototype.addEventListener.call(target, 'x', () => {
            seen.push('first');
            frame.remove();
        });
        target.addEventListener('x', {get handleEvent() {seen.push('second')}});
        const ev = new Event('x');
        if (!target.dispatchEvent(ev) || ev.target !== target || ev.currentTarget !== null ||
            seen.join() !== 'first') throw Error('inactive dispatch: ' + seen);
    "#, "child-event-target.js", TIMEOUT).unwrap();
}

#[test]
fn host_dispatch_rechecks_the_node_document_after_a_listener_adopts_the_target() {
    let mut page = page("<button></button><iframe></iframe>");
    let button = page.query_selector("button").unwrap().unwrap();
    page.evaluate(
        r#"
        const b = document.querySelector('button'), f = document.querySelector('iframe'), seen = [];
        b.addEventListener('click', () => {
            seen.push('first');
            f.contentDocument.body.append(b);
            f.remove();
        }, true);
        b.onclick = () => seen.push('inline');
        b.addEventListener('click', () => seen.push('second'));
    "#,
        "host-adoption.js",
        TIMEOUT,
    )
    .unwrap();
    page.dispatch_event(EventTargetId::Node(button), "click", true, true, TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("seen.join()", "seen.js", TIMEOUT)
            .unwrap(),
        "first"
    );
}

#[test]
fn transferred_ports_deliver_their_pending_graph_in_the_new_window() {
    let mut page = page("<iframe></iframe>");
    page.evaluate(r#"
        const child = frames[0], a = new MessageChannel(), b = new MessageChannel();
        const buffer = new Uint8Array([42]).buffer, view = new DataView(buffer);
        const data = {view, buffer, port:b.port1, error:new RangeError('old', {cause:view})};
        data.map = new Map([[data, view]]);
        a.port1.postMessage(data, [buffer, b.port1]);
        if (!buffer.detached) throw Error('buffer still attached');
        const C = child.MessageEvent, P = child.MessagePort;
        if (Object.getPrototypeOf(C) !== child.Event || P === MessagePort || child.MessageChannel === MessageChannel) throw Error('wrong constructors');
        child.MessageEvent = child.MessagePort = null;
        const order = [];
        b.port2.onmessage = e => order.push(e.data);
        Object.defineProperty(RangeError.prototype, 'name', { get() {throw Error('read name twice')}, configurable:true });
        child.onmessage = e => {
            if (Object.getPrototypeOf(e) !== C.prototype || !(e instanceof child.Event) ||
                !e.isTrusted || e.data !== e.ports[0] || !(e.data instanceof P) ||
                Object.getPrototypeOf(e.ports) !== child.Array.prototype || !Object.isFrozen(e.ports))
                throw Error('window transfer realm');
            order.push('window');
            e.data.onmessage = m => {
                const d = m.data;
                if (!(m instanceof C) || !(d instanceof child.Object) || !(d.view instanceof child.DataView) ||
                    !(d.buffer instanceof child.ArrayBuffer) || d.view.buffer !== d.buffer || d.view.getUint8(0) !== 42 ||
                    !(d.map instanceof child.Map) || d.map.get(d) !== d.view || !(d.error instanceof child.RangeError) ||
                    d.error.cause !== d.view || !(d.port instanceof P) || m.ports[0] !== d.port ||
                    Object.getPrototypeOf(m.ports) !== child.Array.prototype) throw Error('lost pending graph');
                d.port.postMessage('reply');
                order.push('queued');
            };
        };
        child.postMessage(a.port2, '*', [a.port2]);
    "#, "move-port.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    assert_eq!(
        page.evaluate_to_string("order.join()", "order.js", TIMEOUT)
            .unwrap(),
        "window,queued,reply"
    );
}

#[test]
fn child_message_event_initialization_uses_its_own_ports_array() {
    let mut page = page("<iframe></iframe>");
    page.evaluate(r#"
        const w = frames[0], ch = new w.MessageChannel(), e = w.document.createEvent('MessageEvent');
        if (Object.getPrototypeOf(e) !== w.MessageEvent.prototype || e.isTrusted ||
            !(new w.MessageEvent('x').ports instanceof w.Array)) throw Error('constructor realm');
        const borrowed = Object.getOwnPropertyDescriptor(MessageChannel.prototype, 'port1').get;
        if (borrowed.call(ch) !== ch.port1) throw Error('channel brand did not cross realms');
        const old = e.ports;
        e.initMessageEvent('x', true, true, 7, '\ud800', 'id', w, [ch.port1]);
        if (e.ports === old || !(e.ports instanceof w.Array) || e.ports[0] !== ch.port1 ||
            e.data !== 7 || e.origin !== '\ufffd' || e.source !== w) throw Error('reinitialization');
        for (const init of [{ports:[{}]}, {ports:null}, {source:{}}]) {
            try { new w.MessageEvent('x', init); throw Error('accepted bad input'); }
            catch (ex) { if (!(ex instanceof w.TypeError)) throw ex; }
        }
        ch.port2.onmessage = () => { throw Error('replaced handler ran'); };
        const order = [];
        ch.port2.addEventListener('message', () => order.push('listener'));
        ch.port2.onmessage = function(ev) {
            if (this !== ch.port2) throw Error('wrong handler receiver');
            order.push('handler');
            ev.initMessageEvent('ignored');
            if (ev.type === 'message' && ev.isTrusted && ev.data === 2 && ev.ports instanceof w.Array)
                globalThis.checked = true;
        };
        ch.port1.postMessage(2);
    "#, "message-event.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "checked && order.join() === 'handler,listener'",
            "check.js",
            TIMEOUT
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn cloned_graphs_use_the_receiving_window_even_when_its_globals_are_replaced() {
    let mut page = page("<iframe></iframe><iframe></iframe>");
    page.evaluate(
        r#"
        const [method, dest] = [frames[0], frames[1]];
        const view = new Uint8Array([42]), buffer = view.buffer, array = [view, new DataView(buffer)];
        const data = {buffer, array, map:new Map(), set:new Set(), date:new Date(123),
            regexp:/ok/g, box:Object(45n), error:new TypeError('bad', {cause:array})};
        data.map.set(data, array); data.set.add(data);
        const C = {};
        for (const name of ['Array', 'Object', 'ArrayBuffer', 'Uint8Array', 'DataView', 'Map',
                            'Set', 'Date', 'RegExp', 'BigInt', 'TypeError']) {
            C[name] = dest[name];
            Object.defineProperty(dest, name, {get() {throw Error('read global ' + name)}});
        }
        function check(d) {
            for (const [name, item] of Object.entries({Object:d, Array:d.array, ArrayBuffer:d.buffer,
                Uint8Array:d.array[0], DataView:d.array[1], Map:d.map, Set:d.set, Date:d.date,
                RegExp:d.regexp, BigInt:d.box, TypeError:d.error})) {
                if (Object.getPrototypeOf(item) !== C[name].prototype) throw Error('wrong realm: ' + name);
            }
            if (d.array[0].buffer !== d.buffer || d.array[1].getUint8(0) !== 42 ||
                d.error.cause !== d.array || d.map.get(d) !== d.array || !d.set.has(d) ||
                d.date.getTime() !== 123 || d.box.valueOf() !== 45n) throw Error('broken clone');
        }
        check(method.structuredClone.call(dest, data));
        if (!(dest.structuredClone({a:1}) instanceof C.Object)) throw Error('flat record realm');
        try { method.structuredClone.call({}, 1); throw Error('invalid receiver'); }
        catch (e) { if (!(e instanceof method.TypeError)) throw e; }
        let delivered = false;
        dest.onmessage = e => { check(e.data); delivered = true; };
        window.postMessage.call(dest, data, '*', [buffer]);
        if (!buffer.detached || delivered) throw Error('incorrect transfer timing');
    "#,
        "clone-realms.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    assert_eq!(
        page.evaluate_to_string("delivered", "delivered.js", TIMEOUT)
            .unwrap(),
        "true"
    );
}

#[test]
fn iframe_callbacks_keep_their_own_global_even_when_bound_or_proxied() {
    let mut page = page("<iframe></iframe><iframe></iframe><iframe></iframe>");
    page.evaluate(
        r#"
        const [scheduler, owner, errors] = [frames[0], frames[1], frames[2]];
        const result = [];
        window.onerror = scheduler.onerror = errors.onerror = () => result.push('wrong window');
        owner.reportError = () => result.push('overridable reporter');
        owner.onerror = (message, url, line, col, error) => {
            result.push(error instanceof errors.Error && !(error instanceof owner.Error));
            return true;
        };
        const fn = owner.Function('throw new parent.frames[2].Error("expected")');
        scheduler.queueMicrotask(fn.bind(scheduler));
        scheduler.setTimeout(new Proxy(fn, {}), 0);
    "#,
        "callbacks.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result.join()", "result.js", TIMEOUT)
            .unwrap(),
        "true,true"
    );
}

#[test]
fn child_constructors_have_own_descriptors_and_can_be_deleted() {
    let mut page = page("<iframe></iframe>");
    assert_eq!(
        page.evaluate_to_string(
            r#"
        const child = frames[0];
        const descriptor = Object.getOwnPropertyDescriptor(child, 'Array');
        const distinct = child.Array !== Array;
        const deleted = delete child.Array;
        [descriptor?.configurable, descriptor?.writable, descriptor?.enumerable,
         distinct, deleted, 'Array' in child].join();
    "#,
            "properties.js",
            TIMEOUT
        )
        .unwrap(),
        "true,true,false,true,true,false"
    );
}

#[test]
fn inherited_policy_blocks_eval_but_allows_an_authorized_child_script() {
    let mut page = page(
        r#"<meta http-equiv="Content-Security-Policy" content="script-src 'self' 'unsafe-inline'"><iframe srcdoc="<script>window.ran = true</script>"></iframe>"#,
    );
    assert_eq!(
        page.evaluate_to_string(
            r#"
        const child = frames[0];
        let blocked = false;
        try { child.eval('window.dynamic = true'); }
        catch (e) { blocked = e instanceof child.EvalError; }
        [child.ran, blocked, child.dynamic === undefined].join();
    "#,
            "policy.js",
            TIMEOUT
        )
        .unwrap(),
        "true,true,true"
    );
}

#[test]
fn policy_tightens_at_the_meta_and_parser_scripts_do_not_call_page_eval() {
    let mut page = page("<body></body>");
    page.evaluate(r#"
        const f = document.createElement('iframe');
        f.srcdoc = `<script>window.log = [eval('1')]; window.saved = eval; eval = () => log.push('intercepted');</script>
            <meta http-equiv="Content-Security-Policy" content="script-src 'unsafe-inline' 'report-sample'">
            <script>log.push(2); throw Error();</script><script>log.push(3);</script>`;
        document.body.append(f);
        const w = f.contentWindow, reports = [];
        w.document.addEventListener('securitypolicyviolation', e => reports.push(e));
        const constructors = [w.Function, w.saved];
        for (const compile of constructors) {
            try { compile('42'); throw Error('accepted blocked compilation'); }
            catch (e) { if (!(e instanceof w.EvalError)) throw e; }
        }
        if (eval('2 + 2') !== 4 || w.log.join() !== '1,2,3') throw Error(w.log);
    "#,"ordering.js",TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(5), TIMEOUT)
        .unwrap();
    assert_eq!(page.evaluate_to_string(
        "reports.length === 2 && reports.every(e => e.target === w.document && e.blockedURI === 'eval') && reports[0].sample === 'function anonymous(\\n) {\\n42\\n}' && reports[1].sample === '42'",
        "reports.js",TIMEOUT).unwrap(), "true");
}

#[test]
fn sandboxed_same_origin_frame_preserves_inherited_eval_policy() {
    let mut page = page(
        r#"<meta http-equiv="Content-Security-Policy" content="script-src 'unsafe-inline'">
        <iframe sandbox="allow-same-origin" srcdoc="<body><noscript><b>inert</b></noscript><script>window.ran=true</script>"></iframe>"#,
    );
    assert_eq!(
        page.evaluate_to_string(
            r#"
        const w = frames[0]; let blocked = false;
        try { w.eval('42'); } catch(e) { blocked = e instanceof w.EvalError; }
        [w.ran === undefined, !!w.document.querySelector('noscript b'), blocked].join();
    "#,
            "sandbox.js",
            TIMEOUT
        )
        .unwrap(),
        "true,true,true"
    );
}

#[test]
fn messages_from_child_scripts_identify_the_sending_window() {
    let mut page = page("<body></body>");
    page.evaluate(
        r#"
        const frame = document.createElement('iframe');
        let correct = false;
        addEventListener('message', e => { correct = e.source === frame.contentWindow; });
        frame.srcdoc = '<script>parent.postMessage(42, "*")<\/script>';
        document.body.append(frame);
        void frame.contentWindow;
    "#,
        "message.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(100), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("correct", "message.js", TIMEOUT)
            .unwrap(),
        "true"
    );
}

#[test]
fn fetched_child_uses_its_response_policy_for_dynamic_code() {
    let mut page = page("<body></body>");
    page.set_csp_header("script-src 'self'").unwrap();
    page.register_virtual_response_with_headers(
        "/child", 200,
        vec![("Content-Type".into(),"text/html".into()),("Content-Security-Policy".into(),"script-src 'unsafe-inline' 'unsafe-eval'".into())],
        "<script>try { parent.eval('1'); } catch(e) { window.parentBlocked = e instanceof parent.EvalError; }</script>"
    ).unwrap();
    assert_eq!(
        page.evaluate_to_string(
            r#"
        const f = document.createElement('iframe');
        f.src = '/child'; document.body.append(f);
        const w = f.contentWindow;
        [w.parentBlocked, w.eval('19'), w.Function('return 23')()].join();
    "#,
            "response-policy.js",
            TIMEOUT
        )
        .unwrap(),
        "true,19,23"
    );
}

#[test]
fn borrowed_window_messages_keep_the_invoker_and_skip_detached_targets() {
    let mut page =
        page("<body><iframe srcdoc='<iframe></iframe>'></iframe><iframe></iframe></body>");
    page.evaluate(r#"
        const outer = frames[0], inner = outer.document.querySelector('iframe').contentWindow;
        const receiver = frames[1], results = [];
        receiver.onmessage = e => results.push(e.data, e.source === inner, e.origin);
        inner.Function('receiver', 'post', 'post.call(receiver, "borrowed", "/")')(receiver, outer.postMessage);
        const send = receiver.postMessage;
        send('detached method', '/');
        const marker = {};
        try { send({ get payload() { throw marker } }); throw Error('missing exception'); }
        catch(e) { if (e !== marker) throw e; }
        outer.onmessage = () => results.push('removed target');
        outer.postMessage(42, '*');
        document.querySelector('iframe').remove();
    "#, "routing.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("results.join()", "routing.js", TIMEOUT)
            .unwrap(),
        "borrowed,true,https://frames.test,detached method,false,https://frames.test"
    );
}

#[test]
fn slash_matches_an_inherited_opaque_origin_but_an_explicit_data_url_does_not() {
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 24 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<iframe></iframe>",
        "data:text/html,opaque",
        None,
        TIMEOUT,
    )
    .unwrap();
    page.evaluate(
        r#"
        const inherited = frames[0], got = [];
        inherited.onmessage = e => got.push(e.data + ':' + e.origin);
        inherited.postMessage('default', '/');
        inherited.postMessage('wildcard', '*');
        inherited.postMessage('explicit opaque', 'data:text/html,opaque');
    "#,
        "opaque.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("got.join()", "result.js", TIMEOUT)
            .unwrap(),
        "default:null,wildcard:null"
    );
}

#[test]
fn promise_jobs_remember_the_registering_window_even_when_another_window_settles() {
    let mut page = page("<iframe></iframe><iframe></iframe>");
    page.evaluate(r#"
        const registrar = frames[0], resolver = frames[1], results = [];
        onmessage = e => results.push(e.data + ':' + (e.source === registrar ? 'registrar' :
            e.source === resolver ? 'resolver' : e.source === window ? 'top' : 'unknown'));
        const register = registrar.Function('p', 'method', 'tag',
            'p[method](parent.postMessage.bind(parent,tag,"*"))');
        const settle = resolver.Function('f', 'f()');
        register(Promise.resolve(), 'then', 'fulfilled');
        register(Promise.reject(), 'catch', 'rejected');
        for (const reject of [false, true]) {
            let complete;
            const p = new Promise((yes,no) => { complete = reject ? no : yes; });
            register(p, reject ? 'catch' : 'then', reject ? 'pending-reject' : 'pending-fulfill');
            // An author function in a different realm takes precedence over the backup.
            registrar.Function('p', 'fn', 'p.then(fn,fn)')(p,
                resolver.Function('parent.postMessage("explicit","*")'));
            settle(complete);
        }
        registrar.Function('Promise.resolve({then:parent.postMessage.bind(parent,"thenable","*",[])})')();
        Promise.resolve().then(postMessage.bind(window, 'last', '*'));
    "#, "promise-jobs.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("results.join()", "results.js", TIMEOUT)
            .unwrap(),
        "fulfilled:registrar,rejected:registrar,pending-fulfill:registrar,explicit:resolver,pending-reject:registrar,explicit:resolver,thenable:registrar,last:top"
    );
}

#[test]
fn child_event_interfaces_use_the_child_realm_and_dispatch_to_either_window() {
    let mut page = page(
        "<meta http-equiv='Content-Security-Policy' content=\"script-src 'self'\"><iframe></iframe>",
    );
    let result = page.evaluate_to_string(r#"
        const w = frames[0], CE = w.CustomEvent, E = w.Event;
        const detail = {}, event = new CE('child', {detail, __trusted:true});
        let caught, seen = [];
        try { new CE(); } catch(e) { caught = e; }
        addEventListener('child', e => seen.push(e === event && !e.isTrusted && e.detail === detail));
        w.addEventListener('child', e => seen.push(e.target === w && e instanceof E));
        dispatchEvent(event);
        w.dispatchEvent(event);
        w.CustomEvent = null;
        const legacy = w.document.createEvent('CustomEvent');
        legacy.initCustomEvent('legacy', true, true, detail);
        [CE !== CustomEvent, E !== Event, CE instanceof w.Function, caught instanceof w.TypeError,
         !(event instanceof Event), Object.getPrototypeOf(CE.prototype) === E.prototype,
         Object.getPrototypeOf(E.prototype) === w.Object.prototype,
         legacy instanceof CE, legacy.detail === detail, ...seen].join()
    "#, "events.js", TIMEOUT).unwrap();
    assert_eq!(
        result,
        "true,true,true,true,true,true,true,true,true,true,true"
    );
}

#[test]
fn blank_frame_globals_survive_reflection_and_keep_edits_when_its_script_starts() {
    let mut page = page("<body><iframe></iframe><iframe></iframe></body>");
    let result = page.evaluate_to_string(r#"
        const [w, sibling] = [frames[0], frames[1]];
        const keys = Reflect.ownKeys(w);
        if (!keys.includes('Math') || !keys.includes('Infinity')) throw Error('missing globals');
        if (!delete w.Math || Object.hasOwn(w, 'Math') || 'Math' in w) throw Error('failed deletion');
        Reflect.defineProperty(w, 'JSON', {value: 42});
        if (Reflect.set(w,'Infinity',0) || Reflect.deleteProperty(w,'undefined')) throw Error('modified constant');
        const desc = Object.getOwnPropertyDescriptor(w, 'Infinity');
        if (desc.value !== Infinity || desc.writable || desc.configurable || desc.enumerable)
            throw Error('wrong constant descriptor');
        if (w.Array === sibling.Array || w.Array.prototype.constructor !== w.Array) throw Error('shared realm');
        if (Reflect.setPrototypeOf(w, {}) || Reflect.preventExtensions(w)) throw Error('WindowProxy invariants');
        w.eval('[typeof Math,JSON,globalThis === window].join()')
    "#, "frame-globals.js", TIMEOUT).unwrap();
    assert_eq!(result, "undefined,42,true");
}

#[test]
fn meta_policy_applies_before_the_first_intrinsic_is_requested() {
    let mut page = page("<body></body>");
    let result = page.evaluate_to_string(r#"
        const frame = document.createElement('iframe');
        frame.srcdoc = '<meta http-equiv="Content-Security-Policy" content="script-src &#39;none&#39;">';
        document.body.append(frame);
        const w = frame.contentWindow;
        const descriptor = Object.getOwnPropertyDescriptor(w, 'globalThis');
        if (descriptor.value !== w || descriptor.enumerable || !descriptor.writable || !descriptor.configurable)
            throw Error('wrong child globalThis');
        try { w.Function('return 1')(); throw Error('ignored child policy'); }
        catch (e) { e instanceof w.EvalError; }
    "#, "meta-first.js", TIMEOUT).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn srcdoc_load_uses_a_browser_task_and_skips_removed_frames() {
    let mut page = page("<body></body>");
    page.evaluate(
        r#"
        setTimeout = () => { throw Error('page timer called by loader'); };
        let phase = 'script', seen = [];
        for (const remove of [false,true]) {
            const f = document.createElement('iframe');
            f.srcdoc = '<body></body>';
            f.addEventListener('load', () => seen.push(remove, phase));
            document.body.append(f);
            void f.contentWindow;
            if (remove) f.remove();
        }
        Promise.resolve().then(() => { phase = 'checkpoint'; });
    "#,
        "frame-load.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    assert_eq!(
        page.evaluate_to_string("seen.join()", "seen.js", TIMEOUT)
            .unwrap(),
        "false,checkpoint"
    );
}

#[test]
fn frame_window_can_add_the_first_dom_capture_listener_during_dispatch() {
    let mut page = page("<iframe></iframe>");
    let trace = page
        .evaluate_to_string(
            r#"
        const win = frames[0], seen = [];
        win.addEventListener('x', () => {
            seen.push('window');
            win.document.addEventListener('x', () => seen.push('document'), true);
        }, true);
        win.document.body.addEventListener('x', () => seen.push('body'));
        win.document.body.dispatchEvent(new Event('x'));
        seen.join()
        "#,
            "frame-capture.js",
            TIMEOUT,
        )
        .unwrap();
    assert_eq!(trace, "window,document,body");
}

#[test]
fn initial_blank_load_reaches_capture_listeners_and_inline_handlers_during_insertion() {
    let mut page = page("<body></body>");
    let seen = page
        .evaluate_to_string(
            r#"
        const events = [], f = document.createElement('iframe');
        f.setAttribute('onload', "events.push('attribute')");
        document.addEventListener('load', e => events.push(e.target === f && e.isTrusted), true);
        document.body.append(f);
        events.join()
    "#,
            "initial-load.js",
            TIMEOUT,
        )
        .unwrap();
    assert_eq!(seen, "true,attribute");
}

#[test]
fn unforgeable_window_getters_use_their_own_realm_and_the_supplied_receiver() {
    let mut page = page("<iframe></iframe><iframe></iframe>");
    page.register_virtual_response_with_headers(
        "/frame.xml",
        200,
        vec![("Content-Type".into(), "application/xml".into())],
        "<root/>",
    )
    .unwrap();
    page.evaluate(
        r#"
        const f = document.createElement('iframe');
        f.src = '/frame.xml';
        document.body.append(f);
        const xml = f.contentWindow;
        if (!(xml.document instanceof XMLDocument) || typeof xml.eval !== 'undefined')
            throw Error('expected an XML frame');
        const a = frames[0], b = frames[1];
        b.parent = null;
        for (const key of ['window', 'top']) {
            // Check compatibility before the first inspection creates the function.
            if (Reflect.defineProperty(a, key, {get: undefined}) ||
                Reflect.set(a, key, 0) || Reflect.deleteProperty(a, key))
                throw Error('modified ' + key);
            const {get, set, enumerable, configurable} = Object.getOwnPropertyDescriptor(a, key);
            if (get.name !== 'get ' + key || set !== undefined || !enumerable || configurable ||
                !(get instanceof a.Function) || get instanceof Function ||
                get === Object.getOwnPropertyDescriptor(b, key).get ||
                !Reflect.defineProperty(a, key, {get}))
                throw Error('wrong getter: ' + key);
            const rootGetter = Object.getOwnPropertyDescriptor(window, key).get;
            if (rootGetter.call(a) !== (key === 'window' ? a : window) ||
                get.call(xml) !== (key === 'window' ? xml : window) ||
                xml[key] !== (key === 'window' ? xml : window) ||
                get.call(b) !== (key === 'window' ? b : window) || get.call(window) !== window ||
                get.call(null) !== (key === 'window' ? a : window))
                throw Error('wrong receiver: ' + key);
            try { Reflect.get(a, key, Object.create(b)); }
            catch (e) { if (e instanceof a.TypeError) continue; throw e; }
            throw Error('accepted a non-Window receiver: ' + key);
        }
        "#,
        "window-getters.js",
        TIMEOUT,
    )
    .unwrap();
}

#[test]
fn inserted_frame_scripts_use_the_owning_document_for_policy_errors_and_current_script() {
    let mut page = page("<body></body>");
    page.evaluate(
        r#"
        function appendScript(doc, text, nonce) {
            const s = doc.createElement('script');
            if (nonce) s.setAttribute('nonce', nonce);
            s.textContent = text;
            doc.body.append(s);
            return s;
        }
        const f = document.createElement('iframe');
        f.srcdoc = '<meta http-equiv="Content-Security-Policy" content="script-src &#39;nonce-abc&#39;"><body><script nonce="abc">window.parser = document.currentScript</script>';
        document.body.append(f);
        const w = f.contentWindow, d = w.document, seen = [];
        if (w.parser !== d.querySelector('script')) throw Error('wrong parser currentScript');
        w.record = x => seen.push(x);
        w.nest = () => appendScript(d, 'record(document.currentScript.textContent.startsWith("record(")); throw new Error("child")', 'abc');
        w.onerror = (message, file, line, column, e) => { seen.push(e instanceof w.Error, file === 'about:srcdoc' && d.currentScript.textContent.includes('throw new Error')); return true; };
        w.reportError = () => { throw Error('replaced reporter'); };
        appendScript(d, 'record("blocked script ran")');
        const code = 'const here=document.currentScript; record(globalThis === window); nest(); record(document.currentScript === here);';
        w.outer = () => appendScript(d, code, 'abc');
        appendScript(document, 'const before = document.currentScript; frames[0].outer(); seen.push(before === document.currentScript);');
        if (d.currentScript !== null || document.currentScript !== null || seen.join() !== 'true,true,true,true,true,true')
            throw Error(seen.join());
        appendScript(d, "window.zero = '\0'.charCodeAt(0)", 'abc');
        if (w.zero !== 0) throw Error('NUL literal did not execute');
        const failures = [];
        w.onerror = (m, file, line, col, e) => {
            failures.push(file === 'about:srcdoc' && line > 0 && (e === 42 || e instanceof w.SyntaxError));
            return true;
        };
        appendScript(d, 'throw 42', 'abc');
        appendScript(d, 'const =', 'abc');
        if (failures.join() !== 'true,true') throw Error(failures.join());
        "#,
        "frame-insertion.js", TIMEOUT,
    ).unwrap();
}

#[test]
fn inserted_frame_scripts_respect_sandbox_ancestors_and_stale_documents() {
    let mut page = page("<body></body>");
    page.evaluate(
        r#"
        const seen = [];
        function frame(doc, sandbox) {
            const f = doc.createElement('iframe');
            if (sandbox) f.setAttribute('sandbox', 'allow-same-origin');
            doc.body.append(f);
            return f;
        }
        function insert(doc, name) {
            const s = doc.createElement('script');
            s.textContent = 'top.seenScript(' + JSON.stringify(name) + ')';
            doc.body.append(s);
        }
        window.seenScript = x => seen.push(x);
        const blocked = frame(document, true);
        insert(blocked.contentDocument, 'sandbox');
        insert(frame(blocked.contentDocument).contentDocument, 'sandbox ancestor');
        const f = frame(document), inner = frame(f.contentDocument);
        const old = inner.contentDocument;
        insert(old, 'connected');
        f.remove();
        insert(old, 'detached');
        document.body.append(f);
        insert(old, 'stale');
        insert(f.contentDocument, 'reattached');
        if (seen.join() !== 'connected,reattached') throw Error(seen.join());
        "#,
        "frame-lifetime.js",
        TIMEOUT,
    )
    .unwrap();
}

#[test]
fn frame_abort_methods_share_signal_state_and_keep_the_event_realm() {
    let mut page = page("<iframe></iframe>");
    page.evaluate(r#"
        const w = frames[0], C = w.AbortController, S = w.AbortSignal, E = w.Event;
        const c = new C(), reason = {}, seen = [];
        const child = S.any([c.signal]), parent = AbortSignal.any([child]);
        child.onabort = e => seen.push(e instanceof E && e.isTrusted && e.target === child);
        parent.onabort = e => seen.push(e instanceof Event && !(e instanceof E));
        w.Event = w.AbortSignal = w.AbortController = null;
        AbortController.prototype.abort.call(c, reason);
        if (seen.join() !== 'true,true' || child.reason !== reason) throw Error('wrong events: ' + seen);
        try { S.prototype.throwIfAborted.call(parent); throw Error('did not throw'); }
        catch (e) { if (e !== reason) throw e; }
        try { S.any([parent, {}]); throw Error('invalid signal accepted'); }
        catch (e) { if (!(e instanceof w.TypeError)) throw e; }
    "#, "frame-abort.js", TIMEOUT).unwrap();
}

#[test]
fn request_abort_dependencies_exist_before_the_first_signal_read() {
    let mut page = page("<body></body>");
    page.evaluate(
        r#"
        const c = new AbortController(), reason = {}, log = [];
        const a = new Request('/a', {signal:c.signal}), b = a.clone();
        const both = AbortSignal.any([c.signal]), late = new Request(b);
        const independent = new Request(b, {signal:null});
        c.signal.addEventListener('abort', e => {
            e.stopImmediatePropagation();
            if (!e.isTrusted) return;
            if (late.signal.reason !== reason) throw Error('late signal missing reason');
            late.signal.onabort = () => log.push('late');
        });
        both.onabort = () => log.push('both');
        b.signal.onabort = () => log.push('clone');
        a.signal.onabort = () => log.push('request');
        c.signal.dispatchEvent(new Event('abort'));
        if (a.signal.aborted || log.length) throw Error('synthetic event canceled request');
        c.abort(reason);
        if (log.join() !== 'request,clone,both,late' || independent.signal.aborted ||
            b.signal === a.signal || b.signal.reason !== reason) throw Error('abort order: ' + log);
    "#,
        "request-abort.js",
        TIMEOUT,
    )
    .unwrap();
}

#[test]
fn host_events_check_the_callback_object_before_accessing_its_properties() {
    let mut page = page("<button></button><iframe></iframe>");
    let button = page.query_selector("button").unwrap().unwrap();
    page.evaluate(r#"
        const button = document.querySelector('button'), frame = document.querySelector('iframe');
        const w = frame.contentWindow, seen = [];
        window.record = value => seen.push(value);
        const foreign = w.eval("Object.create(null, {handleEvent:{get(){parent.record('foreign getter'); return ()=>{}}}})");
        const local = Object.create(w.Object.prototype, {handleEvent:{value(){record('local object')}}});
        button.addEventListener('click', () => frame.remove(), true);
        button.addEventListener('click', foreign);
        button.addEventListener('click', local);
        button.onclick = w.Function("parent.record('foreign handler')");
    "#, "callback-object.js", TIMEOUT).unwrap();
    page.dispatch_event(EventTargetId::Node(button), "click", true, true, TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("seen.join()", "seen.js", TIMEOUT)
            .unwrap(),
        "local object"
    );
}

#[test]
fn inactive_handlers_stay_inactive_when_wrapped_by_an_event_attribute() {
    let mut page = page("<iframe></iframe>");
    page.evaluate(
        r#"
        const f = document.querySelector('iframe'), w = f.contentWindow;
        const c = new AbortController(), channel = new MessageChannel(), seen = [];
        window.record = value => seen.push(value);
        const fn = w.Function("parent.record(this === parent ? 'wrong receiver' : 'handler')");
        c.signal.onabort = channel.port1.onmessage = fn;
        channel.port1.dispatchEvent(new Event('message'));
        f.remove();
        c.abort();
        channel.port1.dispatchEvent(new Event('message'));
        channel.port1.onmessage = () => seen.push('replacement');
        channel.port1.dispatchEvent(new Event('message'));
        if (seen.join() !== 'handler,replacement') throw Error(seen.join());
    "#,
        "handler-realm.js",
        TIMEOUT,
    )
    .unwrap();
}

#[test]
fn pending_media_load_events_dispatch_handlers_once_in_active_windows() {
    let mut page = page("<iframe></iframe><img><video></video>");
    page.evaluate(
        r#"
        const f = document.querySelector('iframe'), img = document.querySelector('img');
        const video = document.querySelector('video'), seen = [];
        window.record = x => seen.push(x);
        img.onload = video.onloadedmetadata = f.contentWindow.Function("parent.record('inactive')");
        img.addEventListener('load', () => record('load'));
        video.onloadeddata = e => record(e.target === video ? 'data' : 'wrong target');
        img.src = 'image';
        video.src = 'video';
        f.remove();
    "#,
        "media-handlers.js",
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("seen.join()", "seen.js", TIMEOUT)
            .unwrap(),
        "load,data"
    );
}

#[test]
fn listeners_from_another_child_see_native_document_removal() {
    let mut page = page("<iframe id=a></iframe><iframe id=b></iframe>");
    let b = page.query_selector("#b").unwrap().unwrap();
    page.evaluate(
        r#"
        window.count = 0;
        const target = new frames[0].EventTarget(), event = new Event('x');
        target.addEventListener('x', frames[1].Function('parent.count++'));
        target.dispatchEvent(event);
        "#,
        "two-windows.js",
        TIMEOUT,
    )
    .unwrap();
    page.with_tree_mut(|tree| tree.remove(b)).unwrap().unwrap();
    assert_eq!(
        page.evaluate_to_string("target.dispatchEvent(event); count", "removed.js", TIMEOUT)
            .unwrap(),
        "1"
    );
}

#[test]
fn handler_attributes_follow_the_response_policy_and_inherited_sandbox() {
    let mut page = page("<body></body>");
    page.set_csp_header("script-src-attr 'none'").unwrap();
    page.register_virtual_response_with_headers(
        "/handlers",
        200,
        vec![
            ("Content-Type".into(), "text/html".into()),
            (
                "Content-Security-Policy".into(),
                "script-src-attr 'unsafe-inline'; script-src 'none'".into(),
            ),
        ],
        "<button onclick='return globalThis'></button>",
    )
    .unwrap();
    page.evaluate(r#"
        const remote = document.createElement('iframe'), inherited = document.createElement('iframe');
        remote.src = '/handlers';
        inherited.srcdoc = "<button onclick='return 1'></button>";
        document.body.append(remote, inherited);
        const b = remote.contentDocument.querySelector('button'), blocked = inherited.contentDocument.querySelector('button');
        if (b.onclick() !== remote.contentWindow || blocked.onclick !== null) throw Error('wrong parser policy');
        b.setAttribute('onclick', 'return 42'); blocked.setAttribute('onclick', 'return 1');
        if (b.onclick() !== 42 || blocked.onclick !== null) throw Error('wrong mutation policy');
        const f = document.createElement('iframe');
        f.setAttribute('sandbox', 'allow-same-origin');
        f.src = '/handlers';
        document.body.append(f);
        if (f.contentDocument.querySelector('button').onclick !== null) throw Error('sandbox compiled handler');
        const body = f.contentDocument.body;
        Object.defineProperty(body, 'ownerDocument', {value:document});
        body.setAttribute('onafterprint', 'return 1');
        if (window.onafterprint || f.contentWindow.onafterprint) throw Error('sandbox installed a reflected handler');
    "#, "handler-policy.js", TIMEOUT).unwrap();
}

#[test]
fn handler_compilation_uses_the_document_policy_scopes_and_original_realm() {
    let mut page = page("<body><iframe></iframe></body>");
    page.evaluate(
        r#"
        const f = document.querySelector('iframe');
        f.srcdoc = '<meta http-equiv="Content-Security-Policy" content="script-src-attr \'unsafe-inline\'; script-src \'none\'"><form><button></button></form>';
        const w = f.contentWindow, d = f.contentDocument, form = d.querySelector('form'), b = d.querySelector('button');
        const FunctionInFrame = w.Function;
        try { FunctionInFrame('return 1'); throw Error('eval policy bypass'); }
        catch (e) { if (e.name !== 'EvalError') throw e; }
        w.Function = null;
        w.fromWindow = 1; d.fromDocument = 2; form.fromForm = 3; b.fromElement = 4;
        b.setAttribute('onclick', '"use strict"; return [fromWindow, fromDocument, fromForm, fromElement, this, event, globalThis]');
        const fn = b.onclick, receiver = {};
        const args = fn.call(receiver, 7);
        if (fn.constructor !== FunctionInFrame || args[4] !== receiver || args[6] !== w ||
            args.slice(0,4).join() !== '1,2,3,4' || args[5] !== 7 || fn !== b.onclick || 'prototype' in fn)
            throw Error('incorrect callback scope or identity');
        d[Symbol.unscopables].fromDocument = true;
        w.fromDocument = 8;
        if (fn()[1] !== 8) throw Error('unscopables ignored');
        document.body.append(b);
        if (b.onclick !== fn || b.onclick()[6] !== w) throw Error('adoption changed an existing handler');
        "#,
        "handler-scope.js", TIMEOUT,
    ).unwrap();
}

#[test]
fn invalid_handler_reports_once_without_running_text_outside_the_body() {
    let mut page = page("<iframe></iframe>");
    page.evaluate(
        r#"
        const w = frames[0], d = w.document, b = d.createElement('button'), seen = [];
        w.record = () => seen.push('unexpected execution');
        w.onerror = (msg,file,line,col,error) => {
            seen.push(error instanceof w.SyntaxError && b.onclick === null);
            b.onclick = () => 42;
            return true;
        };
        b.setAttribute('onclick', '}\nrecord(); function other(){');
        if (seen.length || b.onclick !== null || seen.join() !== 'true' || b.onclick() !== 42)
            throw Error('handler parse escaped its body or reported twice: '+seen);
        d.body.setAttribute('onload', 'return (');
        if (seen.length !== 1 || w.onload !== null || seen.length !== 2 || d.body.onload !== null || seen.length !== 2)
            throw Error('reflected Window handler compiled too early or more than once');
        "#,
        "invalid-handler.js", TIMEOUT,
    ).unwrap();
}

#[test]
fn atomic_move_preserves_frame_realm_and_pending_work() {
    let mut page = page("<div id=a></div><div id=b></div>");
    page.evaluate(
        r#"
        const f = document.createElement('iframe');
        let loads = 0;
        f.onload = () => loads++;
        f.srcdoc = '<p>child</p>';
        a.appendChild(f);
        const w = f.contentWindow, doc = f.contentDocument;
    "#,
        "initial-frame.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(30), TIMEOUT)
        .unwrap();
    page.evaluate(
        r#"
        if (loads !== 1) throw Error('initial load count: ' + loads);
        w.setTimeout(() => w.kept = 42, 1);
        b.moveBefore(a, null);
        if (w !== f.contentWindow || doc !== f.contentDocument) throw Error('frame replaced');
    "#,
        "atomic-frame.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(30), TIMEOUT)
        .unwrap();
    page.evaluate("if (w.kept !== 42 || loads !== 1) throw Error('timer=' + w.kept + ' loads=' + loads + ' sameWindow=' + (f.contentWindow === w))",
        "after-move.js", TIMEOUT).unwrap();
}

#[test]
fn child_load_targets_document_before_iframe_and_can_remove_container() {
    let mut page = page("<body></body>");
    page.evaluate(r#"
        const seen = [];
        for (const remove of [false, true]) {
            const f = document.createElement('iframe');
            f.srcdoc = '<p>ready</p>';
            document.body.append(f);
            const w = f.contentWindow;
            w.addEventListener('load', () => seen.push('capture'), true);
            w.addEventListener('load', () => seen.push('first'));
            w.onload = () => seen.push('obsolete');
            w.addEventListener('load', () => seen.push('last'));
            w.onload = function(e) {
                seen.push(this === w && e instanceof w.Event && e.target === w.document &&
                    e.currentTarget === w && e.composedPath()[0] === w && e.eventPhase === 2 &&
                    e.isTrusted && !e.cancelable && !e.bubbles);
                if (remove) f.remove();
            };
            f.onload = () => seen.push('container');
        }
    "#, "child-load.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    assert_eq!(page.evaluate_to_string("seen.join()", "seen.js", TIMEOUT).unwrap(),
        "capture,first,true,last,container,capture,first,true");
}

#[test]
fn animation_frame_handles_belong_to_the_window_and_skip_detached_documents() {
    let mut page = page("<iframe></iframe><iframe></iframe>");
    page.evaluate(r#"
        const a = frames[0], b = frames[1], seen = [];
        const raf = a.requestAnimationFrame, cancel = a.cancelAnimationFrame;
        const id = raf(t => seen.push('cancelled'));
        const bid = raf.call(b, t => seen.push('b'));
        const tid = requestAnimationFrame(t => seen.push('top'));
        if (id !== 1 || bid !== 1 || tid !== 1) throw Error('shared handle counter');
        cancel(id);
        raf(t => seen.push('a'));
        document.querySelectorAll('iframe')[1].remove();
        try { raf(null); throw Error('accepted null'); }
        catch (e) { if (!(e instanceof a.TypeError)) throw e; }
    "#, "frame-animation.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(16), TIMEOUT).unwrap();
    assert_eq!(page.evaluate_to_string("seen.join()", "seen.js", TIMEOUT).unwrap(), "top,a");
}

#[test]
fn frame_parser_runs_fetched_classics_at_the_script_checkpoint() {
    let mut page = page("<body></body>");
    page.register_virtual_response_with_headers("/child/first.js", 302,
        vec![("Location".into(), "final.js".into())], "").unwrap();
    page.register_virtual_response_with_headers("/child/final.js", 200,
        vec![("Content-Type".into(), "text/javascript".into())], r#"
        const fromExternal = 42;
        parent.trace.push(document.currentScript.id, document.querySelector('#later') === null);
        throw Error('in child');
    "#).unwrap();
    let actual = page.evaluate_to_string(r#"
        let trace = [];
        const f = document.createElement('iframe');
        f.srcdoc = `<base href="/child/">
        <script>
        window.onerror = (message, url) => parent.trace.push(url.endsWith('/child/final.js'));
        for (const type of ['load','error']) document.addEventListener(type,e=>{
            if(e.target.localName==='script') parent.trace.push(type+':'+e.target.id+':'+e.isTrusted);
        },true);
        </script>
        <script id=one src="first.js"></script><p id=later>later</p>
        <script id=two src=""></script>
        <script>parent.trace.push(fromExternal, document.querySelector('#later').textContent)</script>`;
        window.trace = trace;
        document.body.append(f);
        trace.join(',')
    "#, "parser.js", TIMEOUT).unwrap();
    assert_eq!(actual, "one,true,true,load:one:true,error:two:true,42,later");
}

#[test]
fn frame_scripts_check_child_policy_on_redirects_and_keep_the_creator_origin() {
    let mut page = page("<body></body>");
    for (path, content) in [
        ("/ok.js", "parent.result.push('self')"),
        ("https://cdn.test/ok.js", "parent.result.push('cross-origin')"),
    ] {
        page.register_virtual_response_with_headers(path, 200,
            vec![("Content-Type".into(), "text/javascript".into())], content).unwrap();
    }
    page.register_virtual_response_with_headers("/redirect.js", 302,
        vec![("Location".into(), "https://cdn.test/ok.js".into())], "").unwrap();
    let actual = page.evaluate_to_string(r#"
        window.result = [];
        for (const markup of [
            '<meta http-equiv="Content-Security-Policy" content="script-src \'self\'"><base href="https://cdn.test/"><script src="ok.js"></script><script src="https://frames.test/redirect.js"></script><script src="https://frames.test/ok.js"></script>',
            '<meta http-equiv="Content-Security-Policy" content="base-uri \'none\'; script-src \'nonce-good\'"><base href="https://cdn.test/"><script src="ok.js"></script><script nonce="good" src="ok.js"></script>',
        ]) {
            const f = document.createElement('iframe'); f.srcdoc = markup; document.body.append(f);
        }
        result.join(',')
    "#, "policies.js", TIMEOUT).unwrap();
    assert_eq!(actual, "self,self");
}

#[test]
fn frame_classic_scripts_distinguish_fetch_errors_from_muted_script_errors() {
    let mut page = page("<body></body>");
    page.register_virtual_response_with_headers("https://cdn.test/throws.js", 200,
        vec![("Content-Type".into(), "text/javascript".into())], "throw Error('private')").unwrap();
    page.register_virtual_response_with_headers("/image", 200,
        vec![("Content-Type".into(), "image/png".into()), ("X-Content-Type-Options".into(),"nosniff".into())],
        "parent.trace.push('wrong MIME')").unwrap();
    let trace = page.evaluate_to_string(r#"
        window.trace = [];
        const f = document.createElement('iframe'); f.srcdoc = `
        <script>
            window.onerror = (msg, url, line, col, err) => parent.trace.push([msg,url,line,col,err===null].join('|'));
            for(const type of ['load','error']) document.addEventListener(type, e=>{
                if(e.target.localName==='script') parent.trace.push(type+':'+e.target.id);
            },true);
        </script>
        <script id=image src="/image"></script>
        <script id=cors crossorigin src="https://cdn.test/throws.js"></script>
        <script id=opaque src="https://cdn.test/throws.js"></script>`;
        document.body.append(f); trace.join(',')
    "#, "muted.js", TIMEOUT).unwrap();
    assert_eq!(trace, "error:image,error:cors,Script error.||0|0|true,load:opaque");
}

#[test]
fn observers_use_frame_styles_viewports_and_document_order() {
    let mut page = page("<style>.probe {width:999px}</style><iframe></iframe><iframe></iframe>");
    page.evaluate(r#"
        const seen = [], frameset = Array.from(document.querySelectorAll('iframe'));
        for (const [i, f] of frameset.entries()) {
            f.style.cssText = 'width:200px; height:80px; padding:3px; border:2px solid';
            f.srcdoc = '<style>body{margin:0}:root .probe {width:50%;height:10vh} body:has([data-wide]) .probe {width:75%}</style><div class=probe></div>';
        }
        for (const [i, f] of [...frameset.entries()].reverse()) {
            const w = f.contentWindow, el = w.document.querySelector('.probe');
            if (el.hasAttribute('style')) throw Error('copied stylesheet into inline style');
            if (w.document.elementFromPoint(5, 4) !== el) throw Error("child hit test");
            new w.ResizeObserver(entries => {
                const e = entries[0];
                if (!(entries instanceof Array && e instanceof w.ResizeObserverEntry &&
                    e.contentRect instanceof w.DOMRectReadOnly && e.borderBoxSize[0] instanceof w.ResizeObserverSize &&
                    !(e instanceof ResizeObserverEntry))) { seen.push('wrong realm'); return; }
                seen.push([i,e.contentRect.width,e.contentRect.height,el.offsetWidth].join(':'));
            }).observe(el);
        }
    "#, "observers.js", TIMEOUT).unwrap();
    let frame = Duration::from_millis(16);
    page.advance_timers(frame, TIMEOUT).unwrap();
    page.evaluate(
        "frameset[0].contentDocument.body.firstElementChild.setAttribute('data-wide','')",
        "resize.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(frame, TIMEOUT).unwrap();
    page.evaluate(
        "frameset[1].remove();frameset[0].style.width='240px'",
        "container.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(frame, TIMEOUT).unwrap();
    assert_eq!(
        page.evaluate_to_string("seen.join()", "seen.js", TIMEOUT)
            .unwrap(),
        "0:100:8:100,1:100:8:100,0:150:8:150,0:180:8:180"
    );
}

#[test]
fn nested_frame_geometry_uses_the_content_viewport_and_stops_at_detached_frames() {
    let mut page = page("<style>p {width:999px}</style><iframe></iframe>");
    let result = page
        .evaluate_to_string(
            r#"
        const f = document.querySelector('iframe');
        f.style.width = '400px';
        const d = f.contentDocument, inner = d.createElement('iframe');
        inner.style.cssText = 'width:50%;height:50px;border:4px solid';
        inner.srcdoc = '<style>p {width:50vw;height:50vh}</style><p>content</p>';
        d.body.append(inner);
        const p = inner.contentDocument.querySelector('p'), widths = [p.offsetWidth,p.offsetHeight];
        f.style.width = '160px';
        widths.push(p.offsetWidth, p.offsetHeight);
        f.remove(); widths.push(p.offsetWidth, p.offsetHeight);
        widths.join()
    "#,
            "nested-geometry.js",
            TIMEOUT,
        )
        .unwrap();
    // The middle document's default body margins reduce its available width by 16px.
    assert_eq!(result, "96,25,36,25,0,0");
}

#[test]
fn child_viewport_media_notifications_precede_animation_and_skip_obsolete_windows() {
    let mut page = page("<iframe style='width:160px;height:80px;padding:3px;border:2px solid'></iframe>");
    page.evaluate(r#"
        const el = document.querySelector('iframe'), w = el.contentWindow;
        const first = w.matchMedia('(width: 160px)'), second = w.matchMedia('(min-width: 100px)');
        const order = [];
        if (w.innerWidth !== 160 || w.innerHeight !== 80 || !first.matches ||
            !(first instanceof w.MediaQueryList) || !(first instanceof w.EventTarget)) throw Error('frame viewport');
        second.onchange = e => order.push('second:' + e.matches);
        first.addEventListener('change', e => {
            if (!(e instanceof w.MediaQueryListEvent) || !e.isTrusted || second.matches)
                throw Error('stale list or event realm');
            order.push('first:' + e.matches);
        });
        w.onresize = () => order.push('resize:' + w.innerWidth);
        el.style.width = '80px';
        if (first.matches || order.length) throw Error('match must update before notification');
        requestAnimationFrame(() => order.push('raf'));
    "#, "resize.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(16), TIMEOUT).unwrap();
    page.evaluate(r#"
        if (order.join() !== 'resize:80,first:false,second:false,raf') throw Error(order);
        el.style.display = 'none';
        if (w.innerWidth || w.innerHeight || w.matchMedia('(min-width: 1px)').matches ||
            !w.matchMedia('(width: 0px)').matches) throw Error('hidden frame viewport');
        el.style.display = 'inline';
        w.innerWidth = 999;
        if (!w.matchMedia('(width: 80px)').matches) throw Error('expando changed media viewport');
        delete w.innerWidth;
        el.style.width = '160px'; el.remove();
        if (w.innerHeight !== 0) throw Error('detached viewport');
    "#, "detach.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(32), TIMEOUT).unwrap();
    page.evaluate("if (order.length !== 4) throw Error(order)", "obsolete.js", TIMEOUT).unwrap();
}

#[test]
fn parser_blank_load_precedes_later_scripts_and_preserves_raw_fallback_in_frames() {
    let mut page = page(
        r#"<script>
        const events = [];
        document.addEventListener('load', e => {
            if (e.target.tagName === 'IFRAME') events.push('capture:' + e.target.id);
        }, true);
    </script><iframe id=blank src="about:blank#here" onload="events.push(this.contentWindow.location.href)"></iframe>
    <script>events.push('script'); blank.onload = () => events.push('late');</script>"#,
    );
    page.evaluate(r#"
        if (events.join() !== 'capture:blank,about:blank#here,script') throw Error(events);
        const outer = document.createElement('iframe');
        outer.srcdoc = '<script>const trace=[];<\/script><iframe onload="trace.push(this.contentDocument.URL)">' +
            '<script>trace.push("fallback ran")<\/script></iframe><script>trace.push("after");window.result=trace.join()<\/script>';
        document.body.append(outer);
        if (outer.contentWindow.result !== 'about:blank,after') throw Error(outer.contentWindow.result);
    "#, "parser-load.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(16), TIMEOUT).unwrap();
    page.evaluate("if (events.includes('late')) throw Error('duplicate blank load')", "late-load.js", TIMEOUT).unwrap();
}

#[test]
fn unread_parser_blank_keeps_its_creation_environment_until_navigation() {
    let mut page = page(
        r#"<base href="/first/"><iframe id=blank></iframe>
        <iframe id=opaque sandbox></iframe><script>
        document.querySelector('base').setAttribute('href', '/second/');
        opaque.removeAttribute('sandbox');
        </script><iframe id=late></iframe>"#,
    );
    page.set_csp_header("script-src 'self'").unwrap();
    page.evaluate(r#"
        if (opaque.contentDocument !== null) throw Error('sandbox removal changed the initial origin');
        const reinserted = opaque;
        reinserted.remove();
        document.body.append(reinserted);
        if (reinserted.contentDocument?.baseURI !== 'https://frames.test/second/')
            throw Error('reinsertion kept the discarded sandbox or base');
        if (blank.contentDocument.baseURI !== 'https://frames.test/first/' ||
            late.contentDocument.baseURI !== 'https://frames.test/second/') throw Error('incorrect initial base');
        if (blank.contentWindow.Function('return 7')() !== 7) throw Error('policy was inherited at first read');
        blank.srcdoc = '<b>fresh</b>';
        let blocked = false;
        try { blank.contentWindow.Function('return 1')(); } catch (e) { blocked = e.name === 'EvalError'; }
        if (!blocked || blank.contentDocument.baseURI !== 'https://frames.test/second/')
            throw Error('replacement reused the old environment');
    "#, "parser-policy.js", TIMEOUT).unwrap();
}

#[test]
fn frame_element_tracks_the_active_embedding_context() {
    let mut page = page("<iframe srcdoc='<iframe></iframe>'></iframe>");
    page.evaluate(r#"
        const outer = document.querySelector('iframe');
        const nested = outer.contentDocument.querySelector('iframe');
        const view = nested.contentWindow;
        if (window.frameElement !== null || outer.contentWindow.frameElement !== outer ||
            view.frameElement !== nested) throw Error('wrong embedding element');
        outer.remove();
        if (view.frameElement !== null) throw Error('kept discarded embedding context');
    "#, "frame-element.js", TIMEOUT).unwrap();
}

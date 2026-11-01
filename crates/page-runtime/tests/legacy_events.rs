use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn legacy_events_initialize_and_allow_client_navigation_to_cancel_default_activation() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body><a href='/next'>Next page</a></body>",
        "https://events.example/",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        let unloads = 0;
        document.addEventListener('app:unload', () => unloads++);
        const link = document.querySelector('a');
        link.addEventListener('click', click => {
            const event = document.createEvent('Event');
            event.initEvent('app:unload', true, true);
            document.dispatchEvent(event);
            click.preventDefault();
        });
        link.click();
        if (unloads !== 1 || globalThis.__pendingPageNavigation)
            throw Error('Legacy event interrupted client navigation cancellation');
        for (const name of ['Event', 'Events', 'HTMLEvents', 'CustomEvent']) {
            const event = document.createEvent(name);
            if (event.type !== '') throw Error('Legacy event starts with a type');
            try { document.dispatchEvent(event); throw Error('Uninitialized dispatch allowed'); }
            catch (error) { if (error.name !== 'InvalidStateError') throw error; }
            event.initEvent('ready', false, true);
            if (!document.dispatchEvent(event)) throw Error('Initialized event canceled');
        }
        const custom = document.createEvent('CustomEvent');
        const payload = { route: '/next' };
        custom.initCustomEvent('route', true, true, payload);
        if (!(custom instanceof CustomEvent) || custom.detail !== payload || !custom.bubbles)
            throw Error('Custom event initialization lost data');
        document.addEventListener('route', event => {
            event.initCustomEvent('changed', false, false, null);
            if (event.type !== 'route' || event.detail !== payload) throw Error('Reinitialized during dispatch');
            event.preventDefault();
        });
        if (document.dispatchEvent(custom)) throw Error('Cancellation ignored');
        custom.initCustomEvent('again');
        if (custom.defaultPrevented || custom.target !== null || custom.detail !== null)
            throw Error('Reinitialization did not reset state');
        const empty = new Event('');
        if (!new EventTarget().dispatchEvent(empty)) throw Error('Constructor event is not initialized');
        "#,
        "legacy-events.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn abort_handler_replacement_keeps_its_position_and_registration_identity() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body></body>",
        "https://events.example/",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        const signal = new AbortController().signal, log = [];
        function cb(e) { log.push(this === signal ? 'cb' : 'wrong target'); return false; }
        signal.onabort = () => log.push('old');
        signal.addEventListener('abort', () => log.push('middle'));
        signal.addEventListener('abort', cb);
        signal.onabort = cb;
        const fire = () => signal.dispatchEvent(new Event('abort', {cancelable:true}));
        if (fire() || log.join() !== 'cb,middle,cb') throw Error('replacement: ' + log);
        signal.removeEventListener('abort', cb);
        log.length = 0;
        if (fire() || log.join() !== 'cb,middle') throw Error('listener removal: ' + log);
        signal.onabort = null;
        log.length = 0;
        if (!fire() || log.join() !== 'middle') throw Error('handler removal: ' + log);
        "#,
        "abort-handler.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn input_activation_observes_group_changes_and_prevents_recursive_clicks() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body><input type=radio name=g checked><input type=radio name=g><input type=checkbox>",
        "https://events.example/",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        const [first, next, box] = document.querySelectorAll('input');
        let selectedDuringClick;
        next.onclick = e => {
            selectedDuringClick = !first.checked && next.checked;
            first.name = 'other';
            e.preventDefault();
        };
        if (next.dispatchEvent(new MouseEvent('click', {cancelable:true})) || !selectedDuringClick || first.checked || next.checked)
            throw Error('restored radio outside group');
        box.dispatchEvent(new Event('click'));
        if (box.checked) throw Error('plain Event activated checkbox');
        const log = [];
        box.onclick = e => { log.push(e.type); box.click(); };
        box.oninput = e => log.push(e.type, e.composed, e.isTrusted);
        box.onchange = e => log.push(e.type, e.composed, e.isTrusted);
        box.click();
        if (!box.checked || log.join() !== 'click,input,true,true,change,false,true')
            throw Error('recursive click or incorrect change events: ' + log);
        box.remove();
        box.click();
        if (box.checked || log.length !== 8) throw Error('disconnected activation');
        "#,
        "input-activation.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

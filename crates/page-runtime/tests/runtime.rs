use agent_browser_page_runtime::{Limits, PageRuntime, RuntimeError};
use std::{thread, time::Duration};

fn page() -> PageRuntime {
    PageRuntime::new(Limits {
        memory_bytes: 8 * 1024 * 1024,
        stack_bytes: 256 * 1024,
        source_bytes: 1024 * 1024,
    })
    .unwrap()
}

fn run(page: &mut PageRuntime, source: &str) -> Result<(), RuntimeError> {
    page.evaluate(source, "fixture.js", Duration::from_secs(2))
}

#[test]
fn splice_preserves_object_identity_and_observes_species_changes_before_moving_elements() {
    run(&mut page(), r#"
        const left = {}, right = {}, keep = {};
        const a = [keep, left, right, keep];
        const removed = a.splice(1, 2);
        if (a.length !== 2 || a[0] !== keep || a[1] !== keep ||
            removed[0] !== left || removed[1] !== right) throw Error('splice identity');

        const b = [0, 1, 2], log = [];
        b.constructor = { [Symbol.species]: function() {
            Object.defineProperty(b, 2, {configurable:true, get() { log.push('read'); return 9; }});
            return [];
        }};
        if (b.splice(0, 2).join() !== '0,1' || b.join() !== '9' || log.join() !== 'read')
            throw Error('changes made by the species constructor were ignored');
    "#).unwrap();
}

#[test]
fn length_loop_reads_the_bound_and_observes_coercion_on_every_iteration() {
    run(&mut page(), r#"
        const log = [];
        const bounds = [0, '1', 2n, {valueOf() { log.push('convert'); return 2.5; }}, -1];
        const source = {get length() { log.push('read'); return bounds.shift(); }};
        for (let i = -1; i < source.length; i++) log.push(i);
        if (log.join() !== 'read,-1,read,0,read,1,read,convert,2,read')
            throw Error(log);
        let entered = false;
        try {
            for (let i = 0; i < ({length:Symbol()}).length; i++) entered = true;
            throw Error('comparison did not throw');
        } catch (e) { if (!(e instanceof TypeError) || entered) throw e; }
    "#).unwrap();
}

#[test]
fn numeric_type_checks_do_not_coerce_or_inspect_objects() {
    run(
        &mut page(),
        r#"
        const proxy = Proxy.revocable({}, {});
        proxy.revoke();
        for (const value of [0, -0, NaN, Infinity, 3.5, 2 ** 40,
                             undefined, null, true, '', Symbol(), 1n, 2n ** 64n,
                             new Number(1), () => 1, proxy.proxy,
                             { [Symbol.toPrimitive]() { throw Error('coerced'); } }]) {
            const type = typeof value, expected = type === 'number';
            if ((typeof value === 'number') !== expected || (typeof value == 'number') !== expected)
                throw Error('numeric type comparison');
            if (typeof value !== 'number') {
                if (expected) throw Error('negated numeric type comparison');
            } else if (!expected) throw Error('unexpected number');
        }
        "#,
    )
    .unwrap();
}

#[test]
fn spread_arguments_remain_snapshots_during_calls_and_construction() {
    run(&mut page(), r#"
        const first = {}, second = {}, input = [first, second];
        function capture(a, b) {
            input.splice(0, input.length);
            a = null;
            return () => [arguments[0], b];
        }
        const saved = capture(...input);
        if (saved()[0] !== null || saved()[1] !== second) throw Error('mapped arguments');
        class Base {
            constructor(a, b) { input.length = 0; this.saved = () => [a, b, new.target]; }
        }
        class Child extends Base {
            constructor(...args) { super(...args); }
        }
        input.push(first, second);
        const [a, b, ctor] = new Child(...input).saved();
        if (a !== first || b !== second || ctor !== Child) throw Error('spread constructor');

        input.push(first, second);
        const proxy = new Proxy(() => {}, {apply(_, receiver, args) {
            input.length = 0; args.push(3); return args;
        }});
        const out = proxy(...input);
        if (out.length !== 3 || out[0] !== first || out[1] !== second) throw Error('proxy spread');
    "#).unwrap();
}

#[test]
fn regrowing_a_truncated_dense_array_exposes_holes() {
    run(&mut page(), r#"
        const a = [0, 42, 1.5, true, 'discard', {}, Symbol(), null];
        const proto = Object.create(Array.prototype, {2:{get() { return 'inherited'; }}});
        Object.setPrototypeOf(a, proto);
        a.length = 1;
        a.length = 8;
        if (a[0] !== 0 || a[2] !== 'inherited') throw Error('prototype lookup');
        for (let i=1; i<a.length; i++) {
            if (Object.hasOwn(a, i) || (i !== 2 && a[i] !== undefined))
                throw Error('truncated element reappeared at ' + i);
        }
        a.length = 0;
        a.push('fresh');
        if (a.length !== 1 || a[0] !== 'fresh') throw Error('reused slot');
    "#).unwrap();
}

#[test]
fn classic_globals_persist_and_pages_are_isolated() {
    let mut first = page();
    let mut second = page();
    run(
        &mut first,
        "var shared = 40; let lexical = 2; implicit = 7;",
    )
    .unwrap();
    run(
        &mut first,
        "if (shared + lexical !== 42 || globalThis.implicit !== 7) throw Error('globals');",
    )
    .unwrap();
    run(
        &mut second,
        "if (typeof shared !== 'undefined' || typeof lexical !== 'undefined') throw Error('leak');",
    )
    .unwrap();
}

#[test]
fn argument_counts_preserve_missing_values_and_observable_arguments_objects() {
    run(
        &mut page(),
        r#"
        'use strict';
        function count(a, b) { return arguments.length; }
        if (count() !== 0 || count(undefined) !== 1 || count(1,2,3) !== 3)
            throw Error('call arity');
        function escaped() {
            const args = arguments;
            Object.defineProperty(args, 'length', {get() { return 73; }});
            return arguments.length;
        }
        function captured() {
            const change = () => { arguments.length = 29; };
            change(); return arguments.length;
        }
        function evaluated() { eval('arguments.length = 17'); return arguments.length; }
        function* suspended() { yield; return arguments.length; }
        const g = suspended(1, 2, 3); g.next();
        if (escaped() !== 73 || captured() !== 29 || evaluated() !== 17 || g.next().value !== 3)
            throw Error('arguments object visibility');
    "#,
    )
    .unwrap();
}

#[test]
fn runs_javascript_cases_previously_reported_to_safejs() {
    run(
        &mut page(),
        r#"
        const from = new Set;
        from.add(42);
        const absent = null;
        if (absent?.b.c !== undefined || !from.has(42)) throw Error('syntax');
        if (/needle/i.exec('İ before NEEDLE').index !== 9) throw Error('offset');
        new Promise(resolve => resolve(42)).then(value => globalThis.answer = value);
    "#,
    )
    .unwrap();
}

#[test]
fn completes_nested_promise_jobs_before_returning() {
    let mut page = page();
    run(&mut page, "globalThis.order = []; Promise.resolve().then(() => { order.push(1); Promise.resolve().then(() => order.push(3)); }); Promise.resolve().then(() => order.push(2));").unwrap();
    run(
        &mut page,
        "if (order.join(',') !== '1,2,3') throw Error('job order');",
    )
    .unwrap();
}

#[test]
fn exceptions_report_filename_and_still_perform_a_checkpoint() {
    let mut page = page();
    let error = run(
        &mut page,
        "Promise.resolve().then(() => globalThis.ran = true); throw Error('expected');",
    )
    .unwrap_err();
    assert!(
        matches!(error, RuntimeError::JavaScript(ref detail) if detail.contains("expected") && detail.contains("fixture.js"))
    );
    run(&mut page, "if (ran !== true) throw Error('checkpoint');").unwrap();
}

#[test]
fn bare_engine_does_not_install_host_capabilities() {
    run(&mut page(), "for (const name of ['process', 'require', 'std', 'os', 'fetch', 'WebSocket', 'document', 'WebAssembly']) { if (typeof globalThis[name] !== 'undefined') throw Error(name); }").unwrap();
}

#[test]
fn engine_heap_limit_rejects_large_allocations() {
    let mut page = page();
    assert!(matches!(
        run(
            &mut page,
            "globalThis.large = new Array(10000000).fill(42);"
        ),
        Err(RuntimeError::JavaScript(_))
    ));
    page.close();
}

#[test]
fn recursion_hits_the_engine_stack_bound_without_losing_the_page() {
    let mut page = page();
    assert!(matches!(
        run(&mut page, "function recurse() { return recurse() + 1; } recurse();"),
        Err(RuntimeError::JavaScript(ref detail)) if detail.contains("stack")
    ));
    run(&mut page, "1 + 1").unwrap();
}

#[test]
fn exception_formatting_remains_under_the_execution_deadline() {
    let mut page = page();
    assert_eq!(
        page.evaluate(
            "const error = new Error(); Object.defineProperty(error, 'message', { get() { while (true) {} } }); throw error;",
            "exception.js",
            Duration::from_millis(20),
        ),
        Err(RuntimeError::TimedOut)
    );
    assert!(page.is_closed());
}

#[test]
fn synchronous_loop_expires_and_revokes_page() {
    for source in ["while (true) {}", "(function() { for (var i = 0;; i++) {} })()"] {
        let mut page = page();
        assert_eq!(
            page.evaluate(source, "loop.js", Duration::from_millis(20)),
            Err(RuntimeError::TimedOut)
        );
        assert!(page.is_closed());
        assert_eq!(run(&mut page, "1"), Err(RuntimeError::Closed));
    }
}

#[test]
fn self_replenishing_microtasks_share_the_deadline() {
    let mut page = page();
    assert_eq!(
        page.evaluate(
            "function again() { Promise.resolve().then(again); } again();",
            "jobs.js",
            Duration::from_millis(20)
        ),
        Err(RuntimeError::TimedOut)
    );
    assert!(page.is_closed());
}

#[test]
fn another_thread_can_cancel_running_code() {
    let mut page = page();
    let cancellation = page.cancellation();
    let worker = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        cancellation.cancel();
    });
    let result = run(&mut page, "while (true) {}");
    worker.join().unwrap();
    assert_eq!(result, Err(RuntimeError::Cancelled));
    assert!(page.is_closed());
}

#[test]
fn cancellation_before_execution_and_explicit_close_are_final() {
    let mut page = page();
    page.cancellation().cancel();
    assert_eq!(run(&mut page, "1"), Err(RuntimeError::Cancelled));
    page.close();
    page.close();
    assert_eq!(run(&mut page, "1"), Err(RuntimeError::Closed));
}

#[test]
fn zero_deadline_does_not_execute_a_script() {
    let mut page = page();
    assert_eq!(
        page.evaluate("1", "zero.js", Duration::ZERO),
        Err(RuntimeError::TimedOut)
    );
    assert!(page.is_closed());
}

#[test]
fn source_limit_rejects_before_parsing_without_closing_page() {
    let mut page = PageRuntime::new(Limits {
        memory_bytes: 8 * 1024 * 1024,
        stack_bytes: 256 * 1024,
        source_bytes: 4,
    })
    .unwrap();
    assert_eq!(run(&mut page, "throw"), Err(RuntimeError::SourceTooLarge));
    run(&mut page, "1+1").unwrap();
}

#[test]
fn zero_limits_cannot_disable_engine_bounds() {
    for limits in [
        Limits {
            memory_bytes: 0,
            stack_bytes: 1,
            source_bytes: 1,
        },
        Limits {
            memory_bytes: 1,
            stack_bytes: 0,
            source_bytes: 1,
        },
        Limits {
            memory_bytes: 1,
            stack_bytes: 1,
            source_bytes: 0,
        },
    ] {
        assert!(matches!(
            PageRuntime::new(limits),
            Err(RuntimeError::InvalidLimits)
        ));
    }
}

#[test]
fn wasm_magic_header_and_wasm_call_depth_work() {
    use agent_browser_page_runtime::{
        WASM_METER_MODULE, WasmCallDepth, validate_wasm_magic_header,
    };

    assert_eq!(WASM_METER_MODULE, "agent_browser_meter_v1");
    validate_wasm_magic_header(b"\0asm\x01\0\0\0").unwrap();
    assert!(validate_wasm_magic_header(b"not-wasm").is_err());

    let mut tracker = WasmCallDepth::new(4);
    assert!(tracker.enter().is_err());
    let observed = tracker.run(|depth| {
        depth.enter().unwrap();
        depth.enter().unwrap();
        let current = depth.depth();
        depth.leave().unwrap();
        current
    });
    assert_eq!(observed, 2);
    assert_eq!(tracker.depth(), 0);
}

#[test]
fn safejs_release_evidence_labels_validate() {
    use agent_browser_page_runtime::{
        SAFEJS_CORE_EVIDENCE_LABELS, SAFEJS_MODULE_EVIDENCE_LABELS, SAFEJS_PAGE_EVIDENCE_LABELS,
        validate_safejs_release_evidence_labels,
    };
    assert!(
        validate_safejs_release_evidence_labels(
            SAFEJS_CORE_EVIDENCE_LABELS,
            SAFEJS_PAGE_EVIDENCE_LABELS,
            SAFEJS_MODULE_EVIDENCE_LABELS,
        )
        .is_ok()
    );
    assert!(
        validate_safejs_release_evidence_labels(
            &[],
            SAFEJS_PAGE_EVIDENCE_LABELS,
            SAFEJS_MODULE_EVIDENCE_LABELS,
        )
        .is_err()
    );
}

#[test]
fn page_runtime_adapter_and_script_budget_profiles_resolve() {
    use agent_browser_page_runtime::{
        PageRuntimeAdapter, ScriptBudgetProfile, resolve_script_budget_profile,
        validate_page_runtime_adapter,
    };
    assert_eq!(
        validate_page_runtime_adapter(Some("extension")).unwrap(),
        PageRuntimeAdapter::Extension
    );
    assert_eq!(
        resolve_script_budget_profile("application-media-v1").unwrap(),
        (ScriptBudgetProfile::ApplicationMediaV1, 8_388_608)
    );
}

#[test]
fn user_timing_page_clock_idle_callbacks_and_abort_signal_limits_work() {
    use agent_browser_page_runtime::{
        PAGE_ABORT_SIGNAL_MAX_SIGNALS, PAGE_ABORT_SIGNAL_MAX_SUBSCRIPTIONS,
        USER_TIMING_MAX_ENTRIES, coarsen_page_clock_ms, is_legacy_navigation_timing_name,
        normalize_idle_callback_timeout, validate_page_abort_signal_limits,
    };

    assert_eq!(USER_TIMING_MAX_ENTRIES, 256);
    assert!(is_legacy_navigation_timing_name("navigationStart"));
    assert!(!is_legacy_navigation_timing_name("customMark"));
    assert_eq!(coarsen_page_clock_ms(12.345).unwrap(), 12.3);
    assert!(coarsen_page_clock_ms(f64::NAN).is_err());
    assert_eq!(normalize_idle_callback_timeout(Some(250.9)), 250);
    assert_eq!(normalize_idle_callback_timeout(None), 0);
    assert_eq!(
        validate_page_abort_signal_limits(None, None).unwrap(),
        (
            PAGE_ABORT_SIGNAL_MAX_SIGNALS,
            PAGE_ABORT_SIGNAL_MAX_SUBSCRIPTIONS
        )
    );
    assert!(validate_page_abort_signal_limits(Some(0), None).is_err());
}

#[test]
fn page_console_timers_scroll_traversals_xhr_and_media_devices_validate() {
    use agent_browser_page_runtime::{
        ConsoleLevel, PAGE_WEBSOCKET_CHECK_LABELS, console_level_rank, is_forbidden_xhr_header,
        normalize_animation_frame_handle, normalize_scroll_coordinate, supports_page_media_devices,
        validate_console_limits, validate_page_timer_limits, validate_page_traversal_delta,
        validate_scroll_behavior,
    };

    assert_eq!(normalize_animation_frame_handle(42.9), 42);
    assert_eq!(
        console_level_rank("warning").unwrap(),
        (ConsoleLevel::Warning, 2)
    );
    assert_eq!(
        validate_console_limits(None, None, None).unwrap(),
        (256, 65_536, 4096)
    );
    assert!(validate_console_limits(None, Some(1024), Some(4096)).is_err());
    assert_eq!(validate_page_timer_limits(None, None).unwrap(), (128, 4096));
    assert_eq!(normalize_scroll_coordinate(f64::NAN), 0.0);
    assert_eq!(
        validate_scroll_behavior(Some("instant")).unwrap(),
        "instant"
    );
    assert!(validate_scroll_behavior(Some("smooth")).is_err());
    assert_eq!(validate_page_traversal_delta(-1).unwrap(), -1);
    assert_eq!(PAGE_WEBSOCKET_CHECK_LABELS.len(), 15);
    assert!(is_forbidden_xhr_header("Set-Cookie"));
    assert!(!is_forbidden_xhr_header("X-Custom-Header"));
    assert!(supports_page_media_devices(
        "https://app.zoom.us/wc/7982110526/join"
    ));
    assert!(supports_page_media_devices("http://localhost:8080/test"));
    assert!(supports_page_media_devices("http://127.0.0.1:3000/room"));
    assert!(!supports_page_media_devices("http://example.com/room"));
}

#[test]
fn script_csp_nonce_loading_options_and_storage_key_index_validate() {
    use agent_browser_page_runtime::{
        BLANK_FRAME_MAX_ATTEMPTS, NODE_ITERATOR_MAX_CREATED, is_valid_script_csp_nonce,
        normalize_storage_key_index, validate_script_loading_options,
    };

    assert_eq!(BLANK_FRAME_MAX_ATTEMPTS, 16);
    assert_eq!(NODE_ITERATOR_MAX_CREATED, 256);
    assert!(is_valid_script_csp_nonce("rAnd0m_Nonce+123="));
    assert!(!is_valid_script_csp_nonce("bad nonce!"));
    let opts = validate_script_loading_options(Some(64), Some(16), None, None).unwrap();
    assert_eq!(opts.max_scripts, 64);
    assert_eq!(opts.max_external, 16);
    assert!(validate_script_loading_options(Some(0), None, None, None).is_err());
    assert_eq!(normalize_storage_key_index(3.8), 3);
}

#[test]
fn page_focus_screen_and_passkey_exclusion_error_validate() {
    use agent_browser_page_runtime::{
        PAGE_SCREEN_COLOR_DEPTH, create_consented_passkey_exclusion_error,
        resolve_page_screen_property, validate_page_focus_max_bindings,
    };

    assert_eq!(validate_page_focus_max_bindings(None).unwrap(), 4_096);
    assert!(validate_page_focus_max_bindings(Some(0)).is_err());
    assert_eq!(
        resolve_page_screen_property("availWidth", 1280, 720),
        Some(1280)
    );
    assert_eq!(
        resolve_page_screen_property("colorDepth", 1280, 720),
        Some(PAGE_SCREEN_COLOR_DEPTH)
    );
    assert_eq!(
        create_consented_passkey_exclusion_error(),
        (
            "InvalidStateError",
            "Ephemeral authenticator operation denied"
        )
    );
}

#[test]
fn wasm_memory_pages_and_numeric_valtypes_validate() {
    use agent_browser_page_runtime::{
        WASM_MEMORY_MAX_PAGES, is_wasm_numeric_valtype, validate_wasm_memory_pages,
    };

    assert_eq!(
        validate_wasm_memory_pages(16, None).unwrap(),
        (16, WASM_MEMORY_MAX_PAGES)
    );
    assert!(validate_wasm_memory_pages(32, Some(16)).is_err());
    assert!(validate_wasm_memory_pages(16, Some(4096)).is_err());
    assert!(is_wasm_numeric_valtype(0x7f));
    assert!(!is_wasm_numeric_valtype(0x70));
}

#[test]
fn page_wasm_web_audio_and_passkey_outer_options_validate() {
    use agent_browser_page_runtime::{
        PAGE_AUDIO_CONSTRUCTOR_NAMES, is_supported_page_wasm_export_kind,
        validate_page_passkey_outer_options, validate_page_wasm_source_bytes,
    };

    assert!(PAGE_AUDIO_CONSTRUCTOR_NAMES.contains(&"ConvolverNode"));
    assert_eq!(validate_page_wasm_source_bytes(4096).unwrap(), 4096);
    assert!(validate_page_wasm_source_bytes(2_000_000).is_err());
    assert!(is_supported_page_wasm_export_kind("function"));
    assert!(!is_supported_page_wasm_export_kind("table"));
    assert!(validate_page_passkey_outer_options(true, Some("optional")).is_ok());
    assert!(validate_page_passkey_outer_options(true, Some("conditional")).is_err());
}

#[test]
fn page_media_stream_audio_source_settings_validate() {
    use agent_browser_page_runtime::{
        PAGE_MEDIA_STREAM_MAX_TRACKS_PER_STREAM, validate_page_audio_source_settings,
    };

    assert_eq!(PAGE_MEDIA_STREAM_MAX_TRACKS_PER_STREAM, 64);
    assert_eq!(
        validate_page_audio_source_settings(48_000, 2, 2).unwrap(),
        (48_000, 2)
    );
    assert!(validate_page_audio_source_settings(48_000, 2, 100).is_err());
}

#[test]
fn page_dom_prototypes_and_event_constructor_limits_validate() {
    use agent_browser_page_runtime::{
        PAGE_DOM_PROTOTYPE_NAMES, validate_page_event_constructor_limits,
    };

    assert_eq!(PAGE_DOM_PROTOTYPE_NAMES.len(), 11);
    assert_eq!(
        validate_page_event_constructor_limits(512, 2048, 1024).unwrap(),
        (512, 2048, 1024)
    );
    assert!(validate_page_event_constructor_limits(2048, 2048, 1024).is_err());
}

#[test]
fn window_global_aliases_and_javascript_module_mime_types_validate() {
    use agent_browser_page_runtime::{PAGE_WINDOW_GLOBAL_ALIASES, is_javascript_module_mime_type};

    assert_eq!(
        PAGE_WINDOW_GLOBAL_ALIASES,
        ["window", "self", "top", "parent"]
    );
    assert!(is_javascript_module_mime_type("text/javascript"));
    assert!(is_javascript_module_mime_type("application/javascript"));
    assert!(!is_javascript_module_mime_type("text/plain"));
}

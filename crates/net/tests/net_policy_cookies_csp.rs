use agent_browser_net::{ContentSecurityPolicy, CookieJar, NetError, NetworkPolicy, ParsedUrl};

#[test]
fn resolves_relative_urls_and_normalizes_origins() {
    let base = ParsedUrl::parse("https://App.Zoom.US:443/wc/7982110526/join?prefer=1#top").unwrap();
    assert_eq!(base.origin(), "https://app.zoom.us");
    assert_eq!(
        base.href(),
        "https://app.zoom.us/wc/7982110526/join?prefer=1#top"
    );

    let rel_mod = base.resolve("../static/sdk/zoom-meeting.mjs").unwrap();
    assert_eq!(
        rel_mod.href(),
        "https://app.zoom.us/wc/static/sdk/zoom-meeting.mjs"
    );

    let scheme_rel = base.resolve("//st1.zoom.us/fe-static/app.js").unwrap();
    assert_eq!(scheme_rel.href(), "https://st1.zoom.us/fe-static/app.js");

    for url in ["blob:https://example.org/id#module", "data:,https://example.org"] {
        let opaque = base.resolve(url).unwrap();
        assert!(opaque.host.is_empty());
        assert_eq!(opaque.href(), url);
        assert!(opaque.resolve("./dep.js").is_err());
        assert!(NetworkPolicy::default().check_url(&opaque).is_err());
    }
}

#[test]
fn enforces_private_host_blocking_mixed_content_and_redirect_header_scrubbing() {
    let policy = NetworkPolicy::default();
    let doc = ParsedUrl::parse("https://quora.zoom.us/j/7982110526").unwrap();

    for blocked in [
        "http://127.0.0.1:8080/secret",
        "http://localhost/admin",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.1/internal",
        "http://[::1]:3000/api",
    ] {
        let target = ParsedUrl::parse(blocked).unwrap();
        assert!(matches!(
            policy.check_url(&target),
            Err(NetError::BlockedOrigin(_))
        ));
    }

    // Mixed content blocked on HTTPS document
    let insecure_ws = ParsedUrl::parse("ws://rwg.zoom.us/wc/socket").unwrap();
    assert!(matches!(
        policy.check_subresource(&doc, &insecure_ws),
        Err(NetError::InsecureRequest(_))
    ));
    let secure_ws = ParsedUrl::parse("wss://rwg.zoom.us/wc/socket").unwrap();
    assert!(policy.check_subresource(&doc, &secure_ws).is_ok());

    // Cross-origin redirect strips Authorization and Cookie headers
    let next = ParsedUrl::parse("https://app.zoom.us/wc/7982110526/join").unwrap();
    let headers = vec![
        ("Authorization".to_owned(), "Bearer secret".to_owned()),
        ("Cookie".to_owned(), "sid=123".to_owned()),
        ("Accept".to_owned(), "text/html".to_owned()),
    ];
    let sanitized = policy
        .validate_redirect_hop(&doc, &next, 1, &headers)
        .unwrap();
    assert_eq!(
        sanitized,
        vec![("Accept".to_owned(), "text/html".to_owned())]
    );
    assert_eq!(
        policy.validate_redirect_hop(&doc, &next, 11, &headers),
        Err(NetError::TooManyRedirects(10))
    );
}

#[test]
fn isolates_http_only_secure_samesite_and_prefixed_cookies() {
    let mut jar = CookieJar::default();
    let quora_zoom = ParsedUrl::parse("https://quora.zoom.us/j/7982110526").unwrap();
    let app_zoom = ParsedUrl::parse("https://app.zoom.us/wc/7982110526/join").unwrap();
    let other_site = ParsedUrl::parse("https://evil.example/").unwrap();

    // Domain cookie shared across *.zoom.us, HttpOnly hidden from document.cookie
    jar.set_from_header(
        &quora_zoom,
        "zm_aid=token123; Domain=.zoom.us; Path=/; Secure; HttpOnly; SameSite=Lax",
        1_000,
    )
    .unwrap();
    jar.set_from_script(
        &app_zoom,
        "__Host-prefs=dark; Path=/; Secure; SameSite=Strict",
        1_000,
    )
    .unwrap();

    // Script cannot overwrite HttpOnly cookie or set HttpOnly cookie
    assert!(matches!(
        jar.set_from_script(&app_zoom, "zm_aid=hacked; Domain=.zoom.us; Path=/", 1_000),
        Err(NetError::CookieRejected(_))
    ));
    assert!(matches!(
        jar.set_from_script(
            &app_zoom,
            "__Host-bad=1; Domain=zoom.us; Path=/; Secure",
            1_000
        ),
        Err(NetError::CookieRejected(_))
    ));

    assert_eq!(
        jar.document_cookie_string(&app_zoom, 1_000),
        "__Host-prefs=dark"
    );
    assert_eq!(
        jar.cookie_header_for_url(&app_zoom, Some(&quora_zoom), 1_000),
        "zm_aid=token123; __Host-prefs=dark"
    );
    // Cross-site request omits Lax/Strict cookies
    assert_eq!(
        jar.cookie_header_for_url(&app_zoom, Some(&other_site), 1_000),
        ""
    );
}

#[test]
fn evaluates_csp_script_connect_worker_nonces_and_wasm_eval() {
    let mut csp = ContentSecurityPolicy::new();
    csp.add_policy_header(
        "default-src 'self'; script-src 'self' https://*.zoom.us 'nonce-zN0nc3' 'wasm-unsafe-eval'; connect-src 'self' wss://*.zoom.us https://*.zoom.us",
    );

    let doc = ParsedUrl::parse("https://app.zoom.us/wc/7982110526/join").unwrap();
    assert!(!csp.allows_inline_script(None));
    assert!(csp.allows_inline_script(Some("zN0nc3")));
    assert!(!csp.allows_inline_script(Some("ZN0nc3")));
    let mut element_only = ContentSecurityPolicy::new();
    element_only.add_policy_header("script-src 'unsafe-inline'; script-src-elem 'NONCE-AbC'");
    assert!(element_only.allows_inline_script(Some("AbC")));
    assert!(!element_only.allows_inline_script(Some("abc")));
    assert!(!element_only.allows_inline_script(None));
    assert!(!csp.allows_eval());
    assert!(csp.allows_wasm_eval());

    let allowed_mod = ParsedUrl::parse("https://st1.zoom.us/fe-static/sdk.js").unwrap();
    let blocked_mod = ParsedUrl::parse("https://cdn.other.test/sdk.js").unwrap();
    assert!(csp.allows_script_url(&doc, &allowed_mod, None).is_ok());
    assert!(matches!(
        csp.allows_script_url(&doc, &blocked_mod, None),
        Err(NetError::CspViolation(_))
    ));

    let mut self_only = ContentSecurityPolicy::new();
    self_only.add_policy_header("default-src 'self'");
    let opaque = ParsedUrl::parse("data:text/html,hello").unwrap();
    let data = ParsedUrl::parse("data:text/javascript,void(0)").unwrap();
    assert!(self_only.allows_script_url(&opaque, &data, None).is_err());

    let allowed_ws = ParsedUrl::parse("wss://rwg.zoom.us/wc/socket").unwrap();
    let blocked_ws = ParsedUrl::parse("wss://tracker.other.test/socket").unwrap();
    assert!(csp.allows_connect_url(&doc, &allowed_ws).is_ok());
    assert!(matches!(
        csp.allows_connect_url(&doc, &blocked_ws),
        Err(NetError::CspViolation(_))
    ));
}

#[test]
fn validates_cors_safelisted_headers_preflight_and_response_filtering() {
    use agent_browser_net::{
        FetchCredentials, check_cors, check_preflight, cors_response_headers, needs_preflight,
        unsafe_cors_headers,
    };
    use std::collections::BTreeMap;

    let mut req_headers = BTreeMap::new();
    req_headers.insert("Accept".to_owned(), "application/json".to_owned());
    req_headers.insert(
        "Content-Type".to_owned(),
        "text/plain; charset=utf-8".to_owned(),
    );
    assert!(unsafe_cors_headers(&req_headers).is_empty());
    assert!(!needs_preflight("POST", &[]));

    req_headers.insert("Content-Type".to_owned(), "application/json".to_owned());
    req_headers.insert("X-Zoom-Token".to_owned(), "secret".to_owned());
    let unsafe_hdrs = unsafe_cors_headers(&req_headers);
    assert_eq!(
        unsafe_hdrs,
        vec!["content-type".to_owned(), "x-zoom-token".to_owned()]
    );
    assert!(needs_preflight("POST", &unsafe_hdrs));

    let mut resp_headers = BTreeMap::new();
    resp_headers.insert(
        "access-control-allow-origin".to_owned(),
        "https://app.zoom.us".to_owned(),
    );
    resp_headers.insert(
        "access-control-allow-credentials".to_owned(),
        "true".to_owned(),
    );
    resp_headers.insert(
        "access-control-allow-methods".to_owned(),
        "POST, OPTIONS".to_owned(),
    );
    resp_headers.insert(
        "access-control-allow-headers".to_owned(),
        "content-type, x-zoom-token".to_owned(),
    );
    resp_headers.insert(
        "access-control-expose-headers".to_owned(),
        "x-meeting-id".to_owned(),
    );
    resp_headers.insert("x-meeting-id".to_owned(), "7982110526".to_owned());
    resp_headers.insert("x-internal-secret".to_owned(), "hidden".to_owned());
    resp_headers.insert("set-cookie".to_owned(), "sid=123".to_owned());

    assert!(
        check_cors(
            &resp_headers,
            "https://app.zoom.us",
            FetchCredentials::Include
        )
        .is_ok()
    );
    assert!(
        check_preflight(
            204,
            &resp_headers,
            "https://app.zoom.us",
            FetchCredentials::Include,
            "POST",
            &unsafe_hdrs
        )
        .is_ok()
    );

    let filtered = cors_response_headers(&resp_headers, FetchCredentials::Include);
    assert_eq!(
        filtered.get("x-meeting-id").map(String::as_str),
        Some("7982110526")
    );
    assert!(!filtered.contains_key("x-internal-secret"));
    assert!(!filtered.contains_key("set-cookie"));
}

#[test]
fn encodes_and_decodes_rfc6455_websocket_frames_and_fragmented_messages() {
    use agent_browser_net::{
        WebSocketFrame, WebSocketIncomingEvent, WebSocketOpcode, WebSocketReceiver,
        encode_client_frame,
    };

    let client_frame = WebSocketFrame {
        fin: true,
        opcode: WebSocketOpcode::Text,
        payload: b"hello zoom".to_vec(),
    };
    let mask = [0x12, 0x34, 0x56, 0x78];
    let encoded = encode_client_frame(&client_frame, mask, 4096).unwrap();
    assert_eq!(encoded[0], 0x81);
    assert_eq!(encoded[1], 0x80 | 10);
    assert_eq!(&encoded[2..6], &mask);
    // Unmasking reproduces payload
    let unmasked: Vec<u8> = encoded[6..]
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ mask[i % 4])
        .collect();
    assert_eq!(unmasked, b"hello zoom");

    // Server fragmented message ("Join " + [interleaved Ping] + "7982110526") followed by Close(1000, "done")
    let mut stream = Vec::new();
    // Fragment 1: fin=0, opcode=1 (Text), len=5, "Join "
    stream.extend_from_slice(&[0x01, 5, b'J', b'o', b'i', b'n', b' ']);
    // Interleaved Ping: fin=1, opcode=9 (Ping), len=2, "ok"
    stream.extend_from_slice(&[0x89, 2, b'o', b'k']);
    // Fragment 2: fin=1, opcode=0 (Continuation), len=10, "7982110526"
    stream.extend_from_slice(&[0x80, 10]);
    stream.extend_from_slice(b"7982110526");
    // Close frame: fin=1, opcode=8 (Close), len=6, code=1000 (0x03 0xe8) + "done"
    stream.extend_from_slice(&[0x88, 6, 0x03, 0xe8, b'd', b'o', b'n', b'e']);

    let mut receiver = WebSocketReceiver::new(1024, 4096, 16).unwrap();
    let events = receiver.push(&stream).unwrap();
    assert_eq!(
        events,
        vec![
            WebSocketIncomingEvent::Ping(b"ok".to_vec()),
            WebSocketIncomingEvent::TextMessage("Join 7982110526".to_owned()),
            WebSocketIncomingEvent::Close {
                code: Some(1000),
                reason: "done".to_owned(),
            },
        ]
    );
}

#[test]
fn http_client_follows_zoom_redirects_syncs_cookies_scrubs_cross_origin_auth_and_extracts_csp() {
    use agent_browser_net::{CookieJar, HttpClient, InMemoryTransport};

    let client = HttpClient::default();
    let mut cookies = CookieJar::default();
    let mut transport = InMemoryTransport::new();

    // Hop 1: https://quora.zoom.us/j/7982110526 sets a domain cookie and redirects to https://app.zoom.us/wc/7982110526/join
    transport.register(
        "https://quora.zoom.us/j/7982110526",
        302,
        vec![
            (
                "Set-Cookie".to_owned(),
                "zm_cluster=us02; Domain=zoom.us; Secure; HttpOnly; Path=/".to_owned(),
            ),
            (
                "Location".to_owned(),
                "https://app.zoom.us/wc/7982110526/join".to_owned(),
            ),
        ],
        b"".to_vec(),
    );

    // Hop 2: https://app.zoom.us/wc/7982110526/join returns 200 HTML + CSP header
    transport.register(
        "https://app.zoom.us/wc/7982110526/join",
        200,
        vec![(
            "Content-Security-Policy".to_owned(),
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'".to_owned(),
        )],
        b"<!doctype html><html><body><input id=\"input-for-name\"></body></html>".to_vec(),
    );

    let resp = client
        .fetch(
            &mut transport,
            &mut cookies,
            "POST",
            "https://quora.zoom.us/j/7982110526",
            vec![(
                "Authorization".to_owned(),
                "Bearer secret-quora-token".to_owned(),
            )],
            Some(b"initial=1"),
            1_000,
        )
        .unwrap();

    assert_eq!(resp.status, 200);
    assert_eq!(
        resp.final_url.href(),
        "https://app.zoom.us/wc/7982110526/join"
    );
    assert_eq!(
        resp.redirect_chain,
        vec!["https://quora.zoom.us/j/7982110526".to_owned()]
    );
    assert_eq!(resp.csp_headers.len(), 1);

    // Verify Hop 2 converted POST -> GET (on 302), scrubbed cross-origin Authorization header,
    // and automatically included the Domain=zoom.us cookie set by Hop 1!
    let (hop2_method, hop2_url, hop2_headers) = &transport.recorded_requests[1];
    assert_eq!(hop2_method, "GET");
    assert_eq!(hop2_url, "https://app.zoom.us/wc/7982110526/join");
    assert!(
        !hop2_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
    );
    assert!(
        hop2_headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("cookie") && v.contains("zm_cluster=us02"))
    );
}

#[test]
fn rejects_public_suffix_cookie_domains_and_resolves_multi_label_registrable_domains() {
    use agent_browser_net::cookies::{is_public_suffix, registrable_domain};

    assert!(is_public_suffix("com"));
    assert!(is_public_suffix("co.uk"));
    assert!(is_public_suffix("workers.dev"));
    assert!(!is_public_suffix("quora.zoom.us"));
    assert_eq!(registrable_domain("app.example.co.uk"), "example.co.uk");

    let mut jar = CookieJar::default();
    let uk_url = ParsedUrl::parse("https://app.example.co.uk/join").unwrap();
    assert!(
        jar.set_from_header(&uk_url, "super=bad; Domain=co.uk; Path=/", 1000)
            .is_err()
    );
    assert!(
        jar.set_from_header(&uk_url, "good=ok; Domain=example.co.uk; Path=/", 1000)
            .is_ok()
    );
}

#[test]
fn encodes_and_decodes_ctap2_cbor_and_synthesizes_webauthn_credentials() {
    use agent_browser_net::{CborValue, decode_cbor, encode_cbor, synthesize_webauthn_credential};

    let cred = synthesize_webauthn_credential("app.zoom.us", b"user-42");
    assert!(cred.credential_id.starts_with(b"cred-app.zoom.us-"));
    assert_eq!(cred.authenticator_data.len(), 37);

    let (decoded, consumed) = decode_cbor(&cred.attestation_object_cbor).unwrap();
    assert_eq!(consumed, cred.attestation_object_cbor.len());
    let reencoded = encode_cbor(&decoded);
    assert_eq!(reencoded, cred.attestation_object_cbor);
    if let CborValue::Map(entries) = decoded {
        assert_eq!(entries.len(), 3);
    } else {
        panic!("Expected CBOR map for attestationObject");
    }
}

#[test]
fn frames_and_reassembles_64_byte_ctap_hid_packets() {
    use agent_browser_net::{decode_ctap_hid_packets, encode_ctap_hid_packets};

    let payload: Vec<u8> = (0u8..180u8).collect();
    let packets = encode_ctap_hid_packets(0x1122_3344, 0x01, &payload);
    assert_eq!(packets.len(), 4);
    let (cid, cmd, decoded) = decode_ctap_hid_packets(&packets).unwrap();
    assert_eq!(cid, 0x1122_3344);
    assert_eq!(cmd, 0x01);
    assert_eq!(decoded, payload);
}

#[test]
fn computes_fips_sha256_and_rfc2104_hmac_sha256() {
    use agent_browser_net::{hmac_sha256, sha256_hex};

    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let mac = hmac_sha256(b"key", b"The quick brown fox jumps over the lazy dog");
    let mut mac_hex = String::new();
    for b in mac {
        mac_hex.push_str(&format!("{b:02x}"));
    }
    assert_eq!(
        mac_hex,
        "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
    );
}

#[test]
fn browser_identity_and_cors_preflight_cache_work() {
    use agent_browser_net::{CorsPreflightCache, FetchCredentials, create_browser_identity};
    use std::collections::BTreeMap;

    let identity = create_browser_identity(
        Some("AgentBrowser/1.0 (ZoomNotetaker)"),
        Some(&["en-us".to_owned(), "fr-ca".to_owned(), "de".to_owned()]),
    )
    .expect("create identity");
    assert_eq!(identity.user_agent, "AgentBrowser/1.0 (ZoomNotetaker)");
    assert_eq!(identity.language, "en-US");
    assert_eq!(
        identity.languages,
        vec!["en-US".to_owned(), "fr-CA".to_owned(), "de".to_owned()]
    );
    assert_eq!(identity.accept_language, "en-US, fr-CA;q=0.9, de;q=0.8");

    let mut extra = BTreeMap::new();
    extra.insert("X-Meeting-Id".to_owned(), "7982110526".to_owned());
    let hdrs = identity.request_headers(&extra).expect("request headers");
    assert_eq!(
        hdrs.get("user-agent").map(String::as_str),
        Some("AgentBrowser/1.0 (ZoomNotetaker)")
    );
    assert_eq!(
        hdrs.get("accept-language").map(String::as_str),
        Some("en-US, fr-CA;q=0.9, de;q=0.8")
    );
    assert_eq!(
        hdrs.get("x-meeting-id").map(String::as_str),
        Some("7982110526")
    );

    let mut cache = CorsPreflightCache::new();
    cache.store(
        "https://app.zoom.us",
        "https://api.zoom.us/v2/meetings",
        FetchCredentials::Include,
        vec!["PUT".to_owned(), "DELETE".to_owned()],
        vec!["x-zoom-token".to_owned()],
        Some(60),
        1000,
    );
    assert!(cache.is_permitted(
        "https://app.zoom.us",
        "https://api.zoom.us/v2/meetings",
        FetchCredentials::Include,
        "PUT",
        &["X-Zoom-Token".to_owned()],
        50_000,
    ));
    assert!(!cache.is_permitted(
        "https://app.zoom.us",
        "https://api.zoom.us/v2/meetings",
        FetchCredentials::Include,
        "PUT",
        &["X-Zoom-Token".to_owned()],
        62_000,
    ));
}

#[test]
fn verifies_subresource_integrity_sha256() {
    use agent_browser_net::csp::{sha256_base64, verify_subresource_integrity};
    let body = b"console.log('ok');";
    let valid_attr = format!("sha256-{}", sha256_base64(body));
    assert!(verify_subresource_integrity(body, &valid_attr));
    assert!(!verify_subresource_integrity(
        body,
        "sha256-invalidbase64=="
    ));
}

#[test]
fn websocket_protocols_and_rfc6455_frames_encode_and_decode() {
    use agent_browser_net::{
        NativeWebSocketOpcode, decode_native_websocket_server_frame,
        encode_native_websocket_client_frame, validate_websocket_protocols,
    };

    let protos = validate_websocket_protocols(&["zoom-audio.v1", "webrtc.json"]).unwrap();
    assert_eq!(protos, vec!["zoom-audio.v1", "webrtc.json"]);
    assert!(validate_websocket_protocols(&["dup", "dup"]).is_err());

    // Server frame: FIN=1, opcode=1 (Text), unmasked, len=4, "zoom"
    let server_bytes = [0x81, 0x04, b'z', b'o', b'o', b'm'];
    let decoded = decode_native_websocket_server_frame(&server_bytes, 1024)
        .unwrap()
        .unwrap();
    assert!(decoded.frame.fin);
    assert_eq!(decoded.frame.opcode, NativeWebSocketOpcode::Text);
    assert_eq!(decoded.frame.payload, b"zoom");
    assert_eq!(decoded.bytes_consumed, 6);

    // Client frame: masked
    let mask = [0x12, 0x34, 0x56, 0x78];
    let encoded = encode_native_websocket_client_frame(&decoded.frame, mask, 1024).unwrap();
    assert_eq!(encoded[0], 0x81);
    assert_eq!(encoded[1], 0x84);
    assert_eq!(&encoded[2..6], &mask);
    assert_eq!(encoded[6] ^ mask[0], b'z');
}

#[test]
fn worker_imported_script_decoding_and_csp_filtering_work() {
    use agent_browser_net::{decode_worker_imported_script, filter_worker_import_csp_directives};

    let filtered = filter_worker_import_csp_directives(&[
        "default-src 'self'; worker-src https://zoom.us; script-src 'self' https://app.zoom.us"
            .to_owned(),
    ]);
    assert_eq!(
        filtered,
        vec!["default-src 'self'; script-src 'self' https://app.zoom.us"]
    );

    let headers = vec![(
        "Content-Type".to_owned(),
        "application/javascript; charset=utf-8".to_owned(),
    )];
    let decoded = decode_worker_imported_script(
        "https://app.zoom.us/wc/audio-worker.js",
        200,
        &headers,
        b"self.onmessage = () => {};",
        1,
        1024,
    )
    .unwrap();
    assert_eq!(decoded.redirect_count, 1);
    assert!(decoded.source.contains("onmessage"));
}

#[test]
fn resolve_websocket_url_upgrades_and_enforces_wss_and_credentials() {
    use agent_browser_net::resolve_websocket_url;

    assert_eq!(
        resolve_websocket_url("/wc/socket", "https://app.zoom.us/wc/join", true).unwrap(),
        "wss://app.zoom.us/wc/socket"
    );
    assert!(
        resolve_websocket_url("ws://app.zoom.us/wc/socket", "https://app.zoom.us", true).is_err()
    );
    assert!(
        resolve_websocket_url(
            "wss://user:pass@app.zoom.us/wc/socket",
            "https://app.zoom.us",
            true
        )
        .is_err()
    );
}

#[test]
fn validate_https_redirect_policy_accepts_same_origin_upgrade_v1() {
    use agent_browser_net::validate_https_redirect_policy;

    assert_eq!(validate_https_redirect_policy(None).unwrap(), None);
    assert_eq!(
        validate_https_redirect_policy(Some("same-origin-upgrade-v1")).unwrap(),
        Some("same-origin-upgrade-v1")
    );
    assert!(validate_https_redirect_policy(Some("unknown")).is_err());
}

#[test]
fn network_policy_diagnostic_recognizes_canonical_reasons() {
    use agent_browser_net::{build_network_policy_diagnostic, is_network_policy_reason};

    assert!(is_network_policy_reason("https-downgrade"));
    assert!(!is_network_policy_reason("unknown-policy"));

    let diag = build_network_policy_diagnostic("blocked-port").unwrap();
    assert_eq!(diag.kind, "network-policy-v1");
    assert_eq!(diag.reason, "blocked-port");
    assert_eq!(diag.message, "Network port is not allowed");
    assert!(build_network_policy_diagnostic("unknown-policy").is_err());
}

#[test]
fn public_suffix_matcher_evaluates_exact_wildcard_and_exception_rules() {
    use agent_browser_net::{PublicSuffixMatcher, PublicSuffixRuleType};

    let matcher = PublicSuffixMatcher::parse("// Comment\nus\nco.uk\n*.ck\n!www.ck\n").unwrap();
    assert_eq!(matcher.rule_count(), 4);

    let zoom = matcher.match_domain("quora.zoom.us").unwrap();
    assert_eq!(zoom.public_suffix, "us");
    assert_eq!(zoom.registrable_domain.as_deref(), Some("zoom.us"));
    assert_eq!(zoom.rule_type, PublicSuffixRuleType::Exact);

    let exc = matcher.match_domain("sub.www.ck").unwrap();
    assert_eq!(exc.public_suffix, "ck");
    assert_eq!(exc.registrable_domain.as_deref(), Some("www.ck"));
    assert_eq!(exc.rule_type, PublicSuffixRuleType::Exception);
}

#[test]
fn websocket_handshake_validates_rfc6455_accept_digest_and_protocol() {
    use agent_browser_net::{compute_websocket_accept_digest, validate_websocket_handshake};

    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let accept = compute_websocket_accept_digest(key);
    assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

    let headers = vec![
        ("Upgrade".to_owned(), "websocket".to_owned()),
        ("Connection".to_owned(), "Upgrade".to_owned()),
        ("Sec-WebSocket-Accept".to_owned(), accept),
        (
            "Sec-WebSocket-Protocol".to_owned(),
            "zoom-audio.v1".to_owned(),
        ),
    ];
    let proto = validate_websocket_handshake(
        Some(101),
        &headers,
        key,
        &["zoom-audio.v1".to_owned()],
        4096,
    )
    .unwrap();
    assert_eq!(proto, "zoom-audio.v1");
}

#[test]
fn response_byte_accounting_and_secure_navigation_redirect_work() {
    use agent_browser_net::{ResponseByteAccounting, resolve_secure_navigation_redirect_step};

    let mut acct = ResponseByteAccounting::new(1000).unwrap();
    assert!(acct.debit_native(300, 400).unwrap());
    assert_eq!(acct.remaining_bytes(), 600);
    assert!(acct.record_completed_only(200).unwrap());
    assert_eq!(acct.remaining_bytes(), 400);

    let step = resolve_secure_navigation_redirect_step(
        "https://quora.zoom.us/j/7982110526#join",
        "POST",
        302,
        "https://app.zoom.us/wc/join/7982110526",
        &[
            (
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            ),
            ("Authorization".to_owned(), "Bearer secret".to_owned()),
            ("Accept".to_owned(), "text/html".to_owned()),
        ],
    )
    .unwrap();
    assert_eq!(step.next_url, "https://app.zoom.us/wc/join/7982110526#join");
    assert_eq!(step.next_method, "GET");
    assert!(step.drop_body);
    assert_eq!(
        step.retained_headers,
        vec![("Accept".to_owned(), "text/html".to_owned())]
    );
}

#[test]
fn cors_headers_and_cors_preflight_cache_work() {
    use agent_browser_net::{
        ClockedCorsPreflightCache, ClockedCorsPreflightGrants, FetchCredentials,
        check_cors_headers, needs_cors_preflight,
    };

    assert!(!needs_cors_preflight("GET", &[]));
    assert!(needs_cors_preflight("PUT", &[]));
    assert!(needs_cors_preflight("POST", &["x-zoom-token"]));

    check_cors_headers(
        Some("https://quora.zoom.us"),
        Some("true"),
        "https://quora.zoom.us",
        FetchCredentials::Include,
    )
    .unwrap();
    assert!(
        check_cors_headers(
            Some("*"),
            Some("true"),
            "https://quora.zoom.us",
            FetchCredentials::Include,
        )
        .is_err()
    );

    let mut cache = ClockedCorsPreflightCache::new();
    cache.store(
        "https://quora.zoom.us",
        "https://api.zoom.us/v2/wc/join",
        FetchCredentials::Include,
        &ClockedCorsPreflightGrants {
            methods: vec!["PUT".to_owned()],
            headers: vec!["X-Zoom-Token".to_owned()],
        },
        Some("60"),
        1_000,
    );
    assert!(cache.matches(
        "https://quora.zoom.us",
        "https://api.zoom.us/v2/wc/join",
        FetchCredentials::Include,
        "PUT",
        &["x-zoom-token"],
        10_000,
    ));
    assert!(!cache.matches(
        "https://quora.zoom.us",
        "https://api.zoom.us/v2/wc/join",
        FetchCredentials::Include,
        "PUT",
        &["x-zoom-token"],
        62_000,
    ));
    assert_eq!(cache.metrics().hits, 1);
    assert_eq!(cache.metrics().misses, 1);
}

#[test]
fn inspect_document_resource_csp_evaluates_upgrade_and_inline_styles() {
    use agent_browser_net::inspect_document_resource_csp;

    let summary = inspect_document_resource_csp(&[
        "default-src 'self'; object-src 'none'; upgrade-insecure-requests".to_owned(),
    ])
    .unwrap();
    assert!(summary.present);
    assert!(summary.supported);
    assert!(summary.secure_only);
    assert!(!summary.allow_inline_style_element);
    assert!(!summary.allow_inline_style_attribute);
}

#[test]
fn websocket_labels_research_mime_resource_cache_and_response_archive_work() {
    use agent_browser_net::{
        PAGE_WEBSOCKET_CHECK_LABELS, ResearchReaderMimePolicy, ResourceReuseCache,
        ResourceReuseCacheOptions, ResourceReuseRequest, ResponseArchive, ResponseArchiveEntry,
        interpret_research_mime, validate_research_reader_mime_policy,
    };

    assert_eq!(PAGE_WEBSOCKET_CHECK_LABELS.len(), 15);
    let policy = validate_research_reader_mime_policy(Some("markdown-html-document-v1"))
        .unwrap()
        .unwrap();
    assert_eq!(policy, ResearchReaderMimePolicy::MarkdownHtmlDocumentV1);

    let interp = interpret_research_mime(
        Some(policy),
        "text/markdown",
        "<!DOCTYPE html>\n<html><head><title>Zoom</title></head><body>Hi</body></html>",
    )
    .unwrap();
    assert_eq!(interp.effective_mime, "text/html");
    assert!(interp.prefix_code_units >= 27);

    let mut cache = ResourceReuseCache::new(ResourceReuseCacheOptions::default()).unwrap();
    let req = ResourceReuseRequest {
        url: "https://quora.zoom.us/wc/app.css".to_owned(),
        resource: "stylesheet".to_owned(),
        origin: "https://quora.zoom.us".to_owned(),
        headers: vec![("accept".to_owned(), "text/css".to_owned())],
    };
    assert!(cache.put(
        &req,
        "text/css; charset=utf-8",
        120,
        b"body { color: #000; }",
        1_000
    ));
    let hit = cache.get(&req, 6_000).unwrap();
    assert_eq!(hit.age_seconds, 5);
    assert_eq!(cache.metrics(6_000).cache_hits, 1);

    let mut archive = ResponseArchive::new(16).unwrap();
    archive
        .record(ResponseArchiveEntry {
            method: "GET".to_owned(),
            url: "https://quora.zoom.us/j/7982110526".to_owned(),
            status: 200,
            content_type: "text/html".to_owned(),
            body: b"<html>Zoom</html>".to_vec(),
        })
        .unwrap();
    let replayed = archive
        .take("GET", "https://quora.zoom.us/j/7982110526")
        .unwrap();
    assert_eq!(replayed.status, 200);
    assert_eq!(archive.metrics().remaining, 0);
}

#[test]
fn research_admission_profile_and_response_header_capture_work() {
    use agent_browser_net::{
        RESEARCH_LONG_MAX_CAPTURE_BYTES, ResearchDocumentProfileId,
        capture_research_response_headers, validate_research_document_profile,
    };

    assert_eq!(
        validate_research_document_profile(Some("long-v1")).unwrap(),
        ResearchDocumentProfileId::LongV1
    );
    assert_eq!(RESEARCH_LONG_MAX_CAPTURE_BYTES, 4_000_000);

    let headers = vec![
        (
            "Content-Type".to_owned(),
            vec!["text/html; charset=utf-8".to_owned()],
        ),
        (
            "Content-Security-Policy".to_owned(),
            vec!["default-src 'self'".to_owned()],
        ),
        ("Retry-After".to_owned(), vec!["\n".to_owned()]),
    ];
    let cap = capture_research_response_headers(&headers, "selected-response-headers-v2").unwrap();
    assert_eq!(cap.captured.len(), 2);
    assert_eq!(cap.omitted, vec!["retry-after".to_owned()]);
}

#[test]
fn websocket_receiver_reassembles_fragmented_frames_and_validates_close() {
    use agent_browser_net::{WebSocketIncomingEvent, WebSocketReceiver, WebSocketReceiverLimits};

    let mut rx = WebSocketReceiver::from_limits(WebSocketReceiverLimits {
        max_frame_bytes: 1024,
        max_message_bytes: 4096,
        max_frames_per_push: 16,
    })
    .unwrap();
    let mut f1 = vec![0x01, 5];
    f1.extend_from_slice(b"Zoom ");
    let mut f2 = vec![0x80, 10];
    f2.extend_from_slice(b"7982110526");
    assert!(rx.push(&f1).unwrap().is_empty());
    let evts = rx.push(&f2).unwrap();
    assert_eq!(
        evts,
        vec![WebSocketIncomingEvent::TextMessage(
            "Zoom 7982110526".to_owned()
        )]
    );
}

#[test]
fn stylesheet_fetch_target_resolves_cors_and_blocks_mixed_content() {
    use agent_browser_net::{
        FetchCredentials, StylesheetFetchMode, StylesheetFetchPolicy,
        resolve_stylesheet_fetch_target,
    };

    let target = resolve_stylesheet_fetch_target(
        "https://cdn.zoom.us/wc/main.css#v1",
        "https://quora.zoom.us/j/7982110526",
        StylesheetFetchPolicy {
            mode: StylesheetFetchMode::Cors,
            credentials: FetchCredentials::SameOrigin,
        },
    )
    .unwrap();
    assert_eq!(target.url, "https://cdn.zoom.us/wc/main.css");
    assert!(target.cross_origin);
    assert!(target.cors_request);
    assert_eq!(target.effective_credentials, FetchCredentials::Omit);

    assert!(
        resolve_stylesheet_fetch_target(
            "http://cdn.zoom.us/wc/main.css",
            "https://quora.zoom.us/j/7982110526",
            StylesheetFetchPolicy {
                mode: StylesheetFetchMode::NoCors,
                credentials: FetchCredentials::Include,
            },
        )
        .is_err()
    );
}

#[test]
fn has_unsupported_execution_csp_allows_frame_ancestors_and_flags_script_src() {
    use agent_browser_net::has_unsupported_execution_csp;

    assert!(!has_unsupported_execution_csp(
        &[(
            "Content-Security-Policy".to_owned(),
            vec!["frame-ancestors 'self'; report-to endpoint".to_owned()]
        )],
        true
    ));
    assert!(has_unsupported_execution_csp(
        &[(
            "Content-Security-Policy".to_owned(),
            vec!["script-src 'none'".to_owned()]
        )],
        true
    ));
}

#[test]
fn research_source_routes_parse_infogram_target_and_youtube() {
    use agent_browser_net::{
        parse_infogram_chart_route, parse_target_product_route, parse_youtube_search_route,
    };

    let info =
        parse_infogram_chart_route("https://e.infogram.com/12345678-1234-1234-1234-1234567890ab")
            .unwrap();
    assert_eq!(info.id, "12345678-1234-1234-1234-1234567890ab");

    let target =
        parse_target_product_route("https://www.target.com/p/usb-headset/-/A-87654321").unwrap();
    assert_eq!(target.slug, "usb-headset");
    assert_eq!(target.tcin, "87654321");

    let yt =
        parse_youtube_search_route("https://www.youtube.com/results?search_query=zoom+notetaker")
            .unwrap();
    assert_eq!(yt.query, "zoom notetaker");
}

#[test]
fn normalize_stylesheet_source_url_strips_hash_and_validates() {
    use agent_browser_net::normalize_stylesheet_source_url;

    assert_eq!(
        normalize_stylesheet_source_url("https://app.zoom.us/wc/styles.css?v=1#theme").unwrap(),
        "https://app.zoom.us/wc/styles.css?v=1"
    );
    assert!(normalize_stylesheet_source_url("").is_err());
}

#[test]
fn worker_source_max_bytes_validates() {
    use agent_browser_net::validate_worker_source_max_bytes;

    assert_eq!(validate_worker_source_max_bytes(None).unwrap(), 1_048_576);
    assert!(validate_worker_source_max_bytes(Some(0)).is_err());
}

#[test]
fn network_request_queue_capacity_and_diagnostic_url_redaction_work() {
    use agent_browser_net::{redact_diagnostic_url, validate_network_request_queue_capacity};

    assert_eq!(validate_network_request_queue_capacity(64).unwrap(), 64);
    assert!(validate_network_request_queue_capacity(0).is_err());
    assert!(validate_network_request_queue_capacity(256).is_err());
    assert_eq!(
        redact_diagnostic_url("https://quora.zoom.us/j/7982110526?pwd=secret#frag"),
        "https://quora.zoom.us/j/7982110526?redacted"
    );
    assert_eq!(
        redact_diagnostic_url("javascript:alert(1)"),
        "[unavailable]"
    );
}

#[test]
fn stylesheet_fetch_policy_and_mixed_content_target_validate() {
    use agent_browser_net::{
        StylesheetFetchMode, validate_stylesheet_fetch_policy, validate_stylesheet_target_url,
    };

    assert_eq!(
        validate_stylesheet_fetch_policy("cors", "same-origin", 5).unwrap(),
        (StylesheetFetchMode::Cors, 5)
    );
    assert!(validate_stylesheet_fetch_policy("cors", "same-origin", 25).is_err());
    assert!(validate_stylesheet_target_url("http://insecure.example.com/app.css", true).is_err());
    assert_eq!(
        validate_stylesheet_target_url("https://app.zoom.us/wc/style.css", true).unwrap(),
        "https://app.zoom.us/wc/style.css"
    );
}

#[test]
fn cors_preflight_max_age_parses_and_caps_at_7200() {
    use agent_browser_net::{
        CORS_PREFLIGHT_CACHE_MAX_ENTRIES, CORS_PREFLIGHT_MAX_AGE_CAP_SECONDS,
        parse_cors_preflight_max_age,
    };

    assert_eq!(CORS_PREFLIGHT_CACHE_MAX_ENTRIES, 256);
    assert_eq!(parse_cors_preflight_max_age(None), 5);
    assert_eq!(parse_cors_preflight_max_age(Some(" 600 ")), 600);
    assert_eq!(
        parse_cors_preflight_max_age(Some("86400")),
        CORS_PREFLIGHT_MAX_AGE_CAP_SECONDS
    );
    assert_eq!(parse_cors_preflight_max_age(Some("-10")), 5);
}

#[test]
fn origin_request_pacer_interval_validates() {
    use agent_browser_net::validate_origin_request_pacer_interval;

    assert_eq!(validate_origin_request_pacer_interval(250).unwrap(), 250);
    assert!(validate_origin_request_pacer_interval(0).is_err());
    assert!(validate_origin_request_pacer_interval(120_000).is_err());
}

#[test]
fn secure_navigation_limits_validate() {
    use agent_browser_net::validate_secure_navigation_limits;

    assert_eq!(
        validate_secure_navigation_limits(10, 30_000).unwrap(),
        (10, 30_000)
    );
    assert!(validate_secure_navigation_limits(25, 30_000).is_err());
    assert!(validate_secure_navigation_limits(10, 0).is_err());
}

#[test]
fn browser_identity_and_state_schema_validate() {
    use agent_browser_net::{
        validate_browser_identity_options, validate_browser_state_schema_version,
    };

    let accept =
        validate_browser_identity_options(Some("AgentBrowser/1.0"), &["en-US", "en"]).unwrap();
    assert_eq!(accept, "en-US, en;q=0.9");
    assert!(validate_browser_identity_options(Some(""), &["en-US"]).is_err());
    assert_eq!(validate_browser_state_schema_version(1).unwrap(), 1);
    assert!(validate_browser_state_schema_version(2).is_err());
}

#[test]
fn pinned_psl_metadata_and_upload_transfer_limits_validate() {
    use agent_browser_net::{
        PINNED_PSL_REVISION, PINNED_PSL_RULE_COUNT, PINNED_PSL_SHA256, PINNED_PSL_SOURCE_BYTES,
        validate_pinned_public_suffix_metadata, validate_upload_transfer_limits,
    };

    assert_eq!(
        validate_pinned_public_suffix_metadata(PINNED_PSL_SOURCE_BYTES, PINNED_PSL_SHA256).unwrap(),
        (PINNED_PSL_REVISION, PINNED_PSL_RULE_COUNT)
    );
    assert!(validate_pinned_public_suffix_metadata(100, PINNED_PSL_SHA256).is_err());
    assert_eq!(
        validate_upload_transfer_limits(None, None, None).unwrap(),
        (8, 16, 8)
    );
    assert!(validate_upload_transfer_limits(Some(12), None, None).is_err());
}

#[test]
fn document_websocket_limits_validate() {
    use agent_browser_net::validate_document_websocket_limits;

    assert_eq!(
        validate_document_websocket_limits(None, None, None).unwrap(),
        (4, 16, 15_000)
    );
    assert!(validate_document_websocket_limits(Some(0), None, None).is_err());
    assert!(validate_document_websocket_limits(None, None, Some(3_000_000_000)).is_err());
}

#[test]
fn resource_cache_environment_validates_profile_and_policy() {
    use agent_browser_net::{RESOURCE_CACHE_POLICY_V1, validate_resource_cache_environment};

    assert!(!validate_resource_cache_environment(None, "native", false).unwrap());
    assert!(
        validate_resource_cache_environment(Some(RESOURCE_CACHE_POLICY_V1), "native", false)
            .unwrap()
    );
    assert!(validate_resource_cache_environment(Some("invalid"), "native", false).is_err());
    assert!(
        validate_resource_cache_environment(Some(RESOURCE_CACHE_POLICY_V1), "reader", false)
            .is_err()
    );
}

#[test]
fn secret_config_bounds_and_languages_env_limit_validate() {
    use agent_browser_net::{MAX_LANGUAGES_ENV_CODE_UNITS, validate_secret_config_bounds};

    assert_eq!(MAX_LANGUAGES_ENV_CODE_UNITS, 4_096);
    assert!(validate_secret_config_bounds(1024, 4, false).is_ok());
    assert!(validate_secret_config_bounds(1024, 4, true).is_err());
    assert!(validate_secret_config_bounds(100_000, 4, false).is_err());
}

#[test]
fn private_file_permissions_and_passkey_relying_party_validate() {
    use agent_browser_net::{
        PASSKEY_CHECKPOINT_MAGIC, is_valid_passkey_relying_party, validate_private_file_permissions,
    };

    assert_eq!(&PASSKEY_CHECKPOINT_MAGIC[..6], b"ABPKCP");
    assert!(validate_private_file_permissions(true, 1000, 1000, 1, 0o600).is_ok());
    assert!(validate_private_file_permissions(true, 1000, 1000, 1, 0o644).is_err());
    assert!(is_valid_passkey_relying_party("quora.zoom.us"));
    assert!(!is_valid_passkey_relying_party("127.0.0.1"));
}

#[test]
fn document_profile_env_and_script_protocol_frame_limits_validate() {
    use agent_browser_net::{
        SCRIPT_FRAME_LIMIT, validate_document_profile_environment, validate_script_protocol_frame,
    };

    assert_eq!(
        validate_document_profile_environment(Some("reader"), false).unwrap(),
        "reader"
    );
    assert!(validate_document_profile_environment(Some("reader"), true).is_err());
    assert_eq!(
        validate_script_protocol_frame(SCRIPT_FRAME_LIMIT, 8).unwrap(),
        (SCRIPT_FRAME_LIMIT, 8)
    );
    assert!(validate_script_protocol_frame(SCRIPT_FRAME_LIMIT + 1, 8).is_err());
}

#[test]
fn base_uri_uses_its_own_sources_and_respects_origin_ports_and_path_case() {
    let document = "https://app.example/";
    let mut policy = ContentSecurityPolicy::new();
    policy.add_policy_header("default-src 'none'");
    assert!(policy.allows_base_url(document, "https://other.example/"));

    policy.add_policy_header("base-uri 'self' https://cdn.example/Docs/");
    assert!(policy.allows_base_url(document, "https://app.example:443/path"));
    assert!(policy.allows_base_url(document, "https://cdn.example/Docs/path"));
    for blocked in [
        "https://other.example/",
        "https://app.example:8443/",
        "https://cdn.example:8443/Docs/",
        "https://cdn.example/docs/",
    ] {
        assert!(!policy.allows_base_url(document, blocked), "{blocked}");
    }
}

#[test]
fn resolved_request_paths_preserve_empty_segments_and_remove_encoded_dots() {
    let base = ParsedUrl::parse("https://example.test/a//b/").unwrap();
    assert_eq!(base.path, "/a//b/");
    assert_eq!(base.resolve("%2e%2E/c//").unwrap().path, "/a//c//");
    assert_eq!(base.resolve("/..").unwrap().path, "/");
    assert_eq!(base.resolve("/a//..").unwrap().path, "/a/");
}

#[test]
fn image_and_media_sources_override_default_src_independently() {
    let doc = ParsedUrl::parse("https://app.test/").unwrap();
    let cdn = ParsedUrl::parse("https://cdn.test/image").unwrap();
    let mut policy = ContentSecurityPolicy::new();
    policy.add_policy_header("default-src 'self'; img-src https://cdn.test");
    assert!(policy.allows_media_resource(&doc, &cdn, false));
    assert!(!policy.allows_media_resource(&doc, &doc, false));
    assert!(policy.allows_media_resource(&doc, &doc, true));
    assert!(!policy.allows_media_resource(&doc, &cdn, true));
    policy.add_policy_header("media-src 'none'");
    assert!(!policy.allows_media_resource(&doc, &doc, true));
}

use super::*;

fn rpc(state: &mut CdpEngineState, method: &str, params: &str) -> Vec<String> {
    handle_cdp_ws_rpc(
        "/devtools/page/page-1",
        &format!(
            r#"{{"id":42,"method":"{method}","params":{params},"sessionId":"cdp-session-page-1"}}"#
        ),
        "127.0.0.1:0",
        state,
    )
}

fn fixture() -> CdpEngineState {
    let mut state = CdpEngineState::default();
    let target = state.targets.get_mut("page-1").unwrap();
    target.viewport_width = 33.0;
    target.viewport_height = 25.0;
    target.device_scale_factor = 2.0;
    target
        .session
        .navigate_html(
            "https://example.test/",
            "<body style='background:rgb(34,126,210)'>Frame</body>",
        )
        .unwrap();
    state
}

fn decoded_jpeg(json: &str) -> jpeg_decoder::ImageInfo {
    let data = extract_json_string_field(json, "data").unwrap();
    let bytes = base64_decode(&data);
    let mut decoder = jpeg_decoder::Decoder::new(bytes.as_slice());
    let pixels = decoder
        .decode()
        .expect("CDP image decodes as a standard JPEG");
    let info = decoder.info().unwrap();
    assert_eq!((info.width, info.height), (66, 50));
    assert_eq!(pixels.len(), 66 * 50 * 3);
    info
}

#[test]
fn screenshots_and_screencasts_emit_decodable_images_at_the_requested_viewport() {
    let mut state = fixture();
    for quality in [1, 50, 75, 100] {
        let frames = rpc(
            &mut state,
            "Page.captureScreenshot",
            &format!(r#"{{"format":"jpeg","quality":{quality}}}"#),
        );
        assert_eq!(frames.len(), 1);
        decoded_jpeg(&frames[0]);
    }
    let frames = rpc(&mut state, "Page.startScreencast", r#"{"format":"jpeg"}"#);
    let event = frames
        .iter()
        .find(|frame| frame.contains("Page.screencastFrame"))
        .unwrap();
    decoded_jpeg(event);
    assert!(event.contains(r#""deviceWidth":66,"deviceHeight":50"#));
    let frames = rpc(&mut state, "Page.captureScreenshot", "{}");
    let bytes = base64_decode(&extract_json_string_field(&frames[0], "data").unwrap());
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    let image = agent_browser_layout::image_decoder::decode_png(&bytes).unwrap();
    assert_eq!((image.width, image.height), (66, 50));
}

#[test]
fn render_failure_returns_protocol_error_and_never_emits_an_empty_frame() {
    let mut state = fixture();
    let target = state.targets.get_mut("page-1").unwrap();
    target.screencast_enabled = true;
    target.last_screencast_state = "previous successful image".to_owned();
    target.session.close();
    assert!(target.emit_screencast_frame("cdp-session-page-1").is_none());
    assert_eq!(target.last_screencast_state, "previous successful image");
    for format in ["jpeg", "png", "bmp"] {
        let frames = rpc(
            &mut state,
            "Page.captureScreenshot",
            &format!(r#"{{"format":"{format}"}}"#),
        );
        assert_eq!(frames.len(), 1);
        assert!(
            frames[0].contains(r#""error":{"code":-32000"#),
            "{}",
            frames[0]
        );
        assert!(frames[0].contains(r#""id":42,"sessionId":"cdp-session-page-1""#));
        assert!(!frames[0].contains("data"));
    }
}

#[test]
fn unsupported_capture_format_is_an_error_instead_of_mislabeled_png() {
    let mut state = fixture();
    let frames = rpc(&mut state, "Page.captureScreenshot", r#"{"format":"webp"}"#);
    assert!(frames[0].contains(r#""error":{"code":-32602"#));
    assert!(!frames[0].contains("data"));
}

#[test]
fn changing_viewport_scale_updates_device_pixel_observations_during_rendering() {
    let mut state = fixture();
    rpc(
        &mut state,
        "Emulation.setDeviceMetricsOverride",
        r#"{"width":200,"height":150,"deviceScaleFactor":2}"#,
    );
    let page = &mut state.targets.get_mut("page-1").unwrap().session;
    page.evaluate("const p = document.body.appendChild(document.createElement('div')); p.style.width='12px'; p.style.height='10px'; const pixels=[], content=[]; new ResizeObserver(([e])=>pixels.push(e.devicePixelContentBoxSize[0].inlineSize)).observe(p,{box:'device-pixel-content-box'}); new ResizeObserver(([e])=>content.push(e.contentRect.width)).observe(p);").unwrap();
    page.advance_timers(16).unwrap();
    assert_eq!(
        page.evaluate_to_string("pixels.join() + '/' + content.join()")
            .unwrap(),
        "24/12"
    );
    rpc(
        &mut state,
        "Emulation.setDeviceMetricsOverride",
        r#"{"width":200,"height":150,"deviceScaleFactor":3}"#,
    );
    let page = &mut state.targets.get_mut("page-1").unwrap().session;
    page.advance_timers(16).unwrap();
    assert_eq!(
        page.evaluate_to_string("pixels.join() + '/' + content.join()")
            .unwrap(),
        "24,36/12"
    );
}

#[test]
fn device_metrics_override_preserves_screen_dimensions_across_page_initialization() {
    let mut state = fixture();
    rpc(&mut state, "Emulation.setDeviceMetricsOverride",
        r#"{"width":450,"height":300,"screenWidth":1200,"screenHeight":800,"deviceScaleFactor":2}"#);
    let target = state.targets.get_mut("page-1").unwrap();
    let query = "innerWidth === 450 && screen.width === 1200 && screen.height === 800 && matchMedia('(device-width:1200px) and (resolution:2dppx)').matches";
    assert_eq!(target.session.evaluate_to_string(query).unwrap(), "true");
    let source = prepend_cdp_init_scripts(target, &format!("<script>window.initial = {query}</script>"));
    target.session.navigate_html("https://example.test/next", &source).unwrap();
    assert_eq!(target.session.evaluate_to_string("window.initial").unwrap(), "true");
}

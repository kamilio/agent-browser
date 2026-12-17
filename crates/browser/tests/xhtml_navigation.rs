use agent_browser::BrowserSession;
use agent_browser_net::InMemoryTransport;

const XHTML: &str = r#"<?xml version="1.0"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>XHTML</title>
<style><![CDATA[body{margin:0;background:white} div{background:green;width:100px;height:100px}]]></style></head><body><div id="square"/>
<script><![CDATA[
globalThis.seen = [document.contentType, document.characterSet, document instanceof XMLDocument,
    document.querySelector('div').tagName, 1 < 2].join('|');
globalThis.events = [];
document.addEventListener('DOMContentLoaded', () => events.push('ready'));
window.addEventListener('load', () => events.push('load'));
]]></script></body></html>"#;

#[test]
fn xhtml_navigation_runs_scripts_and_restores_xml_after_reload_and_history() {
    let url = "http://xhtml.test/page";
    let mut transport = InMemoryTransport::new();
    transport.register(
        url,
        200,
        vec![(
            "Content-Type".into(),
            "Application/XHTML+XML; charset=UTF-8".into(),
        )],
        XHTML.as_bytes().to_vec(),
    );
    let mut browser = BrowserSession::default();
    browser.navigate_via_http(&mut transport, url).unwrap();
    let check = |browser: &mut BrowserSession| {
        assert_eq!(
            browser.evaluate_to_string("seen").unwrap(),
            "application/xhtml+xml|UTF-8|true|div|true"
        );
        assert_eq!(
            browser.evaluate_to_string("events.join(',')").unwrap(),
            "ready,load"
        );
        assert_eq!(browser.evaluate_to_string("(() => { const e = document.querySelector('div'); const r = e.getBoundingClientRect(); return [getComputedStyle(e).backgroundColor,r.width,r.height,document.compatMode].join('|'); })()").unwrap(), "rgb(0, 128, 0)|100|100|CSS1Compat");
        assert_eq!(browser.evaluate_to_string("(() => { const el = document.createElement('Mixed'); el.setAttribute('CASE','ok'); document.body.append(el); return [el.tagName,el.namespaceURI,el.getAttribute('CASE'),el.getAttribute('case'),document.createCDATASection('<x>').nodeType].join('|'); })()").unwrap(), "Mixed|http://www.w3.org/1999/xhtml|ok||4");
        assert_eq!(browser.evaluate_to_string("(() => { try { Document.prototype.createElement.call(null, 'div'); return 'accepted'; } catch (e) { return e.name; } })()").unwrap(), "TypeError");
        let image = browser
            .screenshot_jpeg_with_dimensions(160.0, 120.0, 1.0)
            .unwrap();
        let pixels = jpeg_decoder::Decoder::new(image.as_slice())
            .decode()
            .unwrap();
        let at = (20 * 160 + 20) * 3;
        assert!(pixels[at] < 5 && (123..=133).contains(&pixels[at + 1]) && pixels[at + 2] < 5);
        let at = (110 * 160 + 110) * 3;
        assert!(pixels[at..at + 3].iter().all(|c| *c > 250));
    };
    check(&mut browser);
    browser.reload().unwrap();
    check(&mut browser);
    browser
        .navigate_html("http://xhtml.test/next", "<!doctype html><body>next")
        .unwrap();
    assert!(browser.go_back().unwrap());
    check(&mut browser);
    assert!(browser.recover_from_js_oom());
    assert_eq!(
        browser
            .evaluate_to_string(
                "document.contentType + '|' + document.querySelector('div').tagName"
            )
            .unwrap(),
        "application/xhtml+xml|div"
    );
}

#[test]
fn xml_mime_not_filename_selects_parser_and_bad_xml_does_not_become_html() {
    let mut transport = InMemoryTransport::new();
    let mut browser = BrowserSession::default();
    for mime in [
        "application/xml",
        "text/xml",
        "image/svg+xml",
        "application/custom+xml",
    ] {
        transport.register(
            "http://xhtml.test/data.html",
            200,
            vec![("content-type".into(), mime.into())],
            b"<Root><Mixed CASE='yes'/><![CDATA[<x>]]></Root>".to_vec(),
        );
        browser
            .navigate_via_http(&mut transport, "http://xhtml.test/data.html")
            .unwrap();
        assert_eq!(browser.evaluate_to_string("document.contentType + '|' + document.documentElement.tagName + '|' + document.documentElement.lastChild.nodeType + '|' + (document instanceof XMLDocument)").unwrap(), format!("{mime}|Root|4|true"));
    }
    transport.register(
        "http://xhtml.test/broken",
        200,
        vec![("Content-Type".into(), "application/xhtml+xml".into())],
        b"<html><body><p></body></html>".to_vec(),
    );
    browser
        .navigate_via_http(&mut transport, "http://xhtml.test/broken")
        .unwrap();
    assert_eq!(
        browser
            .evaluate_to_string("document.documentElement.localName + '|' + document.contentType")
            .unwrap(),
        "parsererror|application/xhtml+xml"
    );
    transport.register(
        "http://xhtml.test/html.xht",
        200,
        vec![("Content-Type".into(), "text/html".into())],
        b"<!doctype html><body><p>HTML".to_vec(),
    );
    browser
        .navigate_via_http(&mut transport, "http://xhtml.test/html.xht")
        .unwrap();
    assert_eq!(
        browser
            .evaluate_to_string("document.contentType + '|' + document.querySelector('p').tagName")
            .unwrap(),
        "text/html|P"
    );
}

#[test]
fn xml_declaration_encoding_applies_before_scripts_and_survives_reload() {
    let mut body = b"<?xml version='1.0' encoding='windows-1251'?><html xmlns='http://www.w3.org/1999/xhtml'><head><title>".to_vec();
    body.extend_from_slice(b"\xe6</title><script>globalThis.seen = document.characterSet + ':' + document.title</script></head><body/></html>");
    let mut transport = InMemoryTransport::new();
    transport.register(
        "http://xhtml.test/encoding",
        200,
        vec![("Content-Type".into(), "application/xhtml+xml".into())],
        body,
    );
    let mut browser = BrowserSession::default();
    browser
        .navigate_via_http(&mut transport, "http://xhtml.test/encoding")
        .unwrap();
    assert_eq!(
        browser.evaluate_to_string("seen").unwrap(),
        "windows-1251:ж"
    );
    browser.reload().unwrap();
    assert_eq!(
        browser.evaluate_to_string("seen").unwrap(),
        "windows-1251:ж"
    );
}

#[test]
fn redirects_and_form_posts_use_the_destination_mime() {
    let mut transport = InMemoryTransport::new();
    transport.register(
        "http://xhtml.test/redirect",
        302,
        vec![("Location".into(), "/destination".into())],
        vec![],
    );
    transport.register(
        "http://xhtml.test/destination",
        200,
        vec![("Content-Type".into(), "application/xhtml+xml".into())],
        XHTML.as_bytes().to_vec(),
    );
    transport.register("http://xhtml.test/form", 200, vec![("Content-Type".into(), "text/html".into())], br#"<!doctype html><form action='/destination' method='post'><input name='value' value='fixture'></form><script>document.querySelector('form').submit()</script>"#.to_vec());
    let mut browser = BrowserSession::default();
    for url in ["http://xhtml.test/redirect", "http://xhtml.test/form"] {
        browser.navigate_via_http(&mut transport, url).unwrap();
        assert_eq!(browser.current_url(), Some("http://xhtml.test/destination"));
        assert_eq!(
            browser.evaluate_to_string("seen").unwrap(),
            "application/xhtml+xml|UTF-8|true|div|true"
        );
    }
    assert!(
        transport
            .recorded_requests
            .iter()
            .any(|(method, _, _)| method == "POST")
    );
}

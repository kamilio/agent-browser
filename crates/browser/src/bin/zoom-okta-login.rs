//! Private pipe worker for the Automations Okta recovery path.
//! stdin: seven u32-BE-length frames: username, password, RP ID, credential ID,
//! user handle, P-256 scalar, uncompressed public point. stdout: Zoom cookies and
//! Hub token as JSON. No credentials are written to files or diagnostics.
use agent_browser::{BrowserSession, ImportedPasskey};
use agent_browser_net::{CookieJar, HttpClient, LiveSocketTransport, NetworkPolicy, ParsedUrl};
use std::{
    io::{self, IsTerminal, Read, Write},
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn frame(input: &mut impl Read) -> Result<Vec<u8>, &'static str> {
    let mut size = [0; 4];
    input
        .read_exact(&mut size)
        .map_err(|_| "INVALID_CREDENTIAL")?;
    let size = u32::from_be_bytes(size) as usize;
    if size == 0 || size > 65536 {
        return Err("INVALID_CREDENTIAL");
    }
    let mut bytes = vec![0; size];
    input
        .read_exact(&mut bytes)
        .map_err(|_| "INVALID_CREDENTIAL")?;
    Ok(bytes)
}
fn text(input: &mut impl Read) -> Result<String, &'static str> {
    String::from_utf8(frame(input)?).map_err(|_| "INVALID_CREDENTIAL")
}
fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
fn now() -> Result<u64, &'static str> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "CLOCK_FAILED")?
        .as_millis() as u64)
}
fn login(input: &mut impl Read) -> Result<(CookieJar, String), &'static str> {
    let username = text(input)?;
    let password = text(input)?;
    let rp = text(input)?;
    if rp != "quora.okta.com" {
        return Err("INVALID_CREDENTIAL");
    }
    let id = frame(input)?;
    let user = frame(input)?;
    let mut private = frame(input)?;
    let public = frame(input)?;
    let provider =
        ImportedPasskey::from_private_key_and_public_key(rp, id, user, &private, &public)
            .map_err(|_| "INVALID_CREDENTIAL")?;
    private.fill(0);
    drop(private);
    let mut end = [0];
    if input.read(&mut end).map_err(|_| "INVALID_CREDENTIAL")? != 0 {
        return Err("INVALID_CREDENTIAL");
    }
    let started = Instant::now();
    let mut browser = BrowserSession::default();
    browser
        .set_passkey_provider(Rc::new(provider))
        .map_err(|_| "LOGIN_FAILED")?;
    browser
        .navigate_live_socket("https://quora.zoom.us/signin")
        .map_err(|_| "LOGIN_FAILED")?;
    let mut submitted = false;
    loop {
        if started.elapsed() > Duration::from_secs(90) {
            return Err("LOGIN_TIMEOUT");
        }
        let url = ParsedUrl::parse(browser.current_url().ok_or("LOGIN_FAILED")?)
            .map_err(|_| "LOGIN_FAILED")?;
        if url.scheme != "https" {
            return Err("LOGIN_FAILED");
        }
        if submitted && url.host == "app.zoom.us" && url.path == "/wc/home" {
            break;
        }
        if !submitted && url.host == "quora.okta.com" &&
            browser.evaluate_to_string("!!document.querySelector('input[name=identifier]') && !!document.querySelector(\"input[name='credentials.passcode']\")")
                .map_err(|_| "LOGIN_FAILED")? == "true" {
            browser.fill("input[name=identifier]", &username).map_err(|_| "LOGIN_FAILED")?;
            browser.fill("input[name='credentials.passcode']", &password).map_err(|_| "LOGIN_FAILED")?;
            browser.activate_control("input[type=submit]").map_err(|_| "LOGIN_FAILED")?;
            submitted = true;
        }
        // Never retry a rejected password/passkey. The scheduler owns backoff.
        if submitted && url.host == "quora.okta.com" &&
            browser.evaluate_to_string("Array.from(document.querySelectorAll('.o-form-error-container')).some(x=>x.textContent.trim())")
                .map_err(|_| "LOGIN_FAILED")? == "true" {
            return Err("AUTH_REQUIRED");
        }
        std::thread::sleep(Duration::from_millis(50));
        browser.advance_timers(50).map_err(|_| "LOGIN_FAILED")?;
        browser
            .follow_pending_navigation(&mut LiveSocketTransport::default())
            .map_err(|_| "LOGIN_FAILED")?;
    }
    let mut cookies = browser.cookie_jar();
    drop(browser);
    let http = HttpClient {
        policy: NetworkPolicy {
            max_redirects: 0,
            allowed_hosts: vec!["hub.zoom.us".into()],
            ..Default::default()
        },
        max_response_bytes: 65536,
    };
    let response = http
        .fetch(
            &mut LiveSocketTransport::default(),
            &mut cookies,
            "GET",
            "https://hub.zoom.us/nws/common/2.0/nak?pms=Hub%2CUser%3ABase%2CAICW&src=aicw",
            vec![
                ("X-Requested-With".into(), "XMLHttpRequest".into()),
                ("Referer".into(), "https://hub.zoom.us/".into()),
            ],
            None,
            now()?,
        )
        .map_err(|_| "HUB_AUTH_FAILED")?;
    let token = String::from_utf8(response.body)
        .map_err(|_| "HUB_AUTH_FAILED")?
        .trim()
        .to_owned();
    if response.status != 200
        || token.split('.').count() != 3
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err("HUB_AUTH_FAILED");
    }
    Ok((cookies, token))
}
fn output(cookies: &CookieJar, token: &str) -> String {
    let cookies = cookies.entries().iter().filter(|c| c.domain == "zoom.us" || c.domain.ends_with(".zoom.us"))
        .map(|c| format!(
            "{{\"name\":{},\"value\":{},\"domain\":{},\"path\":{},\"expires\":{},\"secure\":{},\"httpOnly\":{}}}",
            quote(&c.name), quote(&c.value),
            quote(&if c.host_only { c.domain.clone() } else { format!(".{}",c.domain) }),
            quote(&c.path), c.expires_at_unix_ms.map_or(-1., |ms| ms as f64 / 1000.),
            c.secure, c.http_only
        )).collect::<Vec<_>>().join(",");
    format!(
        "{{\"version\":1,\"cookies\":[{cookies}],\"token\":{{\"value\":{}}}}}",
        quote(token)
    )
}
fn main() {
    let result = if io::stdin().is_terminal() || io::stdout().is_terminal() {
        Err("PRIVATE_PIPES_REQUIRED")
    } else {
        login(&mut io::stdin().lock()).and_then(|(cookies, token)| {
            io::stdout()
                .lock()
                .write_all(output(&cookies, &token).as_bytes())
                .map_err(|_| "OUTPUT_FAILED")
        })
    };
    if let Err(code) = result {
        eprintln!("{code}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_input_is_rejected_before_network_access() {
        for input in [
            vec![],
            vec![0, 0, 0, 0],
            vec![0, 1, 0, 1],
            vec![0, 0, 0, 2, 255, 255],
        ] {
            assert_eq!(
                login(&mut input.as_slice()).err(),
                Some("INVALID_CREDENTIAL")
            );
        }
    }
    #[test]
    fn output_only_exports_zoom_cookies_and_preserves_host_scope() {
        let mut jar = CookieJar::default();
        for (host, cookie) in [
            ("quora.okta.com", "session=private; Secure"),
            ("hub.zoom.us", "host=fixture; Secure; HttpOnly"),
            ("hub.zoom.us", "shared=fixture; Domain=zoom.us; Secure"),
        ] {
            jar.set_from_header(
                &ParsedUrl::parse(&format!("https://{host}/")).unwrap(),
                cookie,
                0,
            )
            .unwrap();
        }
        let json = output(&jar, "fixture.token.signature");
        assert!(!json.contains("private"));
        assert!(json.contains("\"domain\":\"hub.zoom.us\""));
        assert!(json.contains("\"domain\":\".zoom.us\""));
        assert_eq!(quote("a\n\"\\"), "\"a\\u000a\\\"\\\\\"");
    }
}

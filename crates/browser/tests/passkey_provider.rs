use agent_browser::{
    Assertion, AuthenticatorError, BrowserSession, PasskeyProvider, PasskeyRequest, Registration,
    SoftwareAuthenticator, UserVerification,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(std::env::current_dir().unwrap().join(format!(
            ".provider-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Call {
    origin: String,
    rp_id: String,
    hash: [u8; 32],
    verification: UserVerification,
    ids: Vec<Vec<u8>>,
}
struct Provider {
    store: SoftwareAuthenticator,
    calls: RefCell<Vec<Call>>,
    fail: bool,
}
impl Provider {
    fn record(&self, request: &PasskeyRequest<'_>, ids: &[Vec<u8>]) {
        self.calls.borrow_mut().push(Call {
            origin: request.origin.into(),
            rp_id: request.rp_id.into(),
            hash: request.client_data_hash,
            verification: request.user_verification,
            ids: ids.to_vec(),
        });
    }
}
impl PasskeyProvider for Provider {
    fn create(
        &self,
        request: PasskeyRequest<'_>,
        user: &[u8],
        excluded: &[Vec<u8>],
    ) -> Result<Registration, AuthenticatorError> {
        self.record(&request, excluded);
        if self.fail {
            return Err(AuthenticatorError::Storage);
        }
        assert_eq!(user, b"user");
        // Intentionally return an unverified response even when required. The
        // browser must inspect the response, not just trust capability reporting.
        self.store.create(request.rp_id, user, excluded, false)
    }
    fn get(
        &self,
        request: PasskeyRequest<'_>,
        allowed: &[Vec<u8>],
    ) -> Result<Assertion, AuthenticatorError> {
        self.record(&request, allowed);
        if self.fail {
            return Err(AuthenticatorError::Storage);
        }
        self.store
            .get(request.rp_id, allowed, &request.client_data_hash, false)
    }
    fn is_user_verifying(&self) -> bool {
        true
    }
}
fn provider(profile: &Profile, fail: bool) -> Rc<Provider> {
    Rc::new(Provider {
        store: SoftwareAuthenticator::open(&profile.0).unwrap(),
        calls: RefCell::new(vec![]),
        fail,
    })
}
const CREATE: &str = r#"navigator.credentials.create({publicKey:{rp:{name:'Login'},user:{id:new TextEncoder().encode('user'),name:'user',displayName:'User'},challenge:new Uint8Array([1,2,3]),pubKeyCredParams:[{type:'public-key',alg:-7}],authenticatorSelection:{userVerification:'discouraged'}}}).then(c=>{globalThis.credential=c;globalThis.result=c.id},e=>globalThis.result=e.name)"#;
fn result(browser: &mut BrowserSession) -> String {
    browser.evaluate_to_string("result").unwrap()
}

#[test]
fn caller_provider_receives_browser_context_and_survives_navigation_and_reload() {
    let profile = Profile::new();
    let signer = provider(&profile, false);
    let mut browser = BrowserSession::default();
    browser
        .navigate_html("https://login.example/enroll", "<body>Enroll</body>")
        .unwrap();
    browser.set_passkey_provider(signer.clone()).unwrap();
    browser.evaluate(CREATE).unwrap();
    let id = result(&mut browser);
    assert_eq!(id.len(), 43);
    let client_data = browser
        .evaluate_to_string("new TextDecoder().decode(credential.response.clientDataJSON)")
        .unwrap();
    {
        let first = &signer.calls.borrow()[0];
        assert_eq!(first.origin, "https://login.example");
        assert_eq!(first.rp_id, "login.example");
        assert_eq!(
            first.hash,
            agent_browser_net::sha256(client_data.as_bytes())
        );
        assert_eq!(first.verification, UserVerification::Discouraged);
        assert!(first.ids.is_empty());
    }
    let html = format!(
        r#"<script>
        const options=PublicKeyCredential.parseRequestOptionsFromJSON({{rpId:'login.example',challenge:'BAUG',allowCredentials:[{{type:'public-key',id:'{id}'}}],userVerification:'preferred'}});
        navigator.credentials.get({{publicKey:options}}).then(c=>{{globalThis.credential=c;globalThis.result=c.id}},e=>globalThis.result=e.name);
    </script>"#
    );
    browser
        .navigate_html("https://login.example/signin", &html)
        .unwrap();
    assert_eq!(result(&mut browser), id);
    browser.reload().unwrap();
    assert_eq!(result(&mut browser), id);
    assert_eq!(signer.calls.borrow().len(), 3);
    let client_data = browser
        .evaluate_to_string("new TextDecoder().decode(credential.response.clientDataJSON)")
        .unwrap();
    let calls = signer.calls.borrow();
    for call in &calls[1..] {
        assert_eq!(call.hash, agent_browser_net::sha256(client_data.as_bytes()));
        assert_ne!(call.hash, calls[0].hash);
        assert_eq!(call.verification, UserVerification::Preferred);
        assert_eq!(call.ids.len(), 1);
        assert_eq!(call.ids[0].len(), 32);
    }
}

#[test]
fn invalid_origins_do_not_reach_the_provider_and_errors_are_sanitized() {
    let profile = Profile::new();
    let signer = provider(&profile, true);
    let mut browser = BrowserSession::default();
    browser.set_passkey_provider(signer.clone()).unwrap();
    for (url, script, expected) in [
        ("http://login.example/", CREATE.to_owned(), "SecurityError"),
        (
            "https://other.example/",
            CREATE.replace("rp:{name:'Login'}", "rp:{name:'Login',id:'login.example'}"),
            "SecurityError",
        ),
        (
            "https://login.example/",
            CREATE.replace(
                "userVerification:'discouraged'",
                "userVerification:'invalid'",
            ),
            "TypeError",
        ),
        (
            "https://login.example/",
            CREATE.replace("new TextEncoder().encode('user')", "new Uint8Array(0)"),
            "TypeError",
        ),
        (
            "https://login.example/",
            CREATE.replace("new TextEncoder().encode('user')", "new Uint8Array(65)"),
            "TypeError",
        ),
    ] {
        browser.navigate_html(url, "<body>Login</body>").unwrap();
        browser.evaluate(&script).unwrap();
        assert_eq!(result(&mut browser), expected);
        assert!(signer.calls.borrow().is_empty());
    }
    browser
        .navigate_html("https://login.example/", "<body>Login</body>")
        .unwrap();
    browser.evaluate(CREATE).unwrap();
    assert_eq!(result(&mut browser), "UnknownError");
    assert_eq!(signer.calls.borrow().len(), 1);
    // Replacement applies to an already loaded page as well as later navigation.
    let replacement = provider(&profile, false);
    browser.set_passkey_provider(replacement.clone()).unwrap();
    browser.evaluate(CREATE).unwrap();
    assert_eq!(result(&mut browser).len(), 43);
    assert_eq!(replacement.calls.borrow().len(), 1);
}

#[test]
fn capability_does_not_substitute_for_verification_in_the_signed_response() {
    let profile = Profile::new();
    let signer = provider(&profile, false);
    let mut browser = BrowserSession::default();
    browser.set_passkey_provider(signer.clone()).unwrap();
    browser
        .navigate_html("https://login.example/", "<body>Login</body>")
        .unwrap();
    browser
        .evaluate(&CREATE.replace(
            "userVerification:'discouraged'",
            "userVerification:'required'",
        ))
        .unwrap();
    assert_eq!(result(&mut browser), "NotAllowedError");
    browser.evaluate("navigator.credentials.get({publicKey:{challenge:new Uint8Array([9]),userVerification:'required'}}).then(c=>result='unexpected',e=>result=e.name)").unwrap();
    assert_eq!(result(&mut browser), "NotAllowedError");
    assert_eq!(signer.calls.borrow().len(), 2);
}

use agent_browser::BrowserSession;
struct Profile(std::path::PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[test]
fn native_credentials_survive_navigation_reload_and_a_new_session() {
    let profile = Profile(
        std::env::current_dir()
            .unwrap()
            .join(format!(".passkey-navigation-{}", std::process::id())),
    );
    let mut browser = BrowserSession::default();
    browser.enable_software_authenticator(&profile.0).unwrap();
    browser.navigate_html("https://login.example/enroll",r#"
      <script>
      navigator.credentials.create({publicKey:{rp:{name:'Test'},user:{id:new Uint8Array([7]),name:'test',displayName:'Test'},challenge:new Uint8Array([1]),pubKeyCredParams:[{type:'public-key',alg:-7}]}}).then(c=>globalThis.credentialId=c.id,e=>globalThis.failure=e.name);
      </script>
    "#).unwrap();
    let id = browser.evaluate_to_string("credentialId").unwrap();
    assert_eq!(id.len(), 43);
    let html = format!(
        r#"<script>
      const opts=PublicKeyCredential.parseRequestOptionsFromJSON({{challenge:'AQID',allowCredentials:[{{type:'public-key',id:'{id}'}}]}});
      navigator.credentials.get({{publicKey:opts}}).then(c=>globalThis.result=c.id,e=>globalThis.result=e.name);
      </script>"#
    );
    browser
        .navigate_html("https://login.example/signin", &html)
        .unwrap();
    assert_eq!(browser.evaluate_to_string("result").unwrap(), id);
    browser.reload().unwrap();
    assert_eq!(browser.evaluate_to_string("result").unwrap(), id);
    drop(browser);
    let mut fresh = BrowserSession::default();
    fresh.enable_software_authenticator(&profile.0).unwrap();
    fresh
        .navigate_html("https://login.example/signin", &html)
        .unwrap();
    assert_eq!(fresh.evaluate_to_string("document.cookie").unwrap(), "");
    assert_eq!(fresh.evaluate_to_string("result").unwrap(), id);
}

use agent_browser_net::authenticator::SoftwareAuthenticator;
use agent_browser_page_runtime::{Limits, PageRuntime};
use std::{
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(std::env::current_dir().unwrap().join(format!(
            ".passkey-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
    fn page(&self, url: &str) -> PageRuntime {
        let mut page = PageRuntime::from_html(
            Limits {
                memory_bytes: 64 * 1024 * 1024,
                stack_bytes: 2 * 1024 * 1024,
                source_bytes: 8 * 1024 * 1024,
            },
            "<body>Sign in</body>",
            url,
            None,
        )
        .unwrap();
        page.set_software_authenticator(
            Rc::new(SoftwareAuthenticator::open(&self.0).unwrap()),
            false,
        )
        .unwrap();
        page
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn eval(page: &mut PageRuntime, script: &str) {
    page.evaluate(script, "passkey-test.js", Duration::from_secs(3))
        .unwrap();
}
fn out(page: &mut PageRuntime) -> String {
    page.evaluate_to_string("out", "result.js", Duration::from_secs(3))
        .unwrap()
}
const OPTIONS: &str = "globalThis.pk = {rp:{id:'quora.okta.com',name:'Okta'},user:{id:new Uint8Array([1,2]),name:'test',displayName:'Test'},challenge:new Uint8Array([0,10,11,12,0]).subarray(1,4),pubKeyCredParams:[{type:'public-key',alg:-7}],authenticatorSelection:{userVerification:'discouraged'}};";

#[test]
fn page_registers_then_signs_with_reopened_profile() {
    let profile = Profile::new();
    let mut page = profile.page("https://quora.okta.com/login");
    eval(&mut page, OPTIONS);
    eval(
        &mut page,
        "navigator.credentials.create({publicKey:pk}).then(c=>{globalThis.credential=c;globalThis.out=c.id},e=>{globalThis.out=e.name})",
    );
    let id = out(&mut page);
    assert_eq!(id.len(), 43);
    eval(
        &mut page,
        "if(!(credential instanceof PublicKeyCredential)||!(credential.response instanceof AuthenticatorAttestationResponse))throw Error('credential prototypes');if(credential.response.getPublicKeyAlgorithm()!==-7 || credential.response.getPublicKey().byteLength!==91)throw Error('invalid key');const client=JSON.parse(new TextDecoder().decode(credential.response.clientDataJSON));if(client.challenge!=='CgsM'||client.origin!=='https://quora.okta.com'||client.type!=='webauthn.create')throw Error('invalid client data');",
    );
    drop(page);
    let mut page = profile.page("https://quora.okta.com/signin");
    eval(
        &mut page,
        &format!(
            "globalThis.opts=PublicKeyCredential.parseRequestOptionsFromJSON({{rpId:'quora.okta.com',challenge:'ZnJlc2g',allowCredentials:[{{type:'public-key',id:'{id}'}}],userVerification:'discouraged'}});navigator.credentials.get({{publicKey:opts}}).then(c=>{{globalThis.credential=c;globalThis.out=c.id}},e=>{{globalThis.out=e.name}})"
        ),
    );
    assert_eq!(out(&mut page), id);
    eval(
        &mut page,
        "const c=credential; if(c.response.authenticatorData.byteLength!==37 || c.response.signature.byteLength<68)throw Error('invalid assertion');const client=JSON.parse(new TextDecoder().decode(c.response.clientDataJSON));if(client.challenge!=='ZnJlc2g'||client.type!=='webauthn.get')throw Error('stale challenge');if(new Uint8Array(c.response.authenticatorData)[32]!==1)throw Error('false verification');",
    );
}

#[test]
fn refuses_unknown_credentials_wrong_rp_and_unverified_requests() {
    let profile = Profile::new();
    let mut page = profile.page("https://quora.okta.com/login");
    eval(&mut page, OPTIONS);
    eval(
        &mut page,
        "pk.authenticatorSelection.userVerification='required';navigator.credentials.create({publicKey:pk}).then(()=>out='unexpected',e=>out=e.name)",
    );
    assert_eq!(out(&mut page), "NotAllowedError");
    assert_eq!(std::fs::read_dir(&profile.0).unwrap().count(), 0);
    eval(
        &mut page,
        "navigator.credentials.get({publicKey:{challenge:new Uint8Array([1]),rpId:'quora.okta.com'}}).then(()=>out='unexpected',e=>out=e.name)",
    );
    assert_eq!(out(&mut page), "NotAllowedError");
    for rp in ["okta.com", "evil.example", "com"] {
        eval(
            &mut page,
            &format!(
                "pk.rp.id='{rp}';navigator.credentials.create({{publicKey:pk}}).then(()=>out='unexpected',e=>out=e.name)"
            ),
        );
        assert_eq!(out(&mut page), "SecurityError");
    }
    let mut insecure = profile.page("http://quora.okta.com/login");
    eval(&mut insecure, OPTIONS);
    eval(
        &mut insecure,
        "navigator.credentials.create({publicKey:pk}).then(()=>out='unexpected',e=>out=e.name)",
    );
    assert_eq!(out(&mut insecure), "SecurityError");
}

#[test]
fn invalid_options_abort_and_algorithms_fail_without_writing_keys() {
    let profile = Profile::new();
    let mut page = profile.page("https://quora.okta.com/login");
    eval(&mut page, OPTIONS);
    for (script, expected) in [
        ("navigator.credentials.create({publicKey:{}})", "TypeError"),
        (
            "navigator.credentials.create({publicKey:{...pk,pubKeyCredParams:[{type:'public-key',alg:-257}]}})",
            "NotSupportedError",
        ),
        (
            "navigator.credentials.create({publicKey:pk,signal:AbortSignal.abort()})",
            "AbortError",
        ),
        (
            "navigator.credentials.get({publicKey:pk,mediation:'conditional'})",
            "NotSupportedError",
        ),
    ] {
        eval(
            &mut page,
            &format!("{script}.then(()=>out='unexpected',e=>out=e.name)"),
        );
        assert_eq!(out(&mut page), expected);
    }
    assert_eq!(std::fs::read_dir(&profile.0).unwrap().count(), 0);
}

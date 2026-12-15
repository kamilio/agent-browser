use agent_browser_net::{
    CborValue,
    authenticator::{AuthenticatorError, SoftwareAuthenticator},
    decode_cbor,
};
use ring::{digest, signature};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::current_dir().unwrap().join(format!(
            ".authenticator-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self(path)
    }
    fn open(&self) -> SoftwareAuthenticator {
        SoftwareAuthenticator::open(&self.0).unwrap()
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn registration_and_assertion_verify_after_reopening_profile() {
    let profile = Profile::new();
    let store = profile.open();
    let registration = store
        .create("quora.okta.com", b"test-user", &[], false)
        .unwrap();
    let (att, len) = decode_cbor(&registration.attestation_object).unwrap();
    assert_eq!(len, registration.attestation_object.len());
    let CborValue::Map(fields) = att else {
        panic!("attestation map")
    };
    assert!(fields.contains(&(
        CborValue::Text("fmt".into()),
        CborValue::Text("none".into())
    )));
    assert!(fields.contains(&(
        CborValue::Text("authData".into()),
        CborValue::Bytes(registration.authenticator_data.clone())
    )));
    let data = &registration.authenticator_data;
    assert_eq!(
        &data[..32],
        digest::digest(&digest::SHA256, b"quora.okta.com").as_ref()
    );
    assert_eq!(data[32], 0x41);
    assert_eq!(&data[33..37], &[0; 4]);
    let length = u16::from_be_bytes([data[53], data[54]]) as usize;
    assert_eq!(&data[55..55 + length], registration.id);
    let (key, _) = decode_cbor(&data[55 + length..]).unwrap();
    let CborValue::Map(key) = key else {
        panic!("COSE map")
    };
    let coordinate = |label| {
        let (_, value) = key
            .iter()
            .find(|(k, _)| *k == CborValue::Negative(label))
            .unwrap();
        let CborValue::Bytes(bytes) = value else {
            panic!("coordinate")
        };
        bytes.clone()
    };
    let mut public_key = vec![4];
    public_key.extend(coordinate(-2));
    public_key.extend(coordinate(-3));
    assert_eq!(&registration.public_key_spki[26..], public_key);
    drop(store);
    let reopened = profile.open();
    let hash: [u8; 32] = digest::digest(&digest::SHA256, b"fresh challenge and origin")
        .as_ref()
        .try_into()
        .unwrap();
    let assertion = reopened
        .get(
            "quora.okta.com",
            std::slice::from_ref(&registration.id),
            &hash,
            false,
        )
        .unwrap();
    assert_eq!(assertion.id, registration.id);
    assert_eq!(assertion.user_handle, b"test-user");
    assert_eq!(
        assertion.authenticator_data[32], 1,
        "must not invent user verification"
    );
    let verifier =
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, public_key.clone());
    let mut signed = assertion.authenticator_data.clone();
    signed.extend(hash);
    verifier.verify(&signed, &assertion.signature).unwrap();
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "separate_process_assertion", "--nocapture"])
        .env("AGENT_BROWSER_TEST_PASSKEY_PROFILE", &profile.0)
        .env("AGENT_BROWSER_TEST_CREDENTIAL_ID", hex(&registration.id))
        .env("AGENT_BROWSER_TEST_PUBLIC_KEY", hex(&public_key))
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
    *signed.last_mut().unwrap() ^= 1;
    assert!(verifier.verify(&signed, &assertion.signature).is_err());
    assert_eq!(
        reopened
            .get(
                "other.okta.com",
                std::slice::from_ref(&registration.id),
                &hash,
                false
            )
            .err(),
        Some(AuthenticatorError::NotAllowed)
    );
    assert_eq!(
        reopened
            .create("quora.okta.com", b"test-user", &[registration.id], false)
            .err(),
        Some(AuthenticatorError::Excluded)
    );
}

#[test]
fn discovery_rejects_ambiguous_users_and_unknown_credentials() {
    let profile = Profile::new();
    let store = profile.open();
    let hash = [0; 32];
    assert_eq!(
        store.get("rp.example", &[], &hash, false).err(),
        Some(AuthenticatorError::NotAllowed)
    );
    let first = store.create("rp.example", b"alice", &[], false).unwrap();
    assert_eq!(
        store.get("rp.example", &[], &hash, false).unwrap().id,
        first.id
    );
    let second = store.create("rp.example", b"bob", &[], false).unwrap();
    assert_ne!(first.id, second.id);
    assert_ne!(first.public_key_spki, second.public_key_spki);
    assert_eq!(
        store.get("rp.example", &[], &hash, false).err(),
        Some(AuthenticatorError::NotAllowed)
    );
    assert_eq!(
        store.get("rp.example", &[vec![1; 32]], &hash, false).err(),
        Some(AuthenticatorError::NotAllowed)
    );
    assert_eq!(
        store
            .get("rp.example", &[second.id], &hash, true)
            .unwrap()
            .authenticator_data[32],
        5
    );
}

#[test]
#[cfg(unix)]
fn private_files_and_corrupt_credentials_fail_closed() {
    use std::os::unix::fs::PermissionsExt;
    let profile = Profile::new();
    let store = profile.open();
    let registration = store.create("rp.example", b"alice", &[], false).unwrap();
    assert_eq!(
        std::fs::metadata(&profile.0).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let entries = std::fs::read_dir(&profile.0)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(entries.len(), 1, "no pending files after publication");
    let path = entries[0].path();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    std::fs::write(&path, b"truncated").unwrap();
    assert_eq!(
        store
            .get("rp.example", &[registration.id], &[0; 32], false)
            .err(),
        Some(AuthenticatorError::Storage)
    );
    std::fs::set_permissions(&profile.0, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        SoftwareAuthenticator::open(&profile.0).err().unwrap(),
        AuthenticatorError::Storage
    );
}

#[test]
fn separate_process_assertion() {
    let Some(directory) = std::env::var_os("AGENT_BROWSER_TEST_PASSKEY_PROFILE") else {
        return;
    };
    let decode = |name| {
        let hex = std::env::var(name).unwrap();
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect::<Vec<u8>>()
    };
    let id = decode("AGENT_BROWSER_TEST_CREDENTIAL_ID");
    let public = decode("AGENT_BROWSER_TEST_PUBLIC_KEY");
    let store = SoftwareAuthenticator::open(std::path::Path::new(&directory)).unwrap();
    let hash: [u8; 32] = digest::digest(&digest::SHA256, b"new process new challenge")
        .as_ref()
        .try_into()
        .unwrap();
    let assertion = store.get("quora.okta.com", &[id], &hash, false).unwrap();
    let mut signed = assertion.authenticator_data;
    signed.extend(hash);
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, public)
        .verify(&signed, &assertion.signature)
        .unwrap();
}

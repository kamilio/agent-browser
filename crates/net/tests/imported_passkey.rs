use agent_browser_net::authenticator::{
    AuthenticatorError, ImportedPasskey, PasskeyProvider, PasskeyRequest, UserVerification,
};
use ring::{digest, signature};

// Synthetic P-256 key: scalar 1 and the standard curve generator, never a vault key.
fn key() -> ([u8; 32], Vec<u8>) {
    let mut private = [0; 32];
    private[31] = 1;
    let hex = concat!(
        "04",
        "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
        "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5"
    );
    let public = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    (private, public)
}
fn provider() -> ImportedPasskey {
    let (private, public) = key();
    ImportedPasskey::from_private_key_and_public_key(
        "login.example".into(),
        b"credential".to_vec(),
        b"user".to_vec(),
        &private,
        &public,
    )
    .unwrap()
}
fn request(rp_id: &str, user_verification: UserVerification) -> PasskeyRequest<'_> {
    PasskeyRequest {
        origin: "https://login.example",
        rp_id,
        client_data_hash: [42; 32],
        user_verification,
    }
}

#[test]
fn imported_assertion_verifies_and_binds_challenge_and_rp() {
    let provider = provider();
    for allowed in [vec![], vec![b"credential".to_vec()]] {
        let assertion = provider
            .get(
                request("login.example", UserVerification::Preferred),
                &allowed,
            )
            .unwrap();
        assert_eq!(assertion.id, b"credential");
        assert_eq!(assertion.user_handle, b"user");
        assert_eq!(assertion.authenticator_data.len(), 37);
        assert_eq!(
            &assertion.authenticator_data[..32],
            digest::digest(&digest::SHA256, b"login.example").as_ref()
        );
        assert_eq!(assertion.authenticator_data[32], 0x19); // UP, BE, BS; no UV.
        assert_eq!(&assertion.authenticator_data[33..], &[0; 4]);
        let verifier =
            signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, key().1);
        let mut signed = assertion.authenticator_data;
        signed.extend([42; 32]);
        verifier.verify(&signed, &assertion.signature).unwrap();
        *signed.last_mut().unwrap() ^= 1;
        assert!(verifier.verify(&signed, &assertion.signature).is_err());
    }
}

#[test]
fn imported_provider_rejects_wrong_rp_credential_and_required_verification() {
    let provider = provider();
    for (rp, uv, allowed) in [
        ("other.example", UserVerification::Preferred, vec![]),
        ("login.example", UserVerification::Required, vec![]),
        (
            "login.example",
            UserVerification::Discouraged,
            vec![b"other".to_vec()],
        ),
    ] {
        assert_eq!(
            provider.get(request(rp, uv), &allowed).err(),
            Some(AuthenticatorError::NotAllowed)
        );
    }
    assert!(!provider.is_user_verifying());
    assert_eq!(
        provider
            .create(
                request("login.example", UserVerification::Preferred),
                b"user",
                &[]
            )
            .err(),
        Some(AuthenticatorError::NotAllowed)
    );
}

#[test]
fn mismatched_or_invalid_keys_and_metadata_are_rejected() {
    let (mut private, public) = key();
    private[31] = 2; // Public point still belongs to scalar 1.
    let import = |rp: &str, id: &[u8], user: &[u8], private: &[u8], public: &[u8]| {
        ImportedPasskey::from_private_key_and_public_key(
            rp.into(),
            id.into(),
            user.into(),
            private,
            public,
        )
        .err()
    };
    assert_eq!(
        import("login.example", b"id", b"user", &private, &public),
        Some(AuthenticatorError::Crypto)
    );
    assert_eq!(
        import("login.example", b"id", b"user", &[0; 32], &public),
        Some(AuthenticatorError::Crypto)
    );
    assert_eq!(
        import("login.example", b"id", b"user", &key().0, &[4; 65]),
        Some(AuthenticatorError::Crypto)
    );
    for (rp, id, user) in [
        ("", b"id".as_slice(), b"user".as_slice()),
        ("login.example", b"", b"user"),
        ("login.example", b"id", b""),
    ] {
        assert_eq!(
            import(rp, id, user, &key().0, &public),
            Some(AuthenticatorError::InvalidInput)
        );
    }
}

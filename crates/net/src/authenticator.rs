//! WebAuthn provider interface and persistent software authenticator.
//! Private keys stay with the provider and never enter the page runtime.
//!
//! Each credential is an immutable private file, atomically published after fsync.
//! The signature counter is zero (unsupported), as permitted by WebAuthn. This
//! avoids counter rollback and cross-process races without a mutable key database.
//! User verification must be supplied by the embedding application; possession of
//! an unlocked file alone does not perform a PIN or biometric verification.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::webauthn::{CborValue, encode_cbor, sha256};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthenticatorError {
    NotAllowed,
    Excluded,
    InvalidInput,
    Storage,
    Crypto,
}

pub struct SoftwareAuthenticator {
    directory: PathBuf,
}

/// An existing, backed-up multi-device ES256 passkey loaded from a vault.
/// The key stays in memory; this provider never writes credential files and
/// never claims PIN/biometric verification. It cannot enroll new credentials.
pub struct ImportedPasskey {
    rp_id: String,
    id: Vec<u8>,
    user_handle: Vec<u8>,
    key: EcdsaKeyPair,
}

impl ImportedPasskey {
    pub fn from_private_key_and_public_key(
        rp_id: String,
        id: Vec<u8>,
        user_handle: Vec<u8>,
        private_key: &[u8],
        public_key: &[u8],
    ) -> Result<Self, AuthenticatorError> {
        if rp_id.is_empty()
            || rp_id.len() > 253
            || id.is_empty()
            || id.len() > 1023
            || user_handle.is_empty()
            || user_handle.len() > 64
        {
            return Err(AuthenticatorError::InvalidInput);
        }
        let key = EcdsaKeyPair::from_private_key_and_public_key(
            &ECDSA_P256_SHA256_ASN1_SIGNING,
            private_key,
            public_key,
            &SystemRandom::new(),
        )
        .map_err(|_| AuthenticatorError::Crypto)?;
        Ok(Self {
            rp_id,
            id,
            user_handle,
            key,
        })
    }
}

struct Credential {
    id: Vec<u8>,
    rp_id: String,
    user_handle: Vec<u8>,
    pkcs8: Vec<u8>,
}

pub struct Registration {
    pub id: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub attestation_object: Vec<u8>,
    pub public_key_spki: Vec<u8>,
}

pub struct Assertion {
    pub id: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
    pub user_handle: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserVerification {
    Required,
    Preferred,
    Discouraged,
}

/// Browser-validated context for an ES256 platform credential operation.
/// Sign assertions over authenticatorData || client_data_hash. The browser owns
/// clientDataJSON so web content cannot supply a different origin to the signer.
pub struct PasskeyRequest<'a> {
    pub origin: &'a str,
    pub rp_id: &'a str,
    pub client_data_hash: [u8; 32],
    pub user_verification: UserVerification,
}

/// A trusted, caller-supplied signer. Calls are synchronous on the browser thread.
/// Implementations retain their private keys and report verification in the
/// returned authenticator data only when they actually perform it.
/// Implementations using external I/O must bound their own waits. Errors contain
/// no provider diagnostics or secrets and are mapped to WebAuthn DOM exceptions.
pub trait PasskeyProvider {
    /// Enroll an ES256 platform credential. Honor the exclusion list and bind the
    /// registration's RP hash and user handle to this request. Return WebAuthn
    /// wire bytes, including CBOR attestation and a DER SPKI public key.
    fn create(
        &self,
        request: PasskeyRequest<'_>,
        user_handle: &[u8],
        excluded: &[Vec<u8>],
    ) -> Result<Registration, AuthenticatorError>;

    /// Sign authenticatorData || client_data_hash for an allowed credential.
    /// An empty list permits discovery; ambiguous users must not be silently
    /// selected. Return the credential ID, authenticator data, DER ECDSA
    /// signature and user handle. Set UV only after actual user verification.
    fn get(
        &self,
        request: PasskeyRequest<'_>,
        allowed: &[Vec<u8>],
    ) -> Result<Assertion, AuthenticatorError>;

    /// Capability only; this does not assert that an operation verified a user.
    fn is_user_verifying(&self) -> bool {
        false
    }
}

impl PasskeyProvider for ImportedPasskey {
    fn create(
        &self,
        _: PasskeyRequest<'_>,
        _: &[u8],
        _: &[Vec<u8>],
    ) -> Result<Registration, AuthenticatorError> {
        Err(AuthenticatorError::NotAllowed)
    }

    fn get(
        &self,
        request: PasskeyRequest<'_>,
        allowed: &[Vec<u8>],
    ) -> Result<Assertion, AuthenticatorError> {
        if request.rp_id != self.rp_id
            || request.user_verification == UserVerification::Required
            || (!allowed.is_empty() && !allowed.contains(&self.id))
        {
            return Err(AuthenticatorError::NotAllowed);
        }
        // UP + BE + BS: this is a backed-up multi-device credential. An assertion
        // must retain the backup eligibility established by its original provider.
        let auth = authenticator_data(&self.rp_id, 0x19);
        let mut signed = auth.clone();
        signed.extend_from_slice(&request.client_data_hash);
        let signature = self
            .key
            .sign(&SystemRandom::new(), &signed)
            .map_err(|_| AuthenticatorError::Crypto)?
            .as_ref()
            .to_vec();
        Ok(Assertion {
            id: self.id.clone(),
            authenticator_data: auth,
            signature,
            user_handle: self.user_handle.clone(),
        })
    }
}

impl PasskeyProvider for SoftwareAuthenticator {
    fn create(
        &self,
        request: PasskeyRequest<'_>,
        user_handle: &[u8],
        excluded: &[Vec<u8>],
    ) -> Result<Registration, AuthenticatorError> {
        if request.user_verification == UserVerification::Required {
            return Err(AuthenticatorError::NotAllowed);
        }
        self.create(request.rp_id, user_handle, excluded, false)
    }

    fn get(
        &self,
        request: PasskeyRequest<'_>,
        allowed: &[Vec<u8>],
    ) -> Result<Assertion, AuthenticatorError> {
        if request.user_verification == UserVerification::Required {
            return Err(AuthenticatorError::NotAllowed);
        }
        self.get(request.rp_id, allowed, &request.client_data_hash, false)
    }
}

impl SoftwareAuthenticator {
    pub fn open(directory: &Path) -> Result<Self, AuthenticatorError> {
        // Fail closed on platforms without private POSIX profile permissions.
        #[cfg(not(unix))]
        return Err(AuthenticatorError::Storage);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            match fs::DirBuilder::new().mode(0o700).create(directory) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(AuthenticatorError::Storage),
            }
            let meta = fs::symlink_metadata(directory).map_err(|_| AuthenticatorError::Storage)?;
            if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
                return Err(AuthenticatorError::Storage);
            }
            Ok(Self {
                directory: fs::canonicalize(directory).map_err(|_| AuthenticatorError::Storage)?,
            })
        }
    }

    pub fn create(
        &self,
        rp_id: &str,
        user_handle: &[u8],
        excluded: &[Vec<u8>],
        user_verified: bool,
    ) -> Result<Registration, AuthenticatorError> {
        if rp_id.is_empty() || rp_id.len() > 253 || user_handle.is_empty() || user_handle.len() > 64
        {
            return Err(AuthenticatorError::InvalidInput);
        }
        if self.ids()?.len() >= 1024 {
            return Err(AuthenticatorError::Storage);
        }
        for id in excluded {
            if let Some(credential) = self.read(id)? {
                if credential.rp_id == rp_id {
                    return Err(AuthenticatorError::Excluded);
                }
            }
        }
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|_| AuthenticatorError::Crypto)?;
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .map_err(|_| AuthenticatorError::Crypto)?;
        let public = key.public_key().as_ref();
        let mut id = vec![0; 32];
        rng.fill(&mut id).map_err(|_| AuthenticatorError::Crypto)?;
        let cose = encode_cbor(&CborValue::Map(vec![
            (CborValue::Unsigned(1), CborValue::Unsigned(2)), // EC2
            (CborValue::Unsigned(3), CborValue::Negative(-7)), // ES256
            (CborValue::Negative(-1), CborValue::Unsigned(1)), // P-256
            (
                CborValue::Negative(-2),
                CborValue::Bytes(public[1..33].to_vec()),
            ),
            (
                CborValue::Negative(-3),
                CborValue::Bytes(public[33..65].to_vec()),
            ),
        ]));
        let mut auth = authenticator_data(rp_id, 0x41 | if user_verified { 4 } else { 0 });
        auth.extend_from_slice(&[0; 16]); // No identifying AAGUID or hardware attestation.
        auth.extend_from_slice(&(id.len() as u16).to_be_bytes());
        auth.extend_from_slice(&id);
        auth.extend_from_slice(&cose);
        let attestation = encode_cbor(&CborValue::Map(vec![
            (
                CborValue::Text("fmt".into()),
                CborValue::Text("none".into()),
            ),
            (
                CborValue::Text("authData".into()),
                CborValue::Bytes(auth.clone()),
            ),
            (CborValue::Text("attStmt".into()), CborValue::Map(vec![])),
        ]));
        // SubjectPublicKeyInfo: id-ecPublicKey, prime256v1, uncompressed EC point.
        let mut spki = vec![
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ];
        spki.extend_from_slice(public);
        self.persist(&Credential {
            id: id.clone(),
            rp_id: rp_id.into(),
            user_handle: user_handle.into(),
            pkcs8: pkcs8.as_ref().into(),
        })?;
        Ok(Registration {
            id,
            authenticator_data: auth,
            attestation_object: attestation,
            public_key_spki: spki,
        })
    }

    pub fn get(
        &self,
        rp_id: &str,
        allowed: &[Vec<u8>],
        client_data_hash: &[u8; 32],
        user_verified: bool,
    ) -> Result<Assertion, AuthenticatorError> {
        let mut selected = None;
        let ids = if allowed.is_empty() {
            self.ids()?
        } else {
            allowed.to_vec()
        };
        for id in ids {
            let Some(credential) = self.read(&id)? else {
                continue;
            };
            if credential.rp_id != rp_id {
                continue;
            }
            if selected.is_some() {
                return Err(AuthenticatorError::NotAllowed);
            } // No UI for account selection.
            selected = Some(credential);
            if !allowed.is_empty() {
                break;
            }
        }
        let credential = selected.ok_or(AuthenticatorError::NotAllowed)?;
        let rng = SystemRandom::new();
        let key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &credential.pkcs8, &rng)
                .map_err(|_| AuthenticatorError::Storage)?;
        let auth = authenticator_data(rp_id, 1 | if user_verified { 4 } else { 0 });
        let mut signed = auth.clone();
        signed.extend_from_slice(client_data_hash);
        let signature = key
            .sign(&rng, &signed)
            .map_err(|_| AuthenticatorError::Crypto)?
            .as_ref()
            .to_vec();
        Ok(Assertion {
            id: credential.id,
            authenticator_data: auth,
            signature,
            user_handle: credential.user_handle,
        })
    }

    fn read(&self, id: &[u8]) -> Result<Option<Credential>, AuthenticatorError> {
        if id.len() != 32 {
            return Ok(None);
        }
        let path = self.directory.join(format!("{}.key", hex(id)));
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(AuthenticatorError::Storage),
        };
        if !meta.is_file() || meta.len() > 4096 {
            return Err(AuthenticatorError::Storage);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(AuthenticatorError::Storage);
            }
        }
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|file| file.take(4097).read_to_end(&mut bytes))
            .map_err(|_| AuthenticatorError::Storage)?;
        if bytes.len() < 11 || bytes.len() > 4096 || &bytes[..8] != b"ABKEY001" {
            return Err(AuthenticatorError::Storage);
        }
        let rp_len = u16::from_be_bytes([bytes[8], bytes[9]]) as usize;
        let user_len = bytes[10] as usize;
        let end = 11 + rp_len + user_len;
        if rp_len == 0 || rp_len > 253 || user_len == 0 || user_len > 64 || end >= bytes.len() {
            return Err(AuthenticatorError::Storage);
        }
        let rp_id = std::str::from_utf8(&bytes[11..11 + rp_len])
            .map_err(|_| AuthenticatorError::Storage)?
            .into();
        Ok(Some(Credential {
            id: id.into(),
            rp_id,
            user_handle: bytes[11 + rp_len..end].into(),
            pkcs8: bytes[end..].into(),
        }))
    }

    fn ids(&self) -> Result<Vec<Vec<u8>>, AuthenticatorError> {
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.directory).map_err(|_| AuthenticatorError::Storage)? {
            let entry = entry.map_err(|_| AuthenticatorError::Storage)?;
            let name = entry.file_name();
            let name = name.to_str().ok_or(AuthenticatorError::Storage)?;
            let Some(hex) = name.strip_suffix(".key") else {
                continue;
            };
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(AuthenticatorError::Storage);
            }
            let id = (0..64)
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            ids.push(id);
            if ids.len() > 1024 {
                return Err(AuthenticatorError::Storage);
            }
        }
        Ok(ids)
    }

    fn persist(&self, credential: &Credential) -> Result<(), AuthenticatorError> {
        let name = hex(&credential.id);
        let pending = self.directory.join(format!(".{name}.pending"));
        let destination = self.directory.join(format!("{name}.key"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&pending)
            .map_err(|_| AuthenticatorError::Storage)?;
        let result = (|| -> std::io::Result<()> {
            file.write_all(b"ABKEY001")?;
            file.write_all(&(credential.rp_id.len() as u16).to_be_bytes())?;
            file.write_all(&[credential.user_handle.len() as u8])?;
            file.write_all(credential.rp_id.as_bytes())?;
            file.write_all(&credential.user_handle)?;
            file.write_all(&credential.pkcs8)?;
            file.sync_all()?;
            // Atomic publication without overwriting another credential.
            fs::hard_link(&pending, destination)?;
            fs::remove_file(&pending)?;
            File::open(&self.directory)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(&pending);
        }
        result.map_err(|_| AuthenticatorError::Storage)
    }
}

fn authenticator_data(rp_id: &str, flags: u8) -> Vec<u8> {
    let mut bytes = sha256(rp_id.as_bytes()).to_vec();
    bytes.push(flags);
    bytes.extend_from_slice(&[0; 4]);
    bytes
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

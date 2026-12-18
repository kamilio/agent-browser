/// Default HMAC-SHA1 provider using the `hmac` and `sha1` crates.
///
/// Available when the `sha1` feature is enabled (on by default).
#[cfg(feature = "sha1")]
#[derive(Debug)]
pub struct DefaultSha1HmacProvider;

#[cfg(feature = "sha1")]
impl str0m_proto::Sha1HmacProvider for DefaultSha1HmacProvider {
    fn sha1_hmac(&self, key: &[u8], payloads: &[&[u8]]) -> [u8; 20] {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
        let mut mac = ring::hmac::Context::with_key(&key);
        for payload in payloads {
            mac.update(payload);
        }
        mac.sign().as_ref().try_into().expect("HMAC-SHA1 length")
    }
}

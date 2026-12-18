use std::{
    ffi::{c_char, c_int, c_long, c_uint, c_void},
    ptr,
};
type Handle = *mut c_void;
#[link(name = "ssl")]
unsafe extern "C" {
    fn DTLS_method() -> Handle;
    fn SSL_CTX_new(method: Handle) -> Handle;
    fn SSL_CTX_free(ctx: Handle);
    fn SSL_CTX_ctrl(ctx: Handle, cmd: c_int, arg: c_long, ptr: Handle) -> c_long;
    fn SSL_CTX_set_options(ctx: Handle, options: u64) -> u64;
    fn SSL_CTX_set_verify(
        ctx: Handle,
        mode: c_int,
        callback: Option<unsafe extern "C" fn(c_int, Handle) -> c_int>,
    );
    fn SSL_CTX_use_certificate(ctx: Handle, cert: Handle) -> c_int;
    fn SSL_CTX_use_PrivateKey(ctx: Handle, key: Handle) -> c_int;
    fn SSL_new(ctx: Handle) -> Handle;
    fn SSL_free(ssl: Handle);
    fn SSL_set_bio(ssl: Handle, input: Handle, output: Handle);
    fn SSL_ctrl(ssl: Handle, cmd: c_int, arg: c_long, ptr: Handle) -> c_long;
    fn SSL_set_connect_state(ssl: Handle);
    fn SSL_set_accept_state(ssl: Handle);
    fn SSL_do_handshake(ssl: Handle) -> c_int;
    fn SSL_is_init_finished(ssl: Handle) -> c_int;
    fn SSL_get_error(ssl: Handle, result: c_int) -> c_int;
    fn SSL_get1_peer_certificate(ssl: Handle) -> Handle;
    fn SSL_write(ssl: Handle, data: *const c_void, len: c_int) -> c_int;
    fn SSL_read(ssl: Handle, data: Handle, len: c_int) -> c_int;
}
#[link(name = "crypto")]
unsafe extern "C" {
    fn EVP_PKEY_Q_keygen(
        ctx: Handle,
        properties: *const c_char,
        kind: *const c_char,
        ...
    ) -> Handle;
    fn EVP_PKEY_free(key: Handle);
    fn EVP_sha256() -> Handle;
    fn X509_new() -> Handle;
    fn X509_free(cert: Handle);
    fn X509_set_version(cert: Handle, version: c_long) -> c_int;
    fn X509_get_serialNumber(cert: Handle) -> Handle;
    fn ASN1_INTEGER_set(integer: Handle, value: c_long) -> c_int;
    fn X509_getm_notBefore(cert: Handle) -> Handle;
    fn X509_getm_notAfter(cert: Handle) -> Handle;
    fn X509_gmtime_adj(time: Handle, seconds: c_long) -> Handle;
    fn X509_set_pubkey(cert: Handle, key: Handle) -> c_int;
    fn X509_get_subject_name(cert: Handle) -> Handle;
    fn X509_NAME_add_entry_by_txt(
        name: Handle,
        field: *const c_char,
        kind: c_int,
        value: *const u8,
        len: c_int,
        location: c_int,
        set: c_int,
    ) -> c_int;
    fn X509_set_issuer_name(cert: Handle, name: Handle) -> c_int;
    fn X509_sign(cert: Handle, key: Handle, md: Handle) -> c_int;
    fn X509_digest(cert: Handle, md: Handle, output: *mut u8, length: *mut c_uint) -> c_int;
    fn BIO_s_mem() -> Handle;
    fn BIO_new(method: Handle) -> Handle;
    fn BIO_ctrl(bio: Handle, cmd: c_int, arg: c_long, ptr: Handle) -> c_long;
    fn BIO_ctrl_pending(bio: Handle) -> usize;
    fn BIO_write(bio: Handle, data: *const c_void, len: c_int) -> c_int;
    fn BIO_read(bio: Handle, data: Handle, len: c_int) -> c_int;
}
unsafe extern "C" fn accept_self_signed(_: c_int, _: Handle) -> c_int {
    1
}
unsafe fn fingerprint(cert: Handle) -> [u8; 32] {
    let mut bytes = [0; 32];
    let mut len = 0;
    assert!(!cert.is_null());
    assert_eq!(
        unsafe { X509_digest(cert, EVP_sha256(), bytes.as_mut_ptr(), &mut len) },
        1
    );
    assert_eq!(len, 32);
    bytes
}
pub struct Peer {
    incoming: std::collections::VecDeque<Vec<u8>>,
    ctx: Handle,
    ssl: Handle,
    input: Handle,
    output: Handle,
    pub fingerprint: [u8; 32],
}
impl Peer {
    pub fn new(client: bool) -> Self {
        unsafe {
            let key = EVP_PKEY_Q_keygen(
                ptr::null_mut(),
                ptr::null(),
                c"EC".as_ptr(),
                c"prime256v1".as_ptr(),
            );
            assert!(!key.is_null());
            let cert = X509_new();
            assert!(!cert.is_null());
            assert_eq!(X509_set_version(cert, 2), 1);
            assert_eq!(
                ASN1_INTEGER_set(X509_get_serialNumber(cert), if client { 1 } else { 2 }),
                1
            );
            assert!(!X509_gmtime_adj(X509_getm_notBefore(cert), -60).is_null());
            assert!(!X509_gmtime_adj(X509_getm_notAfter(cert), 3600).is_null());
            assert_eq!(X509_set_pubkey(cert, key), 1);
            let subject = X509_get_subject_name(cert);
            assert_eq!(
                X509_NAME_add_entry_by_txt(
                    subject,
                    c"CN".as_ptr(),
                    0x1001,
                    b"Agent Browser".as_ptr(),
                    13,
                    -1,
                    0
                ),
                1
            );
            assert_eq!(X509_set_issuer_name(cert, subject), 1);
            assert!(X509_sign(cert, key, EVP_sha256()) > 0);
            let fingerprint = fingerprint(cert);
            let ctx = SSL_CTX_new(DTLS_method());
            assert!(!ctx.is_null());
            assert_eq!(SSL_CTX_ctrl(ctx, 123, 0xfefd, ptr::null_mut()), 1);
            SSL_CTX_set_options(ctx, 1 << 12);
            SSL_CTX_set_verify(ctx, 3, Some(accept_self_signed));
            assert_eq!(SSL_CTX_use_certificate(ctx, cert), 1);
            assert_eq!(SSL_CTX_use_PrivateKey(ctx, key), 1);
            X509_free(cert);
            EVP_PKEY_free(key);
            let ssl = SSL_new(ctx);
            assert!(!ssl.is_null());
            let input = BIO_new(BIO_s_mem());
            let output = BIO_new(BIO_s_mem());
            assert!(!input.is_null() && !output.is_null());
            BIO_ctrl(input, 130, -1, ptr::null_mut());
            BIO_ctrl(output, 130, -1, ptr::null_mut());
            SSL_set_bio(ssl, input, output);
            assert!(SSL_ctrl(ssl, 17, 1200, ptr::null_mut()) > 0);
            if client {
                SSL_set_connect_state(ssl);
            } else {
                SSL_set_accept_state(ssl);
            }
            Self {
                incoming: Default::default(),
                ctx,
                ssl,
                input,
                output,
                fingerprint,
            }
        }
    }
    pub fn client(&mut self, active: bool) {
        unsafe {
            if active {
                SSL_set_connect_state(self.ssl);
            } else {
                SSL_set_accept_state(self.ssl);
            }
        }
    }
    pub fn timeout(&mut self) {
        assert!(unsafe { SSL_ctrl(self.ssl, 74, 0, ptr::null_mut()) } >= 0);
    }
    pub fn handshake(&mut self) {
        loop {
            self.feed();
            unsafe {
                let r = SSL_do_handshake(self.ssl);
                if r == 1 {
                    break;
                }
                assert_eq!(SSL_get_error(self.ssl, r), 2);
            }
            if self.incoming.is_empty() {
                break;
            }
        }
    }
    pub fn ready(&self) -> bool {
        unsafe { SSL_is_init_finished(self.ssl) == 1 }
    }
    pub fn drain(&mut self) -> Vec<Vec<u8>> {
        let mut data = vec![0; unsafe { BIO_ctrl_pending(self.output) }];
        if data.is_empty() {
            return vec![];
        }
        assert_eq!(
            unsafe { BIO_read(self.output, data.as_mut_ptr().cast(), data.len() as c_int) },
            data.len() as c_int
        );
        let mut records = vec![];
        let mut offset = 0;
        while offset < data.len() {
            assert!(data.len() - offset >= 13);
            let size = 13 + u16::from_be_bytes([data[offset + 11], data[offset + 12]]) as usize;
            assert!(size <= 1200 && offset + size <= data.len());
            records.push(data[offset..offset + size].to_vec());
            offset += size;
        }
        records
    }
    pub fn receive(&mut self, packet: &[u8]) {
        self.incoming.push_back(packet.to_vec());
    }
    fn feed(&mut self) {
        if unsafe { BIO_ctrl_pending(self.input) } == 0
            && let Some(packet) = self.incoming.pop_front()
        {
            assert_eq!(
                unsafe { BIO_write(self.input, packet.as_ptr().cast(), packet.len() as c_int) },
                packet.len() as c_int
            );
        }
    }
    pub fn check_peer(&self, expected: [u8; 32]) {
        unsafe {
            let cert = SSL_get1_peer_certificate(self.ssl);
            assert_eq!(fingerprint(cert), expected);
            X509_free(cert);
        }
    }
    pub fn write(&mut self, data: &[u8]) {
        assert_eq!(
            unsafe { SSL_write(self.ssl, data.as_ptr().cast(), data.len() as c_int) },
            data.len() as c_int
        );
    }
    pub fn read(&mut self) -> Option<Vec<u8>> {
        let mut data = vec![0; 65536];
        loop {
            self.feed();
            let n = unsafe { SSL_read(self.ssl, data.as_mut_ptr().cast(), data.len() as c_int) };
            if n <= 0 {
                assert_eq!(unsafe { SSL_get_error(self.ssl, n) }, 2);
                if self.incoming.is_empty() {
                    return None;
                } else {
                    continue;
                }
            }
            data.truncate(n as usize);
            return Some(data);
        }
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        unsafe {
            SSL_free(self.ssl);
            SSL_CTX_free(self.ctx);
        }
    }
}

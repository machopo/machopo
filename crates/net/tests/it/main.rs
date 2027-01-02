//! `net`'s integration tests, one binary, as every crate's: a new test file
//! joins it (a module here) instead of being a binary of its own.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod blob_loads;
mod blocked_loopback;
mod clear_site_data;
mod client;
mod client_hints;
mod content_encoding;
mod cookie_loads;
mod cookie_monster;
mod cookies;
mod cors_preflight_cache;
mod embedder_policy;
mod event_source;
mod hsts;
mod http_cache;
mod idle_memory;
mod keepalive;
mod load;
mod mixed_content;
mod redirects;
mod referrer;
mod reporting;
mod request_groups;
mod resend;
mod sec_fetch;
mod storage_access;
mod timing;
mod timing_allow;
mod whole;

struct TestOsCryptValue(os_crypt::Encryptor);

impl net::CookieValueCrypto for TestOsCryptValue {
    fn encrypt(&self, plaintext: &str, aad: &[u8]) -> Option<Vec<u8>> {
        self.0.encrypt(plaintext.as_bytes(), aad).ok()
    }

    fn decrypt(&self, ciphertext: &[u8], aad: &[u8]) -> Option<String> {
        let plain = self.0.decrypt(ciphertext, aad).ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }
}

struct TestOsCryptDelegate(std::sync::Arc<dyn os_crypt::KeyProvider>);

impl net::CookieCryptoDelegate for TestOsCryptDelegate {
    fn init(&self, wrapped_key: Option<&[u8]>) -> net::CookieCryptoInit {
        match os_crypt::Encryptor::init(self.0.as_ref(), wrapped_key) {
            Ok((encryptor, wrapped_key)) => net::CookieCryptoInit::Ready {
                crypto: Box::new(TestOsCryptValue(encryptor)),
                wrapped_key,
            },
            Err(os_crypt::InitError::Unavailable(msg)) => net::CookieCryptoInit::Unavailable(msg),
            Err(os_crypt::InitError::KeyMismatch(msg)) => net::CookieCryptoInit::KeyMismatch(msg),
            Err(os_crypt::InitError::Crypto(err)) => {
                net::CookieCryptoInit::Unavailable(err.to_string())
            }
        }
    }
}

pub(crate) fn mock_cookie_crypto() -> std::sync::Arc<dyn net::CookieCryptoDelegate> {
    std::sync::Arc::new(TestOsCryptDelegate(std::sync::Arc::new(
        os_crypt::MockKeyProvider::default(),
    )))
}

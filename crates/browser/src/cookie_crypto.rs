//! Bridges `os_crypt` to `net`'s [`CookieCryptoDelegate`] and
//! [`CookieValueCrypto`] traits (Chromium's
//! `chrome/browser/net/cookie_encryption_provider_impl.cc`).
//!
//! `net` stays agnostic of OS keyrings and concrete AEAD crates; `browser`
//! injects an [`os_crypt::KeyProvider`]-backed delegate into
//! [`crate::NetworkContextParams::cookie_crypto`].

use std::sync::Arc;

use net::{CookieCryptoDelegate, CookieCryptoInit, CookieValueCrypto};
use os_crypt::{
    Encryptor, FailingKeyProvider, InitError, KeyProvider, MockKeyProvider, SystemKeyProvider,
};

struct OsCryptValueCrypto(Encryptor);

impl CookieValueCrypto for OsCryptValueCrypto {
    fn encrypt(&self, plaintext: &str, aad: &[u8]) -> Option<Vec<u8>> {
        self.0.encrypt(plaintext.as_bytes(), aad).ok()
    }

    fn decrypt(&self, ciphertext: &[u8], aad: &[u8]) -> Option<String> {
        let plain = self.0.decrypt(ciphertext, aad).ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }
}

struct OsCryptCookieDelegate {
    provider: Arc<dyn KeyProvider>,
}

impl CookieCryptoDelegate for OsCryptCookieDelegate {
    fn init(&self, wrapped_key: Option<&[u8]>) -> CookieCryptoInit {
        match Encryptor::init(self.provider.as_ref(), wrapped_key) {
            Ok((encryptor, new_wrapped)) => CookieCryptoInit::Ready {
                crypto: Box::new(OsCryptValueCrypto(encryptor)),
                wrapped_key: new_wrapped,
            },
            Err(InitError::Unavailable(reason)) => CookieCryptoInit::Unavailable(reason),
            Err(InitError::KeyMismatch(reason)) => CookieCryptoInit::KeyMismatch(reason),
            Err(InitError::Crypto(err)) => CookieCryptoInit::Unavailable(err.to_string()),
        }
    }
}

/// Cookie encryption backed by the operating system's credential store
/// (`machopo Safe Storage` / `machopo`).
#[must_use]
pub fn system_cookie_crypto() -> Arc<dyn CookieCryptoDelegate> {
    cookie_crypto_with_provider(Arc::new(SystemKeyProvider::new()))
}

/// Deterministic in-memory cookie encryption for tests and
/// `--use-mock-keychain`. Never touches the OS credential store.
#[must_use]
pub fn mock_cookie_crypto() -> Arc<dyn CookieCryptoDelegate> {
    cookie_crypto_with_provider(Arc::new(MockKeyProvider::default()))
}

/// Cookie encryption backed by an explicit 256-bit mock master key, for tests
/// exercising key mismatch / recovery behavior.
#[must_use]
pub fn mock_cookie_crypto_with_key(key: [u8; os_crypt::KEY_LEN]) -> Arc<dyn CookieCryptoDelegate> {
    cookie_crypto_with_provider(Arc::new(MockKeyProvider::from_key(key)))
}

/// Cookie encryption delegate whose keystore always reports unavailable, for
/// tests verifying fail-closed preservation of existing databases.
#[must_use]
pub fn failing_cookie_crypto() -> Arc<dyn CookieCryptoDelegate> {
    cookie_crypto_with_provider(Arc::new(FailingKeyProvider::default()))
}

fn cookie_crypto_with_provider(provider: Arc<dyn KeyProvider>) -> Arc<dyn CookieCryptoDelegate> {
    Arc::new(OsCryptCookieDelegate { provider })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_delegate_round_trips_and_unwraps_existing_key() {
        let delegate = mock_cookie_crypto();
        let (crypto, wrapped) = match delegate.init(None) {
            CookieCryptoInit::Ready {
                crypto,
                wrapped_key: Some(wrapped),
            } => (crypto, wrapped),
            _ => panic!("expected Ready with fresh wrapped key"),
        };

        let ct = crypto
            .encrypt("session-token-xyz", b"row-aad-1")
            .expect("encrypts value");
        assert!(ct.starts_with(os_crypt::CIPHERTEXT_PREFIX));
        assert_eq!(
            crypto.decrypt(&ct, b"row-aad-1").as_deref(),
            Some("session-token-xyz")
        );
        assert_eq!(crypto.decrypt(&ct, b"row-aad-2"), None);

        let crypto_reopened = match delegate.init(Some(&wrapped)) {
            CookieCryptoInit::Ready {
                crypto,
                wrapped_key: None,
            } => crypto,
            _ => panic!("expected Ready without rewriting wrapped key"),
        };
        assert_eq!(
            crypto_reopened.decrypt(&ct, b"row-aad-1").as_deref(),
            Some("session-token-xyz")
        );
    }

    #[test]
    fn wrong_key_maps_to_key_mismatch() {
        let writer = mock_cookie_crypto_with_key([0x11; os_crypt::KEY_LEN]);
        let wrapped = match writer.init(None) {
            CookieCryptoInit::Ready {
                wrapped_key: Some(wrapped),
                ..
            } => wrapped,
            _ => panic!("expected Ready with wrapped key"),
        };
        let other = mock_cookie_crypto_with_key([0x22; os_crypt::KEY_LEN]);
        assert!(matches!(
            other.init(Some(&wrapped)),
            CookieCryptoInit::KeyMismatch(_)
        ));
    }

    #[test]
    fn failing_delegate_maps_to_unavailable() {
        let delegate = failing_cookie_crypto();
        assert!(matches!(
            delegate.init(None),
            CookieCryptoInit::Unavailable(_)
        ));
    }

    #[test]
    fn decrypt_rejects_non_utf8_plaintext() {
        let provider = MockKeyProvider::default();
        let (encryptor, _) = Encryptor::init(&provider, None).expect("init encryptor");
        let ct = encryptor
            .encrypt(&[0xFF, 0xFE, 0xFD], b"aad")
            .expect("encrypt raw bytes");
        let value_crypto = OsCryptValueCrypto(encryptor);
        assert_eq!(value_crypto.decrypt(&ct, b"aad"), None);
    }
}

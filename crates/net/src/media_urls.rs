//! What opaque response blocking remembers of a document's requests.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use sha2::{Digest as _, Sha256};

/// How many URLs are remembered. A page has no say in it, so there has to be an
/// end to what it can have the browser process keep.
const MAX_MEDIA_URLS: usize = 1024;

/// The URLs whose responses began as sound or video does, for one document: a
/// later request for a part from the middle of one, which doesn't look like
/// anything, is let through (Chromium's `orb::PerFactoryState`, a
/// `URLLoaderFactory`'s, which has no limit).
///
/// Of more than [`MAX_MEDIA_URLS`], the one that wasn't used for the longest
/// time is forgotten.
// Shared by the document's loads, which the `NetworkService` thread runs, and
// who starts them.
#[derive(Debug, Clone, Default)]
pub struct MediaUrls(Arc<Mutex<Vec<Fingerprint>>>);

/// A URL's, as one may be 2 MiB long.
type Fingerprint = [u8; 32];

impl MediaUrls {
    /// The last one used is the last. They are searched one by one: that is
    /// 32 KiB at most, for a request that goes over the network.
    fn lock(&self) -> MutexGuard<'_, Vec<Fingerprint>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `url`'s response is sound or video.
    pub(crate) fn insert(&self, url: &str) {
        let url = fingerprint(url);
        let mut urls = self.lock();
        urls.retain(|known| *known != url);
        if urls.len() >= MAX_MEDIA_URLS {
            urls.remove(0);
        }
        urls.push(url);
    }

    /// Whether `url`'s was.
    pub(crate) fn contains(&self, url: &str) -> bool {
        let url = fingerprint(url);
        let mut urls = self.lock();
        let Some(known) = urls.iter().position(|known| *known == url) else {
            return false;
        };
        urls.remove(known);
        urls.push(url);
        true
    }
}

fn fingerprint(url: &str) -> Fingerprint {
    // What is after the `#` doesn't go to the server.
    let url = url.split_once('#').map_or(url, |(url, _)| url);
    Sha256::digest(url.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_is_known_whatever_its_fragment() {
        let urls = MediaUrls::default();
        assert!(!urls.contains("https://a.example/a.mp3"));
        urls.insert("https://a.example/a.mp3#t=10");
        assert!(urls.contains("https://a.example/a.mp3"));
        assert!(urls.contains("https://a.example/a.mp3#t=20"));
        assert!(!urls.contains("https://a.example/a.mp3?b"));
        assert!(!urls.contains("https://a.example/b.mp3"));
    }

    #[test]
    fn the_one_unused_the_longest_is_forgotten_first() {
        let urls = MediaUrls::default();
        let url = |i: usize| format!("https://a.example/{i}");
        for i in 0..MAX_MEDIA_URLS {
            urls.insert(&url(i));
        }
        // Again, which takes no more room.
        urls.insert(&url(1));
        assert!(urls.contains(&url(0)));

        urls.insert(&url(MAX_MEDIA_URLS));
        assert!(!urls.contains(&url(2)));
        for i in [0, 1, 3, MAX_MEDIA_URLS] {
            assert!(urls.contains(&url(i)), "{i}");
        }
        assert_eq!(urls.lock().len(), MAX_MEDIA_URLS);
    }
}

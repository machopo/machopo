//! `blob:` URLs (Chromium's `storage/browser/blob`: the `BlobUrlRegistry`
//! and `BlobURLLoader`): what each URL a renderer registered stands for,
//! and the response to a load of one (Fetch's "scheme fetch" of a `blob:`
//! URL). Chromium serves them in the browser process, not the network
//! service; machopo's network runs in the browser process, so here.
//!
//! A load from a renderer gets only the URLs that renderer registered
//! (Chromium partitions them too); a navigation, any. A load is answered at
//! once, as it is asked for: a URL revoked after a load was asked for still
//! gave it the blob. Revoking takes two steps, as the renderer's loads and
//! its navigations reach the browser on different threads: the IO thread
//! marks the URL revoked for loads in order with them, and the UI thread
//! forgets it in order with the navigations asked for before.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bytes::Bytes;

use protocol::network::{
    LoadResult, NetError, NetErrorCode, ResourceRequest, ResourceResponse, ResponseHead,
    ResponseTainting, parse_single_range,
};
use url::Url;

use crate::mime;
use crate::policy_container::PolicyContainer;

/// A registered URL's blob, and the renderer that registered it.
struct Entry {
    owner: u64,
    mime_type: String,
    bytes: Bytes,
    /// The policy container of the document that made it, which a
    /// document of it inherits (a top-level one its opener policy too).
    policy_container: PolicyContainer,
    /// Revoked for its renderer's loads; still there for a navigation it
    /// asked for before.
    revoked: bool,
}

/// The blob URLs registered, by URL without its fragment. Every renderer
/// and navigation shares one.
#[derive(Clone, Default)]
pub(crate) struct BlobUrlRegistry {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
}

/// `url` without its fragment, as the registry keys it; `None` if it
/// doesn't parse.
fn key(url: &str) -> Option<String> {
    let mut url = Url::parse(url).ok()?;
    url.set_fragment(None);
    Some(url.into())
}

/// A blob URL another renderer registered, which keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobUrlTaken;

impl BlobUrlRegistry {
    /// `url` for renderer `owner`'s blob: in place of its own one before,
    /// but not of another's (revoked or not, a navigation may still take
    /// that one's).
    pub(crate) fn register(
        &self,
        owner: u64,
        url: &str,
        mime_type: String,
        bytes: Bytes,
        policy_container: PolicyContainer,
    ) -> Result<(), BlobUrlTaken> {
        let Some(key) = key(url) else {
            return Ok(());
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.get(&key).is_some_and(|entry| entry.owner != owner) {
            return Err(BlobUrlTaken);
        }
        let entry = Entry {
            owner,
            mime_type,
            bytes,
            policy_container,
            revoked: false,
        };
        entries.insert(key, entry);
        Ok(())
    }

    /// The policy container of the document that made `url`, for a
    /// navigation to it (revoked or not, as `load` has it for one): an
    /// empty one for a URL no renderer registered.
    pub(crate) fn policy_container(&self, url: &str) -> PolicyContainer {
        let Some(key) = key(url) else {
            return PolicyContainer::default();
        };
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .get(&key)
            .map_or_else(PolicyContainer::default, |entry| entry.policy_container)
    }

    /// Revokes `url` for loads, if renderer `owner` registered it.
    pub(crate) fn revoke(&self, owner: u64, url: &str) {
        let Some(key) = key(url) else {
            return;
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = entries.get_mut(&key).filter(|entry| entry.owner == owner) {
            entry.revoked = true;
        }
    }

    /// Takes out `url`, if renderer `owner` registered it: for navigations
    /// too.
    pub(crate) fn forget(&self, owner: u64, url: &str) {
        let Some(key) = key(url) else {
            return;
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.get(&key).is_some_and(|entry| entry.owner == owner) {
            entries.remove(&key);
        }
    }

    /// Takes out every URL renderer `owner` registered: it has gone.
    pub(crate) fn revoke_all_of(&self, owner: u64) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, entry| entry.owner != owner);
    }

    /// Fetch's "scheme fetch" of the `blob:` URL `request` is for, from
    /// renderer `requester` (a subresource), or for a navigation (`None`):
    /// a network error unless it is a `GET` of a URL registered (by the
    /// requester, and not revoked); the blob, or the range of it a `Range`
    /// header asks for.
    pub(crate) fn load(&self, request: &ResourceRequest, requester: Option<u64>) -> LoadResult {
        let not_found = || NetError::new(NetErrorCode::FileNotFound, request.url.clone());
        let key = key(&request.url).ok_or_else(not_found)?;
        let (mime_type, bytes) = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = entries
                .get(&key)
                .filter(|entry| {
                    requester.is_none_or(|requester| entry.owner == requester && !entry.revoked)
                })
                .ok_or_else(not_found)?;
            (entry.mime_type.clone(), entry.bytes.clone())
        };
        if request.method != "GET" {
            return Err(NetError::new(
                NetErrorCode::Failed,
                format!("{}: a blob URL takes only GET", request.url),
            ));
        }
        // The response shares the blob's bytes, whole or a range of them.
        let full_length = bytes.len() as u64;
        let range = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("range"))
            .map(|(_, value)| value.as_str());
        let (status, status_text, body, content_range) = match range {
            None => (200, "OK", bytes.clone(), None),
            Some(value) => {
                let invalid = || {
                    NetError::new(
                        NetErrorCode::Failed,
                        format!("{}: unsatisfiable range {value}", request.url),
                    )
                };
                let value: String = value.chars().filter(|c| !matches!(c, ' ' | '\t')).collect();
                let (start, end) = match parse_single_range(&value).ok_or_else(invalid)? {
                    // The last `end` bytes.
                    (None, Some(suffix)) => (
                        full_length.saturating_sub(suffix),
                        full_length.saturating_sub(1),
                    ),
                    (Some(start), end) => {
                        if start >= full_length {
                            return Err(invalid());
                        }
                        // Not 0: `start` is below it (exact).
                        let last = full_length.saturating_sub(1);
                        (start, end.map_or(last, |end| end.min(last)))
                    }
                    (None, None) => return Err(invalid()),
                };
                if full_length == 0 {
                    return Err(invalid());
                }
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "start <= end < full_length, the length of `bytes`: both fit a usize"
                )]
                let body = bytes.slice(start as usize..=end as usize);
                (
                    206,
                    "Partial Content",
                    body,
                    Some(format!("bytes {start}-{end}/{full_length}")),
                )
            }
        };
        let mut headers = vec![
            ("content-length".to_owned(), body.len().to_string()),
            ("content-type".to_owned(), mime_type.clone()),
        ];
        if let Some(content_range) = content_range {
            headers.push(("content-range".to_owned(), content_range));
        }
        // A blob of no type is sniffed, as the network sniffs a response
        // without a `Content-Type`.
        let (essence, charset) = mime::parse_content_type(&mime_type)
            .unwrap_or_else(|| (mime::sniff(&body).to_owned(), None));
        Ok(ResourceResponse {
            head: ResponseHead {
                url: request.url.clone(),
                status,
                status_text: status_text.to_owned(),
                redirected: false,
                tainting: ResponseTainting::Basic,
                mime_type: essence,
                charset,
                headers,
                // Timed by whoever loaded it.
                timing: None,
                remote_address: None,
                protocol: "blob".to_owned(),
                encoded_headers_length: 0,
                was_fetched_via_cache: false,
            },
            encoded_body_length: 0,
            body: body.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use protocol::network::{CrossOriginEmbedderPolicy, RequestDestination};

    use super::*;
    use crate::cross_origin_opener_policy::CrossOriginOpenerPolicy;

    /// The policy container of the document that made `URL`.
    const MAKERS: PolicyContainer = PolicyContainer {
        opener_policy: CrossOriginOpenerPolicy::SameOrigin,
        embedder_policy: CrossOriginEmbedderPolicy::RequireCorp,
        is_web_secure_context: true,
    };

    const URL: &str = "blob:https://a.test/0f5c7f0e-5a1e-4c4b-9f6b-3b8a3b9c0d1e";

    fn registry() -> BlobUrlRegistry {
        let registry = BlobUrlRegistry::default();
        registry
            .register(
                1,
                URL,
                "text/plain;charset=utf-8".into(),
                Bytes::from_static(b"hello"),
                MAKERS,
            )
            .unwrap();
        registry
    }

    /// A blob URL's document has the policy container of the document
    /// that made it, revoked or not; one never registered, an empty one.
    #[test]
    fn a_urls_policy_container_is_its_makers() {
        let registry = registry();
        assert_eq!(registry.policy_container(URL), MAKERS);
        assert_eq!(
            registry.policy_container(&format!("{URL}#fragment")),
            MAKERS
        );
        registry.revoke(1, URL);
        assert_eq!(registry.policy_container(URL), MAKERS);
        assert_eq!(
            registry.policy_container("blob:https://a.test/another"),
            PolicyContainer::default()
        );
    }

    fn get(url: &str) -> ResourceRequest {
        ResourceRequest::new(url, RequestDestination::Empty)
    }

    fn ranged(range: &str) -> ResourceRequest {
        let mut request = get(URL);
        request.headers.push(("Range".into(), range.into()));
        request
    }

    #[test]
    fn a_blob_url_gives_its_blob() {
        let registry = registry();
        let response = registry.load(&get(URL), Some(1)).unwrap();
        assert_eq!(response.head.status, 200);
        assert_eq!(response.head.status_text, "OK");
        assert_eq!(response.body, &b"hello"[..]);
        assert_eq!(response.head.mime_type, "text/plain");
        assert_eq!(response.head.charset.as_deref(), Some("utf-8"));
        assert_eq!(
            response.head.headers,
            [
                ("content-length".to_owned(), "5".to_owned()),
                (
                    "content-type".to_owned(),
                    "text/plain;charset=utf-8".to_owned()
                ),
            ]
        );
        // Its fragment isn't the URL's; a navigation gets it whoever asks.
        let with_fragment = format!("{URL}#x");
        assert_eq!(
            registry.load(&get(&with_fragment), None).unwrap().body,
            &b"hello"[..]
        );
    }

    #[test]
    fn only_its_renderer_and_get() {
        let registry = registry();
        assert!(
            registry.load(&get(URL), Some(2)).is_err(),
            "another renderer's"
        );
        let mut post = get(URL);
        post.method = "POST".into();
        assert!(registry.load(&post, Some(1)).is_err());
        assert!(
            registry
                .load(&get("blob:https://a.test/other"), Some(1))
                .is_err()
        );
    }

    /// A URL another renderer registered stays its, revoked or not, until
    /// it goes; its own a renderer registers again.
    #[test]
    fn another_renderers_url_is_kept() {
        let registry = registry();
        let again = |owner| {
            registry.register(
                owner,
                &format!("{URL}#f"),
                String::new(),
                Bytes::new(),
                PolicyContainer::default(),
            )
        };
        assert_eq!(again(2), Err(BlobUrlTaken));
        registry.revoke(1, URL);
        assert_eq!(
            again(2),
            Err(BlobUrlTaken),
            "revoked, for a navigation still"
        );
        assert_eq!(registry.load(&get(URL), None).unwrap().body, &b"hello"[..]);
        assert_eq!(again(1), Ok(()));
        assert!(registry.load(&get(URL), Some(1)).is_ok(), "its own again");
        registry.forget(1, URL);
        assert_eq!(again(2), Ok(()));
    }

    #[test]
    fn revoked_by_its_renderer() {
        let registry = registry();
        registry.revoke(2, URL);
        registry.forget(2, URL);
        assert!(
            registry.load(&get(URL), Some(1)).is_ok(),
            "not another's to revoke"
        );
        registry.revoke(1, &format!("{URL}#fragment"));
        assert!(registry.load(&get(URL), Some(1)).is_err());
        // A navigation asked for before gets it, until it is forgotten.
        assert!(registry.load(&get(URL), None).is_ok());
        registry.forget(1, URL);
        assert!(registry.load(&get(URL), None).is_err());
        let registry = self::registry();
        registry.revoke_all_of(2);
        assert!(registry.load(&get(URL), Some(1)).is_ok());
        registry.revoke_all_of(1);
        assert!(registry.load(&get(URL), None).is_err());
    }

    #[test]
    fn ranges() {
        let registry = registry();
        let body = |range: &str| {
            registry.load(&ranged(range), Some(1)).map(|response| {
                (
                    response.head.status,
                    String::from_utf8(response.body.to_vec()).unwrap(),
                )
            })
        };
        assert_eq!(body("bytes=1-3").unwrap(), (206, "ell".into()));
        assert_eq!(body("bytes=2-").unwrap(), (206, "llo".into()));
        assert_eq!(body("bytes=-2").unwrap(), (206, "lo".into()));
        assert_eq!(body("bytes=-9").unwrap(), (206, "hello".into()));
        assert_eq!(body("bytes=3-99").unwrap(), (206, "lo".into()));
        assert_eq!(body("bytes = 0 - 0").unwrap(), (206, "h".into()));
        assert!(body("bytes=5-").is_err());
        assert!(body("bytes=3-1").is_err());
        assert!(body("lines=1-2").is_err());
        let response = registry.load(&ranged("bytes=1-3"), Some(1)).unwrap();
        assert_eq!(response.head.status_text, "Partial Content");
        assert!(
            response
                .head
                .headers
                .contains(&("content-range".to_owned(), "bytes 1-3/5".to_owned()))
        );
    }
}

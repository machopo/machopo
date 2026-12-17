//! The network context's cookies as its loads use them (Chromium's
//! `URLRequestHttpJob`'s cookie steps, `AddCookieHeaderAndStart` and
//! `SaveCookiesAndNotifyHeadersComplete`, with its `CookieSettings`): which
//! of the jar's cookies a hop of a request sends, and which `Set-Cookie`s of
//! its response are kept, by the request's trusted params (the browser's),
//! the `SameSite` context and the partition they make, and the cookie
//! policy. The jar's cookies come from the profile's database first: a
//! hop waits for them.

use std::sync::{Arc, Mutex, PoisonError};

use protocol::network::TrustedParams;
use site::{Site, SiteForCookies};
use url::Url;

use super::canonical_cookie::CanonicalCookie;
use super::cookie_constants::CookieSourceType;
use super::cookie_monster::CookieMonster;
use super::cookie_monster::PersistentCookieStore;
use super::cookie_options::{CookieOptions, SameSiteCookieContext};
use super::cookie_partition_key::CookiePartitionKey;
use super::cookie_util::{is_potentially_trustworthy, parse_cookie_expiration_time};
use super::sqlite_persistent_cookie_store::Loaded;
use super::storage_access::{StorageAccessPolicy, StorageAccessStatus};
use super::time::Time;

/// The network context's cookie jar, and its policy. Clones share the jar:
/// the loads are tasks of the network service's one thread, which a lock
/// lets share it (tokio's tasks are `Send`; it is never held across an
/// `await`, so never contended).
#[derive(Clone)]
pub(crate) struct CookieJar {
    monster: Arc<Mutex<CookieMonster>>,
    /// Set once the database's cookies are in the jar (the first wait,
    /// without one); `loading` has them until then.
    loaded: Arc<tokio::sync::OnceCell<()>>,
    loading: Arc<Mutex<Option<Loaded>>>,
    /// Persisted Storage Access grants injected by `browser` (`None` fails
    /// closed, treating every third-party site as ungranted).
    storage_access_policy: Option<Arc<dyn StorageAccessPolicy>>,
}

/// The `SameSite` context of a hop of a request to `url`, of `method`
/// (`cookie_util::ComputeSameSiteContextForRequest`, schemeful, without the
/// redirect chain: `kCookieSameSiteConsidersRedirectChain` is off): strict
/// if `url` is first party to the site for cookies and the initiator is of
/// its site too (or there is none: the browser's own navigation); a main
/// frame's navigation from another site, lax (laxly unsafe for an unsafe
/// method); anything else cross-site.
fn context_for_request(
    url: &Url,
    site_for_cookies: &SiteForCookies,
    trusted: &TrustedParams,
    method: &str,
) -> SameSiteCookieContext {
    if !site_for_cookies.is_first_party(url) {
        return SameSiteCookieContext::CrossSite;
    }
    if same_site_initiator(url, trusted) {
        return SameSiteCookieContext::SameSiteStrict;
    }
    if !trusted.is_main_frame_navigation {
        return SameSiteCookieContext::CrossSite;
    }
    if matches!(method, "GET" | "HEAD" | "OPTIONS" | "TRACE") {
        SameSiteCookieContext::SameSiteLax
    } else {
        SameSiteCookieContext::SameSiteLaxMethodUnsafe
    }
}

/// The `SameSite` context the response of a hop to `url` sets cookies in
/// (`ComputeSameSiteContextForResponse`): a main frame's navigation sets
/// any; else the request's, strict counted as lax (setting any cookie needs
/// lax at most), whatever the method.
fn context_for_response(
    url: &Url,
    site_for_cookies: &SiteForCookies,
    trusted: &TrustedParams,
) -> SameSiteCookieContext {
    if trusted.is_main_frame_navigation && !site_for_cookies.is_null() {
        return SameSiteCookieContext::SameSiteLax;
    }
    match context_for_request(url, site_for_cookies, trusted, "GET") {
        SameSiteCookieContext::SameSiteStrict => SameSiteCookieContext::SameSiteLax,
        context => context,
    }
}

/// Whether the request's initiator is of `url`'s site, scheme too; true
/// without one (`SiteForCookies::FromOrigin(initiator)
/// .IsFirstPartyWithSchemefulMode(url)`). An opaque one is of no site.
fn same_site_initiator(url: &Url, trusted: &TrustedParams) -> bool {
    let Some(initiator) = &trusted.initiator else {
        return true;
    };
    Url::parse(initiator).is_ok_and(|initiator| {
        SiteForCookies::of_site(Site::of(&initiator.origin())).is_first_party(url)
    })
}

/// The `SameSite` context script reads and writes the cookies of `url` in
/// (`ComputeSameSiteContextForScriptGet`, without an initiator, and
/// `ForScriptSet`): strict if `url` is first party to the site for cookies
/// (setting needs lax, which strict is too), else cross-site.
fn context_for_script(url: &Url, site_for_cookies: &SiteForCookies) -> SameSiteCookieContext {
    if site_for_cookies.is_first_party(url) {
        SameSiteCookieContext::SameSiteStrict
    } else {
        SameSiteCookieContext::CrossSite
    }
}

/// A call of script's on the jar (`RestrictedCookieManager`'s, with the
/// script role), from where `trusted` (a document's loader's) says.
pub(crate) enum ScriptCookies {
    /// `document.cookie`'s getter: the cookie string, to `done`.
    Get {
        url: Url,
        trusted: TrustedParams,
        done: Box<dyn FnOnce(String) + Send>,
    },
    /// `document.cookie`'s setter.
    Set {
        url: Url,
        trusted: TrustedParams,
        line: String,
    },
    /// `navigator.cookieEnabled`.
    Enabled {
        url: Url,
        trusted: TrustedParams,
        done: Box<dyn FnOnce(bool) + Send>,
    },
}

/// Which partitions a deletion takes cookies of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartitionFilter {
    /// Unpartitioned and partitioned ones alike.
    Any,
    /// Unpartitioned ones alone.
    Unpartitioned,
    /// Those of this partition alone.
    Of(CookiePartitionKey),
}

/// Which cookies a deletion takes (`network::mojom::CookieDeletionFilter`,
/// as DevTools fills it): those of every given part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieDeletionFilter {
    pub name: Option<String>,
    /// The cookie's domain exactly (`.` and the domain for a domain
    /// cookie).
    pub domain: Option<String>,
    pub path: Option<String>,
    pub partition: PartitionFilter,
}

impl CookieDeletionFilter {
    /// Every cookie (`ClearBrowserCookies`'s empty filter).
    pub fn all() -> Self {
        Self {
            name: None,
            domain: None,
            path: None,
            partition: PartitionFilter::Any,
        }
    }

    fn matches(&self, cookie: &CanonicalCookie) -> bool {
        self.name
            .as_deref()
            .is_none_or(|name| cookie.name() == name)
            && self
                .domain
                .as_deref()
                .is_none_or(|domain| cookie.domain() == domain)
            && self
                .path
                .as_deref()
                .is_none_or(|path| cookie.path() == path)
            && match &self.partition {
                PartitionFilter::Any => true,
                PartitionFilter::Unpartitioned => !cookie.is_partitioned(),
                PartitionFilter::Of(key) => cookie.partition_key() == Some(key),
            }
    }
}

/// A call of the browser's on the jar (`network::mojom::CookieManager`'s,
/// for DevTools and automation): every cookie of any context, `HttpOnly`
/// ones too.
pub(crate) enum CookieManagerCall {
    /// The cookies each of `urls` could get, in the partition of a frame of
    /// it in a top-level frame at `top_frame` (if any) too
    /// (`GetCookieList`, as DevTools' `CookieRetrieverNetworkService`):
    /// each once.
    GetList {
        urls: Vec<Url>,
        top_frame: Option<Url>,
        done: Box<dyn FnOnce(Vec<CanonicalCookie>) + Send>,
    },
    /// Every cookie (`GetAllCookies`).
    GetAll {
        done: Box<dyn FnOnce(Vec<CanonicalCookie>) + Send>,
    },
    /// Sets each, as from its own `https:` URL (`SetCanonicalCookie` from
    /// `cookie_util::SimulatedCookieSource`), in any context: whether each
    /// was.
    Set {
        cookies: Vec<CanonicalCookie>,
        done: Box<dyn FnOnce(Vec<bool>) + Send>,
    },
    /// Deletes those `filter` takes (`DeleteCookies`): how many.
    Delete {
        filter: CookieDeletionFilter,
        done: Box<dyn FnOnce(usize) + Send>,
    },
}

/// A `Set-Cookie` header's value (each byte a character, as a header is
/// read) as the cookie line it carries: its bytes as UTF-8 (Chromium
/// keeps a cookie's bytes, and script reads them as UTF-8), what isn't
/// UTF-8 replaced.
fn from_header_value(value: &str) -> String {
    let bytes: Vec<u8> = value
        .chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A `Cookie` line as the header carries it: its UTF-8 bytes, each a
/// character (a header's value is bytes).
fn header_value(line: &str) -> String {
    line.bytes().map(char::from).collect()
}

/// Whether the cookie policy lets a hop to `url`, first party to
/// `site_for_cookies`, have `cookie` (`CookieSettings::IsCookieAccessible`
/// with third-party cookies blocked): a first party's (schemeless, as
/// Chromium's third-party check is) always; a third party's only if it is
/// partitioned (it goes only with requests of the top-level site it was
/// set in), or if Storage Access is active on this hop (which still keeps
/// `SameSiteCookieContext::CrossSite`, so only `SameSite=None; Secure`
/// unpartitioned cookies are unlocked).
fn accessible(
    cookie: &CanonicalCookie,
    url: &Url,
    site_for_cookies: &SiteForCookies,
    storage_access_active: bool,
) -> bool {
    cookie.is_partitioned()
        || site_for_cookies.is_first_party_schemeless(url)
        || storage_access_active
}

/// The options cookies of a hop are read or written in.
fn options(context: SameSiteCookieContext) -> CookieOptions {
    CookieOptions {
        include_httponly: true,
        same_site_context: context,
    }
}

/// The site of the top-level frame of a hop to `url`: a main frame
/// navigation's, its URL's at each hop (its `IsolationInfo` is redone at a
/// redirect); another request's, the browser's. None if it is opaque.
pub(crate) fn top_frame_site_at(url: &Url, trusted: &TrustedParams) -> Option<Site> {
    let site = if trusted.is_main_frame_navigation {
        Site::of_url(url)
    } else {
        Site::of_url(&Url::parse(trusted.top_frame_site.as_deref()?).ok()?)
    };
    (!site.is_opaque()).then_some(site)
}

/// The site a hop to `url` is first party to: a main frame navigation's,
/// its URL's at each hop (Chromium's `RedirectInfo::new_site_for_cookies`);
/// another request's, the browser's, as it was.
pub(crate) fn site_for_cookies_at(url: &Url, trusted: &TrustedParams) -> SiteForCookies {
    if trusted.is_main_frame_navigation {
        return SiteForCookies::of_site(Site::of_url(url));
    }
    trusted
        .site_for_cookies
        .as_deref()
        .and_then(|site| Url::parse(site).ok())
        .map_or_else(SiteForCookies::null, |site| {
            SiteForCookies::of_site(Site::of_url(&site))
        })
}

/// What a hop's cookies are read and written by, but its `SameSite`
/// context: its site for cookies and its partition.
struct Hop {
    site_for_cookies: SiteForCookies,
    partition_key: Option<CookiePartitionKey>,
}

impl Hop {
    fn new(url: &Url, trusted: &TrustedParams) -> Self {
        let site_for_cookies = site_for_cookies_at(url, trusted);
        let partition_key = CookiePartitionKey::for_request(
            top_frame_site_at(url, trusted).as_ref(),
            &site_for_cookies,
            url,
        );
        Self {
            site_for_cookies,
            partition_key,
        }
    }
}

/// Kind of network hop evaluated for per-document Storage Access activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageAccessHopKind {
    /// HTTP subresource (`fetch`, XHR, images, scripts): requires exact
    /// same-origin initiator `(scheme, host, port)` and same-origin chain.
    Subresource,
    /// Browser-authorized child-frame navigation: `trusted.has_storage_access`
    /// is only set after the browser verifies a same-site initiator and
    /// same-origin target; subsequent redirects still require a same-origin chain.
    Navigate,
    /// WebSocket handshake (`ws:`/`wss:`): matches `(normalized scheme, host)`
    /// across ports because WebSocket servers commonly run on a distinct port
    /// from the document origin while sharing cookies by host.
    WebSocket,
}

impl CookieJar {
    /// A jar: empty, or, given a store, its persistent cookies written to
    /// it and the ones it had loaded in once they come.
    pub(crate) fn new(
        store: Option<(Box<dyn PersistentCookieStore>, Loaded)>,
        storage_access_policy: Option<Arc<dyn StorageAccessPolicy>>,
    ) -> Self {
        let (monster, loading) = match store {
            Some((store, loaded)) => (CookieMonster::with_store(store), Some(loaded)),
            None => (CookieMonster::new(), None),
        };
        Self {
            monster: Arc::new(Mutex::new(monster)),
            loaded: Arc::default(),
            loading: Arc::new(Mutex::new(loading)),
            storage_access_policy,
        }
    }

    /// Computes the per-hop Storage Access status for a request to `url` with
    /// `trusted` params (`None` when first-party, non-trustworthy, or either
    /// `top_frame_site` or `url`'s site is opaque — no
    /// `Sec-Fetch-Storage-Access` header is emitted in those cases).
    ///
    /// Any cross-site prior hop in `url_chain` clears per-document activation
    /// (`trusted.has_storage_access`) so a cross-site redirect bounce cannot
    /// retain `Active` status without an explicit server retry.
    pub(crate) fn storage_access_status(
        &self,
        url: &Url,
        trusted: Option<&TrustedParams>,
        url_chain: &[Url],
        retry_activated: bool,
        hop_kind: StorageAccessHopKind,
    ) -> Option<StorageAccessStatus> {
        let trusted = trusted?;
        if !is_potentially_trustworthy(url) {
            return None;
        }
        let site_for_cookies = site_for_cookies_at(url, trusted);
        if site_for_cookies.is_first_party_schemeless(url) {
            return None;
        }
        let top_site = top_frame_site_at(url, trusted)?;
        let hop_site = Site::of_url(url);
        if hop_site.is_opaque() {
            return None;
        }
        let granted = hop_site == top_site
            || self
                .storage_access_policy
                .as_deref()
                .is_some_and(|policy| policy.is_storage_access_allowed(&hop_site, &top_site));
        if !granted {
            return Some(StorageAccessStatus::None);
        }
        if retry_activated {
            return Some(StorageAccessStatus::Active);
        }
        let target_origin = url.origin();
        let initiator_ok = match hop_kind {
            StorageAccessHopKind::Navigate => true,
            StorageAccessHopKind::Subresource => {
                target_origin.is_tuple()
                    && trusted
                        .initiator
                        .as_deref()
                        .and_then(|raw| Url::parse(raw).ok())
                        .is_some_and(|initiator_url| initiator_url.origin() == target_origin)
            }
            StorageAccessHopKind::WebSocket => {
                let url::Origin::Tuple(target_scheme, target_host, _) = &target_origin else {
                    return Some(StorageAccessStatus::Inactive);
                };
                trusted
                    .initiator
                    .as_deref()
                    .and_then(|raw| Url::parse(raw).ok())
                    .is_some_and(|initiator_url| {
                        matches!(
                            initiator_url.origin(),
                            url::Origin::Tuple(ref s, ref h, _)
                                if s == target_scheme && h == target_host
                        )
                    })
            }
        };
        let chain_same_origin = target_origin.is_tuple()
            && url_chain
                .iter()
                .all(|prior| prior.origin() == target_origin);
        if trusted.has_storage_access && initiator_ok && chain_same_origin {
            Some(StorageAccessStatus::Active)
        } else {
            Some(StorageAccessStatus::Inactive)
        }
    }

    /// Waits for the database's cookies to be in the jar (Chromium's
    /// `CookieMonster` queues a call until its key is loaded; here, until
    /// all are): what a hop does before it reads or writes cookies.
    pub(crate) async fn wait_for_load(&self) {
        self.loaded
            .get_or_init(|| async {
                let loading = self
                    .loading
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                // Taken once: the first to wait loads them, the others
                // wait for it.
                if let Some(loading) = loading {
                    // None if the database thread is gone: nothing loaded.
                    let cookies = loading.await.unwrap_or_default();
                    self.monster().load(cookies);
                }
            })
            .await;
    }

    fn monster(&self) -> std::sync::MutexGuard<'_, CookieMonster> {
        self.monster.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The `Cookie` header's value for a hop of a request to `url`, of
    /// `method`, from where `trusted` says (none for a request without
    /// them: the browser's own, which carry no cookies), if it sends any:
    /// the jar's cookies the context and the partition give it, but those
    /// the policy keeps from it (`AnnotateAndMoveUserBlockedCookies`).
    /// After [`wait_for_load`](Self::wait_for_load).
    pub(crate) fn cookie_header(
        &self,
        url: &Url,
        trusted: Option<&TrustedParams>,
        method: &str,
        url_chain: &[Url],
        retry_activated: bool,
        hop_kind: StorageAccessHopKind,
    ) -> Option<String> {
        let trusted = trusted?;
        let hop = Hop::new(url, trusted);
        let storage_access_active = self
            .storage_access_status(url, Some(trusted), url_chain, retry_activated, hop_kind)
            .is_some_and(StorageAccessStatus::is_active);
        let context = context_for_request(url, &hop.site_for_cookies, trusted, method);
        let cookies = self.monster().get_cookie_list_with_options(
            url,
            &options(context),
            hop.partition_key.as_ref(),
            Time::now(),
        );
        let cookies: Vec<CanonicalCookie> = cookies
            .into_iter()
            .filter(|cookie| accessible(cookie, url, &hop.site_for_cookies, storage_access_active))
            .collect();
        (!cookies.is_empty()).then(|| header_value(&CanonicalCookie::build_cookie_line(&cookies)))
    }

    /// Answers `call` (after [`wait_for_load`](Self::wait_for_load)).
    pub(crate) fn answer_manager(&self, call: CookieManagerCall) {
        let now = Time::now();
        match call {
            CookieManagerCall::GetList {
                urls,
                top_frame,
                done,
            } => {
                let top_site = top_frame
                    .as_ref()
                    .map(Site::of_url)
                    .filter(|site| !site.is_opaque());
                let site_for_cookies = top_site
                    .clone()
                    .map_or_else(SiteForCookies::null, SiteForCookies::of_site);
                let mut cookies: Vec<CanonicalCookie> = Vec::new();
                let mut monster = self.monster();
                for url in &urls {
                    let partition_key =
                        CookiePartitionKey::for_request(top_site.as_ref(), &site_for_cookies, url);
                    for cookie in
                        monster.get_all_inclusive_cookie_list(url, partition_key.as_ref(), now)
                    {
                        if !cookies.iter().any(|kept| kept.is_equivalent(&cookie)) {
                            cookies.push(cookie);
                        }
                    }
                }
                drop(monster);
                done(cookies);
            }
            CookieManagerCall::GetAll { done } => {
                let cookies = self.monster().all_cookies(now);
                done(cookies);
            }
            CookieManagerCall::Set { cookies, done } => {
                let mut monster = self.monster();
                let set = cookies
                    .into_iter()
                    .map(|cookie| {
                        let source = Url::parse(&format!(
                            "https://{}{}",
                            cookie.domain_without_dot(),
                            cookie.path()
                        ));
                        source.is_ok_and(|source| {
                            monster
                                .set_canonical_cookie(
                                    cookie,
                                    &source,
                                    &CookieOptions::make_all_inclusive(),
                                )
                                .is_ok()
                        })
                    })
                    .collect();
                drop(monster);
                done(set);
            }
            CookieManagerCall::Delete { filter, done } => {
                let deleted = self
                    .monster()
                    .delete_matching(|cookie| filter.matches(cookie));
                done(deleted);
            }
        }
    }

    /// Answers `call` (after [`wait_for_load`](Self::wait_for_load)).
    pub(crate) fn answer_script(&self, call: ScriptCookies) {
        match call {
            ScriptCookies::Get { url, trusted, done } => {
                done(self.cookies_for_script(&url, &trusted));
            }
            ScriptCookies::Set { url, trusted, line } => {
                self.set_from_script(&url, &trusted, &line);
            }
            ScriptCookies::Enabled { url, trusted, done } => {
                let site_for_cookies = site_for_cookies_at(&url, &trusted);
                let enabled = site_for_cookies.is_first_party_schemeless(&url)
                    || self
                        .storage_access_status(
                            &url,
                            Some(&trusted),
                            &[],
                            false,
                            StorageAccessHopKind::Subresource,
                        )
                        .is_some_and(StorageAccessStatus::is_active);
                done(enabled);
            }
        }
    }

    /// The cookie string script sees at `url`, from where `trusted` says
    /// (`GetCookiesString`): the jar's cookies of the context and the
    /// partition, but `HttpOnly` ones and those the policy keeps from it.
    fn cookies_for_script(&self, url: &Url, trusted: &TrustedParams) -> String {
        let hop = Hop::new(url, trusted);
        let storage_access_active = self
            .storage_access_status(
                url,
                Some(trusted),
                &[],
                false,
                StorageAccessHopKind::Subresource,
            )
            .is_some_and(StorageAccessStatus::is_active);
        let options = CookieOptions {
            include_httponly: false,
            ..options(context_for_script(url, &hop.site_for_cookies))
        };
        let cookies = self.monster().get_cookie_list_with_options(
            url,
            &options,
            hop.partition_key.as_ref(),
            Time::now(),
        );
        let cookies: Vec<CanonicalCookie> = cookies
            .into_iter()
            .filter(|cookie| accessible(cookie, url, &hop.site_for_cookies, storage_access_active))
            .collect();
        CanonicalCookie::build_cookie_line(&cookies)
    }

    /// Sets `line` as script sets it at `url`, from where `trusted` says
    /// (`SetCookieFromString`): not `HttpOnly`, nor over an `HttpOnly`
    /// one; in the partition, if `Partitioned`; not if the policy keeps it
    /// from script there.
    fn set_from_script(&self, url: &Url, trusted: &TrustedParams, line: &str) {
        let hop = Hop::new(url, trusted);
        let storage_access_active = self
            .storage_access_status(
                url,
                Some(trusted),
                &[],
                false,
                StorageAccessHopKind::Subresource,
            )
            .is_some_and(StorageAccessStatus::is_active);
        let options = CookieOptions {
            include_httponly: false,
            ..options(context_for_script(url, &hop.site_for_cookies))
        };
        let cookie = CanonicalCookie::create(
            url,
            line,
            Time::now(),
            None,
            hop.partition_key.as_ref(),
            CookieSourceType::Script,
        );
        if let Ok(cookie) = cookie
            && accessible(&cookie, url, &hop.site_for_cookies, storage_access_active)
        {
            let _ = self.monster().set_canonical_cookie(cookie, url, &options);
        }
    }

    /// Keeps the cookies the `Set-Cookie` headers of the response of a hop
    /// to `url` set (`headers`: the response's, names lowercase), from
    /// where `trusted` says: none for a request without them, nor those
    /// the policy keeps from it; a `Partitioned` one in the hop's
    /// partition. An `Expires` is moved by how far the response's `Date`
    /// is from now. After [`wait_for_load`](Self::wait_for_load).
    pub(crate) fn set_from_response(
        &self,
        url: &Url,
        trusted: Option<&TrustedParams>,
        headers: &[(String, String)],
        url_chain: &[Url],
        retry_activated: bool,
        hop_kind: StorageAccessHopKind,
    ) {
        let Some(trusted) = trusted else {
            return;
        };
        let hop = Hop::new(url, trusted);
        let storage_access_active = self
            .storage_access_status(url, Some(trusted), url_chain, retry_activated, hop_kind)
            .is_some_and(StorageAccessStatus::is_active);
        let options = options(context_for_response(url, &hop.site_for_cookies, trusted));
        let server_time = headers
            .iter()
            .find(|(name, _)| name == "date")
            .and_then(|(_, date)| parse_cookie_expiration_time(date));
        let now = Time::now();
        let mut monster = self.monster();
        for (_, line) in headers.iter().filter(|(name, _)| name == "set-cookie") {
            let cookie = CanonicalCookie::create(
                url,
                &from_header_value(line),
                now,
                server_time,
                hop.partition_key.as_ref(),
                CookieSourceType::Http,
            );
            if let Ok(cookie) = cookie
                && accessible(&cookie, url, &hop.site_for_cookies, storage_access_active)
            {
                // A cookie the context or the jar refuses is dropped, as
                // Chromium's (it tells DevTools why; machopo doesn't yet).
                let _ = monster.set_canonical_cookie(cookie, url, &options);
            }
        }
    }

    /// Clears cookies for `url`'s registrable domain in response to
    /// `Clear-Site-Data: "cookies"` / `"*"` (W3C Clear-Site-Data §4.2.1,
    /// Chromium's `BrowsingDataRemoverImpl::RemoveImpl` cookie deletion with
    /// CHIPS partition isolation):
    /// - In a first-party context (`site_for_cookies.is_first_party_schemeless(url)`),
    ///   or a third-party context with active Storage Access, deletes every
    ///   unpartitioned cookie under `url`'s registrable domain plus
    ///   partitioned cookies belonging to the hop's partition key.
    /// - In an ungranted third-party context, deletes only partitioned cookies
    ///   belonging to the hop's partition key, leaving unpartitioned
    ///   first-party cookies and other partitions untouched.
    pub(crate) async fn clear_site_data(
        &self,
        url: &Url,
        trusted: &TrustedParams,
        url_chain: &[Url],
        retry_activated: bool,
        hop_kind: StorageAccessHopKind,
    ) {
        self.wait_for_load().await;
        let Some(host) = url.host_str() else {
            return;
        };
        let hop = Hop::new(url, trusted);
        let first_party_or_active = hop.site_for_cookies.is_first_party_schemeless(url)
            || self
                .storage_access_status(url, Some(trusted), url_chain, retry_activated, hop_kind)
                .is_some_and(StorageAccessStatus::is_active);
        let target_key = super::cookie_monster::key(host);
        let partition_key = hop.partition_key.as_ref();
        if !first_party_or_active && partition_key.is_none() {
            return;
        }
        self.monster()
            .delete_matching_for_key(&target_key, |cookie| {
                let in_hop_partition =
                    partition_key.is_some() && cookie.partition_key() == partition_key;
                if first_party_or_active {
                    !cookie.is_partitioned() || in_hop_partition
                } else {
                    in_hop_partition
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Waker};

    use tokio::sync::oneshot;

    use super::*;

    struct NoStore;

    impl PersistentCookieStore for NoStore {
        fn add_cookie(&mut self, _: &CanonicalCookie) {}
        fn update_cookie_access_time(&mut self, _: &CanonicalCookie) {}
        fn delete_cookie(&mut self, _: &CanonicalCookie) {}
    }

    fn first_party() -> TrustedParams {
        TrustedParams {
            site_for_cookies: Some("https://a.example".to_owned()),
            top_frame_site: Some("https://a.example".to_owned()),
            frame_site: Some("https://a.example".to_owned()),
            initiator: Some("https://a.example".to_owned()),
            is_main_frame_navigation: false,
            has_user_activation: false,
            has_storage_access: false,
            embedder_policy: Default::default(),
            referrer: None,
            referrer_policy: Default::default(),
        }
    }

    /// Until the database's cookies are in, a hop waits; then it has them.
    /// The first to wait loads them; later waits are over at once.
    #[test]
    fn a_hop_waits_for_the_databases_cookies() {
        let (send, loaded) = oneshot::channel();
        let jar = CookieJar::new(Some((Box::new(NoStore), loaded)), None);
        let url = Url::parse("https://a.example/").unwrap();
        let mut context = Context::from_waker(Waker::noop());
        let mut waiting = pin!(jar.wait_for_load());
        assert!(waiting.as_mut().poll(&mut context).is_pending());
        let cookie = CanonicalCookie::create(
            &url,
            "a=1; Max-Age=60",
            Time::now(),
            None,
            None,
            CookieSourceType::Http,
        )
        .unwrap();
        send.send(vec![cookie]).unwrap();
        assert!(waiting.as_mut().poll(&mut context).is_ready());
        assert_eq!(
            jar.cookie_header(
                &url,
                Some(&first_party()),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            )
            .as_deref(),
            Some("a=1")
        );
        assert!(pin!(jar.wait_for_load()).poll(&mut context).is_ready());
    }

    /// A main frame's navigation is in the partition of its URL's site at
    /// each hop, whatever site it started at (a redirect's next hop is
    /// another top-level site's): a `Partitioned` cookie it sets goes with
    /// that site's requests.
    #[test]
    fn a_navigations_partition_is_its_hops() {
        let jar = CookieJar::new(None, None);
        let url = Url::parse("https://a.example/").unwrap();
        let from_b = TrustedParams {
            site_for_cookies: Some("https://b.example".to_owned()),
            top_frame_site: Some("https://b.example".to_owned()),
            frame_site: None,
            initiator: None,
            is_main_frame_navigation: true,
            has_user_activation: false,
            has_storage_access: false,
            embedder_policy: Default::default(),
            referrer: None,
            referrer_policy: Default::default(),
        };
        let headers = [(
            "set-cookie".to_owned(),
            "chip=1; Secure; Partitioned".to_owned(),
        )];
        jar.set_from_response(
            &url,
            Some(&from_b),
            &headers,
            &[],
            false,
            StorageAccessHopKind::Navigate,
        );
        assert_eq!(
            jar.cookie_header(
                &url,
                Some(&first_party()),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            )
            .as_deref(),
            Some("chip=1")
        );
    }

    /// Without a database, or once its thread is gone, there is nothing to
    /// wait for.
    #[test]
    fn nothing_to_wait_for_without_a_database() {
        let mut context = Context::from_waker(Waker::noop());
        let jar = CookieJar::new(None, None);
        assert!(pin!(jar.wait_for_load()).poll(&mut context).is_ready());
        let (send, loaded) = oneshot::channel::<Vec<CanonicalCookie>>();
        drop(send);
        let jar = CookieJar::new(Some((Box::new(NoStore), loaded)), None);
        assert!(pin!(jar.wait_for_load()).poll(&mut context).is_ready());
    }

    struct TogglePolicy {
        allowed: std::sync::atomic::AtomicBool,
        embedded: Site,
        top: Site,
    }

    impl StorageAccessPolicy for TogglePolicy {
        fn is_storage_access_allowed(&self, embedded_site: &Site, top_frame_site: &Site) -> bool {
            self.allowed.load(std::sync::atomic::Ordering::Relaxed)
                && embedded_site == &self.embedded
                && top_frame_site == &self.top
        }
    }

    fn third_party_idp(initiator: &str, has_storage_access: bool) -> TrustedParams {
        TrustedParams {
            site_for_cookies: None,
            top_frame_site: Some("https://news.example".to_owned()),
            frame_site: Some("https://idp.example".to_owned()),
            initiator: Some(initiator.to_owned()),
            is_main_frame_navigation: false,
            has_user_activation: false,
            has_storage_access,
            embedder_policy: Default::default(),
            referrer: None,
            referrer_policy: Default::default(),
        }
    }

    #[test]
    fn storage_access_unlocks_only_samesite_none_and_respects_revocation() {
        let idp_url = Url::parse("https://idp.example/api").unwrap();
        let news_url = Url::parse("https://news.example/").unwrap();
        let policy = Arc::new(TogglePolicy {
            allowed: std::sync::atomic::AtomicBool::new(false),
            embedded: Site::of_url(&idp_url),
            top: Site::of_url(&news_url),
        });
        let jar = CookieJar::new(
            None,
            Some(Arc::clone(&policy) as Arc<dyn StorageAccessPolicy>),
        );

        // Seed SameSite=None, SameSite=Lax, and SameSite=Strict unpartitioned cookies
        // on idp.example as first-party.
        let idp_first_party = TrustedParams {
            site_for_cookies: Some("https://idp.example".to_owned()),
            top_frame_site: Some("https://idp.example".to_owned()),
            frame_site: Some("https://idp.example".to_owned()),
            initiator: Some("https://idp.example".to_owned()),
            ..TrustedParams::default()
        };
        jar.set_from_response(
            &idp_url,
            Some(&idp_first_party),
            &[
                (
                    "set-cookie".to_owned(),
                    "none_c=1; Secure; SameSite=None".to_owned(),
                ),
                (
                    "set-cookie".to_owned(),
                    "lax_c=2; Secure; SameSite=Lax".to_owned(),
                ),
                (
                    "set-cookie".to_owned(),
                    "strict_c=3; Secure; SameSite=Strict".to_owned(),
                ),
            ],
            &[],
            false,
            StorageAccessHopKind::Subresource,
        );

        let active_params = third_party_idp("https://idp.example", true);
        let inactive_params = third_party_idp("https://idp.example", false);
        let cross_init_active = third_party_idp("https://news.example", true);
        let same_site_cross_origin_init = third_party_idp("https://sub.idp.example", true);

        // First-party never emits a Storage Access status.
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&idp_first_party),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            None
        );
        // Without a grant: status is None even if has_storage_access is true.
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&active_params),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::None)
        );
        assert_eq!(
            jar.cookie_header(
                &idp_url,
                Some(&active_params),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            None
        );

        // Grant enabled.
        policy
            .allowed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&inactive_params),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Inactive)
        );
        // Cross-site initiator stays Inactive on subresources even when has_storage_access is true.
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&cross_init_active),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Inactive)
        );
        // Same-site cross-origin initiator stays Inactive on subresources, but
        // is Active on browser-authorized child iframe navigations.
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&same_site_cross_origin_init),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Inactive)
        );
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&same_site_cross_origin_init),
                &[],
                false,
                StorageAccessHopKind::Navigate
            ),
            Some(StorageAccessStatus::Active)
        );
        // WebSocket handshakes on another port of the same host inherit active Storage Access.
        let idp_ws_port = Url::parse("https://idp.example:8889/echo").unwrap();
        assert_eq!(
            jar.storage_access_status(
                &idp_ws_port,
                Some(&active_params),
                &[],
                false,
                StorageAccessHopKind::WebSocket
            ),
            Some(StorageAccessStatus::Active)
        );
        assert_eq!(
            jar.storage_access_status(
                &idp_ws_port,
                Some(&same_site_cross_origin_init),
                &[],
                false,
                StorageAccessHopKind::WebSocket
            ),
            Some(StorageAccessStatus::Inactive)
        );
        // Cross-site redirect hop in url_chain downgrades Active to Inactive.
        let evil = Url::parse("https://evil.example/bounce").unwrap();
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&active_params),
                &[evil],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Inactive)
        );
        // Cross-origin same-site redirect hop downgrades Active to Inactive
        // (per-document Storage Access activation is origin-scoped).
        let sub_idp = Url::parse("https://sub.idp.example/step").unwrap();
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&active_params),
                &[sub_idp],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Inactive)
        );
        // Same-origin redirect chain stays Active.
        let same_origin_step = Url::parse("https://idp.example/step").unwrap();
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&active_params),
                &[same_origin_step],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Active)
        );
        // Retry upgrades Inactive to Active for this hop.
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&inactive_params),
                &[],
                true,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Active)
        );
        // Only SameSite=None; Secure is sent; Lax and Strict remain blocked.
        assert_eq!(
            jar.cookie_header(
                &idp_url,
                Some(&active_params),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            )
            .as_deref(),
            Some("none_c=1")
        );
        assert_eq!(
            jar.cookie_header(
                &idp_url,
                Some(&inactive_params),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            None
        );
        // Script access (`document.cookie` and `navigator.cookieEnabled`).
        assert_eq!(jar.cookies_for_script(&idp_url, &active_params), "none_c=1");
        assert_eq!(jar.cookies_for_script(&idp_url, &inactive_params), "");
        jar.set_from_script(&idp_url, &active_params, "from_js=9; Secure; SameSite=None");
        jar.set_from_script(
            &idp_url,
            &active_params,
            "blocked_lax=8; Secure; SameSite=Lax",
        );
        let js_cookies = jar.cookies_for_script(&idp_url, &active_params);
        assert!(js_cookies.contains("from_js=9"), "{js_cookies}");
        assert!(!js_cookies.contains("blocked_lax=8"), "{js_cookies}");

        let enabled_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let slot = Arc::clone(&enabled_active);
        jar.answer_script(ScriptCookies::Enabled {
            url: idp_url.clone(),
            trusted: active_params.clone(),
            done: Box::new(move |v| slot.store(v, std::sync::atomic::Ordering::Relaxed)),
        });
        assert!(enabled_active.load(std::sync::atomic::Ordering::Relaxed));

        // Immediate revocation takes effect without waiting for document reload.
        policy
            .allowed
            .store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            jar.storage_access_status(
                &idp_url,
                Some(&active_params),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::None)
        );
        assert_eq!(
            jar.cookie_header(
                &idp_url,
                Some(&active_params),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            None
        );
        let enabled_after_revoke = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let slot = Arc::clone(&enabled_after_revoke);
        jar.answer_script(ScriptCookies::Enabled {
            url: idp_url.clone(),
            trusted: active_params.clone(),
            done: Box::new(move |v| slot.store(v, std::sync::atomic::Ordering::Relaxed)),
        });
        assert!(!enabled_after_revoke.load(std::sync::atomic::Ordering::Relaxed));

        // Non-trustworthy remote HTTP never gets a Storage Access status.
        let insecure = Url::parse("http://idp.example/api").unwrap();
        assert_eq!(
            jar.storage_access_status(
                &insecure,
                Some(&active_params),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            None
        );
    }

    #[test]
    fn clear_site_data_with_active_storage_access_clears_unpartitioned_cookies() {
        let idp_url = Url::parse("https://idp.example/logout").unwrap();
        let news_url = Url::parse("https://news.example/").unwrap();
        let policy = Arc::new(TogglePolicy {
            allowed: std::sync::atomic::AtomicBool::new(true),
            embedded: Site::of_url(&idp_url),
            top: Site::of_url(&news_url),
        });
        let jar = CookieJar::new(None, Some(policy));
        let idp_fp = TrustedParams {
            site_for_cookies: Some("https://idp.example".to_owned()),
            top_frame_site: Some("https://idp.example".to_owned()),
            frame_site: Some("https://idp.example".to_owned()),
            initiator: Some("https://idp.example".to_owned()),
            ..TrustedParams::default()
        };
        jar.set_from_response(
            &idp_url,
            Some(&idp_fp),
            &[(
                "set-cookie".to_owned(),
                "sid=1; Secure; SameSite=None".to_owned(),
            )],
            &[],
            false,
            StorageAccessHopKind::Subresource,
        );

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        // Inactive third-party clear must NOT clear unpartitioned cookies.
        let inactive = third_party_idp("https://idp.example", false);
        rt.block_on(jar.clear_site_data(
            &idp_url,
            &inactive,
            &[],
            false,
            StorageAccessHopKind::Subresource,
        ));
        assert_eq!(
            jar.cookie_header(
                &idp_url,
                Some(&idp_fp),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            )
            .as_deref(),
            Some("sid=1")
        );

        // Active third-party clear DOES clear unpartitioned cookies.
        let active = third_party_idp("https://idp.example", true);
        rt.block_on(jar.clear_site_data(
            &idp_url,
            &active,
            &[],
            false,
            StorageAccessHopKind::Subresource,
        ));
        assert_eq!(
            jar.cookie_header(
                &idp_url,
                Some(&idp_fp),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            None
        );
    }

    #[test]
    fn aba_nested_frame_is_inactive_until_activated_without_persisted_grant() {
        // A -> B -> A: site_for_cookies is null, top_frame_site == hop_site, no persisted grant.
        let jar = CookieJar::new(None, None);
        let a_url = Url::parse("https://a.example/frame").unwrap();
        let a_fp = TrustedParams {
            site_for_cookies: Some("https://a.example".to_owned()),
            top_frame_site: Some("https://a.example".to_owned()),
            frame_site: Some("https://a.example".to_owned()),
            initiator: Some("https://a.example".to_owned()),
            ..TrustedParams::default()
        };
        jar.set_from_response(
            &a_url,
            Some(&a_fp),
            &[
                (
                    "set-cookie".to_owned(),
                    "none_c=1; Secure; SameSite=None".to_owned(),
                ),
                (
                    "set-cookie".to_owned(),
                    "lax_c=2; Secure; SameSite=Lax".to_owned(),
                ),
            ],
            &[],
            false,
            StorageAccessHopKind::Subresource,
        );

        let aba_inactive = TrustedParams {
            site_for_cookies: None,
            top_frame_site: Some("https://a.example".to_owned()),
            frame_site: Some("https://a.example".to_owned()),
            initiator: Some("https://a.example".to_owned()),
            has_storage_access: false,
            ..TrustedParams::default()
        };
        assert_eq!(
            jar.storage_access_status(
                &a_url,
                Some(&aba_inactive),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Inactive)
        );
        assert_eq!(
            jar.cookie_header(
                &a_url,
                Some(&aba_inactive),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            None
        );

        let aba_active = TrustedParams {
            has_storage_access: true,
            ..aba_inactive
        };
        assert_eq!(
            jar.storage_access_status(
                &a_url,
                Some(&aba_active),
                &[],
                false,
                StorageAccessHopKind::Subresource
            ),
            Some(StorageAccessStatus::Active)
        );
        assert_eq!(
            jar.cookie_header(
                &a_url,
                Some(&aba_active),
                "GET",
                &[],
                false,
                StorageAccessHopKind::Subresource
            )
            .as_deref(),
            Some("none_c=1")
        );
    }
}

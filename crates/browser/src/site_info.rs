//! Which site a renderer holds, whether a main frame's navigation commits
//! in the renderer the tab has or in a new one, and which renderer a
//! subframe's document goes in: a frame of another site than its parent's
//! is in a renderer of its site's own (Chromium's `SiteInfo`, the part of
//! `RenderFrameHostManager::ShouldSwapBrowsingInstancesForNavigation` a
//! main frame needs, and its process lock).

use site::Site;

use crate::frame_tree::CommittedOrigin;

/// The site (or origin, when origin-keyed) a document is of, for which
/// renderer it goes in (Chromium's `SiteInfo`): a renderer holds one site's
/// (or one origin's) documents alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SiteInfo {
    /// A web page's: the scheme and registrable domain of its URL's origin
    /// (`site::Site`), optionally narrowed to a single tuple `origin` for
    /// origin-keyed process isolation (Chromium's `is_origin_keyed_`). One of
    /// an opaque origin (a `data:` URL, a `blob:null/…` one, one that doesn't
    /// parse) has `origin: None` and is the same as no other, itself not
    /// either once it is made again.
    Web {
        site: Site,
        origin: Option<url::Origin>,
        /// Its browsing instance is cross-origin isolated (Chromium's
        /// `WebExposedIsolationInfo`, in its `SiteInfo` and process lock):
        /// the top-level origin of the isolated group, none for one that
        /// isn't. A renderer holds isolated documents of one such group, or
        /// documents that aren't isolated, never both.
        isolation: Option<url::Origin>,
    },
    /// Every `file:` URL's, as one (Chromium's `SiteInfo` gives them the
    /// one site `file:`): a renderer that may read local files may ask the
    /// browser for any, so two in two renderers keep nothing apart.
    File,
    /// A page of the browser's own (`about:` but `about:blank`): each by
    /// its name, as Chrome's WebUI is by its `chrome://` host.
    BuiltIn(String),
}

impl SiteInfo {
    /// An origin-keyed web `SiteInfo` for `origin` (when `origin` is a tuple
    /// origin; an opaque origin is already unique by its opaque `Site`).
    pub(crate) fn for_origin(origin: url::Origin) -> Self {
        let site = Site::of(&origin);
        let origin = origin.is_tuple().then_some(origin);
        Self::Web {
            site,
            origin,
            isolation: None,
        }
    }

    /// Narrows or widens a web `SiteInfo`'s origin lock while keeping its
    /// `site` and `isolation`: `Some(tuple)` for an origin-keyed process
    /// (`Origin-Agent-Cluster: ?1`), `None` for a site-keyed process. Non-web
    /// sites and opaque origins leave `self` unchanged.
    pub(crate) fn with_origin(self, origin: Option<url::Origin>) -> Self {
        match self {
            Self::Web {
                site, isolation, ..
            } => Self::Web {
                site,
                origin: origin.filter(url::Origin::is_tuple),
                isolation,
            },
            other => other,
        }
    }

    /// Whether `self` and `other` are of the same site and cross-origin
    /// isolation group, ignoring origin-keyed process narrowing (`origin`):
    /// used for browser-initiated cross-site browsing-instance swaps
    /// (`kSecuritySwap`, Chromium's `IsSameSite`), so same-site navigations to
    /// or from an `Origin-Agent-Cluster: ?1` origin stay in the same browsing
    /// instance.
    pub(crate) fn is_same_site(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Web {
                    site: a,
                    isolation: iso_a,
                    ..
                },
                Self::Web {
                    site: b,
                    isolation: iso_b,
                    ..
                },
            ) => a == b && iso_a == iso_b,
            (Self::File, Self::File) => true,
            (Self::BuiltIn(a), Self::BuiltIn(b)) => a == b,
            _ => false,
        }
    }

    /// Whose its documents are, for a person to read.
    pub(crate) fn name(&self) -> String {
        match self {
            Self::Web {
                origin: Some(origin),
                ..
            } => origin.ascii_serialization(),
            Self::Web { site, .. } => site.serialize(),
            Self::File => "file:".to_owned(),
            Self::BuiltIn(path) => format!("about:{path}"),
        }
    }

    /// The same site, in a browsing instance of `isolation` (its isolated
    /// group's top-level origin; none for one that isn't): a web page's
    /// alone, a local file and a page of the browser's own are never
    /// cross-origin isolated.
    pub(crate) fn isolated(self, isolation: Option<url::Origin>) -> Self {
        match self {
            Self::Web { site, origin, .. } => Self::Web {
                site,
                origin,
                isolation,
            },
            other => other,
        }
    }

    /// The isolated group it is of (its top-level origin), none for one
    /// that isn't: a local file's and a page of the browser's own are of
    /// none.
    pub(crate) fn isolation(&self) -> Option<&url::Origin> {
        match self {
            Self::Web { isolation, .. } => isolation.as_ref(),
            Self::File | Self::BuiltIn(_) => None,
        }
    }

    /// Whether this is a web site keyed to an opaque origin (such as a `data:`
    /// URL, `blob:null/...`, or a top-level document sandboxed without
    /// `allow-same-origin`).
    pub(crate) fn is_opaque_web(&self) -> bool {
        matches!(self, Self::Web { site, .. } if site.is_opaque())
    }

    /// The site of a main-frame document at `url`, committed with `origin`:
    /// whose its content is (Chromium's `SiteInfo`, an `about:blank`'s by its
    /// origin, as `GetPossiblyOverriddenOriginFromUrl` has it). An
    /// `about:blank` of its initiator's origin is that origin's site (a local
    /// file's, the local files'); one of an opaque origin is empty, no one's,
    /// and has none: it goes in whatever renderer the tab has. A non-`about:`
    /// non-error document whose `sandboxed_origin` is set (`SandboxFlags::ORIGIN`)
    /// gets a dedicated opaque web site so it never shares a process lock with
    /// unsandboxed documents of its URL's site. An error page passes
    /// `sandboxed_origin = false` and stays at its URL's site: its content is
    /// the browser's.
    pub(crate) fn of_document(
        url: &str,
        origin: &CommittedOrigin,
        sandboxed_origin: bool,
    ) -> Option<Self> {
        if crate::loader::about_path(url) == Some("blank") {
            return match &origin.origin {
                tuple @ url::Origin::Tuple(..) => Some(Self::Web {
                    site: Site::of(tuple),
                    origin: None,

                    isolation: None,
                }),
                url::Origin::Opaque(_) => origin.local.then_some(Self::File),
            };
        }
        if sandboxed_origin && crate::loader::about_path(url).is_none() {
            return Some(Self::for_origin(origin.origin.clone()));
        }
        Self::of_url(url)
    }

    /// The site of a child-frame document at `url`, committed with `origin`
    /// (Chromium's `ShouldAssignSiteForURL` for subframes):
    ///
    /// - `about:srcdoc` stays in its parent's `SiteInstance` (`None`).
    /// - `about:blank` follows its committed origin (initial: parent's;
    ///   explicit navigation: initiator's; opaque: stays in place).
    /// - `data:` and opaque `blob:null/…` stay in their parent/initiator's
    ///   `SiteInstance` (`None`) rather than spawning a process per inline
    ///   data iframe.
    /// - Non-opaque `http:`/`https:`/`blob:https://…`/`file:`, error pages,
    ///   and cross-site sandboxed iframes follow their URL's site.
    pub(crate) fn of_subframe(url: &str, origin: &CommittedOrigin) -> Option<Self> {
        if let Some(path) = crate::loader::about_path(url) {
            return match path {
                "blank" => Self::of_document(url, origin, false),
                "srcdoc" => None,
                _ => Some(Self::BuiltIn(path.to_owned())),
            };
        }
        let Ok(parsed) = url::Url::parse(url) else {
            return None;
        };
        if parsed.scheme() == "file" {
            return Some(Self::File);
        }
        let url_origin = parsed.origin();
        if !url_origin.is_tuple() {
            return None;
        }
        Some(Self::Web {
            site: Site::of(&url_origin),
            origin: None,

            isolation: None,
        })
    }

    /// The site of a document at `url` (`about:blank` aside, which goes by
    /// its origin).
    fn of_url(url: &str) -> Option<Self> {
        if let Some(path) = crate::loader::about_path(url) {
            return (path != "blank").then(|| Self::BuiltIn(path.to_owned()));
        }
        let Ok(parsed) = url::Url::parse(url) else {
            return Some(Self::Web {
                site: Site::of(&url::Origin::new_opaque()),
                origin: None,

                isolation: None,
            });
        };
        if parsed.scheme() == "file" {
            return Some(Self::File);
        }
        Some(Self::Web {
            site: Site::of_url(&parsed),
            origin: None,

            isolation: None,
        })
    }
}

/// Whether a renderer locked to `lock` (none yet: the one a tab was made
/// with, which takes the first site it is given) takes a document of `site`
/// (`SiteInfo::of_document` / `SiteInfo::of_subframe`): one of no site, or of
/// its own. One it doesn't goes in a new renderer, and is a bad message where
/// it comes anyway: whether to swap and the lock's check are the one
/// comparison, so the browser never sends a document where it would refuse it.
pub(crate) fn admits(lock: Option<&SiteInfo>, site: Option<&SiteInfo>) -> bool {
    match (lock, site) {
        (Some(lock), Some(site)) => lock == site,
        _ => true,
    }
}

/// Whether a renderer locked to `lock` may access data (subresource loader,
/// cookies, storage area, same-process popup) for a frame whose own document
/// origin is `origin` (Chromium's
/// `ChildProcessSecurityPolicyImpl::CanAccessDataForOrigin`).
///
/// - An opaque origin is allowed in any renderer (no cookies; storage is
///   partitioned under that unique opaque nonce).
/// - A tuple origin requires a web lock whose site matches `Site::of(origin)`;
///   if the lock is origin-keyed (`origin: Some(locked)`), the exact tuple
///   origin must also match.
pub(crate) fn allows_origin(lock: Option<&SiteInfo>, origin: &url::Origin) -> bool {
    if !origin.is_tuple() {
        return true;
    }
    let requested_site = Site::of(origin);
    match lock {
        Some(SiteInfo::Web {
            site,
            origin: locked_origin,
            ..
        }) if !site.is_opaque() && *site == requested_site => {
            locked_origin.as_ref().is_none_or(|locked| locked == origin)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(url: &str) -> CommittedOrigin {
        CommittedOrigin {
            origin: url::Url::parse(url).unwrap().origin(),
            local: url.starts_with("file:"),
        }
    }

    /// The site of a document at `url`, of its URL's origin.
    fn site(url: &str) -> Option<SiteInfo> {
        SiteInfo::of_document(url, &origin(url), false)
    }

    /// Whether a renderer locked to `from`'s site takes a document at `to`.
    fn takes(from: &str, to: &str) -> bool {
        admits(site(from).as_ref(), site(to).as_ref())
    }

    #[test]
    fn another_site_is_another_renderers_and_the_same_site_stays() {
        assert!(!takes("https://a.example/", "https://b.example/"));
        assert!(takes("https://a.example/x", "https://a.example/y"));
        assert!(takes(
            "https://www.a.example/",
            "https://shop.a.example:8443/"
        ));
        // The scheme is the site's: http to https is another.
        assert!(!takes("http://a.example/", "https://a.example/"));
        assert!(!takes("https://127.0.0.1/", "https://127.0.0.2/"));
    }

    #[test]
    fn a_renderer_with_no_site_yet_takes_the_first() {
        assert!(admits(None, site("https://a.example/").as_ref()));
        assert!(admits(None, site("data:text/html,x").as_ref()));
    }

    /// An `about:blank` is of the origin it commits with: its initiator's
    /// site's renderer takes it, another's doesn't; an opaque one, no
    /// one's, any takes, and it leaves the renderer as it was.
    #[test]
    fn about_blank_is_its_origins() {
        let blank = |of: &str| SiteInfo::of_document("about:blank#x", &origin(of), false);
        assert_eq!(blank("https://c.example/"), site("https://c.example/"));
        assert_eq!(blank("file:///a/x.html"), Some(SiteInfo::File));
        assert_eq!(
            SiteInfo::of_document("about:blank", &CommittedOrigin::opaque(), false),
            None
        );
        assert_eq!(
            SiteInfo::of_document("about:blank", &CommittedOrigin::opaque(), true),
            None
        );
        let a = site("https://a.example/");
        assert!(admits(a.as_ref(), blank("https://www.a.example/").as_ref()));
        assert!(!admits(a.as_ref(), blank("https://c.example/").as_ref()));
        assert!(admits(a.as_ref(), None));
        assert!(admits(site("about:demo").as_ref(), None));
    }

    #[test]
    fn every_page_of_the_browsers_is_a_site_of_its_own() {
        assert!(!takes("https://a.example/", "about:demo"));
        assert!(!takes("about:demo", "https://a.example/"));
        assert!(!takes("about:demo", "about:other"));
        assert!(takes("about:demo", "about:demo?x"));
    }

    #[test]
    fn every_local_file_is_one_site() {
        assert!(takes("file:///a/x.html", "file:///b/y.html"));
        assert!(!takes("file:///a/x.html", "https://a.example/"));
        assert!(!takes("https://a.example/", "file:///a/x.html"));
    }

    /// A URL of an opaque origin is a site of its own each time it is
    /// worked out (a history entry keeps the one it committed as); a blob
    /// URL is its origin's.
    #[test]
    fn an_opaque_origins_url_is_the_same_site_as_none() {
        assert!(!takes("https://a.example/", "data:text/html,x"));
        assert!(!takes("data:text/html,x", "data:text/html,x"));
        let data = site("data:text/html,x");
        assert!(admits(data.as_ref(), data.as_ref()), "the same one");
        assert!(!takes("https://a.example/", "blob:null/0"));
        assert!(takes("https://a.example/", "blob:https://a.example/0"));
        assert!(!takes("https://a.example/", "blob:https://b.example/0"));
    }

    /// An error page is of where it failed to go; a sandboxed opaque top-level
    /// document gets a unique opaque web site distinct from its URL's site.
    #[test]
    fn an_error_page_is_its_urls() {
        let error = SiteInfo::of_document("https://b.example/x", &CommittedOrigin::opaque(), false);
        assert_eq!(error, site("https://b.example/"));
        assert!(!error.as_ref().unwrap().is_opaque_web());

        let sandboxed_1 =
            SiteInfo::of_document("https://b.example/x", &CommittedOrigin::opaque(), true).unwrap();
        let sandboxed_2 =
            SiteInfo::of_document("https://b.example/x", &CommittedOrigin::opaque(), true).unwrap();
        assert!(sandboxed_1.is_opaque_web());
        assert_ne!(Some(&sandboxed_1), site("https://b.example/").as_ref());
        assert_ne!(sandboxed_1, sandboxed_2);
        assert!(!admits(
            site("https://b.example/").as_ref(),
            Some(&sandboxed_1)
        ));
        assert!(!allows_origin(
            Some(&sandboxed_1),
            &url::Url::parse("https://b.example/").unwrap().origin()
        ));
        // Built-in `about:` pages keep their `BuiltIn` site even if flagged.
        assert_eq!(
            SiteInfo::of_document("about:demo", &CommittedOrigin::opaque(), true),
            Some(SiteInfo::BuiltIn("demo".to_owned()))
        );
    }

    /// A cross-origin isolated group's site is another than the same site
    /// not isolated, or of another group (another top-level origin): a
    /// renderer locked to one admits none of the others'. A local file and
    /// a page of the browser's own are never isolated.
    #[test]
    fn isolation_is_part_of_the_site() {
        let a = url::Url::parse("https://a.example/").unwrap().origin();
        let b = url::Url::parse("https://b.example/").unwrap().origin();
        let site = SiteInfo::of_url("https://a.example/x").unwrap();
        let isolated = site.clone().isolated(Some(a.clone()));
        assert_eq!(isolated.isolation(), Some(&a));
        assert!(admits(Some(&isolated), Some(&isolated.clone())));
        assert!(!admits(Some(&isolated), Some(&site)));
        assert!(!admits(Some(&site), Some(&isolated)));
        assert!(!admits(
            Some(&isolated),
            Some(&site.clone().isolated(Some(b)))
        ));
        assert_eq!(SiteInfo::File.isolated(Some(a.clone())), SiteInfo::File);
        assert_eq!(SiteInfo::File.isolation(), None);
    }

    #[test]
    fn allows_origin_enforces_frame_site_and_optional_origin_keying() {
        let a_origin = url::Url::parse("https://a.example/p").unwrap().origin();
        let sub_origin = url::Url::parse("https://sub.a.example:8443/")
            .unwrap()
            .origin();
        let http_origin = url::Url::parse("http://a.example/").unwrap().origin();
        let b_origin = url::Url::parse("https://b.example/").unwrap().origin();
        let opaque = url::Origin::new_opaque();

        let site_a = site("https://a.example/");
        let origin_sub = Some(SiteInfo::for_origin(sub_origin.clone()));
        let opaque_lock = site("data:,");

        // Opaque origins are admitted by any lock (including unlocked).
        for lock in [
            None,
            site_a.as_ref(),
            origin_sub.as_ref(),
            Some(&SiteInfo::File),
            site("about:demo").as_ref(),
            opaque_lock.as_ref(),
        ] {
            assert!(allows_origin(lock, &opaque), "{lock:?}");
        }

        // Site-keyed lock admits same-site tuple origins (including subdomains/ports)
        // and rejects unlocked, other-scheme, other-site, File, BuiltIn, and opaque locks.
        assert!(allows_origin(site_a.as_ref(), &a_origin));
        assert!(allows_origin(site_a.as_ref(), &sub_origin));
        assert!(!allows_origin(site_a.as_ref(), &http_origin));
        assert!(!allows_origin(site_a.as_ref(), &b_origin));
        for lock in [
            None,
            site("https://b.example/").as_ref(),
            site("http://a.example/").as_ref(),
            Some(&SiteInfo::File),
            site("about:demo").as_ref(),
            opaque_lock.as_ref(),
        ] {
            assert!(!allows_origin(lock, &a_origin), "{lock:?}");
        }

        // Origin-keyed lock admits only the exact tuple origin, not same-site siblings.
        assert!(allows_origin(origin_sub.as_ref(), &sub_origin));
        assert!(!allows_origin(origin_sub.as_ref(), &a_origin));
        assert!(!allows_origin(
            origin_sub.as_ref(),
            &url::Url::parse("https://sub.a.example/").unwrap().origin()
        ));
        assert!(!admits(site_a.as_ref(), origin_sub.as_ref()));
        assert!(admits(origin_sub.as_ref(), origin_sub.as_ref()));

        // Opaque `for_origin` produces an opaque web lock that admits no tuple origin.
        let opaque_for_origin = SiteInfo::for_origin(url::Origin::new_opaque());
        assert!(!allows_origin(Some(&opaque_for_origin), &a_origin));
    }

    #[test]
    fn subframe_site_assignment_follows_chromium_rules() {
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        let opaque = CommittedOrigin::opaque();

        // `about:srcdoc` stays in parent's process.
        assert_eq!(SiteInfo::of_subframe("about:srcdoc", &a), None);
        assert_eq!(SiteInfo::of_subframe("about:srcdoc", &opaque), None);

        // `about:blank` follows its committed origin (initial: parent; explicit: initiator).
        assert_eq!(
            SiteInfo::of_subframe("about:blank", &a),
            site("https://a.example/")
        );
        assert_eq!(
            SiteInfo::of_subframe("about:blank", &b),
            site("https://b.example/")
        );
        assert_eq!(
            SiteInfo::of_subframe("about:blank", &origin("file:///a.html")),
            Some(SiteInfo::File)
        );
        assert_eq!(SiteInfo::of_subframe("about:blank", &opaque), None);

        // `data:` and opaque `blob:null/...` stay in parent/initiator process.
        assert_eq!(SiteInfo::of_subframe("data:text/html,hi", &opaque), None);
        assert_eq!(SiteInfo::of_subframe("blob:null/0", &opaque), None);
        assert_eq!(SiteInfo::of_subframe("not a url", &opaque), None);

        // Tuple-origin web URLs, blob URLs with tuple origin, error pages, sandboxed
        // cross-site iframes, file:, and built-in pages follow their URL's site.
        assert_eq!(
            SiteInfo::of_subframe("https://b.example/frame", &b),
            site("https://b.example/")
        );
        assert_eq!(
            SiteInfo::of_subframe("blob:https://b.example/0", &b),
            site("https://b.example/")
        );
        // Error page or sandboxed iframe (opaque committed origin, cross-site URL).
        assert_eq!(
            SiteInfo::of_subframe("https://b.example/blocked", &opaque),
            site("https://b.example/")
        );
        assert_eq!(
            SiteInfo::of_subframe("file:///tmp/x.html", &origin("file:///tmp/x.html")),
            Some(SiteInfo::File)
        );
        assert_eq!(
            SiteInfo::of_subframe("about:demo", &opaque),
            Some(SiteInfo::BuiltIn("demo".to_owned()))
        );
    }

    #[test]
    fn is_same_site_ignores_origin_narrowing_but_keeps_site_and_isolation() {
        let a_origin = url::Url::parse("https://a.example.com/").unwrap().origin();
        let b_origin = url::Url::parse("https://b.example.com/").unwrap().origin();
        let other_origin = url::Url::parse("https://other.test/").unwrap().origin();

        let site_keyed = site("https://a.example.com/").unwrap();
        let a_keyed = SiteInfo::for_origin(a_origin.clone());
        let b_keyed = SiteInfo::for_origin(b_origin.clone());
        let other = site("https://other.test/").unwrap();

        assert!(site_keyed.is_same_site(&a_keyed));
        assert!(a_keyed.is_same_site(&site_keyed));
        assert!(a_keyed.is_same_site(&b_keyed));
        assert!(!a_keyed.is_same_site(&other));
        assert!(!a_keyed.is_same_site(&SiteInfo::File));
        assert!(SiteInfo::File.is_same_site(&SiteInfo::File));
        assert!(
            SiteInfo::BuiltIn("demo".to_owned())
                .is_same_site(&SiteInfo::BuiltIn("demo".to_owned()))
        );
        assert!(
            !SiteInfo::BuiltIn("demo".to_owned())
                .is_same_site(&SiteInfo::BuiltIn("other".to_owned()))
        );

        let a_iso = a_keyed.clone().isolated(Some(a_origin.clone()));
        let b_iso = b_keyed.clone().isolated(Some(a_origin.clone()));
        let other_iso = a_keyed.clone().isolated(Some(other_origin));
        assert!(a_iso.is_same_site(&b_iso));
        assert!(!a_iso.is_same_site(&a_keyed));
        assert!(!a_iso.is_same_site(&other_iso));
    }

    #[test]
    fn with_origin_narrows_widens_and_ignores_opaque_or_non_web() {
        let a_origin = url::Url::parse("https://a.example/").unwrap().origin();
        let iso = Some(a_origin.clone());
        let base = site("https://a.example/").unwrap().isolated(iso.clone());

        let narrowed = base.clone().with_origin(Some(a_origin.clone()));
        assert_eq!(narrowed, SiteInfo::for_origin(a_origin).isolated(iso));

        let widened = narrowed.clone().with_origin(None);
        assert_eq!(widened, base);

        let opaque_ignored = narrowed.with_origin(Some(url::Origin::new_opaque()));
        assert_eq!(opaque_ignored, base);

        assert_eq!(
            SiteInfo::File.with_origin(Some(
                url::Url::parse("https://a.example/").unwrap().origin()
            )),
            SiteInfo::File
        );
        assert_eq!(
            SiteInfo::BuiltIn("demo".to_owned()).with_origin(Some(
                url::Url::parse("https://a.example/").unwrap().origin()
            )),
            SiteInfo::BuiltIn("demo".to_owned())
        );
    }
}

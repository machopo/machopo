//! A `url()` (Blink's `CSSUrlData`): as written, which it serializes as,
//! and resolved against the base URL of where it was parsed, which it
//! computes to: a linked sheet's own URL, or the document's base URL when
//! a `<style>`, a `style` attribute, a presentation attribute or CSSOM's
//! text was parsed. The base URL changing later doesn't change it, as in
//! Chrome.

use std::sync::Arc;

use computed_style::ImageUrl;
use site::ReferrerPolicy;

/// What the `url()`s of where they were parsed resolve against, and who
/// they are fetched for (Blink's `CSSParserContext`'s base URL and
/// referrer): a linked sheet's own URL for both; the document's base URL
/// and the document's URL for a `<style>`, a `style` attribute, a
/// presentation attribute or CSSOM's text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UrlContext {
    pub base: url::Url,
    /// Without its fragment: what DevTools names as having asked for an
    /// image (its request's initiator).
    pub referrer: Arc<str>,
    /// Stylesheet referrer policy (`Default` = inherit document policy;
    /// non-default = resolved policy of an external HTTP(S) stylesheet).
    pub referrer_policy: ReferrerPolicy,
    /// Whether script may read the sheet (`CSSParserContext::
    /// IsOriginClean`): not one of another origin that CORS didn't allow,
    /// whose requests the page isn't told of.
    pub origin_clean: bool,
    /// The name of the encoding the sheet was decoded in, which the sheets
    /// it imports are if they declare none (`CSSParserContext::Charset`);
    /// `None` for its document's.
    pub charset: Option<&'static str>,
}

impl UrlContext {
    /// `base`, for `referrer`'s `url()`s (its fragment dropped).
    pub fn new(base: url::Url, referrer: &str) -> Self {
        let referrer = referrer.split('#').next().unwrap_or_default();
        Self {
            base,
            referrer: referrer.into(),
            referrer_policy: ReferrerPolicy::Default,
            origin_clean: true,
            charset: None,
        }
    }

    /// Attaches a stylesheet `ReferrerPolicy` (`Default` = inherit document policy).
    pub fn with_referrer_policy(mut self, referrer_policy: ReferrerPolicy) -> Self {
        self.referrer_policy = referrer_policy;
        self
    }

    /// Says whether script may read the sheet.
    pub fn with_origin_clean(mut self, origin_clean: bool) -> Self {
        self.origin_clean = origin_clean;
        self
    }

    /// Says which encoding the sheet was decoded in.
    pub fn with_charset(mut self, charset: &'static str) -> Self {
        self.charset = Some(charset);
        self
    }

    /// A linked sheet's, at `url`.
    pub fn of_sheet(url: url::Url) -> Self {
        let referrer = url.as_str().to_owned();
        Self::new(url, &referrer)
    }
}

/// Stored behind an `Arc` so `CssUrlData` is a single pointer (8 bytes)
/// inside `Value` and cloning shares all three strings with one refcount.
#[derive(Debug, Clone, PartialEq)]
struct CssUrlDataInner {
    specified: Arc<str>,
    /// `None` until resolved, and if it doesn't resolve.
    absolute: Option<Arc<str>>,
    /// Who it is fetched for, once resolved (`UrlContext::referrer`).
    referrer: Option<Arc<str>>,
    /// Stylesheet referrer policy copied from `UrlContext::referrer_policy`.
    referrer_policy: ReferrerPolicy,
    /// `UrlContext::origin_clean`, once resolved.
    origin_clean: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssUrlData {
    inner: Arc<CssUrlDataInner>,
}

impl CssUrlData {
    /// As parsed: not resolved yet.
    pub(crate) fn new(specified: &str) -> Self {
        Self {
            inner: Arc::new(CssUrlDataInner {
                specified: specified.into(),
                absolute: None,
                referrer: None,
                referrer_policy: ReferrerPolicy::Default,
                origin_clean: true,
            }),
        }
    }

    pub fn specified(&self) -> &Arc<str> {
        &self.inner.specified
    }

    /// Resolved absolute URL when resolution succeeded against a `UrlContext`.
    pub fn absolute(&self) -> Option<&Arc<str>> {
        self.inner.absolute.as_ref()
    }

    /// Resolves it in `context`, unless it was already.
    pub(crate) fn resolve(&mut self, context: &UrlContext) {
        if self.inner.absolute.is_none() {
            let inner = Arc::make_mut(&mut self.inner);
            inner.absolute = context
                .base
                .join(&inner.specified)
                .ok()
                .map(|url| url.as_str().into());
            inner.referrer = Some(context.referrer.clone());
            inner.referrer_policy = context.referrer_policy;
            inner.origin_clean = context.origin_clean;
        }
    }

    /// Who it is fetched for, if it was resolved.
    pub fn referrer(&self) -> Option<&Arc<str>> {
        self.inner.referrer.as_ref()
    }

    /// Referrer policy from the resolving `UrlContext` (`Default` = inherit).
    pub fn referrer_policy(&self) -> ReferrerPolicy {
        self.inner.referrer_policy
    }

    /// Whether script may read the sheet it is in (`UrlContext::
    /// origin_clean`).
    pub fn origin_clean(&self) -> bool {
        self.inner.origin_clean
    }

    /// It as a style's image, at `url` ([`Self::computed`], or one it is
    /// serialized as).
    pub(crate) fn image_at(&self, url: Arc<str>) -> ImageUrl {
        let inner = &*self.inner;
        ImageUrl::new(
            url,
            inner.referrer.clone(),
            inner.referrer_policy,
            inner.origin_clean,
        )
    }

    pub(crate) fn is_resolved(&self) -> bool {
        self.inner.absolute.is_some()
    }

    /// What it computes to: the URL it resolved to; as written if it was
    /// parsed with no base URL or doesn't resolve, which the renderer then
    /// fails to load.
    pub fn computed(&self) -> Arc<str> {
        self.inner
            .absolute
            .as_ref()
            .unwrap_or(&self.inner.specified)
            .clone()
    }

    /// A fragment alone: an element of the same document, which stays as
    /// written (Blink's `CSSUrlData::IsLocal`).
    pub(crate) fn is_local(&self) -> bool {
        self.inner.specified.starts_with('#')
    }

    /// Itself as if not resolved yet, for comparing what was written.
    pub(crate) fn as_written(&self) -> Self {
        Self::new(&self.inner.specified)
    }
}

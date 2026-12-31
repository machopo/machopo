//! The images styles show by URL, and where layout and paint find them.
//!
//! A style is worked out on workers, which only write the URL
//! ([`ImageUrl`]). Then the main thread asks for the images of those that
//! are shown and sets what each URL is ([`ImageUrl::set_image`]), and later
//! what became of it ([`StyleImage::settle`]). Each is written once, so the
//! styles stay shared without a lock.

use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use gfx::Image;

/// A `url()` image a document's styles show, one for each URL (Blink's
/// `StyleFetchedImage`, which has the `ImageResourceContent`): loading till
/// it is settled.
#[derive(Debug, Default)]
pub struct StyleImage(OnceLock<Option<Image>>);

impl StyleImage {
    /// It loaded, or won't be there: it failed to load or decode, or
    /// wasn't let to. The first of these is what it stays: another load of
    /// the URL is another document's.
    pub fn settle(&self, image: Option<Image>) {
        self.0.get_or_init(|| image);
    }

    pub fn is_loading(&self) -> bool {
        self.0.get().is_none()
    }

    /// The image, once it loaded.
    pub fn loaded(&self) -> Option<&Image> {
        self.0.get()?.as_ref()
    }

    /// Whether it won't be there.
    pub fn failed(&self) -> bool {
        matches!(self.0.get(), Some(None))
    }
}

/// A `url()` image (Blink's `StyleFetchedImage`'s `CSSImageValue`). Two of
/// one URL are the same image, whoever they are for. One allocation, which
/// the styles that share a declaration's value share, and so what is set
/// of it.
#[derive(Debug, Clone)]
pub struct ImageUrl(Arc<ImageUrlData>);

#[derive(Debug)]
pub struct ImageUrlData {
    /// Resolved against the stylesheet's (or the document's) base URL, as
    /// written if it didn't resolve.
    pub url: Arc<str>,
    /// Who it is fetched for: the referrer of where it was parsed (the
    /// stylesheet's URL, or the document's), which DevTools names as the
    /// request's initiator.
    pub referrer: Option<Arc<str>>,
    /// Referrer policy from the originating `UrlContext` (`Default` = inherit
    /// the document's policy; non-default = external stylesheet's effective
    /// policy).
    pub referrer_policy: site::ReferrerPolicy,
    /// Whether script may read the stylesheet it is in, which its request
    /// is told of to the page by.
    pub origin_clean: bool,
    /// The document's image for the URL, once the host asked for it. No
    /// part of the value: a style's image isn't a change of style.
    image: OnceLock<Arc<StyleImage>>,
}

impl ImageUrl {
    pub fn new(
        url: Arc<str>,
        referrer: Option<Arc<str>>,
        referrer_policy: site::ReferrerPolicy,
        origin_clean: bool,
    ) -> Self {
        Self(Arc::new(ImageUrlData {
            url,
            referrer,
            referrer_policy,
            origin_clean,
            image: OnceLock::new(),
        }))
    }

    /// Whether it is an element of the document it is in: a fragment alone,
    /// which a mask keeps as written.
    pub fn is_local_reference(&self) -> bool {
        self.url.starts_with('#')
    }

    /// The image it is, once it was asked for: `None` for a style that
    /// isn't shown.
    pub fn image(&self) -> Option<&Arc<StyleImage>> {
        self.image.get()
    }

    /// Makes `image` the one it is, for the styles that share it: the main
    /// thread's, once the styles are worked out. A style is one document's,
    /// so there is one image to set.
    pub fn set_image(&self, image: &Arc<StyleImage>) {
        self.image.get_or_init(|| image.clone());
    }

    /// The image, once it loaded.
    pub fn loaded(&self) -> Option<&Image> {
        self.image()?.loaded()
    }

    /// Whether it was asked for and won't be there.
    pub fn failed(&self) -> bool {
        self.image().is_some_and(|image| image.failed())
    }
}

impl Deref for ImageUrl {
    type Target = ImageUrlData;

    fn deref(&self) -> &ImageUrlData {
        &self.0
    }
}

impl PartialEq for ImageUrl {
    fn eq(&self, other: &Self) -> bool {
        // A `data:` URL may be long.
        Arc::ptr_eq(&self.0, &other.0) || crate::arc_eq(&self.url, &other.url)
    }
}

impl From<&str> for ImageUrl {
    /// `url`, for no one in particular.
    fn from(url: &str) -> Self {
        Self::new(url.into(), None, site::ReferrerPolicy::Default, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_what_it_was_settled_as_first() {
        let url = ImageUrl::from("a.png");
        assert!(url.image().is_none() && !url.failed());
        // A copy of the value is the same image, one made anew isn't, though
        // the two are equal.
        let (copy, other) = (url.clone(), ImageUrl::from("a.png"));
        assert_eq!(url, other);
        let image = Arc::new(StyleImage::default());
        url.set_image(&image);
        assert!(copy.image().is_some_and(|image| image.is_loading()));
        assert!(other.image().is_none());
        assert!(copy.loaded().is_none() && !copy.failed());

        let size = gfx::Size::new(3, 2);
        let raster = Image::Raster(gfx::ImageData::new(&b"x"[..]), size);
        image.settle(Some(raster));
        image.settle(None);
        assert!(!image.is_loading() && !copy.failed());
        assert_eq!(copy.loaded().map(Image::size), Some(size));

        let refused = StyleImage::default();
        refused.settle(None);
        assert!(refused.failed() && !refused.is_loading() && refused.loaded().is_none());
    }
}

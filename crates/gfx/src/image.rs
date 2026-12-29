//! An image file that was loaded, as the DOM's list of available images,
//! an `<img>` and a style know it (Blink's `Image`, through
//! `ImageResourceContent`).

use std::sync::{Arc, Weak};

use crate::svg::SvgNaturalSize;
use crate::{ImageData, Size};

/// A file raster decodes and its natural size, or an SVG image the host
/// made of one (Blink's `SVGImage`), held, with its natural dimensions.
#[derive(Debug, Clone)]
pub enum Image {
    Raster(ImageData, Size),
    Svg(SvgImageRef, SvgNaturalSize),
}

impl Image {
    /// Its natural size, as `naturalWidth` and `naturalHeight` say it (an
    /// SVG image's, `SvgNaturalSize::dom_size`).
    pub fn size(&self) -> Size {
        self.size_given().0
    }

    /// Its natural size, and which of its dimensions the image gave (an
    /// SVG image's may be the default object size's), which a density
    /// corrects.
    pub fn size_given(&self) -> (Size, [bool; 2]) {
        match self {
            Self::Raster(_, size) => (*size, [true; 2]),
            Self::Svg(_, natural) => natural.dom_size(),
        }
    }
}

/// An SVG image the host made (`Image::Svg`), by the number layout and
/// paint ask the host for it by, held: the host keeps the image while one
/// of these (or a clone) is, as Blink's `ImageResourceContent` keeps its
/// `SVGImage` while the memory cache's users, an `<img>`'s loader or a
/// style's image hold it. An `Arc`: an `<img>`'s requests are an
/// `External`, which the GC's sweeping worker drops; the count changes
/// only as a holder takes the image or lets it go.
#[derive(Debug, Clone)]
pub struct SvgImageRef(Arc<u64>);

impl SvgImageRef {
    /// The image the host numbered `id`, held.
    pub fn new(id: u64) -> Self {
        Self(Arc::new(id))
    }

    /// Its number.
    pub fn id(&self) -> u64 {
        *self.0
    }

    /// What tells the host whether the image is held still, itself
    /// holding nothing.
    pub fn watch(&self) -> SvgImageWatch {
        SvgImageWatch(Arc::downgrade(&self.0))
    }
}

/// Whether an SVG image is held still (`SvgImageRef::watch`).
#[derive(Debug)]
pub struct SvgImageWatch(Weak<u64>);

impl SvgImageWatch {
    pub fn is_held(&self) -> bool {
        self.0.strong_count() > 0
    }
}

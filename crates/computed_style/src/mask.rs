//! The `mask-*` longhands (css-masking 1), computed: the lists as declared,
//! and one layer of them (Blink's `FillLayer` of type `kMask`).

use std::sync::Arc;

use crate::{
    BackgroundAttachment, BackgroundBox, BackgroundClip, BackgroundImage, BackgroundLayer,
    BackgroundRepeat, BackgroundSize, BlendMode, ComputedStyle, ImageUrl, PositionComponent,
};

/// `mask-origin`, and what `mask-clip` is unless it is `no-clip` or `text`:
/// a `<coord-box>`, kept as declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordBox {
    BorderBox,
    PaddingBox,
    ContentBox,
    FillBox,
    StrokeBox,
    ViewBox,
}

impl CoordBox {
    /// The box it is of an element that CSS lays out (css-masking 1: SVG's
    /// boxes are the content box or the border box there).
    pub fn css_box(self) -> BackgroundBox {
        match self {
            Self::BorderBox | Self::StrokeBox | Self::ViewBox => BackgroundBox::BorderBox,
            Self::PaddingBox => BackgroundBox::PaddingBox,
            Self::ContentBox | Self::FillBox => BackgroundBox::ContentBox,
        }
    }
}

/// `mask-clip`: a box, all the element paints, or the text in it (only of
/// `-webkit-mask-clip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskClip {
    Box(CoordBox),
    NoClip,
    Text,
}

/// `mask-composite`, how a layer is put on those below it: the first four;
/// the others are `-webkit-mask-composite`'s, which are kept as written
/// (Blink's `CompositingOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositingOperator {
    Add,
    Subtract,
    Intersect,
    Exclude,
    Clear,
    Copy,
    SourceOver,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    DestinationAtop,
    Xor,
    PlusLighter,
}

/// `mask-mode`: which of an image's values are the mask's. An image that
/// isn't an SVG `<mask>` is its alpha to `match-source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskMode {
    MatchSource,
    Alpha,
    Luminance,
}

/// The `mask-*` longhands' lists, each as declared (at least one item):
/// there are as many layers as images, the other lists repeated or cut to
/// match, as `background`'s are.
#[derive(Debug, Clone, PartialEq)]
pub struct Masks {
    pub image: Arc<[BackgroundImage]>,
    pub position_x: Arc<[PositionComponent]>,
    pub position_y: Arc<[PositionComponent]>,
    pub size: Arc<[BackgroundSize]>,
    pub repeat: Arc<[(BackgroundRepeat, BackgroundRepeat)]>,
    pub origin: Arc<[CoordBox]>,
    pub clip: Arc<[MaskClip]>,
    pub composite: Arc<[CompositingOperator]>,
    pub mode: Arc<[MaskMode]>,
}

impl Masks {
    pub fn initial() -> Self {
        Self {
            image: Arc::new([BackgroundImage::None]),
            position_x: Arc::new([PositionComponent::START]),
            position_y: Arc::new([PositionComponent::START]),
            size: Arc::new([BackgroundSize::AUTO]),
            repeat: Arc::new([(BackgroundRepeat::Repeat, BackgroundRepeat::Repeat)]),
            origin: Arc::new([CoordBox::BorderBox]),
            clip: Arc::new([MaskClip::Box(CoordBox::BorderBox)]),
            composite: Arc::new([CompositingOperator::Add]),
            mode: Arc::new([MaskMode::MatchSource]),
        }
    }
}

/// One mask layer, the longhands' values for it put together.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskLayer {
    /// What places and tiles its image, as a background layer's. Its clip
    /// is the border box while [`Self::no_clip`] is set.
    pub fill: BackgroundLayer,
    /// `no-clip`: it goes on over all the element paints.
    pub no_clip: bool,
    pub composite: CompositingOperator,
    pub mode: MaskMode,
}

/// Whether `image` masks anything: neither `none` nor a reference into the
/// document, whose `<mask>` nothing draws yet, which would hide the
/// element.
fn masks(image: &BackgroundImage) -> bool {
    match image {
        BackgroundImage::None => false,
        BackgroundImage::Url(url) => !url.is_local_reference(),
        BackgroundImage::Gradient(_) | BackgroundImage::Set(_) => true,
    }
}

impl ComputedStyle {
    /// The `mask-*` longhands' lists, to set one: this style's own copy.
    pub fn masks_mut(&mut self) -> &mut Masks {
        Arc::make_mut(&mut self.rare_mut().masks)
    }

    /// Whether it has a mask (Blink's `ComputedStyle::HasMask`): what the
    /// element and its descendants paint is a group, shown where the mask
    /// is.
    pub fn has_mask(&self) -> bool {
        self.rare.masks.image.iter().any(masks)
    }

    /// The URLs of its mask's images at `device_scale_factor`, as
    /// [`Self::painted_image_urls`] has the others'.
    pub fn mask_image_urls(&self, device_scale_factor: f32) -> impl Iterator<Item = &ImageUrl> {
        let images = self.rare.masks.image.iter().filter(|image| masks(image));
        images.filter_map(move |image| image.shown_url(device_scale_factor))
    }

    /// Whether an image of its mask hasn't come yet, nor failed (Blink's
    /// `FillLayer::AnyImageIsLoading`): nothing of the element shows till
    /// then, not even what the other layers would let through.
    pub fn mask_is_loading(&self, device_scale_factor: f32) -> bool {
        self.mask_image_urls(device_scale_factor)
            .any(|url| url.loaded().is_none() && !url.failed())
    }

    /// Whether it has a mask of which nothing can be drawn: each image of it
    /// failed.
    pub fn mask_has_failed(&self, device_scale_factor: f32) -> bool {
        let failed = |image: &BackgroundImage| {
            let url = image.shown_url(device_scale_factor);
            url.is_some_and(ImageUrl::failed)
        };
        let mut images = self.rare.masks.image.iter().filter(|image| masks(image));
        self.has_mask() && images.all(failed)
    }

    /// The mask layers, top first: one per `mask-image`. One with no image
    /// is there too (its image `None`), for the layer over it isn't the
    /// bottom one then.
    pub fn mask_layers(&self) -> Vec<MaskLayer> {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "each mask list has an item at least"
        )]
        fn nth<T: Clone>(list: &[T], i: usize) -> T {
            list[i % list.len()].clone()
        }
        let lists = &*self.rare.masks;
        lists
            .image
            .iter()
            .enumerate()
            .map(|(i, image)| {
                let clip = nth(&lists.clip, i);
                MaskLayer {
                    fill: BackgroundLayer {
                        image: if masks(image) {
                            image.clone()
                        } else {
                            BackgroundImage::None
                        },
                        position_x: nth(&lists.position_x, i),
                        position_y: nth(&lists.position_y, i),
                        size: nth(&lists.size, i),
                        repeat: nth(&lists.repeat, i),
                        attachment: BackgroundAttachment::Scroll,
                        clip: match clip {
                            MaskClip::Box(clip) => BackgroundClip::Box(clip.css_box()),
                            MaskClip::NoClip => BackgroundClip::Box(BackgroundBox::BorderBox),
                            MaskClip::Text => BackgroundClip::Text,
                        },
                        origin: nth(&lists.origin, i).css_box(),
                        blend_mode: BlendMode::Normal,
                    },
                    no_clip: clip == MaskClip::NoClip,
                    composite: nth(&lists.composite, i),
                    mode: nth(&lists.mode, i),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(images: &[BackgroundImage]) -> ComputedStyle {
        let mut style = ComputedStyle::initial();
        style.masks_mut().image = images.into();
        style
    }

    #[test]
    fn a_reference_into_the_document_masks_nothing() {
        let local = BackgroundImage::Url("#mask".into());
        let image = BackgroundImage::Url("https://a.test/#mask".into());
        assert!(!ComputedStyle::initial().has_mask());
        assert!(!masked(&[BackgroundImage::None, local.clone()]).has_mask());
        let style = masked(&[local, image.clone()]);
        assert!(style.has_mask() && style.is_stacking_context());
        let urls = style.mask_image_urls(1.0).map(|url| &*url.url);
        assert_eq!(urls.collect::<Vec<_>>(), ["https://a.test/#mask"]);
        let layers = style.mask_layers();
        assert_eq!(layers.len(), 2, "the one that masks nothing is a layer");
        assert_eq!(layers[0].fill.image, BackgroundImage::None);
        assert_eq!(layers[1].fill.image, image);
    }

    #[test]
    fn a_layer_takes_each_list_in_turn() {
        let image = BackgroundImage::Url("https://a.test/a.png".into());
        let mut style = masked(&[image.clone(), image.clone(), image]);
        let masks = style.masks_mut();
        masks.composite = [CompositingOperator::Exclude, CompositingOperator::Add].into();
        masks.clip = [
            MaskClip::NoClip,
            MaskClip::Text,
            MaskClip::Box(CoordBox::FillBox),
        ]
        .into();
        masks.origin = [CoordBox::ViewBox, CoordBox::FillBox].into();
        masks.mode = [MaskMode::Luminance].into();
        let layers = style.mask_layers();
        let of = |f: fn(&MaskLayer) -> String| layers.iter().map(f).collect::<Vec<_>>();
        assert_eq!(
            of(|l| format!("{:?}", l.composite)),
            ["Exclude", "Add", "Exclude"]
        );
        assert_eq!(
            of(|l| format!("{:?} {}", l.fill.clip, l.no_clip)),
            ["Box(BorderBox) true", "Text false", "Box(ContentBox) false"]
        );
        assert_eq!(
            of(|l| format!("{:?}", l.fill.origin)),
            ["BorderBox", "ContentBox", "BorderBox"]
        );
        assert!(layers.iter().all(|l| l.mode == MaskMode::Luminance));
    }

    #[test]
    fn svg_boxes_are_css_ones() {
        for (value, used) in [
            (CoordBox::BorderBox, BackgroundBox::BorderBox),
            (CoordBox::StrokeBox, BackgroundBox::BorderBox),
            (CoordBox::ViewBox, BackgroundBox::BorderBox),
            (CoordBox::PaddingBox, BackgroundBox::PaddingBox),
            (CoordBox::ContentBox, BackgroundBox::ContentBox),
            (CoordBox::FillBox, BackgroundBox::ContentBox),
        ] {
            assert_eq!(value.css_box(), used, "{value:?}");
        }
    }
}

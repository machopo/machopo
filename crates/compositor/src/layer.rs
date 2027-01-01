use std::any::Any;
use std::sync::Arc;

use base::AtomicSequenceNumber;
use compositor_paint::DisplayItemList;

use gfx::{Color, PointF, RectF, Size, SizeF, VideoRotation};
use protocol::viz::{Presenter, SurfaceRange, VideoStreamId};

use crate::{ClientSharedImage, ClipNodeId, EffectNodeId, TransformNodeId};

/// `cc::Layer` id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayerId(pub u32);

impl LayerId {
    /// An id no other layer in the process has had (cc's
    /// `g_next_layer_id`): a layer of another document is never taken for
    /// one of this one's.
    pub fn next() -> Self {
        static IDS: AtomicSequenceNumber<u32> = AtomicSequenceNumber::<u32>::starting_at(1);
        Self(IDS.get_next())
    }
}

/// `cc::PictureLayer`: a layer whose content is a recorded display list.
///
/// Main-thread side. The display list is shared (`Arc`) with the impl side on
/// commit instead of copied, like `cc::RecordingSource` handing its
/// `DisplayItemList` to the `RasterSource`.
#[derive(Debug, Clone)]
pub struct PictureLayer {
    pub id: LayerId,
    /// Layer size in CSS pixels.
    pub bounds: SizeF,
    pub display_list: Arc<DisplayItemList>,
    /// When true, tiles are cleared to `background_color` before raster and
    /// blending can be skipped.
    pub contents_opaque: bool,
    pub background_color: Color,
    /// What this display list changed of the last one the layer had, in the
    /// layer's space, CSS px (cc's `PictureLayer` invalidation, from
    /// `SetNeedsDisplayRect`): only the tiles these touch are rastered
    /// again. `None`: all of it (`SetNeedsDisplay`), as for a new layer.
    /// Only read when the display list is a new one.
    pub invalidation: Option<Arc<[RectF]>>,
    /// Where the layer is: its nodes in the host's property trees.
    pub properties: LayerProperties,
}

/// A layer of the document, in paint order with the others (`cc::Layer`'s
/// kinds that paint or the browser UI makes).
#[derive(Debug, Clone)]
pub enum Layer {
    Picture(PictureLayer),
    Surface(SurfaceLayer),
    Texture(TextureLayer),
    Video(VideoLayer),
}

impl Layer {
    pub fn id(&self) -> LayerId {
        match self {
            Self::Picture(layer) => layer.id,
            Self::Surface(layer) => layer.id,
            Self::Texture(layer) => layer.id,
            Self::Video(layer) => layer.id,
        }
    }

    pub fn bounds(&self) -> SizeF {
        match self {
            Self::Picture(layer) => layer.bounds,
            Self::Surface(layer) => layer.bounds,
            Self::Texture(layer) => layer.bounds,
            Self::Video(layer) => layer.bounds,
        }
    }

    pub fn properties(&self) -> LayerProperties {
        match self {
            Self::Picture(layer) => layer.properties,
            Self::Surface(layer) => layer.properties,
            Self::Texture(layer) => layer.properties,
            Self::Video(layer) => layer.properties,
        }
    }

    /// The picture layer it is, if it is one.
    pub fn as_picture(&self) -> Option<&PictureLayer> {
        match self {
            Self::Picture(layer) => Some(layer),
            Self::Surface(_) | Self::Texture(_) | Self::Video(_) => None,
        }
    }
}

impl From<PictureLayer> for Layer {
    fn from(layer: PictureLayer) -> Self {
        Self::Picture(layer)
    }
}

impl From<SurfaceLayer> for Layer {
    fn from(layer: SurfaceLayer) -> Self {
        Self::Surface(layer)
    }
}

impl From<TextureLayer> for Layer {
    fn from(layer: TextureLayer) -> Self {
        Self::Texture(layer)
    }
}

impl From<VideoLayer> for Layer {
    fn from(layer: VideoLayer) -> Self {
        Self::Video(layer)
    }
}

/// A layer's place in the property trees (cc's transform, clip and effect
/// tree indices on a `Layer`), and where in its transform node's space its
/// content's top left corner is. The default is the document's origin,
/// unclipped, in no group.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LayerProperties {
    pub transform: TransformNodeId,
    pub clip: ClipNodeId,
    /// The innermost effect it is drawn in; those in it are painted into
    /// its display list.
    pub effect: EffectNodeId,
    pub origin: PointF,
    /// Whether the layer is fixed to the viewport (`position: fixed`): it is
    /// drawn where it is however far the viewport is scrolled, so the impl
    /// side puts the scroll offset back into its origin. `cc` says the same
    /// with a transform node above the viewport's scroll.
    pub fixed: bool,
    /// How its quads are combined with what is under them in its pass:
    /// a mask layer's keep only what it covers (cc's `Layer::blend_mode`,
    /// `SkBlendMode::kDstIn` for Blink's synthesized clip's mask layer).
    pub blend_mode: protocol::viz::BlendMode,
}

/// `cc::SurfaceLayer`: shows another client's surface, as the browser's
/// compositor shows a tab's or a parent page embeds an out-of-process
/// `<iframe>`. Draws as one `SurfaceDrawQuad` in paint order with the other
/// layers; Viz puts the surface's own quads there.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceLayer {
    pub id: LayerId,
    /// Layer size in CSS px.
    pub bounds: SizeF,
    /// Acceptable embedded surface range (`start` fallback through `end`
    /// primary target, `cc::SurfaceLayer::surface_range`).
    pub surface_range: SurfaceRange,
    /// Activation deadline in `BeginFrame` ticks to wait for
    /// `surface_range.end` before Viz forces activation (`None` or `Some(0)`
    /// omits `surface_range.end` from `activation_dependencies`).
    pub deadline_in_frames: Option<u32>,
    /// Shown until some surface in `surface_range` has an active frame.
    pub background_color: Color,
    /// Where the layer is: its nodes in the host's property trees.
    pub properties: LayerProperties,
    /// Whether pointer/wheel hit testing may enter this child surface (false
    /// for `pointer-events: none` or inside a `pointer-events: none` local
    /// iframe).
    pub hit_testable: bool,
    /// Whether hit testing over this surface must ask the parent renderer for
    /// an exact hit test (rounded / `clip-path` / non-axis-aligned clip, or a
    /// hittable overlay painted after the surface).
    pub hit_test_ask: bool,
}

/// A picture that another than the compositor draws (cc's `TextureLayer`): a
/// canvas' that WebGL draws on, or a 2D one's that the GPU process draws. Nothing is
/// drawn while it has none.
#[derive(Debug, Clone, PartialEq)]
pub struct TextureLayer {
    pub id: LayerId,
    /// Layer size in CSS px, which its picture fills, whatever its size.
    pub bounds: SizeF,
    /// What it shows, which is given it apart from the rest
    /// ([`LayerTreeHost::set_texture`](crate::LayerTreeHost::set_texture)): there is
    /// another without anything painted.
    pub texture: Option<Texture>,
    /// Whether an image is scaled to the layer without anything between its pixels
    /// (`image-rendering: pixelated`; cc's `SetNearestNeighbor`).
    pub nearest_neighbor: bool,
    /// Where the layer is: its nodes in the host's property trees.
    pub properties: LayerProperties,
}

/// What a [`TextureLayer`] shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Texture {
    /// This picture. Its image goes with the last that has it.
    Image {
        image: ClientSharedImage,
        size: Size,
    },
    /// Whatever was presented there last, as Viz draws: another picture takes no commit and
    /// no frame, as a video's doesn't.
    Presented(PresentedTexture),
}

/// A canvas that is shown past its page.
#[derive(Clone)]
pub struct PresentedTexture {
    /// What a frame names it by.
    pub by: Presenter,
    /// What is presented stays while anybody has this: till a frame is drawn that doesn't
    /// show it.
    pub held: Arc<dyn Any + Send + Sync>,
}

impl PartialEq for PresentedTexture {
    fn eq(&self, other: &Self) -> bool {
        self.by == other.by
    }
}

impl std::fmt::Debug for PresentedTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PresentedTexture").field(&self.by).finish()
    }
}

/// A video's place on the page (cc's `VideoLayer`, before Chromium's videos
/// had frame sinks of their own). Draws as one quad naming its stream, where
/// Viz puts the picture the video is at: another picture takes no commit and
/// no frame. Nothing is drawn while it has none: what shows then is in the
/// layers under it.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoLayer {
    pub id: LayerId,
    /// Layer size in CSS px, which its picture fills, whatever its size.
    pub bounds: SizeF,
    /// The video of this compositor's ([`crate::VideoStream::id`]).
    pub stream: VideoStreamId,
    /// How its pictures, as they are, are turned to fill `bounds`.
    pub rotation: VideoRotation,
    /// Where the layer is: its nodes in the host's property trees.
    pub properties: LayerProperties,
}

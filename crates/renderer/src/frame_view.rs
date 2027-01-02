//! The DOM's `FrameView` (`blink::LocalFrameView`): a document of the
//! new DOM and the lifecycle output built from it, brought up to date a
//! frame at a time. Its style is `style`'s, its box tree `layout`'s
//! from the DOM (`BoxTree::build`); from the fragments down,
//! `paint` pre-paints and paints, and `compositing` makes the compositor's
//! layers.
//!
//! It is the frame's layout as script reaches it too (`Frame`, a
//! `dom_api::FrameLayout`): the engine holds it, with the thread's
//! token and text, and lends it to each operation; the renderer borrows it
//! back for a frame.
//!
//! It draws the focused text control's selection and caret (blinking,
//! while the page has the focus), or else the document's selection and
//! its caret in the focused editing host (`selection`), and the
//! images of its backgrounds, which it asks the DOM's list of available
//! images for as style finds them (an `<img>`'s is its element's, which
//! layout reads). Its child frames' views are its `children`, laid out at
//! their iframes' content boxes and painted with it.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base::memory::{self, Part};
use compositor::{
    CompositorScrollDelta, DocumentId, ElementId, Layer, LayerId, PresentedTexture, ScrollKey,
    ScrollNode, SharedImages, SmoothScrollCommand, SmoothScrollOp, SmoothScrollTarget, Texture,
};
use computed_style::ImageUrl;
use dom::{Cx, Dom, LocalToken, NodeId, NodeRef, NodeRoot, PresentedBy};
use gfx::{
    ElementBox, PointF, RectF, ScrollBehaviorOption, SizeF, SvgGeometry, SvgTextChar, Viewport,
};
use layout::svg_dom::SvgElement;
use layout::{BoxFragment, BoxTree, TextContext};
use paint::PrePaint;
use protocol::LocalFrameToken;
use protocol::gpu_raster::PresentedCanvasId;
use protocol::viz::Presenter;

use crate::canvas_raster::CanvasOf;
use crate::compositing::{self, ShownVideo};
use crate::scroll::{self, ScrollState};
use crate::style_images::StyleImages;
use crate::svg_image::SvgImage;
use crate::webgl::WebGlOfThread;

thread_local! {
    /// The renderer's next document id: each renderer's thread its own, so
    /// that the documents its frames show are numbered apart as they are
    /// made, by the render thread (a navigation's) or in the engine's call
    /// (an iframe's, `child_frame_created`), without sharing anything. A
    /// `RefCell`: a `SequenceNumber` hands out the next by `&mut`, and no
    /// borrow of it outlives `next_document_id`.
    static NEXT_DOCUMENT_ID: RefCell<base::SequenceNumber<u64>> =
        const { RefCell::new(base::SequenceNumber::starting_at(1)) };
}

/// An id for a document this renderer shows (a navigation's, an iframe's):
/// never one given before.
pub(crate) fn next_document_id() -> DocumentId {
    DocumentId(NEXT_DOCUMENT_ID.with_borrow_mut(base::SequenceNumber::get_next))
}

pub(crate) struct FrameView {
    document: NodeRoot,
    /// Its document's id.
    document_node: NodeId,
    document_id: DocumentId,
    /// A child frame's iframe (in its parent's document), and its browsing
    /// context; none for the top-level frame's view.
    owner: Option<(NodeId, dom_api::FrameId)>,
    /// A child frame whose iframe's `scrolling` keeps the user from
    /// scrolling it (as its iframe was when it was last laid out).
    scrolling_off: bool,
    /// Given another viewport while blocked: laid out again once it isn't.
    needs_layout: bool,
    /// The child frames' views, as their iframes are in its document: laid
    /// out at their iframes' content boxes after it, pre-painted and
    /// painted with it.
    children: Vec<FrameView>,
    /// The child frames below it laid out at another size since they were
    /// last taken (`take_resized_frames`): their environment changed.
    resized: Vec<dom_api::FrameId>,
    /// Deduplicated child frames whose layout viewport CSS size changed and
    /// still owe `window` / `visualViewport` `resize` events on the next
    /// rendering update.
    pending_resize_events: Vec<dom_api::FrameId>,
    style: style::StyleEngine,
    box_tree: Option<BoxTree>,
    viewport: SizeF,
    /// Whether this child `FrameView` has completed its first layout pass so
    /// initial `0x0 -> initial` sizing does not emit a spurious `resize` event,
    /// while later showing a `display: none` iframe (`0x0 -> shown`) still does.
    child_viewport_initialized: bool,
    /// Device pixels per CSS px: what pre-paint and paint snap to.
    device_scale_factor: f32,
    /// The last layout, and the pre-paint of it.
    fragment: Option<Arc<BoxFragment>>,
    pre: Option<(Arc<BoxFragment>, PrePaint)>,
    document_size: SizeF,
    scroll: ScrollState,
    /// What its pre-paint is made from changed: its layout, or the device
    /// scale factor (its scroll offsets mark `ScrollState::needs_pre_paint`).
    needs_pre_paint: bool,
    /// What it paints changed since the last paint.
    paint_dirty: bool,
    /// The scroll containers that were layers at the last paint.
    composited: dom::NodeIdHashSet,
    /// Their scroll origins: the compositor's positions are their offsets
    /// and these (`layout::scroll_origin`).
    composited_origins: dom::NodeIdHashMap<gfx::PointF>,
    /// How far the sticky boxes stuck when it was last painted.
    painted_sticky: paint::StickyOffsets,
    /// The DOM's count of its wheel listeners' changes the compositor's
    /// wheel event handler region was last made at.
    wheel_listeners_version: Option<u64>,
    compositor: compositing::PaintArtifactCompositor,
    paint_controller: paint::PaintController,
    output: Option<Arc<PaintOutput>>,
    /// The element to scroll into view once next laid out, as a fragment
    /// is.
    scroll_target: Option<NodeId>,
    /// Whether this document committed via a `BackForward` or `Reload`
    /// navigation (prevents reporting `(0, 0)` before the initial layout).
    is_history_or_reload_load: bool,
    /// Persisted viewport scroll offset awaiting restoration across layouts
    /// (`blink::ScrollRestorer`). Cleared once reached within 0.5 CSS px,
    /// after the post-`load` final layout pass, or upon any explicit
    /// user/script viewport scroll.
    pending_history_scroll: Option<PointF>,
    /// Suppresses initial `#fragment` scrolling after `DOMContentLoaded` when
    /// `history.scrollRestoration` is `"manual"` or a persisted scroll offset
    /// takes precedence.
    suppress_fragment_scroll: bool,
    /// Last viewport scroll offset reported to the browser via `UpdateState`.
    last_reported_scroll: Option<PointF>,
    /// Script, or a key, scrolled something since last asked
    /// (`take_scrolled_by_script`): the next frame paints or commits it (no
    /// DOM changed).
    scrolled_by_script: bool,
    /// What was last scrolled into view through this view, the root of its
    /// frame tree, by every scrolling box around it (not `nearest_only`):
    /// where it is in this viewport now, for the frame that embeds this
    /// tree, if one of another process does, to go on
    /// (`take_scroll_to_embedder`).
    scroll_to_embedder: Option<(RectF, gfx::ScrollIntoViewParams)>,
    /// The elements to scroll into view in their containers once laid out
    /// (a list box's option), by container.
    container_scrolls: Vec<(NodeId, NodeId)>,
    /// What is drawn as selected: the focused text control's selection,
    /// in its inner editor's text, or else the document's selection
    /// (`selection`).
    selected: HashMap<NodeId, paint::TextSelection>,
    /// Active IME composition underline on the focused text control's inner
    /// editor text node, if any.
    composition: Option<(NodeId, paint::CompositionUnderline)>,
    /// The focused text control's caret while the page has the focus, and
    /// whether it is shown now (it blinks) and came or moved since asked.
    caret: Option<paint::Caret>,
    caret_shown: bool,
    caret_moved: bool,
    /// The images its styles show.
    style_images: StyleImages,
    /// How many times it was pre-painted (`pre_paints`).
    pre_paints: u64,
    /// Each canvas's snapshot as it was last drawn (`canvases_drawn`): what
    /// paint draws (the snapshots are in the DOM, which paint doesn't
    /// reach). None of those that have a layer of their own.
    canvases: HashMap<NodeId, gfx::ImageData>,
    /// Whether this view's local root is the tab's top-level main frame (as
    /// opposed to an out-of-process subframe local root, which paints onto a
    /// transparent canvas).
    is_main_frame: bool,
    /// Attached out-of-process `<iframe>` visual states for this local root,
    /// keyed by owner `<iframe>` element.
    remote_frames: HashMap<NodeId, RemoteFramePaintState>,
    /// What shows each `<video>`'s pictures ([`Self::sync_videos`]).
    videos: HashMap<NodeId, ShownVideo>,
    /// The canvases in the frame tree that the GPU draws, by WebGL or as a 2D context's,
    /// and what each shows in its layer, once it has been shown.
    canvas_layers: HashMap<NodeId, Option<Texture>>,
    /// Latest attached remote frames supplied by the engine via
    /// [`Self::sync_remote_frames`], preserved for `PrePaint -> Paint`
    /// parent-side `LocalSurfaceId` allocation.
    remote_attachments: Vec<dom_api::RemoteFrameAttachment>,
    /// Parent-side `ParentLocalSurfaceIdAllocator` state per attached remote
    /// child `<iframe>`.
    remote_visual_sync: HashMap<protocol::RemoteFrameToken, RemoteFrameVisualSync>,
    /// Last visual geometry reported to the browser for each attached remote
    /// child `<iframe>` (for scroll-threshold debouncing).
    last_sent_child_visuals: HashMap<protocol::RemoteFrameToken, SentChildVisualProperties>,
    /// Pending `SynchronizeChildVisualProperties` updates generated between
    /// `PrePaint` and `Paint`, drained by the render thread before `commit()`.
    pending_child_visual_sync: Vec<ChildVisualSyncUpdate>,
    /// Visible slice of this local root in its own CSS viewport coordinates
    /// (empty when throttled, `None` for a top-level main frame).
    parent_viewport_intersection: Option<RectF>,
    /// Remote `<iframe>` elements whose `Layer::Surface` can swap to a new
    /// [`protocol::viz::SurfaceId`] or deadline in place without repainting.
    remote_surfaces_updated: Vec<NodeId>,
    /// Shared main-thread `@font-face` store (cloned across local frames).
    web_fonts: crate::web_fonts::WebFonts,
    /// Cached origin partition key for this view's document, refreshed during
    /// style update so layout and canvas shaping do not need `&Cx`.
    origin_key: crate::web_fonts::FontOriginKey,
    /// Last `Cx::document_web_font_context_version` synchronized into
    /// `web_fonts` and `origin_key` (`None` before the first style update).
    web_font_context_version: Option<u64>,
    /// Whether `web_fonts` currently holds any `@font-face` rules for this
    /// document, so empty-to-empty style updates skip borrowing `web_fonts`.
    has_document_font_rules: bool,
    /// Per-local-root animated raster image playback state
    /// (`cc::ImageAnimationController`).
    animated_images: crate::animated_images::AnimatedImageController,
    /// The progress bars whose position isn't known, which move.
    progress_bars: crate::progress_bars::ProgressBars,
    /// Whether user keyboard / discrete wheel gestures animate smoothly
    /// (`!RendererFlags::automation && !RendererFlags::web_tests`).
    smooth_scroll_gestures: bool,
    /// Active held scrolling key suppressing premature `scrollend` until `keyup`
    /// (or fallback timeout / focus loss) on the root frame view.
    held_scroll_key: Option<HeldScrollKey>,
    /// Active main-thread wheel scroll gesture tracking `WheelPhase` and
    /// phase-less 100 ms `scrollend` timeout on the root frame view.
    main_wheel_gesture: MainWheelGesture,
}

/// Fallback timeout releasing a held keyboard scroll gesture if `keyup` was
/// missed (e.g. focus moved outside the process).
const KEY_SCROLLEND_TIMEOUT: Duration = Duration::from_millis(150);

/// Active held keyboard scroll state (root `FrameView`).
#[derive(Debug, Clone, Copy)]
struct HeldScrollKey {
    key: ScrollKey,
    doc: NodeId,
    target: Option<NodeId>,
    deadline: Instant,
}

/// Active main-thread wheel gesture state (root `FrameView`).
#[derive(Debug, Default)]
struct MainWheelGesture {
    targets: Vec<(NodeId, Option<NodeId>)>,
    phase_tracked: bool,
    deadline: Option<Instant>,
}

/// Active surface binding and activation deadline for an attached remote
/// `<iframe>` inside [`FrameView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RemoteFrameSurfaceState {
    surface_id: protocol::viz::SurfaceId,
    deadline_in_frames: Option<u32>,
}

/// Visual state of an attached out-of-process `<iframe>` inside [`FrameView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteFramePaintState {
    Live(Option<RemoteFrameSurfaceState>),
    Crashed,
}

/// Parent-side `LocalSurfaceId` allocation state for one attached remote child
/// `<iframe>` (`blink::RemoteFrameView` + `viz::ParentLocalSurfaceIdAllocator`).
struct RemoteFrameVisualSync {
    frame_sink_id: protocol::viz::FrameSinkId,
    allocator: protocol::viz::ParentLocalSurfaceIdAllocator,
    allocated_geometry: Option<(gfx::Size, f32)>,
    force_reallocate: bool,
    deadline_in_frames: Option<u32>,
}

/// Snapshot of the last `SynchronizeChildVisualProperties` sent to the browser
/// for one attached remote `<iframe>`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SentChildVisualProperties {
    pub(crate) size: SizeF,
    pub(crate) viewport_intersection: RectF,
    pub(crate) visible: bool,
    pub(crate) scrolling_disabled: bool,
}

/// Pending `RendererHostMsg::SynchronizeChildVisualProperties` payload produced
/// during `PrePaint -> Paint` or non-lifecycle intersection propagation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChildVisualSyncUpdate {
    pub(crate) remote: protocol::RemoteFrameToken,
    pub(crate) size: SizeF,
    pub(crate) viewport_intersection: RectF,
    pub(crate) visible: bool,
    pub(crate) scrolling_disabled: bool,
    pub(crate) local_surface_id: Option<protocol::viz::LocalSurfaceId>,
}

/// Pure-scroll shift threshold (half of the compositor's 256 CSS px prepaint
/// margin) before re-sending `SynchronizeChildVisualProperties`.
const SCROLL_INTERSECTION_THRESHOLD_CSS: f32 = 128.0;

pub(crate) fn should_send_child_visual_properties(
    last: Option<SentChildVisualProperties>,
    now: SentChildVisualProperties,
) -> bool {
    let Some(prev) = last else {
        return true;
    };
    if prev.size != now.size
        || prev.visible != now.visible
        || prev.scrolling_disabled != now.scrolling_disabled
    {
        return true;
    }
    let prev_empty = prev.viewport_intersection.is_empty();
    let now_empty = now.viewport_intersection.is_empty();
    if prev_empty != now_empty {
        return true;
    }
    if now_empty {
        return false;
    }
    let p = prev.viewport_intersection;
    let n = now.viewport_intersection;
    (n.x - p.x).abs() >= SCROLL_INTERSECTION_THRESHOLD_CSS
        || (n.y - p.y).abs() >= SCROLL_INTERSECTION_THRESHOLD_CSS
        || (n.right() - p.right()).abs() >= SCROLL_INTERSECTION_THRESHOLD_CSS
        || (n.bottom() - p.bottom()).abs() >= SCROLL_INTERSECTION_THRESHOLD_CSS
}

/// Snaps a remote child `<iframe>`'s CSS content-box size into physical pixels
/// at `dsf`, matching the browser's `physical_subframe_geometry` rounding and
/// `MAX_TEXTURE_SIZE` cap.
pub(crate) fn snap_subframe_physical_size(css_size: SizeF, dsf: f32) -> gfx::Size {
    let scale = if dsf.is_finite() && dsf > 0.0 {
        dsf
    } else {
        1.0
    };
    let to_px = |css: f32| -> u32 {
        if css.is_finite() && css > 0.0 {
            base::numerics::clamp_round::<u32>(f64::from(css) * f64::from(scale))
                .min(protocol::viz::MAX_TEXTURE_SIZE)
        } else {
            0
        }
    };
    gfx::Size::new(to_px(css_size.width), to_px(css_size.height))
}

/// The selected text of a frame (`selected`) and of the frames in it.
fn selection_tables<'a>(
    selected: &'a HashMap<NodeId, paint::TextSelection>,
    children: &'a [FrameView],
) -> Vec<&'a HashMap<NodeId, paint::TextSelection>> {
    let mut tables = vec![selected];
    for child in children {
        tables.extend(selection_tables(&child.selected, &child.children));
    }
    tables
}

/// What paints again for a frame's selected text going from `old` to
/// `new`: the elements of the texts whose selection changed (a `<br>`
/// itself: the line it ends knows it).
fn selection_changes(
    cx: &Cx<'_, '_>,
    old: &HashMap<NodeId, paint::TextSelection>,
    new: &HashMap<NodeId, paint::TextSelection>,
) -> Vec<NodeId> {
    new.iter()
        .filter(|(node, selection)| old.get(node) != Some(selection))
        .map(|(node, _)| *node)
        .chain(old.keys().filter(|node| !new.contains_key(node)).copied())
        .filter_map(|node| {
            let node = cx.node_by_id(node)?;
            if cx.kind(node) == dom::NodeKind::Element {
                return Some(cx.node_id(node));
            }
            cx.parent(node).map(|parent| cx.node_id(parent))
        })
        .collect()
}

/// The SVG images the DOM made of what it fetched (`svg_image::SvgImage`),
/// by the numbers the DOM's images, layout and paint know them by: the
/// thread's, as the DOM's list of available images is (a local root's
/// document may take from the list an image another's fetched). Each is
/// kept while something of the DOM holds it (`dom::SvgImageRef`: the list,
/// an `<img>`'s request, a view's backgrounds), as Blink's
/// `ImageResourceContent` keeps its `SVGImage`, and let go as the next
/// image is made or document shown after none does: its document is then
/// the GC's.
#[derive(Default)]
pub(crate) struct SvgImages {
    images: HashMap<u64, HeldSvgImage>,
    next: u64,
}

struct HeldSvgImage {
    held: dom::SvgImageWatch,
    image: SvgImage,
}

impl SvgImages {
    /// `image` kept while what this gives is held (or a clone of it).
    pub(crate) fn add(&mut self, image: SvgImage) -> dom::SvgImageRef {
        self.release_unheld();
        let id = self.next;
        // One per SVG image the DOM fetches: fewer than u64::MAX.
        self.next = self.next.saturating_add(1);
        let held = dom::SvgImageRef::new(id);
        self.images.insert(
            id,
            HeldSvgImage {
                held: held.watch(),
                image,
            },
        );
        held
    }

    /// The image numbered `id`, if it is kept.
    pub(crate) fn get(&self, id: u64) -> Option<&SvgImage> {
        self.images.get(&id).map(|held| &held.image)
    }

    /// The images nothing of the DOM holds any more let go.
    pub(crate) fn release_unheld(&mut self) {
        self.images.retain(|_, image| image.held.is_held());
    }
}

/// What shows a canvas that is not WebGL's.
#[derive(Debug)]
pub(crate) enum ShownCanvas {
    /// The tiles that it is in, painted with its pixels: none, if it shows nothing.
    InTiles(Option<gfx::ImageData>),
    /// A layer of its own, with the picture that the GPU process draws.
    OnLayer(Texture),
}

/// What a canvas's layer shows that is drawn past the page.
fn presented_texture(presented: PresentedBy) -> Texture {
    let (by, held): (_, Arc<dyn Any + Send + Sync>) = match presented {
        PresentedBy::WebGl(context) => (Presenter::WebGl(context.context()), context),
        PresentedBy::Canvas { canvas, .. } => {
            (Presenter::Canvas(PresentedCanvasId(canvas.id())), canvas)
        }
    };
    Texture::Presented(PresentedTexture { by, held })
}

/// What paint reads of the document besides the fragments: the SVG images
/// (those it asks for at a size not painted yet noted, `missing`), its
/// canvases' snapshots, the selection and the caret.
struct FrameImages<'a> {
    svg: &'a SvgImages,
    device_scale_factor: f32,
    missing: RefCell<Vec<(u64, SizeF, Option<NodeId>)>>,
    canvases: &'a HashMap<NodeId, gfx::ImageData>,
    remote_frames: &'a HashMap<NodeId, RemoteFramePaintState>,
    videos: &'a HashMap<NodeId, ShownVideo>,
    canvas_layers: &'a HashMap<NodeId, Option<Texture>>,
    /// Each frame's selected text, the tree's.
    selected: Vec<&'a HashMap<NodeId, paint::TextSelection>>,
    composition: Option<(NodeId, paint::CompositionUnderline)>,
    caret: Option<paint::Caret>,
    system_colors: gfx::SystemColors,
    animated_images: &'a crate::animated_images::AnimatedImageController,
    progress_bars: &'a crate::progress_bars::ProgressBars,
}

impl paint::PaintImages for FrameImages<'_> {
    fn image_not_asked_for(&self, url: &ImageUrl) {
        debug_assert!(false, "a shown style's image wasn't loaded: {}", url.url);
    }

    fn image_frame(&self, image_id: u64) -> u32 {
        self.animated_images.frame_index(image_id)
    }

    fn progress_animation(&self, bar: NodeId) -> f64 {
        self.progress_bars.progress(bar)
    }

    /// As painted for that size; one not yet is noted, for the frame to
    /// paint and then paint again.
    fn svg_image(
        &self,
        image: u64,
        size: SizeF,
        client: Option<NodeId>,
    ) -> Option<(Arc<compositor_paint::DisplayItemList>, SizeF)> {
        let record = self.svg.get(image)?.record(size, self.device_scale_factor);
        if record.is_none() {
            self.missing.borrow_mut().push((image, size, client));
        }
        record
    }

    fn canvas(&self, element: NodeId) -> Option<gfx::ImageData> {
        self.canvases.get(&element).cloned()
    }

    fn remote_frame(&self, element: NodeId) -> Option<paint::RemoteFramePaint> {
        match self.remote_frames.get(&element)? {
            RemoteFramePaintState::Live(Some(_)) => Some(paint::RemoteFramePaint::Live),
            RemoteFramePaintState::Live(None) => None,
            RemoteFramePaintState::Crashed => Some(paint::RemoteFramePaint::Crashed),
        }
    }

    fn canvas_layer(&self, element: NodeId) -> bool {
        self.canvas_layers.contains_key(&element)
    }

    fn video(&self, element: NodeId) -> bool {
        self.videos.contains_key(&element)
    }

    fn selection(&self, text: NodeId) -> Option<paint::TextSelection> {
        self.selected
            .iter()
            .find_map(|selected| selected.get(&text))
            .cloned()
    }

    fn composition(&self, text: NodeId) -> Option<paint::CompositionUnderline> {
        self.composition
            .as_ref()
            .filter(|(node, _)| *node == text)
            .map(|(_, underline)| underline.clone())
    }

    fn caret(&self) -> Option<paint::Caret> {
        self.caret
    }

    fn selection_colors(&self, active: bool) -> paint::SelectionColors {
        if active {
            paint::SelectionColors::active(&self.system_colors)
        } else {
            paint::SelectionColors::inactive(&self.system_colors)
        }
    }
}

impl FrameView {
    /// A view of `document`, which the compositor knows as `document_id`,
    /// with the platform's `system_colors` (`RendererFlags::system_colors`):
    /// everything to do.
    pub(crate) fn new(
        document: NodeRoot,
        document_node: NodeId,
        document_id: DocumentId,
        system_colors: gfx::SystemColors,
    ) -> Self {
        let mut style = style::StyleEngine::new();
        style.set_system_colors(system_colors);
        Self {
            document,
            document_node,
            document_id,
            owner: None,
            scrolling_off: false,
            needs_layout: false,
            children: Vec::new(),
            resized: Vec::new(),
            pending_resize_events: Vec::new(),
            style,
            box_tree: None,
            viewport: SizeF::default(),
            child_viewport_initialized: false,
            device_scale_factor: 1.0,
            fragment: None,
            pre: None,
            document_size: SizeF::default(),
            scroll: ScrollState::default(),
            needs_pre_paint: true,
            paint_dirty: true,
            composited: dom::NodeIdHashSet::default(),
            composited_origins: dom::NodeIdHashMap::default(),
            painted_sticky: paint::StickyOffsets::default(),
            wheel_listeners_version: None,
            scroll_target: None,
            is_history_or_reload_load: false,
            pending_history_scroll: None,
            suppress_fragment_scroll: false,
            last_reported_scroll: None,
            scroll_to_embedder: None,
            scrolled_by_script: false,
            container_scrolls: Vec::new(),
            selected: HashMap::new(),
            composition: None,
            style_images: StyleImages::default(),
            pre_paints: 0,
            canvases: HashMap::new(),
            is_main_frame: true,
            remote_frames: HashMap::new(),
            videos: HashMap::new(),
            canvas_layers: HashMap::new(),
            remote_attachments: Vec::new(),
            remote_visual_sync: HashMap::new(),
            last_sent_child_visuals: HashMap::new(),
            pending_child_visual_sync: Vec::new(),
            parent_viewport_intersection: None,
            remote_surfaces_updated: Vec::new(),
            caret: None,
            caret_shown: true,
            caret_moved: false,
            compositor: Default::default(),
            paint_controller: Default::default(),
            output: None,
            web_fonts: crate::web_fonts::WebFonts::default(),
            origin_key: crate::web_fonts::FontOriginKey::Opaque(document_node),
            web_font_context_version: None,
            has_document_font_rules: false,
            animated_images: crate::animated_images::AnimatedImageController::default(),
            progress_bars: crate::progress_bars::ProgressBars::default(),
            smooth_scroll_gestures: false,
            held_scroll_key: None,
            main_wheel_gesture: MainWheelGesture::default(),
        }
    }

    pub(crate) fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub(crate) fn is_main_frame(&self) -> bool {
        self.is_main_frame
    }

    pub(crate) fn set_style_pool(&mut self, pool: Arc<style::StylePool>) {
        self.style.set_pool(Some(pool));
    }

    /// Attaches the renderer main thread's shared `@font-face` store to this
    /// view and every child view nested beneath it.
    pub(crate) fn set_web_fonts(&mut self, web_fonts: crate::web_fonts::WebFonts) {
        for child in &mut self.children {
            child.set_web_fonts(web_fonts.clone());
        }
        self.web_fonts = web_fonts;
        self.web_font_context_version = None;
        self.has_document_font_rules = false;
    }

    pub(crate) fn web_fonts(&self) -> &crate::web_fonts::WebFonts {
        &self.web_fonts
    }

    /// Releases `@font-face` runtime state and cache references owned by this
    /// view and every nested child view (when detached or navigated away).
    pub(crate) fn release_web_fonts_tree(&self) {
        let mut store = self.web_fonts.borrow_mut();
        self.release_web_fonts_into(&mut store);
    }

    fn release_web_fonts_into(&self, store: &mut crate::web_fonts::WebFontStore) {
        store.release_document(self.document_node);
        for child in &self.children {
            child.release_web_fonts_into(store);
        }
    }

    fn invalidate_web_fonts(&mut self) {
        self.style.invalidate_font_metrics();
        self.box_tree = None;
        self.needs_layout = true;
        self.needs_pre_paint = true;
        self.paint_dirty = true;
    }

    /// Invalidates text layout and paint only for the frame displaying
    /// `document` when its `@font-face` snapshot transitions.
    pub(crate) fn web_fonts_changed(&mut self, document: NodeId) -> bool {
        let Some(view) = self.view_of_mut(document) else {
            return false;
        };
        view.invalidate_web_fonts();
        true
    }

    pub(crate) fn set_is_main_frame(&mut self, is_main_frame: bool) {
        if self.is_main_frame != is_main_frame {
            self.is_main_frame = is_main_frame;
            self.paint_dirty = true;
        }
    }

    /// Sets the visible slice of this local root in its own CSS viewport
    /// coordinates (empty when throttled, `None` for a top-level main frame).
    pub(crate) fn set_parent_viewport_intersection(&mut self, intersection: Option<RectF>) {
        self.parent_viewport_intersection = intersection;
    }

    /// Removes all tracked remote-frame visual sync and debounce state for
    /// `remote` (when detached or swapped back to local). Returns whether any
    /// state was removed.
    pub(crate) fn forget_remote_frame(&mut self, remote: protocol::RemoteFrameToken) -> bool {
        let had_sent = self.last_sent_child_visuals.remove(&remote).is_some();
        let had_sync = self.remote_visual_sync.remove(&remote).is_some();
        let before = self.remote_attachments.len();
        self.remote_attachments.retain(|rf| rf.token != remote);
        had_sent || had_sync || self.remote_attachments.len() != before
    }

    /// Drains `SynchronizeChildVisualProperties` updates queued during the
    /// `PrePaint -> Paint` step of [`Self::update_all_lifecycle_phases`].
    pub(crate) fn take_pending_child_visual_sync(&mut self) -> Vec<ChildVisualSyncUpdate> {
        std::mem::take(&mut self.pending_child_visual_sync)
    }

    /// Synchronizes attached out-of-process `<iframe>` visual states for this
    /// local root. Preserves parent-allocated sequence numbers within the same
    /// `(FrameSinkId, EmbedToken)` while resetting the allocator whenever the
    /// browser swaps in a fresh `EmbedToken` or `FrameSinkId`. When a live
    /// remote frame already has a `Layer::Surface` and only its surface state
    /// changed, queues an in-place layer swap without repainting; structural or
    /// live/crashed transitions invalidate that `<iframe>` client for repaint.
    pub(crate) fn sync_remote_frames(&mut self, attachments: &[dom_api::RemoteFrameAttachment]) {
        self.remote_attachments.clear();
        self.remote_attachments.extend_from_slice(attachments);
        self.remote_visual_sync
            .retain(|token, _| attachments.iter().any(|rf| rf.token == *token));
        self.last_sent_child_visuals
            .retain(|token, _| attachments.iter().any(|rf| rf.token == *token));

        let mut next: HashMap<NodeId, RemoteFramePaintState> =
            HashMap::with_capacity(attachments.len());
        for attachment in attachments {
            let state = if attachment.crashed {
                self.remote_visual_sync.remove(&attachment.token);
                RemoteFramePaintState::Crashed
            } else if let Some(sid) = attachment.surface_id {
                let effective = match self.remote_visual_sync.get_mut(&attachment.token) {
                    Some(sync)
                        if sync.frame_sink_id == sid.frame_sink_id
                            && sync.allocator.current().embed_token
                                == sid.local_surface_id.embed_token =>
                    {
                        let lsid = sync.allocator.update_from_parent(sid.local_surface_id);
                        RemoteFrameSurfaceState {
                            surface_id: protocol::viz::SurfaceId {
                                frame_sink_id: sync.frame_sink_id,
                                local_surface_id: lsid,
                            },
                            deadline_in_frames: sync.deadline_in_frames,
                        }
                    }
                    _ => {
                        let had_previous = self.remote_visual_sync.contains_key(&attachment.token);
                        self.remote_visual_sync.insert(
                            attachment.token,
                            RemoteFrameVisualSync {
                                frame_sink_id: sid.frame_sink_id,
                                allocator:
                                    protocol::viz::ParentLocalSurfaceIdAllocator::from_local_surface_id(
                                        sid.local_surface_id,
                                    ),
                                allocated_geometry: None,
                                force_reallocate: had_previous,
                                deadline_in_frames: None,
                            },
                        );
                        RemoteFrameSurfaceState {
                            surface_id: sid,
                            deadline_in_frames: None,
                        }
                    }
                };
                RemoteFramePaintState::Live(Some(effective))
            } else {
                self.remote_visual_sync.remove(&attachment.token);
                RemoteFramePaintState::Live(None)
            };
            next.insert(attachment.owner, state);
        }
        if next == self.remote_frames {
            return;
        }
        let mut invalidated = Vec::new();
        for (&owner, &new_state) in &next {
            match (self.remote_frames.get(&owner).copied(), new_state) {
                (Some(old_state), new_state) if old_state == new_state => {}
                (
                    Some(RemoteFramePaintState::Live(Some(_))),
                    RemoteFramePaintState::Live(Some(_)),
                ) if !self.paint_dirty && self.compositor.foreign_layer(owner).is_some() => {
                    if !self.remote_surfaces_updated.contains(&owner) {
                        self.remote_surfaces_updated.push(owner);
                    }
                }
                _ => {
                    invalidated.push(owner);
                }
            }
        }
        for &owner in self.remote_frames.keys() {
            if !next.contains_key(&owner) {
                invalidated.push(owner);
            }
        }
        self.remote_frames = next;
        if !invalidated.is_empty() {
            self.paint_controller.invalidate(invalidated);
            self.paint_dirty = true;
            self.remote_surfaces_updated.clear();
        }
    }

    /// What shows the pictures of the frame tree's `<video>`s from this frame on, by
    /// element: those with something else than before, or nothing, are painted again.
    pub(crate) fn sync_videos(&mut self, videos: HashMap<NodeId, ShownVideo>) {
        if videos == self.videos {
            return;
        }
        let either = videos.keys().chain(self.videos.keys());
        let changed: Vec<_> = either
            .filter(|&element| videos.get(element) != self.videos.get(element))
            .copied()
            .collect();
        self.videos = videos;
        self.paint_controller.invalidate(changed);
        self.paint_dirty = true;
    }

    /// Runs between `update_pre_paint` and `paint` (`blink::RemoteFrameView::
    /// PropagateFrameRects`): advances each attached remote `<iframe>`'s
    /// parent-side `ParentLocalSurfaceIdAllocator` whenever physical size or
    /// scale changed (or a fresh browser-minted token needs its initial
    /// non-empty allocation), updates `remote_frames` so `paint` immediately
    /// embeds the new `SurfaceRange` and `deadline_in_frames`, and queues
    /// `SynchronizeChildVisualProperties` updates for the render thread to send
    /// to the browser before `commit()`.
    fn advance_remote_frame_visuals(&mut self, dom: &Dom) {
        if self.remote_attachments.is_empty() {
            return;
        }
        let owners: Vec<NodeId> = self.remote_attachments.iter().map(|rf| rf.owner).collect();
        let scrolling_disabled_flags = read_scrolling_disabled(dom, &owners);
        let Some(geometries) =
            self.remote_frame_geometries(self.parent_viewport_intersection, &owners)
        else {
            return;
        };
        let scale = if self.device_scale_factor.is_finite() && self.device_scale_factor > 0.0 {
            self.device_scale_factor
        } else {
            1.0
        };
        for ((attachment, geom), scrolling_disabled) in self
            .remote_attachments
            .iter()
            .zip(geometries)
            .zip(scrolling_disabled_flags)
        {
            let physical_size = snap_subframe_physical_size(geom.size, scale);
            let physical_non_empty = physical_size.width > 0 && physical_size.height > 0;
            let sync_deadline =
                geom.visible && !geom.viewport_intersection.is_empty() && physical_non_empty;
            let mut allocated_lsid = None;
            if !attachment.crashed
                && let Some(sync) = self.remote_visual_sync.get_mut(&attachment.token)
            {
                let current_seq = sync.allocator.current().parent_sequence_number;
                let need_allocate = if sync.force_reallocate {
                    true
                } else {
                    match sync.allocated_geometry {
                        None => current_seq == 0 && physical_non_empty,
                        Some((prev_size, prev_dsf)) => {
                            prev_size != physical_size
                                || prev_dsf != scale
                                || (current_seq == 0 && physical_non_empty)
                        }
                    }
                };
                if need_allocate {
                    let next_lsid = sync.allocator.generate_id();
                    sync.allocated_geometry = Some((physical_size, scale));
                    sync.force_reallocate = false;
                    allocated_lsid = Some(next_lsid);
                } else if sync.allocated_geometry.is_none() && current_seq > 0 {
                    sync.allocated_geometry = Some((physical_size, scale));
                }
                let deadline = (sync_deadline
                    && sync.allocator.current().parent_sequence_number > 0)
                    .then_some(protocol::viz::DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES);
                sync.deadline_in_frames = deadline;
                let new_state = RemoteFramePaintState::Live(Some(RemoteFrameSurfaceState {
                    surface_id: protocol::viz::SurfaceId {
                        frame_sink_id: sync.frame_sink_id,
                        local_surface_id: sync.allocator.current(),
                    },
                    deadline_in_frames: deadline,
                }));
                if self.remote_frames.get(&attachment.owner).copied() != Some(new_state) {
                    self.remote_frames.insert(attachment.owner, new_state);
                    if !self.paint_dirty {
                        if self.compositor.foreign_layer(attachment.owner).is_some() {
                            if !self.remote_surfaces_updated.contains(&attachment.owner) {
                                self.remote_surfaces_updated.push(attachment.owner);
                            }
                        } else {
                            self.paint_controller.invalidate([attachment.owner]);
                            self.paint_dirty = true;
                            self.remote_surfaces_updated.clear();
                        }
                    }
                }
            }
            let now = SentChildVisualProperties {
                size: geom.size,
                viewport_intersection: geom.viewport_intersection,
                visible: geom.visible,
                scrolling_disabled,
            };
            let last = self.last_sent_child_visuals.get(&attachment.token).copied();
            if allocated_lsid.is_some() || should_send_child_visual_properties(last, now) {
                self.last_sent_child_visuals.insert(attachment.token, now);
                self.pending_child_visual_sync.push(ChildVisualSyncUpdate {
                    remote: attachment.token,
                    size: now.size,
                    viewport_intersection: now.viewport_intersection,
                    visible: now.visible,
                    scrolling_disabled: now.scrolling_disabled,
                    local_surface_id: allocated_lsid,
                });
            }
        }
    }

    /// Non-lifecycle intersection / throttling propagation (for example when
    /// this subframe local root receives a new parent `viewport_intersection`
    /// or becomes throttled without running `BeginMainFrame`). Never advances
    /// parent-side `LocalSurfaceId` allocators (`local_surface_id: None`).
    pub(crate) fn propagate_remote_frame_intersections(
        &mut self,
        dom: &Dom,
        attachments: &[dom_api::RemoteFrameAttachment],
        parent_viewport_intersection: Option<RectF>,
    ) -> Vec<ChildVisualSyncUpdate> {
        self.parent_viewport_intersection = parent_viewport_intersection;
        self.last_sent_child_visuals
            .retain(|token, _| attachments.iter().any(|rf| rf.token == *token));
        if attachments.is_empty() {
            return Vec::new();
        }
        let owners: Vec<NodeId> = attachments.iter().map(|rf| rf.owner).collect();
        let scrolling_disabled_flags = read_scrolling_disabled(dom, &owners);
        let Some(geometries) = self.remote_frame_geometries(parent_viewport_intersection, &owners)
        else {
            return Vec::new();
        };
        let mut updates = Vec::new();
        for ((attachment, geom), scrolling_disabled) in attachments
            .iter()
            .zip(geometries)
            .zip(scrolling_disabled_flags)
        {
            let now = SentChildVisualProperties {
                size: geom.size,
                viewport_intersection: geom.viewport_intersection,
                visible: geom.visible,
                scrolling_disabled,
            };
            let last = self.last_sent_child_visuals.get(&attachment.token).copied();
            if should_send_child_visual_properties(last, now) {
                self.last_sent_child_visuals.insert(attachment.token, now);
                updates.push(ChildVisualSyncUpdate {
                    remote: attachment.token,
                    size: now.size,
                    viewport_intersection: now.viewport_intersection,
                    visible: now.visible,
                    scrolling_disabled: now.scrolling_disabled,
                    local_surface_id: None,
                });
            }
        }
        updates
    }

    /// Content-box geometry and visible intersection slice for each attached
    /// remote `<iframe>` in `owners`, from the latest `PrePaint`. Returns
    /// `None` before the first pre-paint.
    pub(crate) fn remote_frame_geometries(
        &self,
        parent_viewport_intersection: Option<RectF>,
        owners: &[NodeId],
    ) -> Option<Vec<paint::RemoteFrameGeometry>> {
        let (fragment, pre) = self.pre.as_ref()?;
        Some(paint::remote_frame_geometries(
            fragment,
            pre,
            self.viewport,
            parent_viewport_intersection,
            owners,
        ))
    }

    /// Where the viewport of the frame the out-of-process `<iframe>` `owner`
    /// shows is in this view's (CSS px): its content box, pre-painted
    /// first. `None` before the first layout, or for one with no box.
    pub(crate) fn remote_frame_viewport(&mut self, owner: NodeId) -> Option<RectF> {
        self.fragment.as_ref()?;
        self.update_pre_paint();
        let (fragment, pre) = self.pre.as_ref()?;
        let at = paint::remote_frame_box(fragment, pre, owner)?;
        let viewport = self.scroll.viewport;
        Some(at.offset(-viewport.x, -viewport.y))
    }

    /// The child frames below it laid out at another size since the last
    /// time (their first layout too), taken: HTML's environment of their
    /// documents changed.
    pub(crate) fn take_resized_frames(&mut self) -> Vec<dom_api::FrameId> {
        std::mem::take(&mut self.resized)
    }

    fn record_resize_event(&mut self, frame: dom_api::FrameId) {
        if !self.pending_resize_events.contains(&frame) {
            self.pending_resize_events.push(frame);
        }
    }

    fn take_pending_resize_events(&mut self) -> Vec<dom_api::FrameId> {
        std::mem::take(&mut self.pending_resize_events)
    }

    fn has_pending_resize_events(&self) -> bool {
        !self.pending_resize_events.is_empty()
    }

    /// This view as `frame`'s, the child frame of iframe `owner`.
    pub(crate) fn into_child(mut self, frame: dom_api::FrameId, owner: NodeId) -> Self {
        self.owner = Some((owner, frame));
        self
    }

    /// The view, this one or one below, of child frame `frame`.
    pub(crate) fn child_mut(&mut self, frame: dom_api::FrameId) -> Option<&mut Self> {
        self.children.iter_mut().find_map(|child| {
            if child.owner.is_some_and(|(_, id)| id == frame) {
                Some(child)
            } else {
                child.child_mut(frame)
            }
        })
    }

    /// The child frame, this view's or one's below, whose iframe is
    /// `owner`.
    pub(crate) fn frame_owned_by(&self, owner: NodeId) -> Option<dom_api::FrameId> {
        self.children.iter().find_map(|child| match child.owner {
            Some((of, frame)) if of == owner => Some(frame),
            _ => child.frame_owned_by(owner),
        })
    }

    /// The child frame this view is of; none for the top-level one's.
    pub(crate) fn child_frame(&self) -> Option<dom_api::FrameId> {
        self.owner.map(|(_, frame)| frame)
    }

    /// The child frames this view and those below show.
    pub(crate) fn child_frames_shown(&self, frames: &mut Vec<dom_api::FrameId>) {
        for child in &self.children {
            frames.extend(child.child_frame());
            child.child_frames_shown(frames);
        }
    }

    /// The view, this one or one below, showing the document whose id is
    /// `document`.
    pub(crate) fn view_of(&self, document: NodeId) -> Option<&Self> {
        if self.document_node == document {
            return Some(self);
        }
        self.children
            .iter()
            .find_map(|child| child.view_of(document))
    }

    pub(crate) fn view_of_mut(&mut self, document: NodeId) -> Option<&mut Self> {
        if self.document_node == document {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.view_of_mut(document))
    }

    /// Whether any ancestor frame strictly above `target` has dirty style or
    /// layout that could resize `target`'s viewport.
    fn ancestor_layout_dirty_to(&self, target: NodeId, cx: &Cx<'_, '_>) -> bool {
        if self.document_node == target {
            return false;
        }
        for child in &self.children {
            if child.view_of(target).is_some() {
                let doc = self.document.get(cx.gc);
                let own_dirty = self.needs_layout
                    || self.box_tree.is_none()
                    || cx.style_flags(doc) != dom::StyleFlags::CLEAN
                    || cx.layout_tree_flags(doc) != dom::LayoutTreeFlags::CLEAN
                    || cx.has_changed_style_sheets(doc)
                    || self.style.has_pending_containers();
                return own_dirty || child.ancestor_layout_dirty_to(target, cx);
            }
        }
        false
    }

    /// `view` (a child frame's: `into_child`) shown in the frame, this one
    /// or one below, that shows the document whose id is `parent`, if it
    /// has none for that frame yet.
    pub(crate) fn show_new_child(&mut self, parent: NodeId, mut view: Self) {
        let Some((_, frame)) = view.owner else {
            return;
        };
        if self.child_mut(frame).is_some() {
            return;
        }
        if let Some(at) = self.view_of_mut(parent) {
            view.set_web_fonts(at.web_fonts.clone());
            view.set_smooth_scroll_gestures(at.smooth_scroll_gestures);
            at.children.push(view);
            at.paint_dirty = true;
        }
    }
    /// `view` (a child frame's: `into_child`) shown in this view's frame
    /// or the one below that is `parent` (none: this one), replacing the one
    /// it had for the same frame.
    pub(crate) fn show_child(&mut self, parent: Option<dom_api::FrameId>, mut view: Self) {
        let Some((_, frame)) = view.owner else {
            return;
        };
        let at = match parent {
            Some(parent) => match self.child_mut(parent) {
                Some(at) => at,
                None => return,
            },
            None => self,
        };
        view.set_web_fonts(at.web_fonts.clone());
        view.set_smooth_scroll_gestures(at.smooth_scroll_gestures);
        match at
            .children
            .iter_mut()
            .find(|child| child.owner.is_some_and(|(_, id)| id == frame))
        {
            Some(old) => {
                if old.document_node != view.document_node {
                    old.release_web_fonts_tree();
                }
                *old = view;
            }
            None => at.children.push(view),
        }
        at.paint_dirty = true;
    }

    /// Child frame `frame`'s view gone, with those below it.
    pub(crate) fn remove_child(&mut self, frame: dom_api::FrameId) -> bool {
        let before = self.children.len();
        self.children.retain(|child| {
            let remove = child.owner.is_some_and(|(_, id)| id == frame);
            if remove {
                child.release_web_fonts_tree();
            }
            !remove
        });
        if self.children.len() != before {
            self.paint_dirty = true;
            self.needs_pre_paint = true;
            return true;
        }
        self.children
            .iter_mut()
            .any(|child| child.remove_child(frame))
    }

    /// The child frames below this one as last laid out, by iframe, for
    /// pre-paint and paint to go into. One never laid out isn't painted.
    fn child_frames(&self) -> paint::ChildFrames {
        let mut frames = paint::ChildFrames::default();
        self.collect_child_frames(&mut frames);
        frames
    }

    fn collect_child_frames(&self, frames: &mut paint::ChildFrames) {
        for child in &self.children {
            if let (Some((owner, _)), Some(fragment)) = (child.owner, &child.fragment) {
                frames.insert(
                    owner,
                    paint::ChildFrame {
                        layout_view: fragment.clone(),
                        document: child.document_node,
                        viewport_scroll: child.scroll.viewport,
                        user_scrollable_x: !child.scrolling_off
                            && child
                                .scroll
                                .viewport_node
                                .is_some_and(|node| node.node.user_scrollable_horizontal),
                        user_scrollable_y: !child.scrolling_off
                            && child
                                .scroll
                                .viewport_node
                                .is_some_and(|node| node.node.user_scrollable_vertical),
                        scroll: child.scroll.containers.clone(),
                        document_size: child.document_size,
                    },
                );
            }
            child.collect_child_frames(frames);
        }
    }

    /// An image the DOM's list of available images fetched came: the
    /// backgrounds that wait for one look again (an `<img>`'s boxes are
    /// built again as its element's request says).
    /// Visible viewport slice in this local root's CSS coordinates for
    /// animated-image offscreen throttling.
    fn animated_image_viewport(&self) -> RectF {
        self.parent_viewport_intersection
            .unwrap_or_else(|| RectF::new(0.0, 0.0, self.viewport.width, self.viewport.height))
    }

    /// Updates local-root visibility (`!hidden && !throttled`) for animated
    /// image playback, returning its earliest scheduled transition when
    /// visible, and for the progress bars that move.
    pub(crate) fn set_visible(
        &mut self,
        visible: bool,
        now: std::time::Instant,
    ) -> Option<std::time::Instant> {
        self.progress_bars.set_visible(visible);
        self.animated_images.set_visible(visible, now)
    }

    /// Earliest scheduled animated image frame transition for this local root.
    pub(crate) fn next_animated_image_due(&self) -> Option<std::time::Instant> {
        self.animated_images.next_due()
    }

    /// Advances all due visible animated images at `now`, syncing their active
    /// frame indices into `dom` for canvas sources and marking only the
    /// affected paint clients dirty (zero style/layout).
    pub(crate) fn advance_animated_images(
        &mut self,
        dom: &Dom,
        now: std::time::Instant,
    ) -> (bool, Option<std::time::Instant>) {
        let res = self.animated_images.advance(now);
        let changed = res.has_changes();
        if changed {
            for (image_id, frame_index) in res.frame_updates {
                dom.set_animated_image_frame(self.document_node, image_id, frame_index);
            }
            if res.invalidate_all {
                self.paint_controller.invalidate_all();
            } else if !res.invalidated_nodes.is_empty() {
                self.paint_controller.invalidate(res.invalidated_nodes);
            }
            self.paint_dirty = true;
        }
        (changed, res.next_due)
    }

    /// When the first of the progress bars that are seen moves next.
    pub(crate) fn next_progress_bar_due(&self) -> Option<std::time::Instant> {
        self.progress_bars.next_due()
    }

    /// Moves the progress bars whose position isn't known to where they are
    /// at `now`, to be painted there: whether any moved.
    pub(crate) fn advance_progress_bars(&mut self, now: std::time::Instant) -> bool {
        let moved = self.progress_bars.advance(now);
        if moved.is_empty() {
            return false;
        }
        self.paint_controller.invalidate(moved);
        self.paint_dirty = true;
        true
    }

    /// Next-frame prefetch hints (`(image_id, next_frame_index)`) for visible,
    /// active animated images in this local root.
    pub(crate) fn animated_next_frames(&self) -> Vec<(u64, u32)> {
        self.animated_images.next_active_frames()
    }

    #[cfg(test)]
    pub(crate) fn animated_image_frame(&self, image_id: u64) -> u32 {
        self.animated_images.frame_index(image_id)
    }

    #[cfg(test)]
    pub(crate) fn active_animated_images(&self) -> usize {
        self.animated_images.active_count()
    }

    pub(crate) fn images_changed(&mut self) {
        self.style_images.changed();
        for child in &mut self.children {
            child.images_changed();
        }
    }

    pub(crate) fn document(&self) -> &NodeRoot {
        &self.document
    }

    /// Style, layout, pre-paint and paint of the document, as each is due
    /// (Blink's `LocalFrameView::UpdateAllLifecyclePhases`): what the
    /// compositor gets. Style is written while `token` is lent whole.
    /// When `sync_remote_visuals` is `true`, advances parent-side remote child
    /// `LocalSurfaceId` allocators between `PrePaint` and `Paint` so the
    /// painted `SurfaceLayer`s immediately reference the new `SurfaceRange`
    /// and activation deadline in the same frame.
    #[expect(
        clippy::too_many_arguments,
        reason = "lifecycle phases take DOM, shared style/text/SVG state, viewport, scale, and remote-sync toggle"
    )]
    pub(crate) fn update_all_lifecycle_phases(
        &mut self,
        dom: &mut Dom,
        token: &mut LocalToken,
        text: &mut TextContext,
        svg: &SvgImages,
        viewport: SizeF,
        device_scale_factor: f32,
        sync_remote_visuals: bool,
    ) -> Arc<PaintOutput> {
        let _span = trace_event::trace_event!("LocalFrameView::UpdateLifecyclePhases");
        let wheel = dom.mutate(|cx| {
            self.update_style_and_layout(cx, token, text, viewport, device_scale_factor);
            self.update_selection_and_caret(cx, token, text);
            WheelListeners {
                any: cx.may_have_wheel_listeners(),
                whole_document: cx.document_blocks_wheel(self.document.get(cx.gc)),
                version: cx.wheel_listeners_version(),
            }
        });
        self.update_pre_paint();
        if sync_remote_visuals {
            self.advance_remote_frame_visuals(dom);
        }
        self.paint(&wheel, dom, token, text, svg);
        self.output.clone().expect("just painted")
    }

    /// Pre-paint of the last layout, if it is out of date.
    pub(crate) fn update_pre_paint(&mut self) {
        let stale = self
            .pre
            .as_ref()
            .zip(self.fragment.as_ref())
            .is_some_and(|((pre_frag, _), cur_frag)| !Arc::ptr_eq(pre_frag, cur_frag));
        if self.pre.is_none() || stale || self.needs_pre_paint || self.scroll.needs_pre_paint {
            let fragment = self.fragment.clone().expect("just laid out");
            let previous = self.pre.take().map(|(_, pre)| pre);
            let children = self.child_frames();
            let pre = paint::pre_paint_frame_tree(
                &fragment,
                &self.scroll.containers,
                &self.stuck(),
                &children,
                self.device_scale_factor,
                self.scroll.viewport,
                previous,
            );
            self.pre = Some((fragment, pre));
            self.needs_pre_paint = false;
            self.scroll.needs_pre_paint = false;
            self.pre_paints = self.pre_paints.wrapping_add(1);
        }
    }

    /// How many times it was pre-painted: the intersections it gives
    /// (`intersections`) hold while this and the observations stay the
    /// same.
    pub(crate) fn pre_paints(&self) -> u64 {
        self.pre_paints
    }

    /// Whether something scrolled in this frame or those under it that the
    /// scroll steps haven't seen (`take_scroll_events`).
    pub(crate) fn has_scroll_events(&self) -> bool {
        self.scroll.has_scrolled() || self.children.iter().any(FrameView::has_scroll_events)
    }

    /// The `scroll` events due (HTML's pending scroll event targets): what
    /// moved in each frame of the tree under this one since last asked,
    /// this frame's first, then its child frames' in order; each the
    /// document (for its viewport) or the container's element.
    pub(crate) fn take_scroll_events(&mut self, out: &mut Vec<NodeId>) {
        for target in self.scroll.take_scrolled() {
            out.push(target.unwrap_or(self.document_node));
        }
        for child in &mut self.children {
            child.take_scroll_events(out);
        }
    }

    /// The `scrollend` events due (CSSOM View / HTML's scroll steps), drained
    /// after `scroll` handlers have run so re-entrant scrolls suppress
    /// premature `scrollend`.
    pub(crate) fn take_scrollend_events(&mut self, out: &mut Vec<NodeId>) {
        let held = self.held_scroll_key.map(|h| (h.doc, h.target));
        let wheel_targets = self.main_wheel_gesture.targets.clone();
        self.take_scrollend_events_inner(out, held, &wheel_targets);
    }

    fn take_scrollend_events_inner(
        &mut self,
        out: &mut Vec<NodeId>,
        held: Option<(NodeId, Option<NodeId>)>,
        wheel_targets: &[(NodeId, Option<NodeId>)],
    ) {
        let doc = self.document_node;
        for target in self
            .scroll
            .take_ready_scrollends(|t| held == Some((doc, t)) || wheel_targets.contains(&(doc, t)))
        {
            out.push(target.unwrap_or(doc));
        }
        for child in &mut self.children {
            child.take_scrollend_events_inner(out, held, wheel_targets);
        }
    }

    /// Sets whether user keyboard / discrete wheel gestures animate smoothly
    /// across this view and its child frames.
    pub(crate) fn set_smooth_scroll_gestures(&mut self, enabled: bool) {
        self.smooth_scroll_gestures = enabled;
        for child in &mut self.children {
            child.set_smooth_scroll_gestures(enabled);
        }
    }

    /// Whether any main-thread smooth scroll animation is active in this view
    /// or a child frame.
    pub(crate) fn has_active_smooth_scrolls(&self) -> bool {
        self.scroll.has_main_smooth_animations()
            || self.children.iter().any(Self::has_active_smooth_scrolls)
    }

    /// Whether any `scroll` or `scrollend` event waits in this view or a child
    /// frame (guarantees a `BeginMainFrame` to dispatch them).
    pub(crate) fn has_pending_scroll_events(&self) -> bool {
        self.scroll.has_scrolled()
            || self.scroll.has_pending_scrollend()
            || self.children.iter().any(Self::has_pending_scroll_events)
    }

    /// Whether any smooth-scroll command or promotable root smooth animation
    /// waits to be handed off to `LayerTreeHost` on commit.
    pub(crate) fn has_pending_compositor_smooth_scrolls(&self) -> bool {
        !self.scroll.pending_compositor_commands.is_empty()
            || self
                .scroll
                .smooth_animations
                .keys()
                .any(|target| match target {
                    None => self.owner.is_none() && self.scroll.viewport_node.is_some(),
                    Some(el) => self.owner.is_none() && self.composited_origins.contains_key(el),
                })
    }

    /// Advances all main-thread smooth scroll curves in this view tree to
    /// `now` (`BeginMainFrame` step before `run_scroll_steps`). When
    /// `defer_composited` is `true`, root viewport and composited root
    /// containers are left untouched so `update_lifecycle_and_layers` hands
    /// them straight to the compositor without a double-start.
    pub(crate) fn tick_smooth_scrolls(&mut self, now: Instant, defer_composited: bool) -> bool {
        if !self.has_active_smooth_scrolls() {
            return false;
        }
        let held = self.held_scroll_key.map(|h| (h.doc, h.target));
        let wheel_targets = self.main_wheel_gesture.targets.clone();
        self.tick_smooth_scrolls_inner(now, defer_composited, held, &wheel_targets)
    }

    fn tick_smooth_scrolls_inner(
        &mut self,
        now: Instant,
        defer_composited: bool,
        held: Option<(NodeId, Option<NodeId>)>,
        wheel_targets: &[(NodeId, Option<NodeId>)],
    ) -> bool {
        let mut any = if self.scroll.has_main_smooth_animations() {
            let doc = self.document_node;
            let is_root = self.owner.is_none();
            let has_viewport = self.scroll.viewport_node.is_some();
            let before = self.scroll_offsets();
            let composited_origins = &self.composited_origins;
            let scrolled = self.scroll.tick_smooth_scrolls(
                self.fragment.as_deref(),
                now,
                |t| {
                    defer_composited
                        && is_root
                        && match t {
                            None => has_viewport,
                            Some(el) => composited_origins.contains_key(&el),
                        }
                },
                |t| held == Some((doc, t)) || wheel_targets.contains(&(doc, t)),
            );
            let containers = self.containers_moved(&before);
            scrolled.viewport || scrolled.containers || containers
        } else {
            false
        };
        for child in &mut self.children {
            any |= child.tick_smooth_scrolls_inner(now, false, held, wheel_targets);
        }
        any
    }

    /// Drains smooth-scroll commands to hand off to `LayerTreeHost` on commit
    /// (called on the root `FrameView` right after `paint` updates
    /// `self.composited` and `self.composited_origins`).
    pub(crate) fn take_compositor_smooth_scrolls(&mut self) -> Vec<SmoothScrollCommand> {
        let mut out = Vec::new();
        let root_origin = self.viewport_scroll_origin();
        let pending = std::mem::take(&mut self.scroll.pending_compositor_commands);
        for (target, directive) in pending {
            match (target, directive) {
                (None, scroll::CompositorSmoothDirective::Cancel) => {
                    out.push(SmoothScrollCommand {
                        target: SmoothScrollTarget::Viewport,
                        op: SmoothScrollOp::Cancel,
                    });
                }
                (Some(el), scroll::CompositorSmoothDirective::Cancel) => {
                    out.push(SmoothScrollCommand {
                        target: SmoothScrollTarget::Container(compositing::element_id(el)),
                        op: SmoothScrollOp::Cancel,
                    });
                }
                (None, scroll::CompositorSmoothDirective::AnimateTo(offset)) => {
                    out.push(SmoothScrollCommand {
                        target: SmoothScrollTarget::Viewport,
                        op: SmoothScrollOp::AnimateTo(PointF::new(
                            offset.x + root_origin.x,
                            offset.y + root_origin.y,
                        )),
                    });
                }
                (Some(el), scroll::CompositorSmoothDirective::AnimateTo(offset)) => {
                    if let Some(&origin) = self.composited_origins.get(&el) {
                        out.push(SmoothScrollCommand {
                            target: SmoothScrollTarget::Container(compositing::element_id(el)),
                            op: SmoothScrollOp::AnimateTo(PointF::new(
                                offset.x + origin.x,
                                offset.y + origin.y,
                            )),
                        });
                    } else {
                        // Container was demoted from compositing: resume on main thread
                        // (or emit `scrollend` if clamping already landed it on target).
                        let had_moved = self
                            .scroll
                            .composited_animating
                            .remove(&Some(el))
                            .is_some_and(|s| s.moved);
                        if self
                            .scroll
                            .start_or_retarget_smooth(Some(el), offset, Instant::now())
                        {
                            if let Some(anim) = self.scroll.smooth_animations.get_mut(&Some(el)) {
                                anim.moved |= had_moved;
                            }
                        } else if had_moved {
                            self.scroll.note_scrollend(Some(el));
                        }
                    }
                }
            }
        }
        // Promote root viewport and composited root scroll containers from
        // main-thread `smooth_animations` onto the compositor thread so they
        // animate at native refresh rate even when the main thread is busy.
        let promotable: Vec<Option<NodeId>> = self
            .scroll
            .smooth_animations
            .keys()
            .copied()
            .filter(|target| match target {
                None => self.scroll.viewport_node.is_some(),
                Some(el) => self.composited_origins.contains_key(el),
            })
            .collect();
        for target in promotable {
            let Some(anim) = self.scroll.smooth_animations.remove(&target) else {
                continue;
            };
            let dest = anim.curve.target();
            self.scroll.composited_animating.insert(
                target,
                scroll::CompositedSmooth {
                    target: dest,
                    moved: anim.moved,
                },
            );
            match target {
                None => {
                    out.push(SmoothScrollCommand {
                        target: SmoothScrollTarget::Viewport,
                        op: SmoothScrollOp::AnimateTo(PointF::new(
                            dest.x + root_origin.x,
                            dest.y + root_origin.y,
                        )),
                    });
                }
                Some(el) => {
                    if let Some(&origin) = self.composited_origins.get(&el) {
                        out.push(SmoothScrollCommand {
                            target: SmoothScrollTarget::Container(compositing::element_id(el)),
                            op: SmoothScrollOp::AnimateTo(PointF::new(
                                dest.x + origin.x,
                                dest.y + origin.y,
                            )),
                        });
                    }
                }
            }
        }
        // Also drop any `composited_animating` container that was demoted from
        // compositing on this paint without a pending command.
        let demoted: Vec<(NodeId, scroll::CompositedSmooth)> = self
            .scroll
            .composited_animating
            .iter()
            .filter_map(|(t, state)| {
                let el = (*t)?;
                (!self.composited_origins.contains_key(&el)).then_some((el, *state))
            })
            .collect();
        for (el, state) in demoted {
            self.scroll.composited_animating.remove(&Some(el));
            if self
                .scroll
                .start_or_retarget_smooth(Some(el), state.target, Instant::now())
            {
                if let Some(anim) = self.scroll.smooth_animations.get_mut(&Some(el)) {
                    anim.moved |= state.moved;
                }
            } else if state.moved {
                self.scroll.note_scrollend(Some(el));
            }
        }
        out
    }

    /// Returns the fallback `scrollend` deadline of a currently held scroll
    /// key, if any.
    pub(crate) fn key_scroll_deadline(&self) -> Option<Instant> {
        self.held_scroll_key.map(|h| h.deadline)
    }

    /// Refreshes the fallback timer when a held scroll key repeats after its
    /// scroller has already reached its limit. Returns the new deadline if
    /// `key` matches the held key.
    pub(crate) fn refresh_held_scroll_key(
        &mut self,
        key: ScrollKey,
        now: Instant,
    ) -> Option<Instant> {
        let held = self.held_scroll_key.as_mut()?;
        if held.key != key {
            return None;
        }
        if let Some(deadline) = now.checked_add(KEY_SCROLLEND_TIMEOUT) {
            held.deadline = deadline;
            Some(deadline)
        } else {
            None
        }
    }

    /// Handles `keyup` for a scrolling key, releasing `held_scroll_key` and
    /// queuing `scrollend` if the target is no longer animating.
    pub(crate) fn on_key_scroll_up(&mut self, key: ScrollKey) -> bool {
        if self.held_scroll_key.is_some_and(|h| h.key == key) {
            return self.release_held_scroll_key();
        }
        false
    }

    /// Releases any held scroll key when focus leaves the page.
    pub(crate) fn clear_held_scroll_key(&mut self) -> bool {
        self.release_held_scroll_key()
    }

    /// Fires the keyboard fallback timeout if due by `now`.
    pub(crate) fn on_key_scroll_deadline(&mut self, now: Instant) -> bool {
        if self.held_scroll_key.is_some_and(|h| h.deadline <= now) {
            return self.release_held_scroll_key();
        }
        false
    }

    fn release_held_scroll_key(&mut self) -> bool {
        let Some(held) = self.held_scroll_key.take() else {
            return false;
        };
        if let Some(frame) = self.view_of_mut(held.doc) {
            frame.scroll.note_scrollend_if_idle(held.target);
            return frame.scroll.has_pending_scrollend();
        }
        false
    }

    /// Records a main-thread wheel event's `phase` and any `(document, target)`
    /// scrollers that moved. Returns `(flushed_scrollend, next_deadline)`.
    pub(crate) fn on_main_wheel_phase(
        &mut self,
        phase: protocol::input::WheelPhase,
        moved_targets: &[(NodeId, Option<NodeId>)],
        now: Instant,
    ) -> (bool, Option<Instant>) {
        use protocol::input::WheelPhase;
        for &(doc, target) in moved_targets {
            if !self.main_wheel_gesture.targets.contains(&(doc, target)) {
                self.main_wheel_gesture.targets.push((doc, target));
            }
        }
        match phase {
            WheelPhase::Started => {
                self.main_wheel_gesture.phase_tracked = true;
                self.main_wheel_gesture.deadline = None;
                (false, None)
            }
            WheelPhase::Moved => {
                if !self.main_wheel_gesture.phase_tracked
                    && !self.main_wheel_gesture.targets.is_empty()
                {
                    self.main_wheel_gesture.deadline =
                        now.checked_add(compositor::WHEEL_SCROLLEND_TIMEOUT);
                }
                (false, self.main_wheel_gesture.deadline)
            }
            WheelPhase::None => {
                self.main_wheel_gesture.phase_tracked = false;
                if !self.main_wheel_gesture.targets.is_empty() {
                    self.main_wheel_gesture.deadline =
                        now.checked_add(compositor::WHEEL_SCROLLEND_TIMEOUT);
                }
                (false, self.main_wheel_gesture.deadline)
            }
            WheelPhase::Ended | WheelPhase::Cancelled => {
                self.main_wheel_gesture.phase_tracked = false;
                self.main_wheel_gesture.deadline = None;
                (self.flush_main_wheel_scrollends(), None)
            }
        }
    }

    /// Fires the main-thread wheel gesture `scrollend` timeout if due by `now`.
    pub(crate) fn on_main_wheel_deadline(&mut self, now: Instant) -> bool {
        if self.main_wheel_gesture.deadline.is_some_and(|d| d <= now) {
            self.main_wheel_gesture.deadline = None;
            return self.flush_main_wheel_scrollends();
        }
        false
    }

    fn flush_main_wheel_scrollends(&mut self) -> bool {
        let mut flushed = false;
        let targets = std::mem::take(&mut self.main_wheel_gesture.targets);
        for (doc, target) in targets {
            if let Some(frame) = self.view_of_mut(doc) {
                if frame.scroll.is_animating(target) {
                    self.main_wheel_gesture.targets.push((doc, target));
                } else {
                    frame.scroll.note_scrollend(target);
                    flushed = true;
                }
            }
        }
        flushed
    }

    /// Whether script, history restoration, or a key scrolled anything in this
    /// frame or its child frames since last asked.
    pub(crate) fn take_scrolled_by_script(&mut self) -> bool {
        let mut moved = std::mem::take(&mut self.scrolled_by_script);
        for child in &mut self.children {
            moved |= child.take_scrolled_by_script();
        }
        moved
    }

    /// Configures cross-document session-history scroll restoration for this
    /// newly committed document (`blink::ScrollRestorer`).
    pub(crate) fn configure_history_scroll_restoration(
        &mut self,
        navigation_type: protocol::renderer::FrameLoadType,
        manual_scroll_restoration: bool,
        scroll_offset: Option<PointF>,
    ) {
        let is_history_or_reload = matches!(
            navigation_type,
            protocol::renderer::FrameLoadType::BackForward
                | protocol::renderer::FrameLoadType::Reload
                | protocol::renderer::FrameLoadType::ReloadBypassingCache
        );
        self.is_history_or_reload_load = is_history_or_reload;
        if !is_history_or_reload {
            self.pending_history_scroll = None;
            self.suppress_fragment_scroll = false;
            return;
        }
        if manual_scroll_restoration {
            self.pending_history_scroll = None;
            self.suppress_fragment_scroll = true;
        } else if let Some(offset) = scroll_offset {
            self.pending_history_scroll = Some(offset);
            self.suppress_fragment_scroll = true;
        } else {
            self.pending_history_scroll = None;
            self.suppress_fragment_scroll = false;
        }
    }

    /// Returns this view's viewport scroll offset if it is settled and safe to
    /// persist to session history, or `None` while awaiting initial layout or
    /// pending history restoration.
    pub(crate) fn history_scroll_offset(&self) -> Option<PointF> {
        if self.pending_history_scroll.is_some()
            || (self.is_history_or_reload_load && self.fragment.is_none())
        {
            return None;
        }
        Some(self.scroll.viewport)
    }

    /// Whether this view or any local child frame has a settled viewport
    /// scroll offset that differs from what was last reported to the browser.
    pub(crate) fn has_dirty_scroll_offset(&self) -> bool {
        self.history_scroll_offset()
            .is_some_and(|offset| self.last_reported_scroll != Some(offset))
            || self.children.iter().any(FrameView::has_dirty_scroll_offset)
    }

    /// Collects `(document_node, viewport_scroll_offset)` for this view and
    /// its local child frames whenever eligible (and either `force` is true or
    /// the offset changed since last reported), updating `last_reported_scroll`.
    pub(crate) fn collect_dirty_scroll_offsets(
        &mut self,
        out: &mut Vec<(NodeId, PointF)>,
        force: bool,
    ) {
        if let Some(offset) = self.history_scroll_offset()
            && (force || self.last_reported_scroll != Some(offset))
        {
            self.last_reported_scroll = Some(offset);
            out.push((self.document_node, offset));
        }
        for child in &mut self.children {
            child.collect_dirty_scroll_offsets(out, force);
        }
    }

    /// Collects dirty scroll offsets only for the subtree rooted at `document`.
    pub(crate) fn collect_frame_dirty_scroll_offsets(
        &mut self,
        document: NodeId,
        out: &mut Vec<(NodeId, PointF)>,
        force: bool,
    ) {
        if let Some(frame) = self.view_of_mut(document) {
            frame.collect_dirty_scroll_offsets(out, force);
        }
    }

    /// Resets `last_reported_scroll` for `document` (e.g. after switching to a
    /// different same-document history entry with no saved offset).
    pub(crate) fn reset_last_reported_scroll(&mut self, document: NodeId) {
        if let Some(frame) = self.view_of_mut(document) {
            frame.last_reported_scroll = None;
        }
    }

    /// Immediately restores a persisted session-history viewport scroll offset
    /// for `document` against its current layout (clamped to scrollable
    /// bounds).
    pub(crate) fn restore_scroll_offset(&mut self, document: NodeId, offset: PointF) {
        let Some(frame) = self.view_of_mut(document) else {
            return;
        };
        frame.pending_history_scroll = None;
        frame.scroll_target = None;
        if let Some(node) = frame.scroll.viewport_node {
            let had_moved = frame.scroll.cancel_smooth(None);
            let clamped = node.clamp(offset);
            let moved = frame.scroll.set_viewport(clamped);
            if moved || had_moved {
                frame.scroll.note_scrollend(None);
                frame.scrolled_by_script = true;
            }
            frame.last_reported_scroll = Some(frame.scroll.viewport);
        }
    }

    /// Immediately scrolls `element` of `document` into view as a fragment
    /// target against its current layout (used for synchronous same-document
    /// history traversal before `hashchange`).
    pub(crate) fn scroll_to_fragment_now(&mut self, document: NodeId, element: NodeId) {
        let before = self.scroll_offsets();
        let mut embedder = None;
        let mut moved_viewport = false;
        if let Some(frame) = self.view_of_mut(document) {
            frame.pending_history_scroll = None;
            frame.scroll_target = None;
            if element == frame.document_node {
                let had_moved = frame.scroll.cancel_smooth(None);
                let moved = frame.scroll.set_viewport(PointF::new(0.0, 0.0));
                if moved || had_moved {
                    frame.scroll.note_scrollend(None);
                    moved_viewport = true;
                }
            } else if let Some(fragment) = frame.fragment.clone()
                && let Some(rect) = frame.scroll.scroll_into_view(
                    &fragment,
                    element,
                    None,
                    scroll::FRAGMENT_ANCHOR_INSTANT,
                )
            {
                frame.paint_dirty = true;
                moved_viewport = true;
                if frame.owner.is_none() {
                    embedder = Some((rect, scroll::FRAGMENT_ANCHOR_INSTANT));
                }
            }
        }
        if let Some(scroll_to_embedder) = embedder {
            self.scroll_to_embedder = Some(scroll_to_embedder);
        }
        if self.containers_moved(&before) || moved_viewport {
            self.scrolled_by_script = true;
        }
    }

    /// Updates `document`'s scroll restoration mode: switching to `"manual"`
    /// cancels any pending cross-document history restoration and suppresses
    /// initial `#fragment` scrolling.
    pub(crate) fn set_manual_scroll_restoration(&mut self, document: NodeId, manual: bool) {
        if let Some(frame) = self.view_of_mut(document)
            && manual
        {
            frame.pending_history_scroll = None;
            frame.suppress_fragment_scroll = true;
        }
    }

    /// Whether `document` should perform initial `#fragment` scrolling after
    /// `DOMContentLoaded`.
    pub(crate) fn should_scroll_to_fragment(&self, document: NodeId) -> bool {
        self.view_of(document).is_none_or(|frame| {
            !frame.suppress_fragment_scroll && frame.pending_history_scroll.is_none()
        })
    }

    /// Whether `document` still has an unapplied cross-document history scroll
    /// offset awaiting restoration.
    pub(crate) fn has_pending_history_scroll(&self, document: NodeId) -> bool {
        self.view_of(document)
            .is_some_and(|frame| frame.pending_history_scroll.is_some())
    }

    /// Performs a final restoration attempt for `document` once its `load`
    /// event has ended and clears any remaining pending history scroll target.
    pub(crate) fn finish_history_scroll_restoration(&mut self, document: NodeId) {
        if let Some(frame) = self.view_of_mut(document) {
            frame.finish_scrolls(true);
            frame.pending_history_scroll = None;
        }
    }

    /// What was scrolled into view since last asked, as its embedder is to
    /// go on with it: its rect in this viewport, and how.
    pub(crate) fn take_scroll_to_embedder(&mut self) -> Option<(RectF, gfx::ScrollIntoViewParams)> {
        self.scroll_to_embedder.take()
    }

    /// `rect` of this viewport is to be in view in the frames around this
    /// tree, as `params` say.
    pub(crate) fn scroll_to_embedder(&mut self, rect: RectF, params: gfx::ScrollIntoViewParams) {
        self.scroll_to_embedder = Some((rect, params));
    }

    /// Script scrolls `target` (a scroll container of the frame showing
    /// `document`, or `document` for its viewport) to `offset` (CSS px),
    /// clamped to what it can scroll as last laid out
    /// (`ScrollState::scroll_to`); what moved is painted again, or (a
    /// layer) moved by the compositor at the commit.
    pub(crate) fn scroll_to(&mut self, document: NodeId, target: NodeId, offset: PointF) {
        self.scroll_to_with_behavior(document, target, offset, ScrollBehaviorOption::Instant);
    }

    /// Like [`Self::scroll_to`], honoring `behavior` (`auto` resolves against
    /// CSS `scroll-behavior`, `instant` cancels active animations, `smooth`
    /// animates smoothly).
    pub(crate) fn scroll_to_with_behavior(
        &mut self,
        document: NodeId,
        target: NodeId,
        offset: PointF,
        behavior: ScrollBehaviorOption,
    ) {
        self.scroll_to_with_behavior_at(document, target, offset, behavior, Instant::now());
    }

    pub(crate) fn scroll_to_with_behavior_at(
        &mut self,
        document: NodeId,
        target: NodeId,
        offset: PointF,
        behavior: ScrollBehaviorOption,
        now: Instant,
    ) {
        let before = self.scroll_offsets();
        let Some(frame) = self.view_of_mut(document) else {
            return;
        };
        let Some(fragment) = frame.fragment.clone() else {
            return;
        };
        let target = (target != document).then_some(target);
        if target.is_none() {
            frame.pending_history_scroll = None;
        }
        if frame
            .scroll
            .scroll_to_with_behavior(&fragment, target, offset, behavior, now)
        {
            self.containers_moved(&before);
            self.scrolled_by_script = true;
        }
    }

    /// Script scrolls `element` into view (`ScrollState::scroll_into_view`)
    /// in the frame showing it, then, unless only the nearest scrolling box
    /// is asked for, in each frame around that one, where its iframe shows
    /// the element now (Blink's `ScrollRectToVisible` going on to the owner
    /// frame), up to this frame, the root of the tree. Its documents' as
    /// `document_of` finds them.
    pub(crate) fn scroll_into_view(
        &mut self,
        element: NodeId,
        document_of: &dyn Fn(NodeId) -> Option<NodeId>,
        params: gfx::ScrollIntoViewParams,
    ) {
        self.scroll_rect_into_view(element, None, document_of, params);
    }

    /// `scroll_into_view` of `element`, or of `inner`, a rect in its
    /// content box (a caret's).
    pub(crate) fn scroll_rect_into_view(
        &mut self,
        element: NodeId,
        inner: Option<RectF>,
        document_of: &dyn Fn(NodeId) -> Option<NodeId>,
        params: gfx::ScrollIntoViewParams,
    ) {
        let before = self.scroll_offsets();
        let mut moved = false;
        let mut reached = None;
        let (mut target, mut inner) = (element, inner);
        while let Some(frame) = document_of(target).and_then(|document| self.view_of_mut(document))
        {
            let Some(fragment) = frame.fragment.clone() else {
                break;
            };
            let viewport = frame.scroll.viewport;
            let had_anim = frame.scroll.has_main_smooth_animations()
                || !frame.scroll.composited_animating.is_empty();
            let Some(rect) = frame
                .scroll
                .scroll_into_view(&fragment, target, inner, params)
            else {
                break;
            };
            let started_anim = frame.scroll.has_main_smooth_animations()
                || !frame.scroll.composited_animating.is_empty();
            if frame.scroll.viewport != viewport || frame.scroll.is_animating(None) {
                frame.pending_history_scroll = None;
                moved = true;
            } else if started_anim && !had_anim {
                moved = true;
            }
            match frame.owner {
                Some((iframe, _)) if !params.nearest_only => (target, inner) = (iframe, Some(rect)),
                // The root of the tree: its embedder's from here.
                None if !params.nearest_only => {
                    reached = Some(rect);
                    break;
                }
                _ => break,
            }
        }
        if let Some(rect) = reached {
            self.scroll_to_embedder = Some((rect, params));
        }
        if self.containers_moved(&before) || moved {
            self.scrolled_by_script = true;
        }
    }

    /// Where `element`'s border box starts in its transform space, as last
    /// pre-painted (`paint::paint_offset`).
    pub(crate) fn paint_offset(&self, element: NodeId) -> Option<PointF> {
        let (fragment, pre) = self.pre.as_ref()?;
        paint::paint_offset(fragment, pre, element)
    }

    /// The last paint's number, if it painted.
    pub(crate) fn last_paint(&self) -> Option<paint::PaintId> {
        self.paint_controller
            .last_artifact()
            .map(|artifact| artifact.id)
    }

    /// Each request's intersection (`paint::intersections`), as the frame's
    /// last pre-paint placed its document: none before the first, and no
    /// target visible before the first paint. `implicit`: what an observer
    /// with no root has for one. `contains`: whether the second node is the
    /// first or in it, in the flat tree.
    pub(crate) fn intersections(
        &self,
        document: NodeId,
        implicit: paint::ImplicitRoot,
        requests: &[paint::IntersectionRequest],
        contains: &dyn Fn(NodeId, NodeId) -> bool,
    ) -> Vec<paint::IntersectionGeometry> {
        let Some((fragment, pre)) = self.pre.as_ref() else {
            return vec![paint::IntersectionGeometry::default(); requests.len()];
        };
        let occlusion = self
            .paint_controller
            .last_artifact()
            .map(|artifact| paint::Occlusion { artifact, contains });
        paint::intersections(
            fragment,
            pre,
            document,
            self.viewport,
            implicit,
            requests,
            occlusion.as_ref(),
        )
    }

    /// Scrolls `element` into view as a fragment is, once the document is
    /// next laid out (an automated check's `ScrollIntoViewIfNeeded`); the
    /// document itself: its viewport to the top.
    pub(crate) fn scroll_into_view_after_layout(&mut self, element: NodeId) {
        self.pending_history_scroll = None;
        self.scroll_target = Some(element);
    }

    /// Scrolls `element` into view in its scroll container `container`
    /// only, once the document is next laid out (the last asked of each
    /// container).
    pub(crate) fn scroll_into_view_in_after_layout(&mut self, container: NodeId, element: NodeId) {
        self.container_scrolls.retain(|(c, _)| *c != container);
        self.container_scrolls.push((container, element));
    }

    /// Style and layout of the document, as each is due, in the operation
    /// `cx` (a frame's, or a member's that reads layout); then the element
    /// to scroll into view, if one waits.
    pub(crate) fn update_style_and_layout(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &mut LocalToken,
        text: &mut TextContext,
        viewport: SizeF,
        device_scale_factor: f32,
    ) {
        self.update_style_and_layout_inner(
            cx,
            token,
            text,
            viewport,
            device_scale_factor,
            LayoutTarget::All,
        );
    }

    /// Style and layout brought up to date only along the ancestor chain from
    /// this view down to `document` (Blink's
    /// `Document::UpdateStyleAndLayoutTreeForNode`): skips unrelated sibling
    /// iframes and any child iframes below `document`.
    pub(crate) fn update_style_and_layout_for(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &mut LocalToken,
        text: &mut TextContext,
        viewport: SizeF,
        device_scale_factor: f32,
        document: NodeId,
    ) {
        self.update_style_and_layout_inner(
            cx,
            token,
            text,
            viewport,
            device_scale_factor,
            LayoutTarget::Through(document),
        );
    }

    fn update_style_and_layout_inner(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &mut LocalToken,
        text: &mut TextContext,
        viewport: SizeF,
        device_scale_factor: f32,
        target: LayoutTarget,
    ) {
        self.update_style_and_layout_only(cx, token, text, viewport, device_scale_factor);
        let target_doc = match target {
            LayoutTarget::All => None,
            LayoutTarget::Through(doc) | LayoutTarget::AncestorsOf(doc) => Some(doc),
        };
        if target_doc != Some(self.document_node) {
            // Each child frame's (or, when `target` is set, only the child
            // frame whose subtree contains `target`), at its iframe's content
            // box (0×0 where the iframe has no box: Blink still styles and
            // lays out such a frame of the same process); laid out again, the
            // frames are pre-painted again.
            let mut children = std::mem::take(&mut self.children);
            for child in &mut children {
                if let Some(doc) = target_doc
                    && child.view_of(doc).is_none()
                {
                    continue;
                }
                let child_viewport = child_viewport(
                    self.box_tree.as_ref(),
                    self.fragment.as_deref(),
                    child.owner,
                );
                child.scrolling_off = child.owner.is_some_and(|(owner, _)| {
                    cx.node_by_id(owner).is_some_and(|iframe| {
                        cx.attribute_value_ns(iframe, None, "scrolling")
                            .is_some_and(|value| scrolling_off(&value.borrow().to_str()))
                    })
                });
                let before = child.fragment.clone();
                if child.viewport != child_viewport
                    && let Some((_, frame)) = child.owner
                {
                    self.resized.push(frame);
                }
                if record_child_viewport_change(
                    &mut child.child_viewport_initialized,
                    child.viewport,
                    child_viewport,
                ) && let Some((_, frame)) = child.owner
                {
                    self.record_resize_event(frame);
                }
                // A child frame whose document isn't to be rendered yet (a sheet
                // that blocks its rendering loads, or its parser hasn't made its
                // body: `Cx::render_blocked`, asked now) is neither styled nor
                // laid out, so it doesn't show unstyled (and its transitions
                // don't start from that style), shown as it last was. Its
                // viewport follows its iframe all the same, so its media
                // queries see its size (Blink's child frame has it from its
                // owner's layout before it is styled). When updating only
                // ancestors for a style-only query (`AncestorsOf`), likewise
                // update the target child's viewport without laying it out.
                let stop_before_child =
                    matches!(target, LayoutTarget::AncestorsOf(doc) if child.document_node == doc);
                if stop_before_child
                    || cx
                        .node_by_id(child.document_node)
                        .is_some_and(|document| cx.render_blocked(document))
                {
                    child.set_viewport_unstyled(child_viewport, device_scale_factor);
                    if target_doc.is_some() {
                        break;
                    }
                    continue;
                }
                child.update_style_and_layout_inner(
                    cx,
                    token,
                    text,
                    child_viewport,
                    device_scale_factor,
                    target,
                );
                self.resized.append(&mut child.resized);
                let laid_out = match (&before, &child.fragment) {
                    (Some(before), Some(after)) => !Arc::ptr_eq(before, after),
                    (None, None) => false,
                    _ => true,
                };
                if laid_out || child.paint_dirty {
                    self.needs_pre_paint = true;
                    self.paint_dirty = true;
                }
                // Scrolled alone: pre-painted again; painted again only if what
                // moved isn't a layer (`containers_moved`,
                // `apply_compositor_scroll`) or a sticky box in it stuck
                // elsewhere (`paint`), as the top-level frame's scrolls are.
                if child.needs_pre_paint || child.scroll.needs_pre_paint {
                    self.needs_pre_paint = true;
                }
                // It is pre-painted and painted with this frame (`child_frames`),
                // never on its own: what it needed, this frame does now. Clear
                // any standalone pre-paint cache created for direct child-frame
                // hit tests (`elementsFromPoint` / `elementFromPoint`) so later
                // queries rebuild against the updated fragment and scroll state.
                if laid_out
                    || child.paint_dirty
                    || child.needs_pre_paint
                    || child.scroll.needs_pre_paint
                {
                    child.pre = None;
                }
                child.paint_dirty = false;
                child.needs_pre_paint = false;
                child.scroll.needs_pre_paint = false;
                if target_doc.is_some() {
                    break;
                }
            }
            self.children = children;
        }
        let completely_loaded = cx
            .node_by_id(self.document_node)
            .is_some_and(|doc| cx.is_completely_loaded(doc));
        self.finish_scrolls(completely_loaded);
    }

    fn finish_scrolls(&mut self, completely_loaded: bool) {
        if let Some(fragment) = &self.fragment {
            for (_, element) in std::mem::take(&mut self.container_scrolls) {
                if self
                    .scroll
                    .scroll_into_view(fragment, element, None, scroll::IN_CONTAINER)
                    .is_some()
                {
                    self.paint_dirty = true;
                }
            }
        }
        if let Some(target) = self.pending_history_scroll
            && let Some(node) = self.scroll.viewport_node
        {
            let had_moved = self.scroll.cancel_smooth(None);
            let clamped = node.clamp(target);
            let moved = self.scroll.set_viewport(clamped);
            if moved || had_moved {
                self.scroll.note_scrollend(None);
                self.scrolled_by_script = true;
            }
            let reached =
                (clamped.x - target.x).abs() <= 0.5 && (clamped.y - target.y).abs() <= 0.5;
            if reached || completely_loaded {
                self.pending_history_scroll = None;
                self.last_reported_scroll = Some(self.scroll.viewport);
            }
        }
        match self.scroll_target.take() {
            // HTML's "scroll to the beginning of the document": respects CSS
            // `scroll-behavior` on the root element.
            Some(target) if target == self.document_node => {
                if let Some(fragment) = self.fragment.clone()
                    && self.scroll.scroll_to_with_behavior(
                        &fragment,
                        None,
                        PointF::new(0.0, 0.0),
                        ScrollBehaviorOption::Auto,
                        Instant::now(),
                    )
                {
                    self.scrolled_by_script = true;
                } else if self.scroll.set_viewport(PointF::new(0.0, 0.0)) {
                    self.scroll.note_scrollend(None);
                    self.scrolled_by_script = true;
                }
            }
            Some(target)
                if let Some(fragment) = &self.fragment
                    && let Some(rect) = self.scroll.scroll_into_view(
                        fragment,
                        target,
                        None,
                        scroll::FRAGMENT_ANCHOR,
                    ) =>
            {
                self.paint_dirty = true;
                self.scrolled_by_script = true;
                // The root of the tree: its embedder's from here.
                if self.owner.is_none() {
                    self.scroll_to_embedder = Some((rect, scroll::FRAGMENT_ANCHOR));
                }
            }
            _ => {}
        }
    }

    /// The frames around the one showing `document` laid out, and its
    /// size from its iframe's box given it, its own document not styled or
    /// laid out (Blink's `LocalDOMWindow::GetViewportSize` lays out the
    /// parent only): whether this view or one below shows it. Nothing of
    /// this view's if it is the one.
    pub(crate) fn update_frames_around(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &mut LocalToken,
        text: &mut TextContext,
        viewport: SizeF,
        device_scale_factor: f32,
        document: NodeId,
    ) -> bool {
        if self.document_node == document {
            return true;
        }
        let Some(index) = self
            .children
            .iter()
            .position(|child| child.view_of(document).is_some())
        else {
            return false;
        };
        self.update_style_and_layout_only(cx, token, text, viewport, device_scale_factor);
        let child = &self.children[index];
        let child_viewport = child_viewport(
            self.box_tree.as_ref(),
            self.fragment.as_deref(),
            child.owner,
        );
        if child.viewport != child_viewport
            && let Some((_, frame)) = child.owner
        {
            self.resized.push(frame);
        }
        let prev_viewport = self.children[index].viewport;
        if record_child_viewport_change(
            &mut self.children[index].child_viewport_initialized,
            prev_viewport,
            child_viewport,
        ) && let Some((_, frame)) = self.children[index].owner
        {
            self.record_resize_event(frame);
        }
        let child = &mut self.children[index];
        if child.document_node == document {
            child.set_viewport_unstyled(child_viewport, device_scale_factor);
        } else {
            child.update_frames_around(
                cx,
                token,
                text,
                child_viewport,
                device_scale_factor,
                document,
            );
            self.resized.append(&mut child.resized);
        }
        true
    }

    /// Style of the document brought up to date, nothing laid out (Blink's
    /// `Document::UpdateStyleAndLayoutTree`; `getComputedStyle` of what
    /// layout doesn't decide): at the viewport it was last given.
    pub(crate) fn update_style(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &mut LocalToken,
        text: &mut TextContext,
    ) {
        // The controls connected since get their UA shadow trees, which
        // style sees (Blink's `ProcessScheduledShadowTreeCreationsNow`).
        cx.create_scheduled_shadow_trees();
        // The `<use>`s whose copies may be out of date copy again (Blink's
        // `SVGUseElement::BuildPendingResource`, before style).
        cx.update_use_trees();
        let snapshot = self.web_fonts.borrow().snapshot(self.document_node);
        let Self {
            document, style, ..
        } = self;
        // The document's URL, which its `<style>`s' `url()`s resolve
        // against: known by its first style update.
        if !style.has_url_context()
            && let Some(base) = cx.parsed_document_url(document.get(cx.gc))
        {
            let referrer = base.to_string();
            style.set_url_context(Some(css::UrlContext::new(base, &referrer)));
        }
        trace_event::in_scope(trace_event::trace_event!("Document::UpdateStyle"), || {
            text.with_document_fonts(snapshot, |text| {
                style.recalc_style(cx, token, document.get(cx.gc), Some(text));
            });
        });
        let doc_ref = document.get(cx.gc);
        let context_version = cx.document_web_font_context_version(doc_ref);
        if self.web_font_context_version != Some(context_version) {
            let origin_key = crate::web_fonts::origin_key_for(cx, doc_ref);
            // What its faces' sources are asked of as they are tried, in
            // layout and canvas text too, where no `Cx` is.
            let mut web_fonts = self.web_fonts.borrow_mut();
            web_fonts.set_content_security_policies(
                self.document_node,
                cx.document_content_security_policies(doc_ref),
            );
            let prohibits_mixed = cx.document_prohibits_mixed_security_contexts(doc_ref);
            let mixed_url = if prohibits_mixed {
                cx.document_url(doc_ref)
                    .map(|url| url.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            web_fonts.set_mixed_content_context(self.document_node, prohibits_mixed, mixed_url);
            web_fonts.set_insecure_requests_policy(
                self.document_node,
                cx.document_insecure_requests_policy(doc_ref),
            );
            drop(web_fonts);
            self.origin_key = origin_key;
            self.web_font_context_version = Some(context_version);
        }
        let font_rules = style.document_font_faces();
        // The images the styles worked out since show: those the list of
        // available images has shown, the others fetched (Blink's style
        // loads its pending images), and looked for again once some came.
        self.load_style_images(cx);
        let document = self.document.get(cx.gc);
        let settled = self.style_images.settle(cx, document);
        if !settled.painted.is_empty() {
            self.paint_controller.invalidate(settled.painted);
            self.paint_dirty = true;
        }
        self.needs_pre_paint |= settled.masks;
        let has_font_rules = !font_rules.is_empty();
        if (has_font_rules || self.has_document_font_rules)
            && self
                .web_fonts
                .borrow_mut()
                .sync_rules(self.document_node, font_rules)
        {
            let restyle_fonts = self.style.invalidate_font_metrics();
            if self.box_tree.is_some() {
                self.invalidate_web_fonts();
            }
            if restyle_fonts {
                let snapshot = self.web_fonts.borrow().snapshot(self.document_node);
                text.with_document_fonts(snapshot, |text| {
                    self.style
                        .recalc_style(cx, token, self.document.get(cx.gc), Some(text));
                });
            }
        }
        self.has_document_font_rules = has_font_rules;
        // Activate any `@font-face` loads triggered by font-relative CSS units
        // (`ch`/`ex`/`cap`/`ic`/`lh`) during style recalculation so empty
        // elements and `getComputedStyle()` settle `local()`/cached faces
        // synchronously and queue network fetches before layout.
        const MAX_STYLE_FONT_PASSES: usize = 4;
        for _ in 0..MAX_STYLE_FONT_PASSES {
            let pending = text.take_pending_web_fonts();
            if pending.is_empty() {
                break;
            }
            let outcome = self.web_fonts.borrow_mut().activate_faces(
                self.document_node,
                &pending,
                &self.origin_key,
                std::time::Instant::now(),
                |name| text.lookup_local_font(name),
            );
            if !outcome.sync_resolved {
                break;
            }
            let restyle_fonts = self.style.invalidate_font_metrics();
            if self.box_tree.is_some() {
                self.invalidate_web_fonts();
            }
            if !restyle_fonts {
                break;
            }
            let snapshot = self.web_fonts.borrow().snapshot(self.document_node);
            text.with_document_fonts(snapshot, |text| {
                self.style
                    .recalc_style(cx, token, self.document.get(cx.gc), Some(text));
            });
        }
    }

    /// The viewport a frame not styled yet is given (one whose rendering is
    /// blocked): its style's environment, which its first style takes, and
    /// what its media queries see meanwhile.
    fn set_viewport_unstyled(&mut self, viewport: SizeF, device_scale_factor: f32) {
        if viewport != self.viewport || device_scale_factor != self.device_scale_factor {
            if device_scale_factor != self.device_scale_factor {
                self.paint_dirty = true;
                self.needs_pre_paint = true;
            }
            self.needs_layout = true;
            self.viewport = viewport;
            self.device_scale_factor = device_scale_factor;
            self.style.set_viewport(viewport, device_scale_factor);
        }
    }

    /// Style brought up to date for `node` in `selected`'s frame (Blink's
    /// `Document::UpdateStyleAndLayoutTreeForElement`): runs style-only first
    /// and upgrades to layout only when `node` (or an inclusive flat-tree
    /// ancestor) depends on a size query container whose layout is pending or
    /// dirty.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors update_style_and_layout_for plus target node"
    )]
    pub(crate) fn update_style_for_element(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &mut LocalToken,
        text: &mut TextContext,
        viewport: SizeF,
        device_scale_factor: f32,
        selected: NodeId,
        node: NodeId,
    ) {
        if selected == self.document_node {
            self.set_viewport_unstyled(viewport, device_scale_factor);
        } else if self.ancestor_layout_dirty_to(selected, cx) {
            // Ancestor style/layout changes can resize a child `<iframe>`'s
            // viewport (affecting `@media`, viewport units, `cq*` fallback, and
            // `@container` inside the child); bring only the ancestor frames
            // strictly above `selected` up to date so `selected` itself stays
            // style-only unless it has size containers (Blink's
            // `Document::UpdateStyleAndLayoutTreeForNode`).
            self.update_style_and_layout_inner(
                cx,
                token,
                text,
                viewport,
                device_scale_factor,
                LayoutTarget::AncestorsOf(selected),
            );
        }
        let Some(frame_own_needs_layout) = ({
            let frame = if self.document_node == selected {
                &mut *self
            } else if let Some(child) = self.view_of_mut(selected) {
                child
            } else {
                &mut *self
            };
            frame.update_style(cx, token, text);
            frame
                .style
                .has_size_containers()
                .then(|| frame.needs_layout || frame.box_tree.is_none())
        }) else {
            return;
        };
        let Some(node_ref) = cx.node_by_id(node) else {
            return;
        };
        let parent_dirty = !frame_own_needs_layout
            && selected != self.document_node
            && self.ancestor_layout_dirty_to(selected, cx);
        let frame_needs_layout = frame_own_needs_layout || parent_dirty;
        let frame = self.view_of(selected).unwrap_or(&*self);
        let frame_doc = frame.document.get(cx.gc);
        let needs_upgrade = if cx.kind(node_ref) == dom::NodeKind::Document {
            frame_needs_layout
                || frame.style.has_pending_containers()
                || cx.layout_tree_flags(frame_doc) != dom::LayoutTreeFlags::CLEAN
        } else {
            let mut upgrade = false;
            let mut at = Some(node_ref);
            while let Some(cur) = at {
                if cx.kind(cur) == dom::NodeKind::Element {
                    let id = cx.node_id(cur);
                    if frame.style.is_container_pending(id) {
                        upgrade = true;
                        break;
                    }
                    if frame.style.is_size_container(id)
                        && (frame_needs_layout
                            || container_outside_layout_dirty(cx, frame_doc, cur))
                    {
                        upgrade = true;
                        break;
                    }
                }
                at = cx.flat_tree_parent(cur);
            }
            upgrade
        };
        if needs_upgrade {
            self.update_style_and_layout_for(
                cx,
                token,
                text,
                viewport,
                device_scale_factor,
                selected,
            );
        }
    }

    /// Finds or fetches the images that newly worked out styles show.
    fn load_style_images(&mut self, cx: &Cx<'_, '_>) {
        let images = self.style.take_images();
        if !images.is_empty() {
            let document = cx.node_id(self.document.get(cx.gc));
            self.style_images.load(cx, document, images);
        }
    }

    fn update_style_and_layout_only(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &mut LocalToken,
        text: &mut TextContext,
        viewport: SizeF,
        device_scale_factor: f32,
    ) {
        let _span = trace_event::trace_event!("LocalFrameView::RunStyleAndLayoutLifecyclePhases");
        let mut layout_dirty = self.fragment.is_none() || std::mem::take(&mut self.needs_layout);
        if viewport != self.viewport || device_scale_factor != self.device_scale_factor {
            if device_scale_factor != self.device_scale_factor {
                self.paint_dirty = true;
                self.needs_pre_paint = true;
            }
            layout_dirty |= viewport != self.viewport;
            self.viewport = viewport;
            self.device_scale_factor = device_scale_factor;
            self.style.set_viewport(viewport, device_scale_factor);
        }
        self.update_style(cx, token, text);
        layout_dirty |=
            std::mem::take(&mut self.needs_layout) || self.style.has_pending_containers();
        let mut final_fragment = None;
        let mut first_anchoring = None;
        // Re-run synchronously when matched `Unloaded` faces settle at once via
        // `local()`, an already-decoded cache hit, or an exhausted source list.
        const MAX_SYNC_FONT_PASSES: usize = 8;
        for attempt in 0..MAX_SYNC_FONT_PASSES {
            let snapshot = self.web_fonts.borrow().snapshot(self.document_node);
            let (updated, fragment) = text.with_document_fonts(snapshot, |text| {
                let document = self.document.get(cx.gc);
                let updated = match &mut self.box_tree {
                    Some(tree) => {
                        // Anything flagged for the boxes: a change that only took
                        // content out (built nothing, shaped nothing) counts too.
                        // When the document has no layout tree flags, skip
                        // `BoxTree::update` in release builds (debug builds verify
                        // it produces an empty update).
                        let rescaled = tree.set_device_scale_factor(device_scale_factor);
                        if !rescaled
                            && cx.layout_tree_flags(document) == dom::LayoutTreeFlags::CLEAN
                        {
                            #[cfg(debug_assertions)]
                            {
                                let update = tree.update(cx, &*token, document, text);
                                debug_assert!(
                                    !update.full
                                        && update.built == 0
                                        && update.shaped == 0
                                        && update.restyled == 0,
                                    "clean document produced unexpected box tree update: {update:?}"
                                );
                            }
                            false
                        } else {
                            let _ = tree.update(cx, &*token, document, text);
                            true
                        }
                    }
                    None => {
                        self.box_tree = Some(BoxTree::build(
                            cx,
                            &*token,
                            document,
                            text,
                            device_scale_factor,
                        ));
                        true
                    }
                };
                layout_dirty |= updated || self.style.has_pending_containers();
                if !layout_dirty {
                    return (false, None);
                }
                let box_tree = self.box_tree.as_mut().expect("built with the style");
                let anchoring = box_tree.take_scroll_anchoring_changes();
                if first_anchoring.is_none() {
                    if let Some(last) = &self.fragment {
                        self.scroll
                            .pick_scroll_anchors(cx, &*token, document, last, viewport, &anchoring);
                    }
                    first_anchoring = Some(anchoring);
                }
                let fragment = if self.style.has_size_containers() {
                    for id in self.style.pending_container_ids() {
                        box_tree.mark_element_needs_layout(id);
                    }
                    let mut callback = FrameContainerCallback {
                        cx,
                        token,
                        document,
                        style: &mut self.style,
                        images: &mut self.style_images,
                        any_updated: false,
                    };
                    let fragment = box_tree.layout_with_containers(viewport, text, &mut callback);
                    let any_updated = callback.any_updated;
                    let drained =
                        self.style
                            .drain_pending_containers(cx, token, document, Some(text));
                    if any_updated || drained {
                        box_tree.clear_stale_container_layout_flags(cx, document);
                    }
                    fragment
                } else {
                    box_tree.layout(viewport, text)
                };
                (true, Some(fragment))
            });
            self.load_style_images(cx);
            let pending = text.take_pending_web_fonts();
            if !pending.is_empty() {
                let outcome = self.web_fonts.borrow_mut().activate_faces(
                    self.document_node,
                    &pending,
                    &self.origin_key,
                    std::time::Instant::now(),
                    |name| text.lookup_local_font(name),
                );
                if outcome.sync_resolved && attempt.saturating_add(1) < MAX_SYNC_FONT_PASSES {
                    if self.style.invalidate_font_metrics() {
                        self.update_style(cx, token, text);
                    }
                    self.box_tree = None;
                    layout_dirty = true;
                    continue;
                }
            }
            if !updated {
                return;
            }
            final_fragment = fragment;
            break;
        }
        let fragment = final_fragment.expect("built and laid out when layout_dirty");
        let anchoring = first_anchoring.expect("scroll anchoring collected on first layout pass");
        let box_tree = self.box_tree.as_mut().expect("built with the style");
        self.document_size = layout::document_size(&fragment);
        // What can be scrolled may have changed.
        let mut viewport_scroll = scroll::viewport_scroll_node(
            &fragment,
            viewport,
            self.document_size,
            box_tree.viewport_overflow(),
        );
        if self.scrolling_off {
            viewport_scroll.user_scrollable_horizontal = false;
            viewport_scroll.user_scrollable_vertical = false;
        }
        self.scroll.viewport_node = Some(scroll::Scroller {
            node: viewport_scroll,
            origin: layout::document_origin(&fragment),
        });
        self.scroll.clamp(box_tree, &fragment);
        self.scroll
            .set_sticky(layout::StickyPositions::new(&fragment, viewport));
        // What the user was reading stays where it was: the compositor
        // takes the offsets at the next commit, as a scroll by script's.
        if !self.scroll.anchors.is_empty()
            && self.scroll.adjust_for_scroll_anchors(
                cx,
                box_tree,
                &fragment,
                viewport,
                &anchoring.disabled,
                device_scale_factor,
            )
        {
            self.scroll.clamp(box_tree, &fragment);
            self.scrolled_by_script = true;
        }
        if self
            .fragment
            .as_ref()
            .is_none_or(|last| !Arc::ptr_eq(last, &fragment))
        {
            self.paint_dirty = true;
            self.needs_pre_paint = true;
        }
        self.fragment = Some(fragment);
    }

    /// Paints the pre-painted fragments if anything they show changed, and
    /// makes the compositor's layers of them, with its wheel event handler
    /// region.
    fn paint(
        &mut self,
        wheel: &WheelListeners,
        dom: &Dom,
        token: &LocalToken,
        text: &mut TextContext,
        svg: &SvgImages,
    ) {
        let (fragment, pre) = self.pre.as_ref().expect("just pre-painted");
        let layers = paint::composited_scrollers(&pre.trees);
        let moved = composited_sticky_keys(&pre.trees, &layers);
        let mut sticky = self.stuck().offsets;
        sticky.retain(|key, _| !moved.contains(key));
        // What paint records of what the compositor scrolls moves only once
        // it is scrolled far enough toward what isn't recorded: a frame
        // scrolled less takes the last paint.
        let viewport = self.cull_viewport();
        let offsets = self.scroll_offsets();
        let recorded_anew = self.paint_controller.update_scroll_records(
            pre,
            &layers,
            &offsets,
            viewport
                .as_ref()
                .map(|viewport| (viewport, self.scroll.viewport)),
        );
        if !(self.paint_dirty
            || recorded_anew
            || self.output.is_none()
            || sticky != self.painted_sticky)
        {
            swap_remote_surfaces(
                std::mem::take(&mut self.remote_surfaces_updated),
                &self.compositor,
                &self.remote_frames,
                &mut self.output,
            );
            if self.wheel_listeners_version != Some(wheel.version) {
                // Only the listeners changed: the same layers, with the
                // region made again.
                let last = self.output.clone().expect("painted");
                let mut property_trees = last.property_trees.clone();
                let artifact = self
                    .paint_controller
                    .last_artifact()
                    .expect("painted")
                    .clone();
                trace_event::in_scope(
                    trace_event::trace_event!("FrameView::set_wheel_event_handler_region"),
                    || {
                        set_wheel_event_handler_region(
                            pre,
                            &layers,
                            &artifact,
                            &mut property_trees,
                            wheel,
                        );
                    },
                );
                self.wheel_listeners_version = Some(wheel.version);
                self.output = Some(Arc::new(PaintOutput {
                    layers: last.layers.clone(),
                    property_trees,
                    canvas_background: last.canvas_background,
                }));
            }
            if let Some(artifact) = self.paint_controller.last_artifact()
                && !self.progress_bars.is_empty()
            {
                let viewport = self.animated_image_viewport();
                self.progress_bars.sync_painted_artifact(
                    artifact,
                    pre,
                    self.scroll.viewport,
                    viewport,
                    std::time::Instant::now(),
                );
            }
            if let Some(artifact) = self.paint_controller.last_artifact()
                && (artifact.has_images || self.animated_images.has_tracks())
            {
                let anim_viewport = self.animated_image_viewport();
                let _ = self.animated_images.sync_painted_artifact(
                    artifact,
                    pre,
                    self.scroll.viewport,
                    anim_viewport,
                    std::time::Instant::now(),
                );
            }
            return;
        }
        // The paint alone: what goes to the compositor after it is the
        // lifecycle's own step, as Chrome's `PushPaintArtifactToCompositor`.
        let paint_tree = trace_event::trace_event!("LocalFrameView::PaintTree");
        let _part = memory::part(Part::Paint);
        let composited_origins: dom::NodeIdHashMap<gfx::PointF> = pre
            .trees
            .scroll_nodes()
            .filter(|(id, _)| layers[id.0])
            .map(|(_, node)| (node.element, node.origin))
            .collect();
        let composited: dom::NodeIdHashSet = composited_origins.keys().copied().collect();
        // The containers that are layers are painted unscrolled: the
        // compositor moves them by their offsets; so are the sticky boxes
        // it moves.
        let unscrolled =
            (!composited.is_empty() || !moved.is_empty()).then(|| pre.unscrolled(&composited));
        let painted = unscrolled.as_ref().unwrap_or(pre);
        let images = FrameImages {
            svg,
            device_scale_factor: self.device_scale_factor,
            missing: RefCell::default(),
            canvases: &self.canvases,
            remote_frames: &self.remote_frames,
            videos: &self.videos,
            canvas_layers: &self.canvas_layers,
            selected: selection_tables(&self.selected, &self.children),
            composition: self.composition.clone(),
            caret: self.caret.filter(|_| self.caret_shown),
            system_colors: self.style.system_colors(),
            animated_images: &self.animated_images,
            progress_bars: &self.progress_bars,
        };
        let mut artifact = self.paint_controller.paint(
            fragment,
            painted,
            self.document_size,
            &images,
            text.glyph_ink(),
        );
        // The SVG images paint asked for at a size not painted yet (just
        // loaded, or in a box or tile of a new size): painted now, and the
        // boxes showing them painted again.
        let missing = images.missing.take();
        if !missing.is_empty() {
            let mut clients = Vec::new();
            dom.read(|cx| {
                for (image, size, client) in missing {
                    if let Some(image) = svg.get(image) {
                        image.prepare(cx, token, text, size, self.device_scale_factor);
                    }
                    clients.extend(client);
                }
            });
            self.paint_controller.invalidate(clients);
            artifact = self.paint_controller.paint(
                fragment,
                painted,
                self.document_size,
                &images,
                text.glyph_ink(),
            );
        }
        drop(paint_tree);
        if artifact.has_animated_progress_bars || !self.progress_bars.is_empty() {
            let viewport = self.animated_image_viewport();
            self.progress_bars.sync_painted_artifact(
                &artifact,
                pre,
                self.scroll.viewport,
                viewport,
                std::time::Instant::now(),
            );
        }
        if artifact.has_images || self.animated_images.has_tracks() {
            let anim_viewport = self.animated_image_viewport();
            let _ = self.animated_images.sync_painted_artifact(
                &artifact,
                pre,
                self.scroll.viewport,
                anim_viewport,
                std::time::Instant::now(),
            );
        }
        let region = trace_event::in_scope(
            trace_event::trace_event!("paint::main_thread_scroll_hit_test_region"),
            || paint::main_thread_scroll_hit_test_region(&artifact, pre, &layers),
        );
        let attribution = trace_event::in_scope(
            trace_event::trace_event!("paint::frame_attribution_region"),
            || paint::frame_attribution_region(&artifact, pre, &layers),
        );
        let remote_ask = trace_event::in_scope(
            trace_event::trace_event!("paint::remote_frame_hit_test_ask"),
            || paint::remote_frame_hit_test_ask(fragment, &artifact, pre, &layers),
        );
        let sticky_boxes = self.sticky_boxes();
        let (painted_layers, mut property_trees) = trace_event::in_scope(
            trace_event::trace_event!("PaintArtifactCompositor::Update"),
            || {
                self.compositor.update(
                    &artifact,
                    &painted.trees,
                    self.document_size,
                    &layers,
                    &region,
                    &attribution,
                    &remote_ask,
                    &sticky_boxes,
                    self.is_main_frame,
                    &|owner| match self.remote_frames.get(&owner) {
                        Some(RemoteFramePaintState::Live(Some(state))) => {
                            Some((state.surface_id, state.deadline_in_frames))
                        }
                        _ => None,
                    },
                    &self.videos,
                )
            },
        );
        trace_event::in_scope(
            trace_event::trace_event!("FrameView::set_wheel_event_handler_region"),
            || {
                set_wheel_event_handler_region(pre, &layers, &artifact, &mut property_trees, wheel);
            },
        );
        self.wheel_listeners_version = Some(wheel.version);
        self.output = Some(Arc::new(PaintOutput {
            layers: painted_layers,
            property_trees,
            canvas_background: artifact.canvas_background,
        }));
        self.painted_sticky = sticky;
        self.composited = composited;
        self.composited_origins = composited_origins;
        self.paint_dirty = false;
        self.remote_surfaces_updated.clear();
    }

    /// The canvases drawn before this frame (the renderer flushed them), each with what it
    /// shows now. One in the tiles is painted again, its snapshot an image in the
    /// layer it is in, so the tiles it covers are rastered again (Blink's
    /// canvas drawn on the CPU while Viz composites on the GPU, not
    /// composited). One that has a layer isn't.
    pub(crate) fn canvases_drawn(&mut self, drawn: Vec<(NodeId, ShownCanvas)>) {
        for (canvas, shown) in drawn {
            match shown {
                ShownCanvas::OnLayer(texture) => {
                    self.add_canvas_layer(canvas);
                    self.canvas_layers.insert(canvas, Some(texture));
                    continue;
                }
                ShownCanvas::InTiles(snapshot) => {
                    self.canvas_layers.remove(&canvas);
                    match snapshot {
                        Some(snapshot) => self.canvases.insert(canvas, snapshot),
                        None => self.canvases.remove(&canvas),
                    };
                }
            }
            self.paint_controller.invalidate([canvas]);
            self.paint_dirty = true;
        }
    }

    /// The snapshots of the canvases that are gone, let go of.
    pub(crate) fn forget_canvases(&mut self, gone: impl Fn(NodeId) -> bool) {
        self.canvases.retain(|&canvas, _| !gone(canvas));
        self.canvas_layers.retain(|&canvas, _| !gone(canvas));
    }

    /// The GPU draws `canvas`: there is a layer for that, from the next paint on.
    fn add_canvas_layer(&mut self, canvas: NodeId) {
        if let Entry::Vacant(new) = self.canvas_layers.entry(canvas) {
            new.insert(None);
            self.canvases.remove(&canvas);
            self.paint_controller.invalidate([canvas]);
            self.paint_dirty = true;
        }
    }

    /// What the canvases that the GPU draws show, each with its layer, once a frame's
    /// layers are made. One that WebGL drew on since the last frame shows that from this one
    /// on, which waits for it in Viz's process; one with no layer, as it isn't shown, keeps
    /// what it drew. There is nothing on one whose context is lost. One that an
    /// `OffscreenCanvas` draws on shows whatever that has presented, which no frame waits for.
    /// And a 2D one shows what [`Self::canvases_drawn`] was told.
    pub(crate) fn show_canvas_layers(
        &mut self,
        dom: &Dom,
        images: &Arc<SharedImages>,
    ) -> impl Iterator<Item = (LayerId, Option<&Texture>)> {
        let compositor = &self.compositor;
        self.canvas_layers
            .iter_mut()
            .filter_map(|(&canvas, shown)| {
                let layer = compositor.foreign_layer(canvas)?;
                dom.read(|cx| {
                    let canvas = cx.node_by_id(canvas)?;
                    if cx.is_canvas_placeholder(canvas) {
                        *shown = cx.canvas_presented(canvas).map(presented_texture);
                    } else if let Some(picture) = cx.show_webgl(canvas) {
                        *shown = picture.map(|(picture, size)| {
                            let image = images.create_webgl(picture);
                            Texture::Image { image, size }
                        });
                    }
                    Some(())
                });
                Some((layer, shown.as_ref()))
            })
    }

    /// Finds again what is drawn as selected, active IME composition underline,
    /// and the caret across this local root and all its same-process child
    /// iframes (Blink's `FrameSelection` per `LocalFrame`), after layout: the
    /// focused text control's selection/caret/composition, or the document's
    /// selection and focused editing host caret. What changed paints its blocks
    /// again (`invalidate`, `invalidate_caret`).
    fn update_selection_and_caret(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &LocalToken,
        text: &mut TextContext,
    ) {
        if self.box_tree.is_none() {
            return;
        }
        let document = self.document.get(cx.gc);
        let page = cx
            .window_of(document)
            .is_some_and(|window| cx.page_focused(window));
        let mut changed = Vec::new();
        let mut composition = None;
        let mut caret = None;
        self.collect_selection_and_caret(
            cx,
            token,
            text,
            page,
            &mut changed,
            &mut composition,
            &mut caret,
        );
        if composition != self.composition {
            for node_id in [
                self.composition.as_ref().map(|(id, _)| *id),
                composition.as_ref().map(|(id, _)| *id),
            ]
            .into_iter()
            .flatten()
            {
                if let Some(node) = cx.node_by_id(node_id) {
                    if cx.kind(node) == dom::NodeKind::Element {
                        changed.push(cx.node_id(node));
                    } else if let Some(parent) = cx.parent(node) {
                        changed.push(cx.node_id(parent));
                    }
                }
            }
            self.composition = composition;
        }
        if !changed.is_empty() {
            self.paint_controller.invalidate(changed);
            self.paint_dirty = true;
        }
        if caret != self.caret {
            let blocks = [self.caret, caret].into_iter().flatten().map(|c| c.block);
            self.paint_controller.invalidate_caret(blocks);
            self.paint_dirty = true;
            self.caret = caret;
            self.caret_shown = true;
            self.caret_moved = true;
        }
    }

    /// Recursively collects this frame's and every same-process child iframe's
    /// selected text (`self.selected`) and lifts the focused frame's active
    /// `caret` and IME `composition` underline up to the local root for
    /// unified painting, blinking, and invalidation.
    #[expect(
        clippy::too_many_arguments,
        reason = "recursive local-frame selection collector threading shared token, text context, and root accumulators"
    )]
    fn collect_selection_and_caret(
        &mut self,
        cx: &Cx<'_, '_>,
        token: &LocalToken,
        text: &mut TextContext,
        page: bool,
        changed: &mut Vec<NodeId>,
        active_composition: &mut Option<(NodeId, paint::CompositionUnderline)>,
        active_caret: &mut Option<paint::Caret>,
    ) {
        let mut selected = HashMap::new();
        if let Some(box_tree) = self.box_tree.as_ref() {
            let document = self.document.get(cx.gc);
            // Blink's `FrameSelection::FrameIsFocusedAndActive`: active
            // selection colors, IME underline, and caret appear only in the
            // focused frame of a focused page.
            let frame_focused = page && cx.is_focused_frame_document(document);
            let control = cx
                .focused_element(document)
                .filter(|control| cx.is_text_editable(*control));
            if control.is_none() {
                crate::selection::add_document(
                    cx,
                    document,
                    frame_focused,
                    &|node| box_tree.is_rendered(node),
                    &mut selected,
                );
                if frame_focused
                    && active_composition.is_none()
                    && let Some(comp) = cx.dom_composition_state(document)
                    && comp.range_start < comp.range_end
                {
                    let thick = comp.preedit_cursor.and_then(|(s, e)| {
                        (s < e).then(|| {
                            comp.range_start.saturating_add(s)..comp.range_start.saturating_add(e)
                        })
                    });
                    *active_composition = Some((
                        cx.node_id(comp.text_node),
                        paint::CompositionUnderline {
                            range: comp.range_start..comp.range_end,
                            thick,
                        },
                    ));
                }
                if frame_focused && active_caret.is_none() {
                    *active_caret = crate::selection::caret(cx, token, document, box_tree, text);
                }
            }
            if let Some(control) = control
                && let Some(selection) = cx.editable_text_selection(control)
            {
                let editor_text = cx.inner_editor_text(control);
                if frame_focused
                    && active_composition.is_none()
                    && let Some(comp) = cx.composition_state(control)
                    && comp.range_start < comp.range_end
                    && let Some(node) = editor_text
                {
                    let thick = comp.preedit_cursor.and_then(|(s, e)| {
                        (s < e).then(|| {
                            comp.range_start.saturating_add(s)..comp.range_start.saturating_add(e)
                        })
                    });
                    *active_composition = Some((
                        cx.node_id(node),
                        paint::CompositionUnderline {
                            range: comp.range_start..comp.range_end,
                            thick,
                        },
                    ));
                }
                if selection.start < selection.end {
                    if let Some(node) = editor_text {
                        selected.insert(
                            cx.node_id(node),
                            paint::TextSelection {
                                range: selection.start..selection.end,
                                active: frame_focused,
                            },
                        );
                    }
                } else if frame_focused
                    && active_caret.is_none()
                    && cx
                        .attribute_value_by_id(control, dom::names::local::READONLY)
                        .is_none()
                {
                    *active_caret =
                        control_caret(cx, token, control, selection.start, box_tree, text);
                }
            }
        }
        changed.extend(selection_changes(cx, &self.selected, &selected));
        self.selected = selected;
        for child in &mut self.children {
            child.collect_selection_and_caret(
                cx,
                token,
                text,
                page,
                changed,
                active_composition,
                active_caret,
            );
        }
    }

    /// Whether the caret came, went or moved since this was last asked:
    /// its blinking starts again, shown (Blink's `FrameCaret::
    /// StartBlinkCaret`).
    pub(crate) fn take_caret_moved(&mut self) -> bool {
        std::mem::take(&mut self.caret_moved)
    }

    /// Whether there is a caret to blink.
    pub(crate) fn has_caret(&self) -> bool {
        self.caret.is_some()
    }

    /// The caret blinks: shown if it was hidden, else hidden; only its
    /// block paints again.
    pub(crate) fn blink_caret(&mut self) {
        let Some(caret) = self.caret else {
            return;
        };
        self.caret_shown = !self.caret_shown;
        self.paint_controller.invalidate_caret([caret.block]);
        self.paint_dirty = true;
    }

    /// Returns `(editable, ime_enabled)` for this local root's focused text
    /// control or `contenteditable` editing host without touching `TextContext`
    /// (so non-editable frames never force lazy font initialization).
    pub(crate) fn text_input_flags(&self, cx: &Cx<'_, '_>) -> (bool, bool) {
        match self.focused_editable(cx) {
            Some((_, FocusedEditable::TextControl(el))) => {
                let ime_enabled = cx.input_kind(el) != Some(dom::InputKind::Password);
                (true, ime_enabled)
            }
            Some((_, FocusedEditable::ContentEditable)) => (true, true),
            None => (false, false),
        }
    }

    /// Computes this local root's [`protocol::renderer::TextInputState`]
    /// (`editable`, `ime_enabled`, and `caret_rect` in this local root's
    /// viewport CSS px) for OS IME cursor placement and browser shortcut
    /// routing (covering both form text controls and `contenteditable`).
    pub(crate) fn text_input_state(
        &self,
        cx: &Cx<'_, '_>,
        token: &LocalToken,
        text: &mut TextContext,
    ) -> protocol::renderer::TextInputState {
        let Some((focused_doc_id, focused)) = self.focused_editable(cx) else {
            return protocol::renderer::TextInputState::default();
        };
        let (ime_enabled, caret_rect) = match focused {
            FocusedEditable::TextControl(control) => {
                let ime_enabled = cx.input_kind(control) != Some(dom::InputKind::Password);
                let caret_rect = self.view_of(focused_doc_id).and_then(|focused_view| {
                    let (box_tree, fragment) = (
                        focused_view.box_tree.as_ref()?,
                        focused_view.fragment.as_ref()?,
                    );
                    let selection = cx.editable_text_selection(control)?;
                    let offset = match selection.direction {
                        dom::SelectionDirection::Backward => selection.start,
                        _ => selection.end,
                    };
                    let caret = control_caret(cx, token, control, offset, box_tree, text)?;
                    let block_fragment = box_tree.fragment_of(fragment, caret.block)?;
                    let local_rect = in_anonymous_blocks(block_fragment, caret.at)?;
                    let view_rect = focused_view
                        .geometry()?
                        .map_content_rect(caret.block, local_rect)?;
                    self.map_rect_from_descendant(focused_doc_id, view_rect)
                });
                (ime_enabled, caret_rect)
            }
            FocusedEditable::ContentEditable => {
                let caret_rect = self.view_of(focused_doc_id).and_then(|focused_view| {
                    let (box_tree, fragment) = (
                        focused_view.box_tree.as_ref()?,
                        focused_view.fragment.as_ref()?,
                    );
                    let focused_doc = cx.node_by_id(focused_doc_id)?;
                    let caret =
                        crate::selection::focus_caret(cx, token, focused_doc, box_tree, text)?;
                    let block_fragment = box_tree.fragment_of(fragment, caret.block)?;
                    let local_rect = in_anonymous_blocks(block_fragment, caret.at)?;
                    let view_rect = focused_view
                        .geometry()?
                        .map_content_rect(caret.block, local_rect)?;
                    self.map_rect_from_descendant(focused_doc_id, view_rect)
                });
                (true, caret_rect)
            }
        };
        protocol::renderer::TextInputState {
            editable: true,
            ime_enabled,
            caret_rect,
        }
        .sanitized()
    }

    fn focused_editable<'gc>(&self, cx: &Cx<'_, 'gc>) -> Option<(NodeId, FocusedEditable<'gc>)> {
        let root_doc = self.document.get(cx.gc);
        let page = cx
            .window_of(root_doc)
            .is_some_and(|window| cx.page_focused(window));
        if !page {
            return None;
        }
        let focused_doc = match cx.focused_frame_state(cx.top_document(root_doc)) {
            dom::FocusedFrameState::Local(doc) => doc,
            dom::FocusedFrameState::Remote(_) | dom::FocusedFrameState::Elsewhere => return None,
        };
        let focused_doc_id = cx.node_id(focused_doc);
        let _ = self.view_of(focused_doc_id)?;
        let focused_el = cx.focused_element(focused_doc)?;
        if !cx.is_connected(focused_el) || cx.is_inert(focused_el) {
            return None;
        }
        if cx.is_text_editable(focused_el) {
            let mutable = cx
                .attribute_value_by_id(focused_el, dom::names::local::READONLY)
                .is_none()
                && !cx.is_disabled_form_control(focused_el);
            return mutable.then_some((focused_doc_id, FocusedEditable::TextControl(focused_el)));
        }
        if cx.is_editable(focused_el) {
            return Some((focused_doc_id, FocusedEditable::ContentEditable));
        }
        None
    }

    fn map_rect_from_descendant(&self, target_doc: NodeId, rect: RectF) -> Option<RectF> {
        if self.document_node == target_doc {
            return Some(rect);
        }
        for child in &self.children {
            if let Some(child_rect) = child.map_rect_from_descendant(target_doc, rect) {
                let (iframe_id, _) = child.owner?;
                let fragment = self.fragment.as_ref()?;
                let box_tree = self.box_tree.as_ref()?;
                let iframe_frag = box_tree.fragment_of(fragment, iframe_id)?;
                let (b, p) = (&iframe_frag.border, &iframe_frag.padding);
                return self.geometry()?.map_content_rect(
                    iframe_id,
                    child_rect.offset(b.left + p.left, b.top + p.top),
                );
            }
        }
        None
    }

    /// The sticky boxes as layout has them, for the compositor's nodes.
    fn sticky_boxes(&self) -> compositing::StickyBoxes {
        let mut boxes = compositing::StickyBoxes {
            offsets: self.scroll.stuck.offsets.clone(),
            ..Default::default()
        };
        boxes
            .scroll
            .insert(compositor::ElementId::VIEWPORT, self.scroll.viewport);
        for (element, offset) in self.scroll_offsets() {
            boxes
                .scroll
                .insert(compositing::element_id(element), offset);
        }
        self.collect_sticky(&mut boxes);
        boxes
    }

    /// The frame tree's sticky boxes: this frame's constraints and
    /// offsets, then its children's.
    fn collect_sticky(&self, boxes: &mut compositing::StickyBoxes) {
        let positions = &self.scroll.sticky.boxes;
        for c in positions {
            let around = c
                .shifting_containing_block
                .map(|index| positions[index].key);
            boxes.constraints.insert(c.key, (c.clone(), around));
        }
        for child in &self.children {
            boxes.offsets.extend(&child.scroll.stuck.offsets);
            child.collect_sticky(boxes);
        }
    }

    /// How far each sticky box in the frame tree sticks and may move, the
    /// child frames' too: pre-paint offsets their boxes in the one paint of
    /// the tree.
    fn stuck(&self) -> paint::StickyState {
        let mut stuck = self.scroll.stuck.clone();
        self.collect_child_stuck(&mut stuck);
        stuck
    }

    fn collect_child_stuck(&self, stuck: &mut paint::StickyState) {
        for child in &self.children {
            stuck.offsets.extend(&child.scroll.stuck.offsets);
            stuck.reaches.extend(&child.scroll.stuck.reaches);
            child.collect_child_stuck(stuck);
        }
    }

    /// Every scroll offset in the frame tree but this frame's viewport's:
    /// its containers, and each child frame's viewport (by its document)
    /// and containers.
    fn scroll_offsets(&self) -> paint::ScrollOffsets {
        let mut offsets = self.scroll.containers.clone();
        self.collect_child_scroll_offsets(&mut offsets);
        offsets
    }

    fn collect_child_scroll_offsets(&self, offsets: &mut paint::ScrollOffsets) {
        for child in &self.children {
            offsets.insert(child.document_node, child.scroll.viewport);
            offsets.extend(&child.scroll.containers);
            child.collect_child_scroll_offsets(offsets);
        }
    }

    /// The last layout's geometry, found from the elements' boxes
    /// (`layout::BoxTree::geometry`): the box tree and the fragments are
    /// updated together, so they agree.
    fn geometry(&self) -> Option<layout::Geometry<'_>> {
        Some(self.box_tree.as_ref()?.geometry(
            self.fragment.as_ref()?,
            self.scroll.viewport,
            &self.scroll.containers,
            &self.scroll.stuck.offsets,
        ))
    }

    /// `element`'s box as last laid out.
    pub(crate) fn element_box(&self, element: NodeId) -> Option<ElementBox> {
        let mut found = self.geometry()?.element_box(element)?;
        // A sticky box's insets are resolved against its scrollport,
        // which only its constraints know.
        if let Some(constraints) = self.scroll.sticky.get((element, None))
            && let Some(block) = &mut found.block
        {
            for (inset, resolved) in block.inset.iter_mut().zip(constraints.resolved_inset) {
                *inset = resolved.unwrap_or(0.0);
            }
        }
        Some(found)
    }

    /// `element`'s boxes' border boxes as last laid out, CSS px of the
    /// viewport.
    pub(crate) fn client_rects(&self, element: NodeId) -> Vec<RectF> {
        self.geometry()
            .map(|geometry| geometry.client_rects(element))
            .unwrap_or_default()
    }

    /// `element`'s scrollable overflow as last laid out
    /// (`layout::scroll_size`).
    pub(crate) fn scroll_size(&self, element: NodeId) -> Option<SizeF> {
        self.geometry()?.scroll_size(element)
    }

    /// `element`'s box model as last laid out, CSS px of the viewport, as
    /// `client_rects` places it (`layout::box_quads`).
    /// Each document's (this view's and those below) style's count of its
    /// sheets' collections (`style::StyleEngine::sheets_version`).
    pub(crate) fn sheets_versions(&self, versions: &mut Vec<(NodeId, u64)>) {
        versions.push((self.document_node, self.style.sheets_version()));
        for child in &self.children {
            child.sheets_versions(versions);
        }
    }

    /// The fonts of the text runs `counts` picks, as last laid out
    /// (`layout::platform_fonts`).
    pub(crate) fn platform_fonts(
        &self,
        counts: &dyn Fn(&layout::TextFragment) -> bool,
    ) -> Vec<layout::PlatformFont> {
        self.fragment
            .as_ref()
            .map(|fragment| layout::platform_fonts(fragment, counts))
            .unwrap_or_default()
    }

    /// What `element`'s own style is cascaded from, as its document's
    /// last style recalc matched it (`style::StyleEngine::explain`).
    pub(crate) fn explain_style<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
    ) -> Option<style::Explained> {
        self.style.explain(cx, element)
    }

    /// Computes `element`'s `::backdrop` style on demand
    /// (`style::StyleEngine::backdrop_style_for`).
    pub(crate) fn backdrop_style_for<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        token: &dom::LocalToken,
        text: &mut TextContext,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        let snapshot = self.web_fonts.borrow().snapshot(self.document_node);
        text.with_document_fonts(snapshot, |text| {
            self.style
                .backdrop_style_for(cx, element, token, Some(text))
        })
    }

    /// The `@keyframes` named `name` that `element`'s animations find
    /// (`style::StyleEngine::keyframes_rule`).
    pub(crate) fn keyframes_rule<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        name: &str,
    ) -> Option<Arc<css::KeyframesRule>> {
        self.style.keyframes_rule(cx, element, name)
    }

    /// `element`'s pseudo-element `pseudo`'s box model (its own, if none),
    /// as `layout::box_quads` has it, in the viewport.
    pub(crate) fn pseudo_box_quads(
        &self,
        element: NodeId,
        pseudo: Option<computed_style::PseudoId>,
    ) -> Option<layout::BoxQuads> {
        if pseudo.is_none() {
            return self.geometry()?.box_quads(element);
        }
        // A pseudo-element's boxes aren't in the indexes: found by walking.
        let fragment = self.fragment.as_ref()?;
        layout::pseudo_box_quads(
            fragment,
            self.scroll.viewport,
            &self.scroll.containers,
            &self.scroll.stuck.offsets,
            element,
            pseudo,
        )
    }

    /// `element`'s border boxes as quads as last laid out, CSS px of the
    /// viewport (`layout::border_quads`).
    pub(crate) fn border_quads(&self, element: NodeId) -> Vec<layout::Quad> {
        self.geometry()
            .map(|geometry| geometry.border_quads(element))
            .unwrap_or_default()
    }

    /// Whether `element` is a box the user scrolls: a scroll container
    /// with more than its padding box to show (Blink's
    /// `LayoutBox::IsUserScrollable`).
    pub(crate) fn is_user_scrollable(&self, element: NodeId) -> bool {
        let (Some(tree), Some(view)) = (self.box_tree.as_ref(), self.fragment.as_ref()) else {
            return false;
        };
        scroll::scroller_of(tree, view, element).is_some_and(|scroller| {
            let (all, port) = (scroller.node.bounds, scroller.node.container_bounds);
            all.width > port.width || all.height > port.height
        })
    }

    /// The boxes of text `text`'s data from `start` to `end`, CSS px of the
    /// viewport, as last laid out (`layout::text_rects`); empty without a
    /// box or a layout.
    pub(crate) fn text_rects(&self, text: NodeId, start: u32, end: u32) -> Vec<RectF> {
        self.geometry()
            .map(|geometry| geometry.text_rects(text, start, end))
            .unwrap_or_default()
    }

    /// Rendered text of `element` per HTML § 3.2.6.1 (`BoxTree::rendered_text`);
    /// `None` without a built box tree or when `element` is not being rendered.
    pub(crate) fn rendered_text<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        token: &LocalToken,
        element: NodeRef<'gc>,
    ) -> Option<String> {
        self.box_tree.as_ref()?.rendered_text(cx, token, element)
    }

    /// The first place a caret can be in editing host `host`, as last laid
    /// out (`layout::first_caret_position`); its start without a layout.
    pub(crate) fn first_caret_position<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        host: NodeRef<'gc>,
    ) -> (NodeRef<'gc>, u32) {
        match (&self.box_tree, &self.fragment) {
            (Some(box_tree), Some(fragment)) => {
                layout::first_caret_position(cx, box_tree, fragment, host)
            }
            _ => (host, 0),
        }
    }

    /// An SVG element's geometry, CSS px of the viewport, as last laid out
    /// (`layout::svg_geometry`); the default if no `<svg>` around it has a
    /// box.
    pub(crate) fn svg_geometry(&self, element: SvgElement<'_, '_>) -> SvgGeometry {
        self.geometry()
            .and_then(|geometry| geometry.svg_geometry(element))
            .unwrap_or_default()
    }

    /// An SVG shape's path for its length, as laid out
    /// (`layout::svg_shape_path`).
    pub(crate) fn svg_shape_path(&self, element: SvgElement<'_, '_>) -> Option<gfx::Path> {
        self.geometry()?.svg_shape_path(element)
    }

    /// Whether `point` is in an SVG shape's fill or stroke area, as laid
    /// out (`paint::svg_shape_contains`); `false` without a layout node.
    pub(crate) fn svg_point_in_shape(
        &self,
        element: SvgElement<'_, '_>,
        point: PointF,
        stroke: bool,
    ) -> bool {
        self.geometry()
            .and_then(|geometry| geometry.svg_node(element))
            .is_some_and(|node| paint::svg_shape_contains(node, point, stroke))
    }

    /// An SVG text element's characters, as laid out.
    pub(crate) fn svg_text_chars(&self, element: SvgElement<'_, '_>) -> Vec<SvgTextChar> {
        self.geometry()
            .map(|geometry| geometry.svg_text_chars(element))
            .unwrap_or_default()
    }

    /// The viewport as last laid out.
    pub(crate) fn script_viewport(&self) -> Viewport {
        Viewport {
            size: self.viewport,
            device_scale_factor: self.device_scale_factor,
            scroll: self.scroll.viewport,
            content_size: self.document_size,
        }
    }

    /// The topmost element at `point` (CSS px of the viewport) as laid
    /// out (a hit test), pre-painted first if it isn't; none before the
    /// first layout or outside every box.
    pub(crate) fn element_at(&mut self, point: PointF) -> Option<NodeId> {
        self.hit_test(point).element
    }

    /// `element_at`, and whether what it hit there is a run of the
    /// element's text.
    pub(crate) fn hit_test(&mut self, point: PointF) -> dom_api::Hit {
        if self.fragment.is_none() {
            return dom_api::Hit::default();
        }
        self.update_pre_paint();
        let Some((fragment, pre)) = self.pre.as_ref() else {
            return dom_api::Hit::default();
        };
        let viewport = self.scroll.viewport;
        let hit = paint::hit_test(
            fragment,
            pre,
            PointF::new(point.x + viewport.x, point.y + viewport.y),
        );
        dom_api::Hit {
            element: hit.node,
            text: hit.text,
            hit_backdrop: hit.hit_backdrop,
        }
    }

    /// Exact hit test for `RendererMsg::HitTestAt`: returns `(owner, child_point)`
    /// iff `point` (viewport CSS px) hits the content box of one of the live
    /// remote `<iframe>` owners in `remote_owners`, respecting its overflow
    /// clip's `border-radius`, `clip-path`, CSS transforms, and overlapping local content.
    pub(crate) fn hit_test_remote_frame(
        &mut self,
        point: PointF,
        remote_owners: &gfx::NodeIdHashSet,
    ) -> Option<(NodeId, PointF)> {
        if self.fragment.is_none() || remote_owners.is_empty() {
            return None;
        }
        self.update_pre_paint();
        let (fragment, pre) = self.pre.as_ref()?;
        let viewport = self.scroll.viewport;
        let doc_point = PointF::new(point.x + viewport.x, point.y + viewport.y);
        let hit = if self.children.is_empty() {
            paint::hit_test_remote_frame(fragment, pre, doc_point, remote_owners)
        } else {
            let mut candidates = remote_owners.clone();
            for child in &self.children {
                if let Some((owner, _)) = child.owner {
                    candidates.insert(owner);
                }
            }
            paint::hit_test_remote_frame(fragment, pre, doc_point, &candidates)
        };
        let (owner, child_point) = hit?;
        if remote_owners.contains(&owner) {
            return Some((owner, child_point));
        }
        let child = self
            .children
            .iter_mut()
            .find(|child| child.owner.is_some_and(|(id, _)| id == owner))?;
        child.hit_test_remote_frame(child_point, remote_owners)
    }

    /// Sets whether user scrolling of this local root's viewport is disabled by
    /// an embedding `<iframe scrolling="no">` (`VisualProperties::scrolling_disabled`).
    pub(crate) fn set_scrolling_disabled(&mut self, disabled: bool) {
        if self.scrolling_off == disabled {
            return;
        }
        self.scrolling_off = disabled;
        if let Some(viewport) = &mut self.scroll.viewport_node {
            if disabled {
                viewport.node.user_scrollable_horizontal = false;
                viewport.node.user_scrollable_vertical = false;
            } else if let (Some(box_tree), Some(fragment)) = (&self.box_tree, &self.fragment) {
                viewport.node = scroll::viewport_scroll_node(
                    fragment,
                    self.viewport,
                    self.document_size,
                    box_tree.viewport_overflow(),
                );
            }
        }
        self.pre = None;
    }

    /// A wheel at `point` (CSS px of the viewport) scrolling by `delta` on
    /// the main thread (the compositor sent it here: a container under it
    /// isn't a layer, or a listener there may have canceled it):
    /// pre-painted first; the innermost container under it that can move
    /// takes what it can, those around it the rest, through the child
    /// frames' viewports out to their iframes' frames, then the viewport.
    /// Whether anything moved; a container that isn't a layer is painted
    /// where it scrolled to.
    #[cfg(test)]
    pub(crate) fn wheel(&mut self, point: PointF, delta: PointF) -> bool {
        self.wheel_with_remaining(point, delta).0
    }

    /// Like `wheel`, also returning the unconsumed CSS-pixel delta for
    /// cross-process scroll bubbling.
    #[cfg(test)]
    pub(crate) fn wheel_with_remaining(&mut self, point: PointF, delta: PointF) -> (bool, PointF) {
        let (moved, remaining, _) =
            self.wheel_with_remaining_and_behavior(point, delta, false, Instant::now());
        (moved, remaining)
    }

    /// Like `wheel_with_remaining`, optionally starting smooth curves for
    /// windowed discrete wheel lines and returning the `(document, target)`
    /// scrollers that moved for `scrollend` gesture tracking.
    pub(crate) fn wheel_with_remaining_and_behavior(
        &mut self,
        point: PointF,
        delta: PointF,
        smooth: bool,
        now: Instant,
    ) -> (bool, PointF, Vec<(NodeId, Option<NodeId>)>) {
        if self.fragment.is_none() {
            return (false, delta, Vec::new());
        }
        self.update_pre_paint();
        let Some((fragment, pre)) = &self.pre else {
            return (false, delta, Vec::new());
        };
        let before = self.scroll_offsets();
        let doc = self.document_node;
        let children = &mut self.children;
        let mut child_targets = Vec::new();
        let (scrolled, remaining, local_targets) = self.scroll.wheel_with_remaining(
            pre,
            fragment,
            point,
            delta,
            smooth.then_some(now),
            &mut |iframe, element, scroller, rest| {
                let Some(child) = child_view_mut(children, iframe) else {
                    return false;
                };
                let target = (child.document_node != element).then_some(element);
                let moved = if smooth {
                    let mut dest = child
                        .scroll
                        .active_smooth_target(target)
                        .unwrap_or_else(|| child.scroll.current_offset(target));
                    scroller.scroll_by(&mut dest, rest)
                        && child.scroll.start_or_retarget_smooth(target, dest, now)
                } else {
                    let m = child.scroll.scroll_by(target, scroller, rest);
                    if m {
                        let _ = child.scroll.cancel_smooth(target);
                    }
                    m
                };
                if moved {
                    if target.is_none() {
                        child.pending_history_scroll = None;
                    }
                    child_targets.push((child.document_node, target));
                }
                moved
            },
        );
        if scrolled.viewport {
            self.pending_history_scroll = None;
        }
        let mut moved_targets = child_targets;
        for target in local_targets {
            moved_targets.push((doc, target));
        }
        let moved = self.containers_moved(&before);
        (
            scrolled.viewport || scrolled.containers || moved,
            remaining,
            moved_targets,
        )
    }

    /// A scrolling key (`ScrollState::keyboard`) from the boxes around
    /// `chain` (the focused element, or what the mouse last went down on,
    /// and its ancestors, each frame's document among them, out through
    /// the frames), in this frame or a child frame: pre-painted first.
    /// Whether it is done with: anything moved, or an `overscroll-behavior`
    /// keeps it from going on. What moved is painted again or (a layer)
    /// moved by the compositor at the commit, as script's scrolling is.
    pub(crate) fn keyboard_scroll(
        &mut self,
        chain: &[NodeId],
        key: ScrollKey,
        shift: bool,
    ) -> bool {
        self.keyboard_scroll_at(chain, key, shift, Instant::now())
    }

    pub(crate) fn keyboard_scroll_at(
        &mut self,
        chain: &[NodeId],
        key: ScrollKey,
        shift: bool,
        now: Instant,
    ) -> bool {
        if self.fragment.is_none() {
            return false;
        }
        self.update_pre_paint();
        let Some((fragment, pre)) = &self.pre else {
            return false;
        };
        let before = self.scroll_offsets();
        let smooth = self.smooth_scroll_gestures;
        let doc = self.document_node;
        let children = &mut self.children;
        let mut child_moved_target: Option<(NodeId, Option<NodeId>)> = None;
        let (scrolled, local_target) = self.scroll.keyboard(
            (fragment, pre),
            chain,
            key,
            shift,
            smooth.then_some(now),
            &mut |iframe, element, scroller, step| {
                let Some(child) = child_view_mut(children, iframe) else {
                    return false;
                };
                let target = (child.document_node != element).then_some(element);
                let moved = if smooth {
                    let mut dest = child
                        .scroll
                        .active_smooth_target(target)
                        .unwrap_or_else(|| child.scroll.current_offset(target));
                    scroller.scroll_by(&mut dest, step)
                        && child.scroll.start_or_retarget_smooth(target, dest, now)
                } else {
                    let m = child.scroll.scroll_by(target, scroller, step);
                    if m {
                        let _ = child.scroll.cancel_smooth(target);
                    }
                    m
                };
                if moved {
                    if target.is_none() {
                        child.pending_history_scroll = None;
                    }
                    child_moved_target = Some((child.document_node, target));
                }
                moved
            },
        );
        if scrolled.viewport {
            self.pending_history_scroll = None;
        }
        let moved_target = child_moved_target.or_else(|| local_target.map(|t| (doc, t)));
        if let Some((target_doc, target)) = moved_target {
            if let Some(prev) = self.held_scroll_key
                && (prev.doc != target_doc || prev.target != target)
            {
                let _ = self.release_held_scroll_key();
            }
            if let Some(deadline) = now.checked_add(KEY_SCROLLEND_TIMEOUT) {
                self.held_scroll_key = Some(HeldScrollKey {
                    key,
                    doc: target_doc,
                    target,
                    deadline,
                });
            }
        }
        let moved = self.containers_moved(&before) || scrolled.viewport || scrolled.containers;
        self.scrolled_by_script |= moved;
        moved || scrolled.kept
    }

    /// Whether a scroll offset in the frame tree moved since `before`
    /// (`scroll_offsets`'s), a container that isn't a layer painted where
    /// it scrolled to.
    fn containers_moved(&mut self, before: &paint::ScrollOffsets) -> bool {
        let after = self.scroll_offsets();
        let moved: Vec<NodeId> = after
            .iter()
            .filter(|(element, offset)| {
                before.get(element).copied().unwrap_or_default() != **offset
            })
            .map(|(element, _)| *element)
            .collect();
        self.paint_dirty |= moved
            .iter()
            .any(|element| !self.composited.contains(element));
        !moved.is_empty()
    }

    /// `point` (CSS px of this frame's viewport) in the viewport of the
    /// frame below showing `document` (Blink's `ConvertFromRootFrame`):
    /// through its iframes' transforms and scroll offsets, pre-painted
    /// first. None if no frame below shows it, or before the first layout.
    pub(crate) fn point_in_frame(&mut self, document: NodeId, point: PointF) -> Option<PointF> {
        if document == self.document_node {
            return Some(point);
        }
        let (iframe, _) = self.view_of(document)?.owner?;
        self.fragment.as_ref()?;
        self.update_pre_paint();
        let (_, pre) = self.pre.as_ref()?;
        let viewport = self.scroll.viewport;
        pre.point_in_child_frame(
            iframe,
            PointF::new(point.x + viewport.x, point.y + viewport.y),
        )
    }

    /// `point_in_frame` the other way: `point` in the viewport of the frame
    /// showing `document` in this frame's.
    pub(crate) fn point_from_frame(&mut self, document: NodeId, point: PointF) -> Option<PointF> {
        if document == self.document_node {
            return Some(point);
        }
        let (iframe, _) = self.view_of(document)?.owner?;
        self.fragment.as_ref()?;
        self.update_pre_paint();
        let (_, pre) = self.pre.as_ref()?;
        let viewport = self.scroll.viewport;
        let at = pre.point_from_child_frame(iframe, point)?;
        Some(PointF::new(at.x - viewport.x, at.y - viewport.y))
    }

    /// Every element at `point` (CSS px of the viewport), the topmost
    /// first (a hit test), pre-painted first; none before the first
    /// layout.
    pub(crate) fn elements_at(&mut self, point: PointF) -> Vec<NodeId> {
        if self.fragment.is_none() {
            return Vec::new();
        }
        self.update_pre_paint();
        let Some((fragment, pre)) = self.pre.as_ref() else {
            return Vec::new();
        };
        let viewport = self.scroll.viewport;
        paint::hit_test_all(
            fragment,
            pre,
            PointF::new(point.x + viewport.x, point.y + viewport.y),
        )
    }

    /// The viewport's scroll offset, for the compositor.
    pub(crate) fn viewport_scroll_offset(&self) -> PointF {
        self.scroll.viewport
    }

    /// The viewport as a scroller, for the compositor; `None` before the
    /// first layout.
    pub(crate) fn viewport_scroll_node(&self) -> Option<ScrollNode> {
        self.scroll.viewport_node.map(|viewport| viewport.node)
    }

    /// Whether the document's root element (`<html>`) is right-to-left
    /// (`direction: rtl`), placing vertical overlay scrollbars on the left edge.
    pub(crate) fn viewport_is_rtl(&self) -> bool {
        self.fragment
            .as_ref()
            .and_then(|view| view.children.first())
            .is_some_and(|root| {
                root.fragment.role == layout::BoxRole::RootElement
                    && root.fragment.style.rare_inherited.direction
                        == computed_style::Direction::Rtl
            })
    }

    /// What the page says of its viewport's scrollbars.
    pub(crate) fn viewport_scrollbars(&self) -> Option<Arc<gfx::ScrollbarStyle>> {
        layout::viewport_scrollbars(self.fragment.as_deref()?)
    }

    /// The viewport's scroll origin (`layout::document_origin`), for the
    /// compositor: its position is the offset and this.
    pub(crate) fn viewport_scroll_origin(&self) -> gfx::PointF {
        self.scroll
            .viewport_node
            .map_or(gfx::PointF::new(0.0, 0.0), |viewport| viewport.origin)
    }

    /// The offsets of the scroll containers that are layers, for the
    /// compositor, which moves them.
    pub(crate) fn compositor_scroll_offsets(&self) -> compositor::ScrollOffsets {
        // The compositor's positions are from the scrollable overflow's
        // left and top: the offsets and the scroll origins (Blink's
        // `ScrollPosition`, which cc takes), one that never moved too.
        let offsets = self.scroll_offsets();
        self.composited_origins
            .iter()
            .map(|(element, origin)| {
                let offset = offsets.get(element).copied().unwrap_or_default();
                (
                    compositing::element_id(*element),
                    gfx::PointF::new(offset.x + origin.x, offset.y + origin.y),
                )
            })
            .collect()
    }

    /// What the compositor scrolled: the viewport, and the containers that
    /// were layers in the last commit it had. Whether a main frame is due:
    /// a container no longer a layer is painted where it scrolled to.
    pub(crate) fn apply_compositor_scroll(&mut self, scroll: &CompositorScrollDelta) -> bool {
        let Some(fragment) = self.fragment.clone() else {
            return false;
        };
        let before = self.scroll_offsets();
        if scroll.viewport.x != 0.0 || scroll.viewport.y != 0.0 {
            self.pending_history_scroll = None;
        }
        self.scroll
            .apply_compositor_delta(&fragment, scroll.viewport, &scroll.containers);
        let held = self.held_scroll_key.map(|h| (h.doc, h.target));
        let doc = self.document_node;
        for &end_id in &scroll.scrollend_targets {
            if end_id == ElementId::VIEWPORT {
                self.scroll.composited_animating.remove(&None);
                if held != Some((doc, None)) {
                    self.scroll.note_scrollend_if_idle(None);
                }
            } else if let Some(&el) = self
                .composited
                .iter()
                .find(|&&el| compositing::element_id(el) == end_id)
                .or_else(|| {
                    self.scroll
                        .composited_animating
                        .keys()
                        .filter_map(|t| t.as_ref())
                        .find(|&&el| compositing::element_id(el) == end_id)
                })
            {
                self.scroll.composited_animating.remove(&Some(el));
                if held != Some((doc, Some(el))) {
                    self.scroll.note_scrollend_if_idle(Some(el));
                }
            }
        }
        apply_child_compositor_deltas(
            &mut self.children,
            &scroll.containers,
            &scroll.scrollend_targets,
            held,
        );
        let after = self.scroll_offsets();
        let repaint = after
            .iter()
            .filter(|(element, offset)| {
                before.get(element).copied().unwrap_or_default() != **offset
            })
            .any(|(element, _)| !self.composited.contains(element));
        self.paint_dirty |= repaint;
        repaint
    }

    /// The frame's viewport as paint records the document around it: as the
    /// compositor scrolls it. `None` before the first layout.
    fn cull_viewport(&self) -> Option<paint::Viewport> {
        let viewport = self.scroll.viewport_node?;
        Some(paint::Viewport {
            size: viewport.node.container_bounds,
            document: viewport.node.bounds,
            origin: viewport.origin,
            user_scrollable_x: viewport.node.user_scrollable_horizontal,
            user_scrollable_y: viewport.node.user_scrollable_vertical,
            main_frame: self.is_main_frame,
        })
    }
}

/// The child frame view, at any depth in `children`, of iframe `iframe`
/// (`frame_view`'s `child_frame_mut`).
fn child_view_mut(children: &mut [FrameView], iframe: NodeId) -> Option<&mut FrameView> {
    children.iter_mut().find_map(|child| {
        if child.owner.is_some_and(|(owner, _)| owner == iframe) {
            Some(child)
        } else {
            child_view_mut(&mut child.children, iframe)
        }
    })
}

/// The compositor's deltas of the child frames' viewports (by their
/// documents) and containers, each applied in its frame.
fn apply_child_compositor_deltas(
    children: &mut [FrameView],
    containers: &[(compositor::ElementId, PointF)],
    scrollend_targets: &[compositor::ElementId],
    held: Option<(NodeId, Option<NodeId>)>,
) {
    for child in children {
        if let Some(fragment) = child.fragment.clone() {
            let document = compositing::element_id(child.document_node);
            let viewport = containers
                .iter()
                .find(|(element, _)| *element == document)
                .map_or(PointF::new(0.0, 0.0), |(_, delta)| *delta);
            if viewport.x != 0.0 || viewport.y != 0.0 {
                child.pending_history_scroll = None;
            }
            child
                .scroll
                .apply_compositor_delta(&fragment, viewport, containers);
            if scrollend_targets.contains(&document) {
                child.scroll.composited_animating.remove(&None);
                if held != Some((child.document_node, None)) {
                    child.scroll.note_scrollend_if_idle(None);
                }
            }
            for &end_id in scrollend_targets {
                if let Some(&el) = child
                    .scroll
                    .containers
                    .keys()
                    .find(|&&el| compositing::element_id(el) == end_id)
                {
                    child.scroll.composited_animating.remove(&Some(el));
                    if held != Some((child.document_node, Some(el))) {
                        child.scroll.note_scrollend_if_idle(Some(el));
                    }
                }
            }
        }
        apply_child_compositor_deltas(&mut child.children, containers, scrollend_targets, held);
    }
}

/// What the compositor's wheel event handler region is made from besides
/// paint: whether the DOM may have `wheel` listeners, whether the whole
/// document waits (its root element, it or its window has a blocking one),
/// and the DOM's count of their changes.
struct WheelListeners {
    any: bool,
    whole_document: bool,
    version: u64,
}

/// Puts the wheel event handler region of `artifact` (paint's hit test
/// data, `pre` its pre-paint, `composited` the containers that are layers)
/// in `trees`.
fn set_wheel_event_handler_region(
    pre: &PrePaint,
    composited: &[bool],
    artifact: &paint::PaintArtifact,
    trees: &mut compositor::PropertyTrees,
    wheel: &WheelListeners,
) {
    let composited_sticky = paint::composited_sticky(&pre.trees, composited);
    let region = paint::wheel_event_handler_region(artifact, pre, composited, wheel.whole_document);
    compositing::set_wheel_event_handler_region(
        trees,
        composited,
        &composited_sticky,
        &region,
        wheel.any,
    );
}

/// The caret of text control `control` with its selection collapsed at
/// `offset` of its value, in its inner editor's text; with an empty value
/// (no line), where the inner editor's line would be.
fn control_caret<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    control: NodeRef<'gc>,
    offset: u32,
    box_tree: &BoxTree,
    text: &mut TextContext,
) -> Option<paint::Caret> {
    let id = cx.node_id(cx.inner_editor_text(control)?);
    if let Some(block) = box_tree.block_of(id) {
        return Some(paint::Caret {
            at: paint::CaretPosition::Text {
                text: id,
                offset,
                affinity: cx.editable_caret_affinity(control),
            },
            block,
        });
    }
    let editor = cx.inner_editor(control)?;
    let style = cx.computed_style(editor, token)?;
    let (ascent, descent, line_height) = layout::empty_caret_metrics(text, style);
    // When a placeholder is shown in an empty control, layout collapses the
    // empty inner editor below the placeholder; paint the caret at the start of
    // the rendered placeholder using the editor's `caret-color` (Chrome).
    if let Some(holder) = cx.placeholder_element(control)
        && box_tree.has_element_box(cx.node_id(holder))
    {
        let color = style.rare_inherited.caret_color.resolve(&style.color);
        let holder_id = cx.node_id(holder);
        return Some(paint::Caret {
            at: paint::CaretPosition::Empty {
                element: holder_id,
                ascent,
                descent,
                line_height,
                color: Some(color),
                allow_lines: true,
            },
            block: holder_id,
        });
    }
    Some(paint::Caret {
        at: paint::CaretPosition::Empty {
            element: cx.node_id(editor),
            ascent,
            descent,
            line_height,
            color: None,
            allow_lines: false,
        },
        block: cx.node_id(editor),
    })
}

/// `document`'s caret where the user could type, whether or not the page
/// has the focus: its focused text control's (its selection collapsed,
/// not read-only), else the collapsed selection's in its focused editing
/// host (`selection::caret`). What `focus()` scrolls into view.
fn focused_caret<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    document: NodeRef<'gc>,
    box_tree: &BoxTree,
    text: &mut TextContext,
) -> Option<paint::Caret> {
    let control = cx
        .focused_element(document)
        .filter(|control| cx.is_text_editable(*control));
    let Some(control) = control else {
        return crate::selection::caret(cx, token, document, box_tree, text);
    };
    let selection = cx.editable_text_selection(control)?;
    if selection.start < selection.end
        || cx
            .attribute_value_by_id(control, dom::names::local::READONLY)
            .is_some()
    {
        return None;
    }
    control_caret(cx, token, control, selection.start, box_tree, text)
}

/// The renderer main thread's single `LocalToken` (style writes with it, all
/// else reads), `TextContext` (the font and shaping cache) and SVG images,
/// shared by every local root's [`Frame`] on the thread.
///
/// `Rc<ThreadShared>` with `Cell<Option<...>>` (rather than `RefCell`): each
/// operation moves the value out for one non-reentrant call and puts it back on
/// drop (including on unwind), without runtime borrow counters or moving the
/// `TextContext` between widgets.
/// Initial state of [`ThreadShared::text`]: either not yet constructed (so a
/// worker-only renderer never builds a font/shaping cache), ready, or
/// currently borrowed on the stack (`None` in the `Cell`).
enum LazyText {
    Uninit(Box<dyn FnOnce() -> TextContext>),
    Ready(Box<TextContext>),
}

pub(crate) struct ThreadShared {
    token: Cell<Option<LocalToken>>,
    text: Cell<Option<LazyText>>,
    svg_images: Cell<Option<SvgImages>>,
    /// What its pages draw WebGL with, if there is a GPU process.
    webgl: Option<WebGlOfThread>,
}

impl ThreadShared {
    #[cfg(test)]
    pub(crate) fn new(token: LocalToken, text: TextContext) -> Self {
        Self {
            token: Cell::new(Some(token)),
            text: Cell::new(Some(LazyText::Ready(Box::new(text)))),
            svg_images: Cell::new(Some(SvgImages::default())),
            webgl: None,
        }
    }

    /// Defers building `TextContext` until the first [`Self::with_text`] or
    /// [`Self::with_both`] call, so a renderer process with no `LocalRoot`
    /// never allocates font caches or touches system fonts.
    pub(crate) fn lazy(token: LocalToken, init: impl FnOnce() -> TextContext + 'static) -> Self {
        Self {
            token: Cell::new(Some(token)),
            text: Cell::new(Some(LazyText::Uninit(Box::new(init)))),
            svg_images: Cell::new(Some(SvgImages::default())),
            webgl: None,
        }
    }

    pub(crate) fn with_webgl(self, webgl: Option<WebGlOfThread>) -> Self {
        Self { webgl, ..self }
    }

    pub(crate) fn with_token<R>(&self, f: impl FnOnce(&mut LocalToken) -> R) -> R {
        struct PutBack<'a>(&'a Cell<Option<LocalToken>>, Option<LocalToken>);
        impl Drop for PutBack<'_> {
            fn drop(&mut self) {
                self.0.set(self.1.take());
            }
        }
        let mut guard = PutBack(
            &self.token,
            Some(self.token.take().expect("LocalToken already borrowed")),
        );
        f(guard.1.as_mut().expect("just set"))
    }

    pub(crate) fn with_text<R>(&self, f: impl FnOnce(&mut TextContext) -> R) -> R {
        struct PutBack<'a>(&'a Cell<Option<LazyText>>, Option<Box<TextContext>>);
        impl Drop for PutBack<'_> {
            fn drop(&mut self) {
                if let Some(text) = self.1.take() {
                    self.0.set(Some(LazyText::Ready(text)));
                }
            }
        }
        let text = match self.text.take().expect("TextContext already borrowed") {
            LazyText::Uninit(init) => Box::new(init()),
            LazyText::Ready(text) => text,
        };
        let mut guard = PutBack(&self.text, Some(text));
        f(guard.1.as_deref_mut().expect("just set"))
    }

    pub(crate) fn with_both<R>(&self, f: impl FnOnce(&mut LocalToken, &mut TextContext) -> R) -> R {
        self.with_token(|token| self.with_text(|text| f(token, text)))
    }

    /// The thread's SVG images, lent for one call.
    pub(crate) fn with_svg_images<R>(&self, f: impl FnOnce(&mut SvgImages) -> R) -> R {
        struct PutBack<'a>(&'a Cell<Option<SvgImages>>, Option<SvgImages>);
        impl Drop for PutBack<'_> {
            fn drop(&mut self) {
                self.0.set(self.1.take());
            }
        }
        let mut guard = PutBack(
            &self.svg_images,
            Some(self.svg_images.take().expect("SvgImages already borrowed")),
        );
        f(guard.1.as_mut().expect("just set"))
    }
}

/// The frame's layout as the engine holds it (`dom_api::FrameLayout`):
/// its view, the thread's shared token and text, and the viewport the
/// renderer last gave it.
pub(crate) struct Frame {
    pub(crate) view: FrameView,
    document: NodeId,
    pub(crate) shared: Rc<ThreadShared>,
    viewport: SizeF,
    /// Last non-empty CSS viewport size observed for the root frame, so the
    /// initial size establishes a baseline without firing a spurious `resize`.
    last_viewport_size: Option<SizeF>,
    /// Whether the root frame owes a `window` / `visualViewport` `resize`.
    root_resize_pending: bool,
    device_scale_factor: f32,
    view_screen_rect: Option<RectF>,
    window_screen_rect: Option<RectF>,
    screen_info: Option<protocol::renderer::ScreenInfo>,
    /// Previously resolved portrait/landscape flag (`height > width`), used to
    /// fire `screen.orientation`'s `change` event only on actual transitions.
    last_screen_portrait: Option<bool>,
    /// Where its canvases' bitmaps are drawn off the main thread
    /// (`canvas_raster`), its own.
    pub(crate) canvas_raster: crate::canvas_raster::CanvasRaster,
    /// The document whose frame the queries are of (`shows`).
    selected: NodeId,
    /// The frame's widget (the local root's until the first frame takes it).
    pub(crate) widget: crate::frame_widget::FrameWidget,
    /// The local root it is, for the browser to tell whose its WebGL contexts are.
    local_root: LocalFrameToken,
}

impl Frame {
    /// `view`, of the document whose id is `document`, with the thread's
    /// shared token and text and the widget of the local root, `local_root`.
    pub(crate) fn new(
        view: FrameView,
        document: NodeId,
        shared: Rc<ThreadShared>,
        widget: crate::frame_widget::FrameWidget,
        local_root: LocalFrameToken,
    ) -> Self {
        let canvas_raster = crate::canvas_raster::CanvasRaster::new(widget.gpu_canvases.clone());
        Self {
            view,
            document,
            shared,
            widget,
            local_root,
            viewport: SizeF::default(),
            last_viewport_size: None,
            root_resize_pending: false,
            device_scale_factor: 1.0,
            view_screen_rect: None,
            window_screen_rect: None,
            screen_info: None,
            last_screen_portrait: None,
            canvas_raster,
            selected: document,
        }
    }

    /// The view the queries are of (`FrameLayout::shows`).
    fn selected(&self) -> &FrameView {
        self.view.view_of(self.selected).unwrap_or(&self.view)
    }

    fn selected_mut(&mut self) -> &mut FrameView {
        let selected = self.selected;
        if self.view.view_of(selected).is_none() {
            return &mut self.view;
        }
        self.view.view_of_mut(selected).expect("just found")
    }

    /// Draws what `canvas`'s context recorded onto its bitmap, or sends it
    /// to the canvas raster thread, as `flush` says (`canvas::flush_data`);
    /// nothing for an element with no context.
    fn flush_canvas(
        &mut self,
        cx: &Cx<'_, '_>,
        canvas: NodeId,
        flush: canvas::CanvasFlush,
        items: &mut Vec<crate::canvas_raster::Item>,
    ) {
        let context = cx.node_by_id(canvas).and_then(|it| cx.canvas_context(it));
        if let Some(context) = context {
            let settings = cx.canvas_context_settings(context);
            let raster = &mut self.canvas_raster;
            let of = CanvasOf::Element(canvas);
            cx.with_canvas_data(context, |data| {
                crate::canvas::flush_data(data, settings, flush, of, raster, items);
            });
        }
    }

    /// Draws what `canvas`'s context recorded, as [`Self::flush_canvas`] does, for a frame
    /// to show.
    fn draw_shown_canvas(
        &mut self,
        cx: &Cx<'_, '_>,
        canvas: NodeId,
        items: &mut Vec<crate::canvas_raster::Item>,
    ) -> ShownCanvas {
        let context = cx.node_by_id(canvas).and_then(|it| cx.canvas_context(it));
        if let Some(context) = context {
            self.flush_canvas(cx, canvas, canvas::CanvasFlush::Draw, items);
            let resource = cx.with_canvas_data(context, |data| data.resource.clone());
            let texture = resource.and_then(|it| self.canvas_raster.texture(it.id()));
            if let Some(texture) = texture {
                return ShownCanvas::OnLayer(texture);
            }
        }
        self.flush_canvas(cx, canvas, canvas::CanvasFlush::Read, items);
        let snapshot = self.canvas_snapshot(cx, canvas);
        match snapshot.as_ref().and_then(compositor::texture_of) {
            // An `ImageBitmap`'s, that would be read back for the tiles.
            Some(texture) => ShownCanvas::OnLayer(texture),
            None => ShownCanvas::InTiles(snapshot),
        }
    }

    /// The contexts are lost of the canvases that the GPU process had and lost.
    pub(crate) fn lose_canvases(&self, dom: &mut Dom) {
        let lost = self.canvas_raster.lost();
        dom.mutate(|cx| {
            let mut offscreen = Vec::new();
            for (of, bitmap) in lost {
                match of {
                    CanvasOf::Element(canvas) => {
                        if let Some(canvas) = cx.node_by_id(canvas) {
                            cx.lose_canvas_context(canvas, &bitmap);
                        }
                    }
                    CanvasOf::Offscreen => offscreen.push(bitmap),
                }
            }
            cx.lose_offscreen_contexts(&offscreen);
        });
    }

    /// What `canvas` shows now that all of it is drawn, or on its way to be: `None` for
    /// nothing.
    fn canvas_snapshot(&self, cx: &Cx<'_, '_>, canvas: NodeId) -> Option<gfx::ImageData> {
        let _part = memory::part(Part::Canvas);
        let element = cx.node_by_id(canvas)?;
        if let Some(snapshot) = cx.canvas_placeholder_snapshot(element) {
            return snapshot.image.map(|(image, _)| image);
        }
        if let Some(context) = cx.canvas_context(element) {
            let background = canvas::background(cx.canvas_context_settings(context));
            return cx.with_canvas_data(context, |data| data.snapshot(background));
        }
        let renderer = cx.canvas_bitmap_renderer(element)?;
        let alpha = cx.bitmap_renderer_alpha(renderer);
        let snapshot = cx
            .with_bitmap_renderer_bitmap(renderer, |bmp| bmp.premultiplied_for_draw())
            .flatten()
            .or_else(|| {
                if alpha {
                    None
                } else {
                    let size = cx.canvas_size(element);
                    canvas::is_valid_bitmap_size(size)
                        .then(|| canvas::bitmap::solid_pixels(size, [0, 0, 0, 255]))
                        .flatten()
                        .map(|pixels| {
                            gfx::ImageData::decoded(gfx::Size::new(size.0, size.1), pixels)
                        })
                }
            })?;
        Some(snapshot)
    }

    /// Before a frame is painted: draws the canvases with something
    /// recorded (or reset) that are in the frame's document, and gives the
    /// view their snapshots, to be painted again; the others (not in a
    /// document, or in another) keep their recordings until script reads
    /// their pixels, or records too much.
    /// What is for the thread goes as one batch, with the bitmaps no
    /// context holds any more let go of; the snapshots of canvases that are
    /// gone too.
    pub(crate) fn flush_shown_canvases(&mut self, dom: &mut Dom) {
        let mut items = self.canvas_raster.releases();
        let drawn = dom.mutate(|cx| {
            self.view
                .forget_canvases(|canvas| cx.node_by_id(canvas).is_none());
            let draws = cx.take_canvas_draws();
            if draws.is_empty() {
                return Vec::new();
            }
            let mut kept = Vec::new();
            let mut drawn = Vec::new();
            let is_on_gpu = |canvas| {
                let canvas = cx.node_by_id(canvas);
                canvas.is_some_and(|canvas| {
                    cx.webgl_context(canvas).is_some() || cx.canvas_presented(canvas).is_some()
                })
            };
            for canvas in draws {
                // In a document of the frame tree: the top-level view,
                // which paints them all, keeps its snapshot.
                let shown = cx.node_by_id(canvas).is_some_and(|node| {
                    cx.is_connected(node)
                        && self
                            .view
                            .view_of(cx.node_id(cx.document_of(node)))
                            .is_some()
                });
                if !shown {
                    kept.push(canvas);
                } else if is_on_gpu(canvas) {
                    self.view.add_canvas_layer(canvas);
                } else {
                    drawn.push((canvas, self.draw_shown_canvas(cx, canvas, &mut items)));
                }
            }
            cx.keep_canvas_draws(kept);
            drawn
        });
        self.canvas_raster.send(items, true);
        self.view.canvases_drawn(drawn);
    }

    /// Another document's view, the token and the text kept.
    pub(crate) fn show(&mut self, view: FrameView, document: NodeId) {
        if self.view.document_node != view.document_node {
            self.view.release_web_fonts_tree();
        }
        self.view = view;
        self.document = document;
        self.selected = document;
        // The SVG images the document it showed held may be held no more.
        self.shared.with_svg_images(SvgImages::release_unheld);
    }

    /// The viewport and device scale factor layout is at from now on
    /// (script's and the next frame's).
    /// The frame's viewport and device scale factor: whether either
    /// changed (the document's environment did).
    /// What the media queries of `document`'s frame see now: the window's
    /// viewport for the top-level frame's, a child frame's iframe's size
    /// (from its parent's layout); none for a child frame not given one
    /// yet, or a document no frame shows.
    pub(crate) fn media_environment(
        &self,
        document: NodeId,
    ) -> Option<css::media::MediaEnvironment> {
        let (viewport, device_pixel_ratio) = if document == self.view.document_node {
            (self.viewport, self.device_scale_factor)
        } else {
            let view = self.view.view_of(document)?;
            if view.fragment.is_none() && !view.needs_layout {
                return None;
            }
            (view.viewport, view.device_scale_factor)
        };
        let initial_font = self.shared.with_text(|text| text.initial_font_metrics());
        Some(
            css::media::MediaEnvironment::new(viewport.width, viewport.height, device_pixel_ratio)
                .with_initial_font(initial_font),
        )
    }

    pub(crate) fn document_viewport(&self, document: NodeId) -> Option<SizeF> {
        if document == self.view.document_node {
            Some(self.viewport)
        } else {
            let view = self.view.view_of(document)?;
            if view.fragment.is_none() && !view.needs_layout {
                return None;
            }
            Some(view.viewport)
        }
    }

    pub(crate) fn set_viewport(&mut self, viewport: SizeF, device_scale_factor: f32) -> bool {
        let changed = (viewport, device_scale_factor) != (self.viewport, self.device_scale_factor);
        if update_root_viewport_resize(&mut self.last_viewport_size, viewport) {
            self.root_resize_pending = true;
        }
        self.viewport = viewport;
        self.device_scale_factor = device_scale_factor;
        changed
    }

    /// The web view viewport's rect on the screen, as the browser last told
    /// it (`RendererMsg::UpdateScreenRects`).
    pub(crate) fn set_view_screen_rect(&mut self, rect: Option<RectF>) {
        self.view_screen_rect = rect;
    }

    /// The browser window's rect on the screen, as the browser last told
    /// it (`RendererMsg::UpdateScreenRects`).
    pub(crate) fn set_window_screen_rect(&mut self, rect: Option<RectF>) {
        self.window_screen_rect = rect;
    }

    /// Whether the root frame or any same-process child frame has a queued
    /// viewport `resize` event waiting for the next rendering update.
    pub(crate) fn has_resize_events(&self) -> bool {
        self.root_resize_pending || self.view.has_pending_resize_events()
    }

    /// Drains pending resize targets for HTML's "run the resize steps",
    /// placing `root` before any deduplicated descendant frames.
    pub(crate) fn take_resize_events(&mut self, root: dom_api::FrameId) -> Vec<dom_api::FrameId> {
        let mut due = Vec::new();
        let include_root = std::mem::take(&mut self.root_resize_pending);
        if include_root {
            due.push(root);
        }
        for frame in self.view.take_pending_resize_events() {
            if !include_root || frame != root {
                due.push(frame);
            }
        }
        due
    }

    /// Updates hosting monitor metrics (`RendererMsg::UpdateScreenRects`).
    pub(crate) fn set_screen_info(&mut self, info: Option<protocol::renderer::ScreenInfo>) {
        self.screen_info = info.map(protocol::renderer::ScreenInfo::sanitized);
    }

    fn effective_screen_portrait(&self) -> Option<bool> {
        effective_screen_portrait(self.screen_info, self.window_screen_rect, self.viewport)
    }

    /// Refreshes the cached display orientation and reports `true` only when a
    /// previously established orientation flips between landscape and portrait.
    pub(crate) fn update_screen_orientation(&mut self) -> bool {
        let next = self.effective_screen_portrait();
        advance_screen_portrait(&mut self.last_screen_portrait, next)
    }

    /// The frame's lifecycle (`FrameView::update_all_lifecycle_phases`)
    /// at the viewport it was last given.
    pub(crate) fn update_all_lifecycle_phases(
        &mut self,
        dom: &mut Dom,
        sync_remote_visuals: bool,
    ) -> Arc<PaintOutput> {
        let Self {
            view,
            shared,
            viewport,
            device_scale_factor,
            ..
        } = self;
        shared.with_both(|token, text| {
            shared.with_svg_images(|svg_images| {
                view.update_all_lifecycle_phases(
                    dom,
                    token,
                    text,
                    svg_images,
                    *viewport,
                    *device_scale_factor,
                    sync_remote_visuals,
                )
            })
        })
    }
}

impl Frame {
    /// Style, layout and pre-paint brought up to date, in the operation
    /// `cx` (a round of the resize observer loop: every entry's
    /// device-pixel size takes the paint offset).
    pub(crate) fn update_lifecycle_to_pre_paint(&mut self, cx: &Cx<'_, '_>) {
        dom_api::FrameLayout::update_style_and_layout(self, cx);
        self.view.update_pre_paint();
    }

    /// `element`'s pseudo-element `pseudo`'s box model (its own, if none),
    /// of `document`'s frame, in the top-level
    /// frame's viewport (Blink's `FrameQuadToViewport`): as last laid out
    /// and pre-painted; none without a box or a frame showing `document`.
    pub(crate) fn pseudo_box_quads_in_top(
        &mut self,
        document: NodeId,
        element: NodeId,
        pseudo: Option<computed_style::PseudoId>,
    ) -> Option<layout::BoxQuads> {
        let quads = self
            .view
            .view_of(document)?
            .pseudo_box_quads(element, pseudo)?;
        Some(layout::BoxQuads {
            content: self.quad_in_top(document, quads.content)?,
            padding: self.quad_in_top(document, quads.padding)?,
            border: self.quad_in_top(document, quads.border)?,
            margin: self.quad_in_top(document, quads.margin)?,
        })
    }

    /// `element`'s border boxes, of `document`'s frame, as quads in the
    /// top-level frame's viewport.
    pub(crate) fn border_quads_in_top(
        &mut self,
        document: NodeId,
        element: NodeId,
    ) -> Vec<layout::Quad> {
        let quads = self
            .view
            .view_of(document)
            .map(|view| view.border_quads(element))
            .unwrap_or_default();
        quads
            .into_iter()
            .filter_map(|quad| self.quad_in_top(document, quad))
            .collect()
    }

    /// `quad`, in the viewport of the frame showing `document`, in the
    /// top-level frame's.
    fn quad_in_top(&mut self, document: NodeId, quad: layout::Quad) -> Option<layout::Quad> {
        let [a, b, c, d] = quad;
        Some([
            self.view.point_from_frame(document, a)?,
            self.view.point_from_frame(document, b)?,
            self.view.point_from_frame(document, c)?,
            self.view.point_from_frame(document, d)?,
        ])
    }

    /// Whether `element`, of `document`'s frame, is a box the user scrolls.
    pub(crate) fn is_user_scrollable(&self, document: NodeId, element: NodeId) -> bool {
        self.view
            .view_of(document)
            .is_some_and(|view| view.is_user_scrollable(element))
    }

    /// What is at `point`, CSS px of the top-level frame's viewport, through
    /// the frames in it: pre-painted first.
    pub(crate) fn hit_test_in_top(&mut self, point: PointF) -> dom_api::Hit {
        self.view.hit_test(point)
    }

    /// Exact remote-iframe hit test at `point` (CSS px of the top-level
    /// frame's viewport), pre-painted first.
    pub(crate) fn hit_test_remote_frame(
        &mut self,
        point: PointF,
        remote_owners: &gfx::NodeIdHashSet,
    ) -> Option<(NodeId, PointF)> {
        self.view.hit_test_remote_frame(point, remote_owners)
    }

    /// The top-level frame's viewport's scroll offset.
    pub(crate) fn top_viewport_scroll(&self) -> PointF {
        self.view.viewport_scroll_offset()
    }

    /// The top-level frame's viewport's size, CSS px.
    pub(crate) fn viewport_size(&self) -> SizeF {
        self.viewport
    }

    /// `text` on one line in the UI's font (sans-serif), `size` px, bold
    /// or not: DevTools' overlay's labels.
    pub(crate) fn shape_label(
        &mut self,
        text: &str,
        size: f32,
        bold: bool,
    ) -> Option<gfx::ShapedText> {
        let style = computed_style::CanvasTextStyle {
            font: computed_style::CanvasFont {
                family: Arc::new([computed_style::FontFamily::Generic(
                    computed_style::GenericFamily::SansSerif,
                )]),
                size,
                weight: if bold { 600.0 } else { 400.0 },
                ..computed_style::CanvasFont::default()
            },
            direction: computed_style::Direction::Ltr,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            kerning: computed_style::FontKerning::Auto,
            locale: None,
        };
        Some(
            self.shared
                .with_text(|text_cx| layout::shape_canvas_text(text_cx, text, &style)),
        )
    }

    /// Sets whether user scrolling of this local root's viewport is disabled by
    /// an embedding `<iframe scrolling="no">`.
    pub(crate) fn set_scrolling_disabled(&mut self, disabled: bool) {
        self.view.set_scrolling_disabled(disabled);
    }

    /// `FrameView::wheel_with_remaining_and_behavior`, style and layout
    /// brought up to date first (the `wheel` event's listeners may have
    /// changed the DOM).
    pub(crate) fn wheel_with_remaining_and_behavior(
        &mut self,
        dom: &mut Dom,
        point: PointF,
        delta: PointF,
        smooth: bool,
        now: Instant,
    ) -> (bool, PointF, Vec<(NodeId, Option<NodeId>)>) {
        dom.mutate(|cx| dom_api::FrameLayout::update_style_and_layout(self, cx));
        self.view
            .wheel_with_remaining_and_behavior(point, delta, smooth, now)
    }
}

fn font_match_attributes(query: &dom_api::FontMatchQuery<'_>) -> text::Attributes {
    let style = match query.style {
        computed_style::FontStyle::Normal => text::FontStyle::Normal,
        computed_style::FontStyle::Italic => text::FontStyle::Italic,
        computed_style::FontStyle::Oblique => text::FontStyle::Oblique(None),
    };
    text::Attributes {
        width: text::FontWidth::from_ratio(query.stretch.percentage() / 100.0),
        style,
        weight: text::FontWeight::new(query.weight),
    }
}

impl dom_api::FontLoadingHost for Frame {
    fn has_css_rules_update(&self, document: NodeId) -> bool {
        self.view
            .web_fonts()
            .borrow()
            .has_css_rules_update(document)
    }

    fn sync_css_connected(&mut self, document: NodeId) -> Vec<dom::CssConnectedFaceInput> {
        self.view
            .web_fonts()
            .borrow_mut()
            .sync_css_connected(document)
    }

    fn register_script_face(
        &mut self,
        document: NodeId,
        rule: css::FontFaceRule,
        binary: Option<Vec<u8>>,
    ) -> u64 {
        self.view
            .web_fonts()
            .borrow_mut()
            .register_script_face(document, rule, binary)
    }

    fn attach_script_face(&mut self, document: NodeId, owner_document: NodeId, runtime_id: u64) {
        let changed = self.view.web_fonts().borrow_mut().attach_script_face(
            document,
            owner_document,
            runtime_id,
        );
        if changed && self.view.web_fonts_changed(document) {
            self.widget.schedule_frame();
        }
    }

    fn detach_script_face(&mut self, document: NodeId, runtime_id: u64) {
        let changed = self
            .view
            .web_fonts()
            .borrow_mut()
            .detach_script_face(document, runtime_id);
        if changed && self.view.web_fonts_changed(document) {
            self.widget.schedule_frame();
        }
    }

    fn clear_script_faces(&mut self, document: NodeId) {
        let changed = self
            .view
            .web_fonts()
            .borrow_mut()
            .clear_script_faces(document);
        if changed && self.view.web_fonts_changed(document) {
            self.widget.schedule_frame();
        }
    }

    fn update_face_descriptors(
        &mut self,
        document: NodeId,
        runtime_id: u64,
        rule: Arc<css::FontFaceRule>,
    ) {
        let affected = self
            .view
            .web_fonts()
            .borrow_mut()
            .update_face_descriptors(document, runtime_id, rule);
        let mut invalidated = false;
        for doc_id in affected {
            invalidated |= self.view.web_fonts_changed(doc_id);
        }
        if invalidated {
            self.widget.schedule_frame();
        }
    }

    fn load_face(
        &mut self,
        cx: &Cx<'_, '_>,
        document: NodeId,
        runtime_id: u64,
    ) -> (dom::FontFaceLoadStatus, Option<dom::FontFaceErrorKind>) {
        let origin = cx.node_by_id(document).map_or(
            crate::web_fonts::FontOriginKey::Opaque(document),
            |doc| {
                let mut web_fonts = self.view.web_fonts().borrow_mut();
                web_fonts.set_content_security_policies(
                    document,
                    cx.document_content_security_policies(doc),
                );
                let prohibits_mixed = cx.document_prohibits_mixed_security_contexts(doc);
                let mixed_url = if prohibits_mixed {
                    cx.document_url(doc)
                        .map(|url| url.to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                web_fonts.set_mixed_content_context(document, prohibits_mixed, mixed_url);
                web_fonts.set_insecure_requests_policy(
                    document,
                    cx.document_insecure_requests_policy(doc),
                );
                drop(web_fonts);
                crate::web_fonts::origin_key_for(cx, doc)
            },
        );
        let (status, rejection, affected) = self.shared.with_text(|text| {
            self.view.web_fonts().borrow_mut().load_face(
                document,
                runtime_id,
                &origin,
                std::time::Instant::now(),
                |name| text.lookup_local_font(name),
            )
        });
        let mut invalidated = false;
        for doc_id in affected {
            invalidated |= self.view.web_fonts_changed(doc_id);
        }
        if invalidated {
            self.widget.schedule_frame();
        }
        (status, rejection)
    }

    fn match_attached_faces(
        &self,
        document: NodeId,
        query: dom_api::FontMatchQuery<'_>,
    ) -> Vec<u64> {
        let attrs = font_match_attributes(&query);
        self.view.web_fonts().borrow().match_attached_faces(
            document,
            query.families,
            attrs,
            query.text,
        )
    }

    fn take_loading_status_changes(
        &mut self,
        document: NodeId,
    ) -> Vec<dom_api::FontFaceStatusChange> {
        self.view
            .web_fonts()
            .borrow_mut()
            .take_loading_status_changes(document)
    }
}

/// Marks a child frame's initial viewport established on its first layout pass
/// (including `0x0` for a `display: none` iframe), returning `true` only when
/// a subsequent layout observes a different CSS viewport size.
fn record_child_viewport_change(initialized: &mut bool, prev: SizeF, next: SizeF) -> bool {
    if !*initialized {
        *initialized = true;
        return false;
    }
    prev != next
}

/// Tracks the root frame's CSS viewport size and returns `true` only when a
/// previously established non-empty size changes (ignoring the initial
/// `0x0 -> initial` assignment and pure scale-factor changes).
fn update_root_viewport_resize(last: &mut Option<SizeF>, next: SizeF) -> bool {
    match *last {
        Some(prev) => {
            let changed = prev != next;
            *last = Some(next);
            changed
        }
        None if next.width > 0.0 || next.height > 0.0 => {
            *last = Some(next);
            false
        }
        None => false,
    }
}

/// Resolves whether the frame's effective display rectangle is portrait
/// (`height > width`), honoring `screen_info` over `window_screen_rect` and
/// falling back to a non-empty viewport size.
fn effective_screen_portrait(
    screen_info: Option<protocol::renderer::ScreenInfo>,
    window_screen_rect: Option<RectF>,
    viewport: SizeF,
) -> Option<bool> {
    if let Some(info) = screen_info {
        return Some(info.is_portrait());
    }
    if let Some(rect) = window_screen_rect {
        return Some(rect.height > rect.width);
    }
    (viewport.width > 0.0 || viewport.height > 0.0).then_some(viewport.height > viewport.width)
}

/// Updates `last` with `next` when `next` is `Some`, returning `true` only
/// when a previously established orientation flips.
fn advance_screen_portrait(last: &mut Option<bool>, next: Option<bool>) -> bool {
    let changed = matches!((*last, next), (Some(prev), Some(curr)) if prev != curr);
    if next.is_some() {
        *last = next;
    }
    changed
}

/// Interleaved style/layout callback bridging `BoxTree::layout_with_containers`
/// and `StyleEngine::recalc_container_subtree` inside `FrameView`.
struct FrameContainerCallback<'a, 'b, 'gc> {
    cx: &'a Cx<'a, 'gc>,
    token: &'b mut LocalToken,
    document: NodeRef<'gc>,
    style: &'b mut style::StyleEngine,
    images: &'b mut StyleImages,
    any_updated: bool,
}

impl layout::ContainerLayoutCallback for FrameContainerCallback<'_, '_, '_> {
    fn needs_container_layout(&self, element: NodeId) -> bool {
        self.style.is_container_pending(element)
    }

    fn update_container_subtree(
        &mut self,
        box_tree: &mut BoxTree,
        text: &mut TextContext,
        element: NodeId,
        box_index: usize,
        inline_size: f32,
        block_size: Option<f32>,
    ) -> bool {
        let outcome = self.style.recalc_container_subtree(
            self.cx,
            self.token,
            self.document,
            element,
            inline_size,
            block_size,
            Some(text),
        );
        // `@container` rules' images: a box is as big as its image.
        let images = self.style.take_images();
        if !images.is_empty() {
            let document = self.cx.node_id(self.document);
            self.images.load(self.cx, document, images);
        }
        if outcome.changed {
            self.any_updated = true;
            if let Some(el_node) = self.cx.node_by_id(element) {
                let _ = box_tree.update_container_subtree(
                    self.cx,
                    self.token,
                    self.document,
                    el_node,
                    box_index,
                    text,
                );
            }
        }
        for nested in outcome.newly_pending {
            box_tree.mark_element_needs_layout(nested);
        }
        outcome.changed
    }
}

/// Whether dirty layout flags in `document` exist outside `container` (so an
/// ancestor or sibling change could resize `container`). Changes strictly
/// inside a size-contained element can never alter its queried size.
fn container_outside_layout_dirty<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    container: NodeRef<'gc>,
) -> bool {
    if cx.layout_tree_flags(document) == dom::LayoutTreeFlags::CLEAN {
        return false;
    }
    if cx.layout_tree_flags(container) != dom::LayoutTreeFlags::CHILD_NEEDS_UPDATE {
        return true;
    }
    let doc_id = cx.node_id(document);
    let mut at = cx.flat_tree_parent(container);
    while let Some(anc) = at {
        if cx.node_id(anc) == doc_id {
            break;
        }
        if cx.layout_tree_flags(anc) != dom::LayoutTreeFlags::CHILD_NEEDS_UPDATE {
            return true;
        }
        at = cx.flat_tree_parent(anc);
    }
    false
}

/// Which frames [`FrameView::update_style_and_layout_inner`] should lay out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LayoutTarget {
    /// Every frame in this subtree.
    All,
    /// The ancestor chain down to and including `document`.
    Through(NodeId),
    /// Only the ancestors strictly above `document`: propagates the resulting
    /// iframe viewport size to `document` without laying out `document` itself.
    AncestorsOf(NodeId),
}

impl dom_api::FrameLayout for Frame {
    fn font_loading(&mut self) -> Option<&mut dyn dom_api::FontLoadingHost> {
        Some(self)
    }

    fn has_pending_web_fonts(&self, document: NodeId) -> bool {
        self.view.web_fonts().borrow().has_pending_load(document)
    }

    fn media_environment(&self, document: NodeId) -> Option<css::media::MediaEnvironment> {
        Frame::media_environment(self, document)
    }

    fn document_viewport(&self, document: NodeId) -> Option<SizeF> {
        Frame::document_viewport(self, document)
    }

    fn property_registry(&self, document: NodeId) -> Option<Arc<css::PropertyRegistry>> {
        let view = self.view.view_of(document)?;
        Some(Arc::clone(view.style.property_registry()))
    }

    fn font_relative_metrics(
        &self,
        font: &computed_style::FontDescription,
    ) -> css::FontRelativeMetrics {
        let selected = self.selected();
        let snapshot = selected.web_fonts.borrow().snapshot(selected.document_node);
        self.shared.with_text(|text| {
            text.with_document_fonts(snapshot, |text| text.font_relative_metrics(font))
        })
    }

    fn initial_font_metrics(&self) -> css::RootFontMetrics {
        self.shared.with_text(|text| text.initial_font_metrics())
    }

    fn schedule_frame(&mut self) {
        self.widget.schedule_frame();
    }

    /// The frame whose view shows it is the one queries are of from now
    /// on.
    fn shows(&mut self, document: NodeId) -> bool {
        if self.view.view_of(document).is_none() {
            return false;
        }
        self.selected = document;
        true
    }

    fn update_style_and_layout(&mut self, cx: &Cx<'_, '_>) {
        let Self {
            view,
            shared,
            viewport,
            device_scale_factor,
            ..
        } = self;
        shared.with_both(|token, text| {
            view.update_style_and_layout(cx, token, text, *viewport, *device_scale_factor);
        });
    }

    fn update_style_and_layout_for_selected(&mut self, cx: &Cx<'_, '_>) {
        let selected = self.selected;
        let Self {
            view,
            shared,
            viewport,
            device_scale_factor,
            ..
        } = self;
        shared.with_both(|token, text| {
            view.update_style_and_layout_for(
                cx,
                token,
                text,
                *viewport,
                *device_scale_factor,
                selected,
            );
        });
    }

    /// The shown document's frame's style only: its own (a child frame's at
    /// the size it was last laid out at).
    fn update_style(&mut self, cx: &Cx<'_, '_>) {
        let selected = self.selected;
        let Self {
            view,
            shared,
            viewport,
            device_scale_factor,
            document,
            ..
        } = self;
        // The top-level frame's size is the window's at once (Blink's frame
        // view has it before any layout): its media queries go by it.
        if selected == *document {
            view.set_viewport_unstyled(*viewport, *device_scale_factor);
        }
        let frame = if view.view_of(selected).is_some() {
            view.view_of_mut(selected).expect("just found")
        } else {
            view
        };
        shared.with_both(|token, text| frame.update_style(cx, token, text));
    }

    fn update_style_for_element(&mut self, cx: &Cx<'_, '_>, node: NodeId) {
        let selected = self.selected;
        let Self {
            view,
            shared,
            viewport,
            device_scale_factor,
            ..
        } = self;
        shared.with_both(|token, text| {
            view.update_style_for_element(
                cx,
                token,
                text,
                *viewport,
                *device_scale_factor,
                selected,
                node,
            );
        });
    }

    fn element_box(&self, node: NodeId) -> Option<ElementBox> {
        self.selected().element_box(node)
    }

    /// The top-level frame's pre-paint's, which went into the child
    /// frames: a child frame isn't pre-painted on its own.
    fn paint_offset(&self, node: NodeId) -> Option<PointF> {
        self.view.paint_offset(node)
    }

    fn system_colors(&self) -> gfx::SystemColors {
        self.view.style.system_colors()
    }

    fn flush_canvas(&mut self, cx: &Cx<'_, '_>, canvas: NodeId, flush: canvas::CanvasFlush) {
        let mut items = Vec::new();
        self.flush_canvas(cx, canvas, flush, &mut items);
        self.canvas_raster.send(items, false);
    }

    fn flush_canvas_data(
        &mut self,
        data: &mut canvas::CanvasData,
        settings: canvas::CanvasSettings,
        flush: canvas::CanvasFlush,
    ) {
        let mut items = self.canvas_raster.releases();
        let raster = &mut self.canvas_raster;
        let of = CanvasOf::Offscreen;
        crate::canvas::flush_data(data, settings, flush, of, raster, &mut items);
        self.canvas_raster.send(items, false);
    }

    fn present_canvas_data(
        &mut self,
        data: &mut canvas::CanvasData,
        settings: canvas::CanvasSettings,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        self.flush_canvas_data(data, settings, canvas::CanvasFlush::Draw);
        self.canvas_raster.present(data.resource.as_ref()?.id(), on)
    }

    fn present_image(
        &mut self,
        image: &gfx::ImageData,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        self.canvas_raster.present_image(image, on)
    }

    fn shape_canvas_text(
        &mut self,
        text: &str,
        style: &computed_style::CanvasTextStyle,
        ink: bool,
    ) -> Option<gfx::ShapedText> {
        let selected = self.selected();
        let document = selected.document_node;
        let web_fonts = selected.web_fonts.clone();
        let origin_key = selected.origin_key.clone();
        const MAX_SYNC_FONT_PASSES: usize = 8;
        let shaped = self.shared.with_text(|text_cx| {
            for attempt in 0..MAX_SYNC_FONT_PASSES {
                let snapshot = web_fonts.borrow().snapshot(document);
                let mut shaped = text_cx.with_document_fonts(snapshot, |text_cx| {
                    layout::shape_canvas_text(text_cx, text, style)
                });
                let pending = text_cx.take_pending_web_fonts();
                if !pending.is_empty() {
                    let outcome = web_fonts.borrow_mut().activate_faces(
                        document,
                        &pending,
                        &origin_key,
                        std::time::Instant::now(),
                        |name| text_cx.lookup_local_font(name),
                    );
                    if outcome.sync_resolved && attempt.saturating_add(1) < MAX_SYNC_FONT_PASSES {
                        continue;
                    }
                }
                if ink {
                    shaped.ink = text_cx.ink_bounds(&shaped.runs);
                }
                return shaped;
            }
            unreachable!("MAX_SYNC_FONT_PASSES is non-zero")
        });
        Some(shaped)
    }

    fn encode_image(
        &mut self,
        bitmap: &canvas::export::ExportBitmap,
        encoding: canvas::export::ImageEncoding,
    ) -> Option<Vec<u8>> {
        crate::canvas_encoder::encode_bitmap(bitmap, encoding)
    }

    fn svg_drawing(
        &mut self,
        cx: &Cx<'_, '_>,
        image: u64,
        size: SizeF,
    ) -> Option<canvas::image::SvgDrawing> {
        // A canvas has a pixel for each CSS px, whatever the screen has.
        const SCALE: f32 = 1.0;
        self.shared.with_svg_images(|images| {
            let image = images.get(image)?;
            self.shared
                .with_both(|token, text| image.prepare(cx, token, text, size, SCALE));
            let (record, size) = image.record(size, SCALE)?;
            Some(canvas::image::SvgDrawing { record, size })
        })
    }

    fn image_bitmap(
        &mut self,
        source: canvas::bitmap::ImageBitmapSourceData,
        options: canvas::bitmap::ImageBitmapOptions,
    ) -> Option<canvas::bitmap::ImageBitmapData> {
        crate::canvas_encoder::build_image_bitmap(source, options)
    }

    fn create_webgl_context(
        &mut self,
        wanted: webgl::Wanted,
    ) -> Result<(Box<dyn webgl::Gpu>, webgl::Created), webgl::NoContext> {
        let webgl = self.shared.webgl.as_ref();
        let webgl = webgl.ok_or(webgl::NoContext::NoGpu)?;
        let (context, created) = webgl.create(wanted, Some(self.local_root))?;
        let context = context.with_canvases(self.widget.gpu_canvases.clone());
        Ok((Box::new(context), created))
    }

    fn client_rects(&self, node: NodeId) -> Vec<RectF> {
        self.selected().client_rects(node)
    }

    fn rect_in_local_root(&self, rect: RectF) -> Option<RectF> {
        self.view
            .map_rect_from_descendant(self.selected().document_node, rect)
    }

    fn scroll_size(&self, node: NodeId) -> Option<SizeF> {
        self.selected().scroll_size(node)
    }

    fn text_rects(&self, text: NodeId, start: u32, end: u32) -> Vec<RectF> {
        self.selected().text_rects(text, start, end)
    }

    fn rendered_text<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<String> {
        self.shared
            .with_token(|token| self.selected().rendered_text(cx, token, element))
    }

    fn rendered_text_in_range<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        start: (NodeRef<'gc>, u32),
        end: (NodeRef<'gc>, u32),
        skip_user_select_none: bool,
    ) -> Option<String> {
        Some(self.shared.with_token(|token| {
            self.selected()
                .box_tree
                .as_ref()
                .map_or_else(String::new, |box_tree| {
                    box_tree.rendered_text_in_range(cx, token, start, end, skip_user_select_none)
                })
        }))
    }

    fn page_position_for_point<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        point: PointF,
    ) -> Option<dom_api::PagePositionHit> {
        let doc_id = cx.node_id(document);
        let view = self.view.view_of_mut(doc_id)?;
        let hit = view.hit_test(point);
        // Retarget hits inside a UA shadow tree (e.g. `<input>` / `<textarea>`
        // inner editor) up to the light-DOM host so page drag selection treats
        // the control atomically instead of leaking UA shadow `#text` nodes.
        let mut hit_element = hit.element;
        let mut hit_text = hit.text;
        if let Some(el_id) = hit_element
            && let Some(mut cur) = cx.node_by_id(el_id)
        {
            while let Some(host) = {
                let root = cx.root_node(cur, false);
                cx.shadow_host(root).filter(|&h| {
                    cx.user_agent_shadow_root(h)
                        .is_some_and(|ua| NodeRef::ptr_eq(ua, root))
                })
            } {
                cur = host;
                hit_element = Some(cx.node_id(cur));
                hit_text = None;
            }
        }
        let hit_user_select_none = hit_element.is_some_and(|el_id| {
            cx.node_by_id(el_id).is_some_and(|el| {
                cx.editing_host_of(el).is_none()
                    && self.shared.with_token(|token| {
                        cx.computed_style(el, token).is_some_and(|style| {
                            style.rare_inherited.user_select == computed_style::UserSelect::None
                        })
                    })
            })
        });
        if hit_user_select_none {
            return Some(dom_api::PagePositionHit {
                caret: None,
                hit_element,
                hit_user_select_none: true,
            });
        }
        let is_atomic = |id: NodeId| {
            cx.node_by_id(id)
                .is_some_and(|n| cx.editing_ignores_content(n))
        };
        let is_editable = |id: NodeId| {
            cx.node_by_id(id)
                .is_some_and(|n| cx.editing_host_of(n).is_some())
        };
        let caret = view
            .geometry()?
            .position_for_point(point, hit_element, hit_text, &is_atomic, &is_editable)
            .map(map_caret_hit);
        Some(dom_api::PagePositionHit {
            caret,
            hit_element,
            hit_user_select_none: false,
        })
    }

    fn closest_caret_position<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        text: Option<NodeId>,
        point: PointF,
    ) -> Option<dom_api::PageCaretHit> {
        let view = self.view.view_of(cx.node_id(cx.document_of(element)))?;
        let is_atomic = |id: NodeId| {
            cx.node_by_id(id)
                .is_some_and(|n| cx.editing_ignores_content(n))
        };
        let hit = view.geometry()?.closest_position_for_point(
            point,
            cx.node_id(element),
            text,
            &is_atomic,
        );
        Some(map_caret_hit(hit))
    }

    fn page_position_for_point_in_element<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        container: NodeRef<'gc>,
        point: PointF,
    ) -> Option<dom_api::PageCaretHit> {
        let view = self.view.view_of(cx.node_id(document))?;
        let is_atomic = |id: NodeId| {
            cx.node_by_id(id)
                .is_some_and(|n| cx.editing_ignores_content(n))
        };
        let is_editable = |id: NodeId| {
            cx.node_by_id(id)
                .is_some_and(|n| cx.editing_host_of(n).is_some())
        };
        view.geometry()?
            .position_for_point_in_element(point, cx.node_id(container), &is_atomic, &is_editable)
            .map(map_caret_hit)
    }

    fn drag_autoscroll_step<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        anchor: NodeRef<'gc>,
        point: PointF,
        dry_run: bool,
    ) -> bool {
        let doc_id = cx.node_id(document);
        let ancestors: Vec<NodeId> =
            std::iter::successors(Some(anchor), |&node| cx.flat_tree_parent(node))
                .filter(|&node| cx.kind(node) == dom::NodeKind::Element)
                .map(|node| cx.node_id(node))
                .collect();
        let before = (!dry_run).then(|| self.view.scroll_offsets());
        let Some(view) = self.view.view_of_mut(doc_id) else {
            return false;
        };
        let mut container_moved = false;
        let mut viewport_moved = false;
        for el_id in ancestors {
            let (scroller, padding_box) = {
                let (Some(box_tree), Some(root_frag)) =
                    (view.box_tree.as_ref(), view.fragment.as_ref())
                else {
                    break;
                };
                let Some(frag) = box_tree.fragment_of(root_frag, el_id) else {
                    continue;
                };
                let (port, port_at) = frag.scroller_and_offset();
                let Some((_, mut scroller)) = scroll::scroll_container(port) else {
                    continue;
                };
                if frag.is_inner_editor {
                    scroller.node.user_scrollable_horizontal = true;
                    if frag.style.overflow_y != computed_style::Overflow::Visible {
                        scroller.node.user_scrollable_vertical = true;
                    }
                }
                let Some(el_box) = view.element_box(el_id) else {
                    continue;
                };
                let left = el_box.border_box.x + port_at.x + port.border.left;
                let top = el_box.border_box.y + port_at.y + port.border.top;
                let size = scroller.node.container_bounds;
                (scroller, (left, top, left + size.width, top + size.height))
            };
            let (left, top, right, bottom) = padding_box;
            let dx = if scroller.node.user_scrollable_horizontal {
                autoscroll_axis_delta(point.x, left, right)
            } else {
                0.0
            };
            let dy = if scroller.node.user_scrollable_vertical {
                autoscroll_axis_delta(point.y, top, bottom)
            } else {
                0.0
            };
            if dx == 0.0 && dy == 0.0 {
                continue;
            }
            let mut rest = PointF::new(dx, dy);
            if dry_run {
                let mut offset = view
                    .scroll
                    .containers
                    .get(&el_id)
                    .copied()
                    .unwrap_or_default();
                if scroller.scroll_by(&mut offset, &mut rest) {
                    return true;
                }
            } else if view.scroll.scroll_by(Some(el_id), &scroller, &mut rest) {
                container_moved = true;
                break;
            }
        }
        if !container_moved && let Some(viewport_scroller) = view.scroll.viewport_node {
            let dx = if viewport_scroller.node.user_scrollable_horizontal {
                autoscroll_axis_delta(point.x, 0.0, view.viewport.width)
            } else {
                0.0
            };
            let dy = if viewport_scroller.node.user_scrollable_vertical {
                autoscroll_axis_delta(point.y, 0.0, view.viewport.height)
            } else {
                0.0
            };
            if dx != 0.0 || dy != 0.0 {
                let mut rest = PointF::new(dx, dy);
                if dry_run {
                    let mut offset = view.scroll.viewport;
                    if viewport_scroller.scroll_by(&mut offset, &mut rest) {
                        return true;
                    }
                } else if view.scroll.scroll_by(None, &viewport_scroller, &mut rest) {
                    view.pending_history_scroll = None;
                    viewport_moved = true;
                }
            }
        }
        if dry_run {
            return false;
        }
        let moved = container_moved || viewport_moved;
        if moved {
            if let Some(before) = &before {
                let _ = self.view.containers_moved(before);
            }
            self.view.scrolled_by_script = true;
        }
        moved
    }

    fn first_caret_position<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        host: NodeRef<'gc>,
    ) -> (NodeRef<'gc>, u32) {
        self.selected().first_caret_position(cx, host)
    }

    /// The window's size before its first layout, the document laid out
    /// (Blink's lays out a main frame's own while it has none, as the
    /// initial scale may follow from it), as it is after; a child frame's,
    /// the frames around it laid out.
    fn viewport_size(&mut self, cx: &Cx<'_, '_>) -> SizeF {
        if self.selected == self.document {
            if self.view.fragment.is_none() {
                dom_api::FrameLayout::update_style_and_layout(self, cx);
            }
            return self.viewport;
        }
        let Self {
            view,
            shared,
            viewport,
            device_scale_factor,
            selected,
            ..
        } = self;
        shared.with_both(|token, text| {
            view.update_frames_around(cx, token, text, *viewport, *device_scale_factor, *selected);
        });
        self.selected().viewport
    }

    fn child_frame_created(
        &mut self,
        frame: dom_api::FrameId,
        parent: NodeId,
        owner: NodeId,
        document: NodeRoot,
        document_node: NodeId,
    ) {
        let system_colors = self.view.style.system_colors();
        let view = FrameView::new(document, document_node, next_document_id(), system_colors)
            .into_child(frame, owner);
        self.view.show_new_child(parent, view);
    }

    fn scroll_to_fragment(&mut self, document: NodeId, element: NodeId) {
        if let Some(view) = self.view.view_of_mut(document) {
            view.scroll_into_view_after_layout(element);
        }
    }

    fn scroll_to_fragment_now(&mut self, document: NodeId, element: NodeId) {
        self.view.scroll_to_fragment_now(document, element);
    }

    fn history_scroll_offset(&self, document: NodeId) -> Option<PointF> {
        self.view.view_of(document)?.history_scroll_offset()
    }

    fn restore_scroll_offset(&mut self, document: NodeId, offset: PointF) {
        self.view.restore_scroll_offset(document, offset);
    }

    fn set_manual_scroll_restoration(&mut self, document: NodeId, manual: bool) {
        self.view.set_manual_scroll_restoration(document, manual);
    }

    fn should_scroll_to_fragment(&self, document: NodeId) -> bool {
        self.view.should_scroll_to_fragment(document)
    }

    fn has_pending_history_scroll(&self, document: NodeId) -> bool {
        self.view.has_pending_history_scroll(document)
    }

    fn finish_history_scroll_restoration(&mut self, document: NodeId) {
        self.view.finish_history_scroll_restoration(document);
    }

    fn child_frame_removed(&mut self, frame: dom_api::FrameId) {
        self.view.remove_child(frame);
    }

    /// The window's size and scale as they are, before a layout takes
    /// them, as Blink's frame view has its size at once.
    /// A child frame's, as its iframe last laid it out.
    fn viewport(&self) -> Viewport {
        if self.selected != self.document {
            return self.selected().script_viewport();
        }
        Viewport {
            size: self.viewport,
            device_scale_factor: self.device_scale_factor,
            ..self.view.script_viewport()
        }
    }

    fn has_viewport(&self) -> bool {
        self.selected == self.document || self.selected().fragment.is_some()
    }

    fn window_screen_rect(&self) -> Option<RectF> {
        self.window_screen_rect
    }

    fn view_screen_rect(&self) -> Option<RectF> {
        self.view_screen_rect
    }

    fn screen_info(&self) -> Option<protocol::renderer::ScreenInfo> {
        self.screen_info
    }

    fn computed_style<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        node: NodeRef<'gc>,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        self.shared
            .with_token(|token| cx.computed_style(node, token).cloned())
    }

    fn pseudo_style<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        pseudo: computed_style::PseudoId,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        self.shared.with_token(|token| {
            cx.element_style(element, token)?
                .pseudo
                .as_ref()?
                .get(pseudo)
                .cloned()
        })
    }

    fn compute_backdrop_style<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        let Self {
            view,
            shared,
            selected,
            ..
        } = self;
        shared.with_both(|token, text| {
            if let Some(sub) = view.view_of_mut(*selected) {
                sub.backdrop_style_for(cx, element, token, text)
            } else {
                view.backdrop_style_for(cx, element, token, text)
            }
        })
    }

    /// A child frame's point hit through the top-level frame's pre-paint,
    /// which its frame is part of (it has none of its own).
    /// The shown document's frame's own hit test, through the frames in
    /// it: not what its parent paints over its iframe (Blink hit tests
    /// the frame of the document asked).
    fn element_at(&mut self, point: PointF) -> Option<NodeId> {
        self.selected_mut().element_at(point)
    }

    fn hit_test(&mut self, point: PointF) -> dom_api::Hit {
        self.selected_mut().hit_test(point)
    }

    fn point_in_frame(&mut self, document: NodeId, point: PointF) -> Option<PointF> {
        self.view.point_in_frame(document, point)
    }

    fn point_from_frame(&mut self, document: NodeId, point: PointF) -> Option<PointF> {
        self.view.point_from_frame(document, point)
    }

    fn svg_geometry<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> SvgGeometry {
        self.shared.with_token(|token| {
            self.selected()
                .svg_geometry(layout::svg_element(cx, token, element))
        })
    }

    /// One not styled (not in the document) is no shape: a `<path>` still
    /// has its data, as Blink's `SVGPathElement` reads it (relative
    /// commands made absolute, what comes before an error).
    fn svg_shape_path<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<gfx::Path> {
        let styled = self.shared.with_token(|token| {
            if let Some(path) = self
                .selected()
                .svg_shape_path(layout::svg_element(cx, token, element))
            {
                return Ok(path);
            }
            Err(cx.computed_style(element, token).is_some())
        });
        match styled {
            Ok(path) => return Some(path),
            Err(true) => return None,
            Err(false) => {}
        }
        if cx.qualified_name(element) != Some(dom::QualifiedName::svg(dom::names::local::PATH)) {
            return None;
        }
        let data = cx
            .attribute_value_by_id(element, dom::names::local::D)
            .map(|value| value.borrow().to_string())
            .unwrap_or_default();
        Some(css::path_from_string(&data))
    }

    fn svg_point_in_shape<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        point: PointF,
        stroke: bool,
    ) -> bool {
        self.shared.with_token(|token| {
            self.selected().svg_point_in_shape(
                layout::svg_element(cx, token, element),
                point,
                stroke,
            )
        })
    }

    fn svg_text_chars<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Vec<SvgTextChar> {
        self.shared.with_token(|token| {
            self.selected()
                .svg_text_chars(layout::svg_element(cx, token, element))
        })
    }

    fn elements_at(&mut self, point: PointF) -> Vec<NodeId> {
        self.selected_mut().elements_at(point)
    }

    fn scroll_into_view_in(&mut self, container: NodeId, element: NodeId) {
        self.selected_mut()
            .scroll_into_view_in_after_layout(container, element);
    }

    fn scroll_to(&mut self, document: NodeId, scroller: NodeId, offset: PointF) {
        self.view.scroll_to(document, scroller, offset);
    }

    fn scroll_to_with_behavior(
        &mut self,
        document: NodeId,
        scroller: NodeId,
        offset: PointF,
        behavior: ScrollBehaviorOption,
    ) {
        self.view
            .scroll_to_with_behavior(document, scroller, offset, behavior);
    }

    fn keyboard_scroll(&mut self, chain: &[NodeId], key: &str, shift: bool) -> bool {
        ScrollKey::from_dom_key(key).is_some_and(|key| self.view.keyboard_scroll(chain, key, shift))
    }

    fn scroll_into_view<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        params: gfx::ScrollIntoViewParams,
    ) {
        let document_of = |node: NodeId| {
            cx.node_by_id(node)
                .map(|node| cx.node_id(cx.document_of(node)))
        };
        self.view
            .scroll_into_view(cx.node_id(element), &document_of, params);
    }

    fn scroll_caret_into_view<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        params: gfx::ScrollIntoViewParams,
    ) -> bool {
        let Some(view) = self.view.view_of(cx.node_id(document)) else {
            return false;
        };
        let (Some(box_tree), Some(fragment)) = (view.box_tree.as_ref(), view.fragment.as_ref())
        else {
            return false;
        };
        let Some(caret) = self
            .shared
            .with_both(|token, text| focused_caret(cx, token, document, box_tree, text))
        else {
            return false;
        };
        let Some(rect) = caret_rect(box_tree, fragment, caret) else {
            return false;
        };
        let document_of = |node: NodeId| {
            cx.node_by_id(node)
                .map(|node| cx.node_id(cx.document_of(node)))
        };
        self.view
            .scroll_rect_into_view(caret.block, Some(rect), &document_of, params);
        true
    }

    fn scroll_selection_focus_into_view<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        params: gfx::ScrollIntoViewParams,
    ) -> bool {
        let Some(view) = self.view.view_of(cx.node_id(document)) else {
            return false;
        };
        let (Some(box_tree), Some(fragment)) = (view.box_tree.as_ref(), view.fragment.as_ref())
        else {
            return false;
        };
        let Some(caret) = self.shared.with_both(|token, text| {
            crate::selection::focus_caret(cx, token, document, box_tree, text)
        }) else {
            return false;
        };
        let Some(rect) = caret_rect(box_tree, fragment, caret) else {
            return false;
        };
        let document_of = |node: NodeId| {
            cx.node_by_id(node)
                .map(|node| cx.node_id(cx.document_of(node)))
        };
        self.view
            .scroll_rect_into_view(caret.block, Some(rect), &document_of, params);
        true
    }

    fn visual_lines<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        scope: Option<NodeRef<'gc>>,
    ) -> Option<Vec<dom_api::VisualLine>> {
        self.update_style_and_layout_for_selected(cx);
        let view = self.view.view_of(cx.node_id(document))?;
        let geometry = view.geometry()?;
        let is_in_ua_shadow = |node: NodeRef<'gc>| {
            let mut cur = node;
            loop {
                let root = cx.root_node(cur, false);
                let Some(host) = cx.shadow_host(root) else {
                    return false;
                };
                if cx
                    .user_agent_shadow_root(host)
                    .is_some_and(|ua| NodeRef::ptr_eq(ua, root))
                {
                    return true;
                }
                cur = host;
            }
        };
        let atomic_ancestor = |id: NodeId| -> Option<NodeId> {
            let host = scope?;
            let node = cx.node_by_id(id)?;
            if !cx.is_inclusive_ancestor(host, node) || NodeRef::ptr_eq(node, host) {
                return None;
            }
            // Walk up to `host`, tracking the outermost non-editable element
            // strictly inside `host`.
            let mut outermost: Option<NodeRef<'gc>> = None;
            let mut cur = node;
            while !NodeRef::ptr_eq(cur, host) {
                if cx.kind(cur) == dom::NodeKind::Element && !cx.is_editable(cur) {
                    outermost = Some(cur);
                }
                cur = cx.parent(cur)?;
            }
            outermost.map(|el| cx.node_id(el))
        };
        let is_atomic = |id: NodeId| -> bool {
            let Some(node) = cx.node_by_id(id) else {
                return false;
            };
            if cx.editing_ignores_content(node) {
                return true;
            }
            scope.is_some_and(|host| {
                cx.is_inclusive_ancestor(host, node)
                    && !NodeRef::ptr_eq(node, host)
                    && !cx.is_editable(node)
            })
        };
        let include_node = |id: NodeId| -> bool {
            let Some(node) = cx.node_by_id(id) else {
                return false;
            };
            if is_in_ua_shadow(node) {
                return false;
            }
            match scope {
                Some(host) => {
                    cx.is_inclusive_ancestor(host, node) && (cx.is_editable(node) || is_atomic(id))
                }
                None => NodeRef::ptr_eq(cx.root_node(node, true), document),
            }
        };
        let is_empty_caret_block = |id: NodeId| -> bool {
            let Some(host) = scope else {
                return false;
            };
            cx.node_by_id(id).is_some_and(|node| {
                NodeRef::ptr_eq(node, host)
                    || (cx.is_inclusive_ancestor(host, node) && cx.is_editable(node))
            })
        };
        let query = layout::VisualLineQuery {
            include_node: &include_node,
            is_atomic: &is_atomic,
            atomic_ancestor: &atomic_ancestor,
            is_empty_caret_block: &is_empty_caret_block,
        };
        let lines = geometry.visual_lines(scope.map(|n| cx.node_id(n)), &query);
        Some(lines.into_iter().map(map_visual_line).collect())
    }

    fn scroll_text_control_offset_into_view<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        offset: u32,
        params: gfx::ScrollIntoViewParams,
    ) -> bool {
        let document = cx.document_of(element);
        let Some(view) = self.view.view_of(cx.node_id(document)) else {
            return false;
        };
        let (Some(box_tree), Some(fragment)) = (view.box_tree.as_ref(), view.fragment.as_ref())
        else {
            return false;
        };
        let Some(caret) = self
            .shared
            .with_both(|token, text| control_caret(cx, token, element, offset, box_tree, text))
        else {
            return false;
        };
        let Some(rect) = caret_rect(box_tree, fragment, caret) else {
            return false;
        };
        let document_of = |node: NodeId| {
            cx.node_by_id(node)
                .map(|node| cx.node_id(cx.document_of(node)))
        };
        self.view
            .scroll_rect_into_view(caret.block, Some(rect), &document_of, params);
        true
    }

    fn text_control_offset_for_point<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        point: PointF,
    ) -> Option<(u32, gfx::CaretAffinity)> {
        let document = cx.document_of(element);
        let view = self.view.view_of(cx.node_id(document))?;
        let editor = cx.inner_editor(element)?;
        let text = cx.inner_editor_text(element)?;
        let (fragment, local_point) = view.geometry()?.content_point(cx.node_id(editor), point)?;
        let text_len =
            u32::try_from(cx.text_control_display_value(element).utf16_len()).unwrap_or(u32::MAX);
        Some(layout::text_control_offset_for_local_point(
            fragment,
            cx.node_id(text),
            text_len,
            local_point,
            !cx.is_textarea(element),
        ))
    }

    fn text_control_visual_line_bounds<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        offset: u32,
        affinity: gfx::CaretAffinity,
    ) -> Option<(u32, u32)> {
        let document = cx.document_of(element);
        let view = self.view.view_of(cx.node_id(document))?;
        let editor = cx.inner_editor(element)?;
        let text = cx.inner_editor_text(element)?;
        let (box_tree, root) = (view.box_tree.as_ref()?, view.fragment.as_ref()?);
        let fragment = box_tree.fragment_of(root, cx.node_id(editor))?;
        let text_len =
            u32::try_from(cx.text_control_display_value(element).utf16_len()).unwrap_or(u32::MAX);
        layout::text_control_visual_line_bounds(
            fragment,
            cx.node_id(text),
            text_len,
            offset,
            affinity,
        )
    }

    fn text_control_move_vertical<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        offset: u32,
        affinity: gfx::CaretAffinity,
        preferred_x: Option<f32>,
        step: dom_api::VerticalStep,
    ) -> Option<(u32, gfx::CaretAffinity, f32)> {
        let document = cx.document_of(element);
        let view = self.view.view_of(cx.node_id(document))?;
        let editor = cx.inner_editor(element)?;
        let text = cx.inner_editor_text(element)?;
        let (box_tree, root) = (view.box_tree.as_ref()?, view.fragment.as_ref()?);
        let fragment = box_tree.fragment_of(root, cx.node_id(editor))?;
        let line_delta = match step {
            dom_api::VerticalStep::Lines(n) => n,
            dom_api::VerticalStep::Pages(dir) => {
                let line_height = fragment
                    .lines
                    .iter()
                    .find(|l| !l.hidden && l.rect.height > 0.0)
                    .map_or(16.0, |l| l.rect.height);
                let visible_height = view
                    .element_box(cx.node_id(element))
                    .and_then(|b| {
                        let block = b.block?;
                        Some((b.border_box.height - block.border[0] - block.border[2]).max(1.0))
                    })
                    .unwrap_or(line_height);
                let per_page =
                    base::numerics::clamp_floor::<i32>(visible_height / line_height).max(1);
                per_page.saturating_mul(dir)
            }
        };
        let text_len =
            u32::try_from(cx.text_control_display_value(element).utf16_len()).unwrap_or(u32::MAX);
        layout::text_control_move_vertical(
            fragment,
            cx.node_id(text),
            text_len,
            offset,
            affinity,
            preferred_x,
            line_delta,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Focused editable target resolved for `text_input_flags` / `text_input_state`.
enum FocusedEditable<'gc> {
    TextControl(NodeRef<'gc>),
    ContentEditable,
}

/// Maps `layout::VisualLine` to the engine-facing `dom_api::VisualLine`.
fn map_visual_line(line: layout::VisualLine) -> dom_api::VisualLine {
    dom_api::VisualLine {
        block: line.block,
        block_rtl: line.block_rtl,
        rect: line.rect,
        items: line
            .items
            .into_iter()
            .map(|item| match item {
                layout::VisualLineItem::Text {
                    node,
                    is_rtl,
                    clusters,
                } => dom_api::VisualLineItem::Text {
                    node,
                    is_rtl,
                    clusters: clusters
                        .into_iter()
                        .map(|c| dom_api::VisualTextCluster {
                            start: c.start,
                            end: c.end,
                            x_left: c.x_left,
                            x_right: c.x_right,
                        })
                        .collect(),
                },
                layout::VisualLineItem::Atomic {
                    node,
                    x_left,
                    x_right,
                } => dom_api::VisualLineItem::Atomic {
                    node,
                    x_left,
                    x_right,
                },
            })
            .collect(),
        end: match line.end {
            layout::VisualLineEnd::None => dom_api::VisualLineEnd::None,
            layout::VisualLineEnd::SoftWrap => dom_api::VisualLineEnd::SoftWrap,
            layout::VisualLineEnd::Break(id) => dom_api::VisualLineEnd::Break(id),
            layout::VisualLineEnd::Newline { node, offset } => {
                dom_api::VisualLineEnd::Newline { node, offset }
            }
        },
        empty_block: line.empty_block,
        starts_block: line.starts_block,
    }
}

/// Maps `layout::CaretHit` to the engine-facing `dom_api::PageCaretHit`.
fn map_caret_hit(hit: layout::CaretHit) -> dom_api::PageCaretHit {
    match hit {
        layout::CaretHit::Text {
            node,
            offset,
            affinity,
        } => dom_api::PageCaretHit::Text {
            node,
            offset,
            affinity,
        },
        layout::CaretHit::ElementEdge { node, after } => {
            dom_api::PageCaretHit::ElementEdge { node, after }
        }
        layout::CaretHit::EmptyContainer { node } => dom_api::PageCaretHit::EmptyContainer { node },
    }
}

/// Computes a proportional drag-autoscroll delta along one axis when `coord`
/// lies outside `[min, max]`, clamped to `[4, 32]` CSS px per 50 ms tick.
fn autoscroll_axis_delta(coord: f32, min: f32, max: f32) -> f32 {
    if coord < min {
        -((min - coord) * 0.25).clamp(4.0, 32.0)
    } else if coord > max {
        ((coord - max) * 0.25).clamp(4.0, 32.0)
    } else {
        0.0
    }
}

/// Reads each remote `<iframe>`'s `scrolling` attribute (`"no"` / `"noscroll"` /
/// `"off"`) from `dom`.
fn read_scrolling_disabled(dom: &Dom, owners: &[NodeId]) -> Vec<bool> {
    dom.read(|cx| {
        owners
            .iter()
            .map(|&owner| {
                cx.node_by_id(owner).is_some_and(|iframe| {
                    cx.attribute_value_ns(iframe, None, "scrolling")
                        .is_some_and(|value| scrolling_off(&value.borrow().to_str()))
                })
            })
            .collect()
    })
}

/// Not painted again: the same layers, with the remote `<iframe>` `SurfaceLayer`s
/// in `updated` swapped in place to their new [`RemoteFrameSurfaceState`].
fn swap_remote_surfaces(
    updated: Vec<NodeId>,
    compositor: &compositing::PaintArtifactCompositor,
    remote_frames: &HashMap<NodeId, RemoteFramePaintState>,
    output: &mut Option<Arc<PaintOutput>>,
) {
    if updated.is_empty() {
        return;
    }
    let Some(last) = output.clone() else {
        return;
    };
    let surfaces: HashMap<compositor::LayerId, RemoteFrameSurfaceState> = updated
        .into_iter()
        .filter_map(|owner| {
            let RemoteFramePaintState::Live(Some(state)) = remote_frames.get(&owner)? else {
                return None;
            };
            Some((compositor.foreign_layer(owner)?, *state))
        })
        .collect();
    if surfaces.is_empty() {
        return;
    }
    let layers = last
        .layers
        .iter()
        .map(|layer| match layer {
            Layer::Surface(surface) => match surfaces.get(&surface.id) {
                Some(&state) => Layer::Surface(compositor::SurfaceLayer {
                    surface_range: compositing::same_token_surface_range(state.surface_id),
                    deadline_in_frames: state.deadline_in_frames,
                    ..surface.clone()
                }),
                None => layer.clone(),
            },
            Layer::Picture(_) | Layer::Video(_) | Layer::Texture(_) => layer.clone(),
        })
        .collect();
    *output = Some(Arc::new(PaintOutput {
        layers,
        property_trees: last.property_trees.clone(),
        canvas_background: last.canvas_background,
    }));
}

/// What a paint gives the compositor: the document's layers (each with
/// what to raster again, keeping its display list when nothing) and the
/// property trees they are in, with where a wheel needs the main thread.
/// A new `Arc` at each paint, so the renderer hands it over only when it
/// is one.
pub(crate) struct PaintOutput {
    pub(crate) layers: Vec<Layer>,
    pub(crate) property_trees: compositor::PropertyTrees,
    pub(crate) canvas_background: Option<gfx::Color>,
}

/// The keys of the sticky boxes the compositor moves, with the
/// containers that are layers `composited` (by scroll node).
pub(crate) fn composited_sticky_keys(
    trees: &paint::PropertyTrees,
    composited: &[bool],
) -> HashSet<layout::StickyKey> {
    paint::composited_sticky(trees, composited)
        .into_iter()
        .zip(&trees.transform)
        .filter_map(|(moved, node)| moved.then_some(node.sticky?.key))
        .collect()
}

/// Whether an iframe's `scrolling` keeps the user from scrolling its child
/// frame (Blink's `HTMLFrameElementBase::ScrollbarMode`): script and
/// fragments still scroll it.
pub(crate) fn scrolling_off(scrolling: &str) -> bool {
    ["no", "noscroll", "off"]
        .iter()
        .any(|off| scrolling.eq_ignore_ascii_case(off))
}

/// The size a child frame of iframe `owner` (none: no iframe) is laid out
/// at: the iframe's content box in `fragment`, its frame's layout by
/// `box_tree`, found from the iframe's box (as Blink's
/// `LayoutEmbeddedContent` has it); 0×0 where the iframe has no box (Blink
/// still styles and lays out such a frame of the same process).
fn child_viewport(
    box_tree: Option<&BoxTree>,
    fragment: Option<&BoxFragment>,
    owner: Option<(NodeId, dom_api::FrameId)>,
) -> SizeF {
    owner
        .zip(box_tree.zip(fragment))
        .and_then(|((owner, _), (box_tree, fragment))| box_tree.fragment_of(fragment, owner))
        .map_or(SizeF::new(0.0, 0.0), content_box_size)
}

/// A box's content box size: its border box less its borders and padding.
fn content_box_size(fragment: &BoxFragment) -> SizeF {
    let (b, p) = (&fragment.border, &fragment.padding);
    SizeF::new(
        (fragment.size.width - b.left - b.right - p.left - p.right).max(0.0),
        (fragment.size.height - b.top - b.bottom - p.top - p.bottom).max(0.0),
    )
}

/// Where `caret` is drawn in its block, in `fragment`, `box_tree`'s layout,
/// found from the block's box (as Blink's caret is from its
/// `LayoutBlock`): from the block's content box (on its lines, or those of
/// an anonymous block in it, as paint finds it); `None` if it is on none.
fn caret_rect(box_tree: &BoxTree, fragment: &BoxFragment, caret: paint::Caret) -> Option<RectF> {
    let fragment = box_tree.fragment_of(fragment, caret.block)?;
    let rect = in_anonymous_blocks(fragment, caret.at)?;
    let (b, p) = (&fragment.border, &fragment.padding);
    Some(rect.offset(-(b.left + p.left), -(b.top + p.top)))
}

/// The caret at `at` on `fragment`'s lines or an anonymous block's in it,
/// from `fragment`'s border box.
fn in_anonymous_blocks(fragment: &BoxFragment, at: paint::CaretPosition) -> Option<RectF> {
    paint::caret_rect(fragment, at).or_else(|| {
        fragment
            .children
            .iter()
            .filter(|child| child.fragment.role == layout::BoxRole::AnonymousBlock)
            .find_map(|child| {
                in_anonymous_blocks(&child.fragment, at)
                    .map(|rect| rect.offset(child.offset.x, child.offset.y))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Page {
        token: LocalToken,
        text: TextContext,
        view: FrameView,
        svg: SvgImages,
        /// Last: fields drop in order, and the view's root goes before
        /// its heap.
        dom: Dom,
    }

    impl Page {
        fn new(html: &str) -> Self {
            Self::with_system_colors(html, gfx::SystemColors::DEFAULT)
        }

        fn with_system_colors(html: &str, system_colors: gfx::SystemColors) -> Self {
            let mut dom = Dom::new();
            let document = html::parser::parse_document(&mut dom, html, true)
                .root()
                .clone();
            let node = dom.read(|cx| cx.node_id(document.get(cx.gc)));
            Self {
                token: LocalToken::new(),
                text: TextContext::new(true),
                view: FrameView::new(document, node, DocumentId::default(), system_colors),
                svg: SvgImages::default(),
                dom,
            }
        }

        fn update(&mut self, viewport: SizeF, scale: f32) -> Arc<PaintOutput> {
            let Self {
                dom,
                token,
                text,
                view,
                svg,
            } = self;
            view.update_all_lifecycle_phases(dom, token, text, svg, viewport, scale, true)
        }

        /// The width of the `<body>`'s child `child`.
        fn width(&self, child: usize) -> f32 {
            // The `LayoutView`'s, `<html>`'s, `<body>`'s.
            let fragment = self.view.fragment.as_ref().expect("laid out");
            let body = &fragment.children[0].fragment.children[0].fragment;
            body.children[child].fragment.size.width
        }
    }

    const SIZE: SizeF = SizeF::new(200.0, 100.0);

    /// How many backgrounds the last paint filled with an image.
    fn images_drawn(page: &Page) -> usize {
        use compositor_paint::{PaintOp, PaintShader, ShaderImage};
        let artifact = page.view.paint_controller.last_artifact().expect("painted");
        artifact
            .items
            .iter()
            .filter(|item| match &item.op {
                PaintOp::DrawRect { flags, .. } | PaintOp::DrawRRect { flags, .. } => matches!(
                    flags.shader.as_deref(),
                    Some(PaintShader::Tiled(tiled)) if matches!(tiled.image, ShaderImage::Image(_))
                ),
                _ => false,
            })
            .count()
    }

    /// The platform's system colors the view was made with: CSS's are
    /// resolved with them, and the selection (in a document with no
    /// window: not focused) is drawn in their inactive ones.
    #[test]
    fn system_colors_are_the_platforms() {
        let colors = gfx::SystemColors {
            canvas: gfx::Color::rgb(1, 2, 3),
            inactive_highlight: gfx::Color::rgb(4, 5, 6),
            ..gfx::SystemColors::DEFAULT
        };
        let mut page = Page::with_system_colors(
            "<!doctype html><body style='margin: 0'>\
             <div style='width: 20px; height: 10px; background: Canvas'></div><p>text</p>",
            colors,
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            let body = cx.last_child(cx.last_child(document).unwrap()).unwrap();
            let text = cx.first_child(cx.last_child(body).unwrap()).unwrap();
            let range = cx.create_range((text, 0), (text, 4));
            cx.set_selection(cx.document_selection(document), Some(range), false);
        });
        page.update(SIZE, 1.0);
        let artifact = page.view.paint_controller.last_artifact().expect("painted");
        let filled: Vec<gfx::Color> = artifact
            .items
            .iter()
            .filter_map(|item| match &item.op {
                compositor_paint::PaintOp::DrawRect { flags, .. } => Some(flags.color),
                _ => None,
            })
            .collect();
        assert!(filled.contains(&colors.canvas), "{filled:?}");
        assert!(filled.contains(&colors.inactive_highlight), "{filled:?}");
    }

    /// A background's image: asked of the DOM's list of available images
    /// as style finds it (fetched once), drawn once it came and the view
    /// was told (its element painted again); one the list has already is
    /// drawn at once.
    #[test]
    fn a_backgrounds_image_is_drawn_once_it_comes() {
        let mut page = Page::new(
            "<!doctype html><style>.b { width: 20px; height: 10px; background-image: url(a.png) }</style>\
             <body style='margin: 0'><div class=b></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        let first = page.update(SIZE, 1.0);
        assert_eq!(
            page.dom
                .take_image_fetches()
                .into_iter()
                .map(|fetch| fetch.key.url)
                .collect::<Vec<_>>(),
            ["https://example.test/a.png"]
        );
        assert_eq!(images_drawn(&page), 0);
        let image = dom::Image::Raster(
            gfx::ImageData::new(vec![0u8; 4]),
            gfx::Size {
                width: 2,
                height: 1,
            },
        );
        page.dom
            .mutate(|cx| cx.image_fetched("https://example.test/a.png", Some(image), true));
        assert!(Arc::ptr_eq(&first, &page.update(SIZE, 1.0)), "not told yet");
        page.view.images_changed();
        let drawn = page.update(SIZE, 1.0);
        assert!(!Arc::ptr_eq(&first, &drawn));
        assert_eq!(images_drawn(&page), 1);
        // Another element of the same image, by its `style` attribute
        // (its `url()` against the document's URL too): drawn at once, no
        // fetch.
        page.dom.mutate(|cx| {
            let body = cx
                .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                .unwrap();
            let other = cx.create_element(document.get(cx.gc), dom::QualName::html("div"));
            cx.set_attribute(
                other,
                "style",
                "width: 20px; height: 10px; background-image: url(a.png)",
            );
            cx.append_child(body, other).unwrap();
        });
        page.update(SIZE, 1.0);
        assert_eq!(images_drawn(&page), 2);
        assert!(page.dom.take_image_fetches().is_empty());
    }

    /// A background its document's Content Security Policy refuses is
    /// never fetched nor drawn, though the list of available images has
    /// it (another document's, allowed there), and is told once: style
    /// lists it again for each element styled with it.
    #[test]
    fn a_background_a_policy_refuses_is_neither_fetched_nor_drawn_and_told_once() {
        use site::csp::{Delivery, Disposition, Policy, SelfSource};
        let mut page = Page::new(
            "<!doctype html><style>.b { width: 20px; height: 10px; background-image: url(https://other.test/a.png) }             .c { width: 20px; height: 10px; background-image: url(b.png) }</style>             <body style='margin: 0'><div class=b></div><div class=c></div>",
        );
        let document = page.view.document.clone();
        let image = || {
            dom::Image::Raster(
                gfx::ImageData::new(vec![0u8; 4]),
                gfx::Size {
                    width: 2,
                    height: 1,
                },
            )
        };
        page.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            cx.set_document_url(document, "https://example.test/");
            let policies: Arc<[Policy]> = [Policy::parse(
                "img-src 'self'",
                Disposition::Enforce,
                Delivery::Header,
                &SelfSource::new("https", "example.test", Some(443)),
            )]
            .into();
            cx.set_document_content_security_policies(document, policies);
            // Another document of the DOM, with no policy, has the image.
            let other = cx.create_document(true);
            cx.set_document_url(other, "https://example.test/other");
            assert!(
                cx.background_image("https://other.test/a.png", cx.node_id(other), None)
                    .is_none()
            );
            cx.image_fetched("https://other.test/a.png", Some(image()), true);
        });
        assert_eq!(page.dom.take_image_fetches().len(), 1, "the other's");
        let refusals = |page: &Page| {
            page.dom
                .take_console_notes()
                .into_iter()
                .filter(|note| note.source == dom::ConsoleSource::Security)
                .map(|note| note.text)
                .collect::<Vec<_>>()
        };

        page.update(SIZE, 1.0);
        assert_eq!(
            page.dom
                .take_image_fetches()
                .into_iter()
                .map(|fetch| fetch.key.url)
                .collect::<Vec<_>>(),
            ["https://example.test/b.png"],
            "the one allowed"
        );
        assert_eq!(images_drawn(&page), 0);
        let told = refusals(&page);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with("Loading the image 'https://other.test/a.png' violates"));

        // Another element of it, the images told to have come: still not
        // asked for, drawn nor told; the one allowed is drawn.
        page.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            let body = cx.last_child(cx.last_child(document).unwrap()).unwrap();
            let other = cx.create_element(document, dom::QualName::html("div"));
            cx.set_attribute(other, "class", "b");
            cx.append_child(body, other).unwrap();
            cx.image_fetched("https://example.test/b.png", Some(image()), true);
        });
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(images_drawn(&page), 1);
        assert!(page.dom.take_image_fetches().is_empty());
        assert!(refusals(&page).is_empty());
    }

    /// Nor is it drawn where another frame, whose policy allows it, draws
    /// it: a frame's images are its own.
    #[test]
    fn a_background_a_childs_policy_refuses_is_not_drawn_in_it() {
        use site::csp::{Delivery, Disposition, Policy, SelfSource};
        let styled = "<!doctype html><style>div { width: 20px; height: 10px; \
                      background-image: url(https://example.test/a.png) }</style><div></div>";
        let mut page = Page::new(&format!("{styled}<iframe></iframe>"));
        let (top, iframe) = (
            page.view.document.clone(),
            page.dom.read(|cx| {
                let body = cx.last_child(cx.last_child(page.view.document.get(cx.gc)).unwrap());
                cx.node_id(cx.last_child(body.unwrap()).unwrap())
            }),
        );
        let document = html::parser::parse_document(&mut page.dom, styled, true)
            .root()
            .clone();
        let node = page.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        page.dom.mutate(|cx| {
            cx.set_document_url(top.get(cx.gc), "https://example.test/");
            let document = document.get(cx.gc);
            cx.set_document_url(document, "https://example.test/child");
            let policies: Arc<[Policy]> = [Policy::parse(
                "img-src 'none'",
                Disposition::Enforce,
                Delivery::Header,
                &SelfSource::new("https", "example.test", Some(443)),
            )]
            .into();
            cx.set_document_content_security_policies(document, policies);
        });
        let colors = gfx::SystemColors::DEFAULT;
        let child = FrameView::new(document, node, DocumentId::default(), colors);
        page.view
            .show_child(None, child.into_child(dom_api::FrameId(1), iframe));
        page.update(SIZE, 1.0);
        assert_eq!(page.dom.take_image_fetches().len(), 1);
        let image = dom::Image::Raster(gfx::ImageData::new(vec![0u8; 4]), gfx::Size::new(2, 1));
        page.dom
            .mutate(|cx| cx.image_fetched("https://example.test/a.png", Some(image), true));
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(images_drawn(&page), 1, "the top frame's");
    }

    /// The images of a pseudo-element's background and border are fetched
    /// and drawn once they came, as its element's are.
    #[test]
    fn pseudo_elements_images_are_drawn_once_they_come() {
        let mut page = Page::new(
            "<!doctype html><style>div::before, div::after { content: 'x'; display: block; \
               width: 20px; height: 10px } div::before { background: url(a.png) } \
             div::after { border: 5px solid red; border-image: url(b.png) 1 }</style><div></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        let fetched = page.dom.take_image_fetches();
        let fetched: Vec<_> = fetched.iter().map(|fetch| &*fetch.key.url).collect();
        let urls = ["https://example.test/a.png", "https://example.test/b.png"];
        assert_eq!(fetched, urls);
        assert_eq!(images_drawn(&page), 0);
        page.dom.mutate(|cx| {
            for url in urls {
                let image = gfx::ImageData::new(vec![0u8; 4]);
                let image = dom::Image::Raster(image, gfx::Size::new(3, 3));
                cx.image_fetched(url, Some(image), true);
            }
        });
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(images_drawn(&page), 1);
        let artifact = page.view.paint_controller.last_artifact().expect("painted");
        let borders = artifact.items.iter();
        let borders = borders.filter(|item| item.kind == paint::DisplayItemKind::BorderImage);
        assert_eq!(borders.count(), 8);
    }

    /// The boxes of `content`'s and markers' images are made as big as they
    /// are once they came, and a marker is its bullet again once its failed:
    /// the first frame has them of no size.
    #[test]
    fn boxes_of_images_are_made_again_once_they_come() {
        let mut page = Page::new(
            "<!doctype html><style>body, ul { margin: 0 } p { margin: 0 } \
             #b::before { content: url(a.png) } #e { content: url(a.png) } \
             ul { list-style: inside url(a.png) } #f { list-style-image: url(f.png) }</style>\
             <div id=b></div><div id=e>x</div><ul><li><li id=f></ul>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        // A bullet too, which is a shape.
        let drawn = |page: &Page| -> Vec<(f32, f32)> {
            let artifact = page.view.paint_controller.last_artifact().expect("painted");
            let items = artifact.items.iter();
            items
                .filter(|item| item.kind == paint::DisplayItemKind::Image)
                .map(|item| (item.visual_rect.width, item.visual_rect.height))
                .collect()
        };
        page.update(SIZE, 1.0);
        let fetched = page.dom.take_image_fetches();
        let fetched: Vec<_> = fetched.iter().map(|fetch| &*fetch.key.url).collect();
        let [a, f] = ["https://example.test/a.png", "https://example.test/f.png"];
        assert_eq!(fetched, [a, f]);
        assert_eq!(drawn(&page), []);
        // One for each that shows it, none for an element whose
        // `list-style-image` is only for its items.
        assert_eq!(page.view.style_images.awaited(), [(a, 3), (f, 1)].into());
        page.dom.mutate(|cx| {
            let pixels = gfx::ImageData::new(vec![0u8; 4]);
            let image = dom::Image::Raster(pixels, gfx::Size::new(30, 10));
            cx.image_fetched(a, Some(image), true);
        });
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(drawn(&page), [(30.0, 10.0); 3]);
        page.dom.mutate(|cx| cx.image_fetched(f, None, true));
        page.view.images_changed();
        page.update(SIZE, 1.0);
        let shown = drawn(&page);
        let (images, bullet) = shown.split_at(3);
        assert_eq!(images, [(30.0, 10.0); 3]);
        assert_eq!(bullet, [(5.0, 5.0)]);
        assert!(page.view.style_images.awaited().is_empty());
        assert!(page.dom.take_image_fetches().is_empty());
    }

    /// An image that a `@container` rule shows is set before the container's
    /// boxes are made, in the middle of layout: one that has come is there
    /// in that frame, and another is asked for.
    #[test]
    fn a_container_rules_image_is_there_in_its_first_frame() {
        let mut page = Page::new(
            "<!doctype html><style>#x::before { content: url(a.png) } \
             div.c { container-type: inline-size } \
             @container (min-width: 50px) { .c p::before { content: url(a.png) url(b.png) } } \
             </style><div id=x></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        page.dom.mutate(|cx| {
            let pixels = gfx::ImageData::new(vec![0u8; 4]);
            let image = dom::Image::Raster(pixels, gfx::Size::new(30, 10));
            cx.image_fetched("https://example.test/a.png", Some(image), true);
        });
        page.view.images_changed();
        page.update(SIZE, 1.0);
        let drawn = |page: &Page| {
            let artifact = page.view.paint_controller.last_artifact().expect("painted");
            let items = artifact.items.iter();
            items
                .filter(|item| item.kind == paint::DisplayItemKind::Image)
                .count()
        };
        assert_eq!(drawn(&page), 1);
        page.dom.take_image_fetches();
        page.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            let body = cx.last_child(cx.last_child(document).unwrap()).unwrap();
            // Of no size till it is laid out, so its contents have no style
            // before.
            let container = cx.create_element(document, dom::QualName::html("div"));
            cx.set_attribute(container, "class", "c");
            let p = cx.create_element(document, dom::QualName::html("p"));
            cx.append_child(container, p).unwrap();
            cx.append_child(body, container).unwrap();
        });
        page.update(SIZE, 1.0);
        assert_eq!(drawn(&page), 2);
        let fetched = page.dom.take_image_fetches();
        let fetched: Vec<_> = fetched.iter().map(|fetch| &*fetch.key.url).collect();
        assert_eq!(fetched, ["https://example.test/b.png"]);
    }

    /// An image that an `<img>` loaded before any style showed it is there
    /// in the first frame of a style that does, without another load.
    #[test]
    fn an_image_that_is_there_already_is_not_waited_for() {
        let mut page = Page::new(
            "<!doctype html><style>.x::before { content: url(a.png) } \
             .y { width: 9px; height: 9px; background: url(a.png) }</style>\
             <img><div></div><div></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            cx.create_window(document);
            cx.set_document_url(document, "https://example.test/");
            let body = cx.last_child(cx.last_child(document).unwrap()).unwrap();
            cx.set_attribute(cx.first_child(body).unwrap(), "src", "a.png");
            for image in cx.take_image_updates() {
                cx.run_image_update(image, cx.image_src(image));
            }
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.dom.take_image_fetches().len(), 1);
        page.dom.mutate(|cx| {
            let pixels = gfx::ImageData::new(vec![0u8; 4]);
            let image = dom::Image::Raster(pixels, gfx::Size::new(30, 10));
            cx.image_fetched("https://example.test/a.png", Some(image), true);
        });
        page.view.images_changed();
        page.update(SIZE, 1.0);
        let drawn = |page: &Page| {
            let artifact = page.view.paint_controller.last_artifact().expect("painted");
            let items = artifact.items.iter();
            items
                .filter(|item| item.kind == paint::DisplayItemKind::Image)
                .count()
        };
        assert_eq!((drawn(&page), images_drawn(&page)), (1, 0));
        page.dom.mutate(|cx| {
            let body = cx.last_child(cx.last_child(document.get(cx.gc)).unwrap());
            let last = cx.last_child(body.unwrap()).unwrap();
            cx.set_attribute(last, "class", "y");
            cx.set_attribute(cx.previous_sibling(last).unwrap(), "class", "x");
        });
        page.update(SIZE, 1.0);
        assert_eq!((drawn(&page), images_drawn(&page)), (2, 1));
        assert!(page.dom.take_image_fetches().is_empty());
    }

    /// An `image-set()`'s image is another one at another scale.
    #[test]
    fn a_generated_image_set_follows_the_scale() {
        let mut page = Page::new(
            "<!doctype html><style>div::before { content: image-set(url(a.png) 1x, url(b.png) 2x) } \
             </style><div></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
            for (url, side) in [("a", 10), ("b", 40)] {
                let pixels = gfx::ImageData::new(vec![0u8; 4]);
                let image = dom::Image::Raster(pixels, gfx::Size::new(side, side));
                cx.image_fetched(
                    &format!("https://example.test/{url}.png"),
                    Some(image),
                    true,
                );
            }
        });
        let mut widths = Vec::new();
        for scale in [1.0, 2.0, 1.0] {
            page.update(SIZE, scale);
            // Those not there before the first frame that shows them.
            page.view.images_changed();
            for fetch in page.dom.take_image_fetches() {
                let side = if fetch.key.url.contains("/a.") {
                    10
                } else {
                    40
                };
                let pixels = gfx::ImageData::new(vec![0u8; 4]);
                let image = dom::Image::Raster(pixels, gfx::Size::new(side, side));
                page.dom
                    .mutate(|cx| cx.image_fetched(&fetch.key.url, Some(image), true));
            }
            page.update(SIZE, scale);
            let artifact = page.view.paint_controller.last_artifact().expect("painted");
            let images = artifact.items.iter();
            let images = images.filter(|item| item.kind == paint::DisplayItemKind::Image);
            widths.extend(images.map(|item| item.visual_rect.width));
        }
        assert_eq!(widths, [10.0, 20.0, 10.0]);
    }

    /// A background whose image failed to load is not fetched again as
    /// its element is styled again, nor waited for: style lists it each
    /// time, and the list of available images has dropped it.
    #[test]
    fn a_background_whose_image_failed_is_not_fetched_again() {
        let mut page = Page::new(
            "<!doctype html><style>.b { width: 20px; height: 10px; background-image: url(a.png) } \
             .x { color: red }</style><body style='margin: 0'><div class=b></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.dom.take_image_fetches().len(), 1);
        // It fails as the element is styled again, in one frame (style
        // lists it before the failure is looked at), then twice more; one
        // asked for again would fail again.
        let mut fetched = Vec::new();
        for class in ["b x", "b", "b x"] {
            page.dom.mutate(|cx| {
                cx.image_fetched("https://example.test/a.png", None, true);
                let document = document.get(cx.gc);
                let body = cx.last_child(cx.last_child(document).unwrap()).unwrap();
                let div = cx.first_child(body).unwrap();
                cx.set_attribute(div, "class", class);
            });
            page.view.images_changed();
            page.update(SIZE, 1.0);
            fetched.extend(page.dom.take_image_fetches().into_iter().map(|f| f.key.url));
        }
        assert!(fetched.is_empty(), "{fetched:?}");
        let awaited = page.view.style_images.awaited();
        assert!(awaited.is_empty(), "{awaited:?}");
        assert_eq!(images_drawn(&page), 0);
    }

    /// A border image is drawn once it came, and the border in its place
    /// once it failed: its element is painted again for either.
    #[test]
    fn a_border_image_that_fails_leaves_the_border() {
        let mut page = Page::new(
            "<!doctype html><style>div { width: 20px; height: 10px; border: 5px solid red; \
               border-image: url(a.png) 1 } #f { border-image: url(f.png) 1 }</style>\
             <body style='margin: 0'><div></div><div id=f></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        // How many items are border images', and how many border's.
        let drawn = |page: &Page| {
            let artifact = page.view.paint_controller.last_artifact().expect("painted");
            let of = |kind| artifact.items.iter().filter(move |item| item.kind == kind);
            (
                of(paint::DisplayItemKind::BorderImage).count(),
                of(paint::DisplayItemKind::BoxDecorationBackground).count(),
            )
        };
        page.update(SIZE, 1.0);
        assert_eq!(page.dom.take_image_fetches().len(), 2);
        assert_eq!(drawn(&page), (0, 0));
        let pixels = dom::Image::Raster(gfx::ImageData::new(vec![0u8; 4]), gfx::Size::new(3, 3));
        page.dom
            .mutate(|cx| cx.image_fetched("https://example.test/a.png", Some(pixels), true));
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(drawn(&page), (8, 0));
        page.dom
            .mutate(|cx| cx.image_fetched("https://example.test/f.png", None, true));
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(drawn(&page), (8, 1));
        assert!(page.dom.take_image_fetches().is_empty());
    }

    /// A mask's image is fetched with CORS, on its own though the same URL is
    /// a background's too. Till it comes nothing of the element shows, and
    /// it does then, with no box laid out again; one that failed hides it
    /// for good, but waits for nothing.
    #[test]
    fn a_masks_image_is_fetched_with_cors_and_shows_what_it_masks() {
        for comes in [true, false] {
            let mut page = Page::new(
                "<!doctype html><style>div { width: 20px; height: 10px; \
                   background-image: url(a.png); mask-image: url(a.png) }</style>\
                 <body style='margin: 0'><div></div>",
            );
            let document = page.view.document.clone();
            page.dom.mutate(|cx| {
                cx.set_document_url(document.get(cx.gc), "https://example.test/");
            });
            // The opacities of what is painted, and where its mask is drawn.
            let shown = |page: &Page| {
                let artifact = page.view.paint_controller.last_artifact().expect("painted");
                let mut items = artifact.items.iter();
                let mask = items.find(|item| item.kind == paint::DisplayItemKind::Mask);
                let effects = &page.view.pre.as_ref().unwrap().1.trees.effect;
                let opacities: Vec<_> = effects.iter().map(|effect| effect.opacity).collect();
                (opacities, mask.map(|item| item.visual_rect.width))
            };
            page.update(SIZE, 1.0);
            let laid_out = page.view.fragment.clone().unwrap();
            let fetches = page.dom.take_image_fetches();
            let cors: Vec<_> = fetches.iter().map(|fetch| fetch.key.cors).collect();
            assert_eq!(cors, [None, Some(dom::ScriptCors::Anonymous)]);
            assert!(
                fetches
                    .iter()
                    .all(|f| f.key.url == "https://example.test/a.png")
            );
            assert_eq!(shown(&page), (vec![1.0, 0.0, 1.0], None));
            let image = || {
                let pixels = gfx::ImageData::new(vec![0u8; 4]);
                dom::Image::Raster(pixels, gfx::Size::new(2, 1))
            };
            // The background is there to be masked, but still hidden.
            page.dom
                .mutate(|cx| cx.image_fetched_for(&fetches[0].key, Some(image()), false));
            page.view.images_changed();
            page.update(SIZE, 1.0);
            assert_eq!(shown(&page), (vec![1.0, 0.0, 1.0], Some(0.0)));
            page.dom.mutate(|cx| {
                cx.image_fetched_for(&fetches[1].key, comes.then(image), true);
            });
            page.view.images_changed();
            page.update(SIZE, 1.0);
            let width = if comes { 20.0 } else { 0.0 };
            assert_eq!(shown(&page), (vec![1.0; 3], Some(width)));
            assert!(Arc::ptr_eq(&laid_out, page.view.fragment.as_ref().unwrap()));
            assert!(page.view.style_images.awaited().is_empty());
            assert!(page.dom.take_image_fetches().is_empty());
        }
    }

    /// Elements styled with a background while its image loads wait for
    /// it with the first, each once, without asking for it again, and are
    /// drawn as it comes; another image coming first leaves it waited for.
    #[test]
    fn backgrounds_styled_while_their_image_loads_wait_for_it() {
        let mut page = Page::new(
            "<!doctype html><style>.b { width: 20px; height: 10px; background-image: url(a.png) } \
             .c { width: 20px; height: 10px; background-image: url(c.png) } \
             .x { color: red }</style><body style='margin: 0'><div class=b></div><div class=c></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.dom.take_image_fetches().len(), 2);
        // Another element of it, and the first styled again, as it loads.
        page.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            let body = cx.last_child(cx.last_child(document).unwrap()).unwrap();
            let first = cx.first_child(body).unwrap();
            cx.set_attribute(first, "class", "b x");
            let other = cx.create_element(document, dom::QualName::html("div"));
            cx.set_attribute(other, "class", "b");
            cx.append_child(body, other).unwrap();
        });
        page.update(SIZE, 1.0);
        assert!(page.dom.take_image_fetches().is_empty());
        assert_eq!(
            page.view.style_images.awaited()["https://example.test/a.png"],
            2
        );
        let image = || {
            dom::Image::Raster(
                gfx::ImageData::new(vec![0u8; 4]),
                gfx::Size {
                    width: 2,
                    height: 1,
                },
            )
        };
        page.dom
            .mutate(|cx| cx.image_fetched("https://example.test/a.png", Some(image()), true));
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(images_drawn(&page), 2);
        assert_eq!(
            page.view.style_images.awaited(),
            [("https://example.test/c.png", 1)].into()
        );
        page.dom
            .mutate(|cx| cx.image_fetched("https://example.test/c.png", Some(image()), true));
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(images_drawn(&page), 3);
        assert!(page.view.style_images.awaited().is_empty());
    }

    /// How many backgrounds the last paint filled with an SVG image's paint.
    fn svg_images_drawn(page: &Page) -> usize {
        use compositor_paint::{PaintOp, PaintShader, ShaderImage};
        let artifact = page.view.paint_controller.last_artifact().expect("painted");
        artifact
            .items
            .iter()
            .filter(|item| match &item.op {
                PaintOp::DrawRect { flags, .. } | PaintOp::DrawRRect { flags, .. } => matches!(
                    flags.shader.as_deref(),
                    Some(PaintShader::Tiled(tiled)) if matches!(tiled.image, ShaderImage::Record { .. })
                ),
                _ => false,
            })
            .count()
    }

    /// An SVG image, made of a response in the page's DOM (a document of
    /// its own, styled), drawn as a background once it came: painted for
    /// its tile's size when paint first asks, then drawn; another tile
    /// size painted again. A response whose root isn't an `<svg>` is no
    /// image.
    #[test]
    fn an_svg_background_is_painted_for_its_tile() {
        let mut page = Page::new(
            "<!doctype html><style>.b { width: 20px; height: 10px; background-image: url(a.svg) }</style>\
             <body style='margin: 0'><div class=b></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        assert_eq!(
            page.dom
                .take_image_fetches()
                .into_iter()
                .map(|fetch| fetch.key.url)
                .collect::<Vec<_>>(),
            ["https://example.test/a.svg"]
        );
        assert!(
            SvgImage::new(&mut page.dom, &mut page.token, None, b"<html/>").is_none(),
            "not an <svg>"
        );
        let image = SvgImage::new(
            &mut page.dom,
            &mut page.token,
            None,
            b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='2'><rect width='4' height='2' fill='lime'/></svg>",
        )
        .expect("an image");
        assert_eq!(
            image.natural(),
            layout::SvgNaturalSize {
                width: Some(4.0),
                height: Some(2.0),
                ratio: None
            }
        );
        let natural = image.natural();
        let held = page.svg.add(image);
        let id = held.id();
        page.dom.mutate(|cx| {
            cx.image_fetched(
                "https://example.test/a.svg",
                Some(dom::Image::Svg(held, natural)),
                true,
            )
        });
        page.view.images_changed();
        page.update(SIZE, 1.0);
        assert_eq!(svg_images_drawn(&page), 1, "painted, then drawn");
        assert!(
            page.svg
                .get(id)
                .unwrap()
                .record(SizeF::new(4.0, 2.0), 1.0)
                .is_some()
        );
        assert!(
            page.svg
                .get(id)
                .unwrap()
                .record(SizeF::new(4.0, 2.0), 2.0)
                .is_none()
        );
        page.update(SIZE, 2.0);
        assert_eq!(svg_images_drawn(&page), 1);
        assert!(
            page.svg
                .get(id)
                .unwrap()
                .record(SizeF::new(4.0, 2.0), 2.0)
                .is_some(),
            "at the new scale"
        );
    }

    /// An SVG image nothing holds any more is let go as the next is made;
    /// those held stay.
    #[test]
    fn an_svg_image_held_no_more_goes_as_the_next_is_made() {
        let mut page = Page::new("<!doctype html>");
        let make = |page: &mut Page| {
            SvgImage::new(
                &mut page.dom,
                &mut page.token,
                None,
                b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='2'/>",
            )
            .expect("an image")
        };
        let image = make(&mut page);
        let first = page.svg.add(image);
        let image = make(&mut page);
        let held = page.svg.add(image);
        let id = first.id();
        let clone = first.clone();
        drop(first);
        let image = make(&mut page);
        let next = page.svg.add(image);
        assert!(page.svg.get(id).is_some(), "its clone holds it");
        drop(clone);
        assert!(page.svg.get(id).is_some(), "till the next is made");
        let image = make(&mut page);
        let last = page.svg.add(image);
        assert!(page.svg.get(id).is_none());
        for image in [held, next, last] {
            assert!(page.svg.get(image.id()).is_some());
        }
    }

    /// An SVG image's `<use>`s draw their copies: its one style update
    /// has them made first.
    #[test]
    fn an_svg_images_uses_are_drawn() {
        let mut page = Page::new(
            "<!doctype html><style>.b { width: 4px; height: 2px; background-image: url(a.svg) }</style>\
             <body style='margin: 0'><div class=b></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        drop(page.dom.take_image_fetches());
        let image = SvgImage::new(
            &mut page.dom,
            &mut page.token,
            None,
            b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='2'>\
              <symbol id='s'><rect width='4' height='2' fill='lime'/></symbol><use href='#s'/></svg>",
        )
        .expect("an image");
        let natural = image.natural();
        let held = page.svg.add(image);
        let id = held.id();
        page.dom.mutate(|cx| {
            cx.image_fetched(
                "https://example.test/a.svg",
                Some(dom::Image::Svg(held, natural)),
                true,
            )
        });
        page.view.images_changed();
        page.update(SIZE, 1.0);
        let (list, _) = page
            .svg
            .get(id)
            .unwrap()
            .record(SizeF::new(4.0, 2.0), 1.0)
            .expect("painted");
        assert!(
            list.ops().iter().any(|op| matches!(
                op,
                compositor_paint::PaintOp::DrawPath { flags, .. }
                    if flags.color == gfx::Color::rgba(0, 255, 0, 255)
            )),
            "the copy's rect"
        );
    }

    /// Nothing changed, nothing done: the same layers; a change to the
    /// DOM, the viewport (which `vw` sees) or the device scale factor
    /// paints again.
    #[test]
    fn what_changed_is_painted_again() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'><div style='width: 50vw'>a</div><p>b</p>",
        );
        let first = page.update(SIZE, 1.0);
        assert_eq!(page.width(0), 100.0, "the viewport's width in vw");
        assert_eq!(page.width(1), 200.0, "the viewport's width");
        assert!(
            Arc::ptr_eq(&first, &page.update(SIZE, 1.0)),
            "nothing changed"
        );
        let wider = page.update(SizeF::new(400.0, 100.0), 1.0);
        assert!(!Arc::ptr_eq(&first, &wider));
        assert_eq!(page.width(0), 200.0);
        assert_eq!(page.width(1), 400.0, "laid out at the new width");
        let scaled = page.update(SizeF::new(400.0, 100.0), 2.0);
        assert!(!Arc::ptr_eq(&wider, &scaled), "another scale");
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            let body = cx
                .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                .unwrap();
            let div = cx.first_child(body).unwrap();
            cx.set_attribute(div, "style", "width: 30px");
        });
        let changed = page.update(SizeF::new(400.0, 100.0), 2.0);
        assert!(!Arc::ptr_eq(&scaled, &changed), "the DOM changed");
        assert_eq!(page.width(0), 30.0);
    }

    /// A change that only takes content out (it builds and shapes
    /// nothing): laid out again all the same.
    #[test]
    fn content_taken_out_lays_out_again() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'><div style='font: 20px/1 Ahem'>a</div>",
        );
        page.update(SIZE, 1.0);
        let height = |page: &Page| {
            let fragment = page.view.fragment.as_ref().expect("laid out");
            fragment.children[0].fragment.children[0].fragment.children[0]
                .fragment
                .size
                .height
        };
        assert_eq!(height(&page), 20.0);
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            let body = cx
                .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                .unwrap();
            let div = cx.first_child(body).unwrap();
            cx.remove(cx.first_child(div).unwrap());
        });
        page.update(SIZE, 1.0);
        assert_eq!(height(&page), 0.0);
    }

    /// A blocking `wheel` listener's boxes make the compositor's wheel
    /// event handler region (a paint of the style it changes), a passive
    /// one's none; the root's, the document's or the window's make the
    /// whole document; a listener that styles nothing (a plain target's)
    /// still tells the compositor there may be listeners, the same layers
    /// kept.
    #[test]
    fn blocking_wheel_listeners_make_the_region() {
        use dom::names::event;
        use dom::{ListenerFlags, TargetRef};
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'><div style='height: 30px; width: 50px'></div><p style='margin: 0; height: 20px'>p</p>",
        );
        let first = page.update(SIZE, 1.0);
        assert!(first.property_trees.wheel_event_handler_region.is_empty());
        assert!(!first.property_trees.wheel_event_listeners);
        let document = page.view.document.clone();
        let plain = page.dom.mutate(|cx| {
            let plain = cx.create_event_target();
            cx.add_listener(
                TargetRef::EventTarget(plain),
                event::WHEEL,
                ListenerFlags::default(),
            );
            cx.root_target(TargetRef::EventTarget(plain))
        });
        let told = page.update(SIZE, 1.0);
        assert!(told.property_trees.wheel_event_listeners);
        assert!(told.property_trees.wheel_event_handler_region.is_empty());
        assert_eq!(told.layers.len(), first.layers.len());
        let in_region = |output: &PaintOutput, x: f32, y: f32| {
            output
                .property_trees
                .wheel_event_handler_region
                .iter()
                .any(|rect| rect.contains(PointF::new(x, y)))
        };
        let (div, p) = page.dom.mutate(|cx| {
            let body = cx
                .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                .unwrap();
            let div = cx.first_child(body).unwrap();
            let p = cx.next_sibling(div).unwrap();
            cx.add_listener(TargetRef::Node(div), event::WHEEL, ListenerFlags::default());
            let passive = ListenerFlags {
                passive: true,
                ..ListenerFlags::default()
            };
            cx.add_listener(TargetRef::Node(p), event::WHEEL, passive);
            (cx.root(div), cx.root(p))
        });
        let blocking = page.update(SIZE, 1.0);
        assert!(in_region(&blocking, 10.0, 10.0), "the div's box");
        assert!(!in_region(&blocking, 10.0, 40.0), "the passive one's");
        assert!(!in_region(&blocking, 100.0, 10.0), "beside the div");
        page.dom.mutate(|cx| {
            cx.add_listener(
                TargetRef::Node(document.get(cx.gc)),
                event::WHEEL,
                ListenerFlags::default(),
            );
        });
        let whole = page.update(SIZE, 1.0);
        assert!(in_region(&whole, 150.0, 90.0), "anywhere");
        drop((div, p, plain));
    }

    /// A wheel the main thread scrolls: the container under it that can
    /// move takes it (painted again where it scrolled to, if it isn't a
    /// layer), then the viewport; nothing to scroll, nothing moved.
    #[test]
    fn a_wheel_scrolls_on_the_main_thread() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div style='overflow: auto; height: 50px; width: 100px'><div style='height: 200px'></div></div>",
        );
        page.update(SIZE, 1.0);
        assert!(
            page.view
                .wheel(PointF::new(10.0, 10.0), PointF::new(0.0, 30.0))
        );
        let offsets: Vec<f32> = page
            .view
            .scroll
            .containers
            .values()
            .map(|offset| offset.y)
            .collect();
        assert_eq!(offsets, [30.0]);
        // The document is shorter than the viewport: nothing to scroll.
        assert!(
            !page
                .view
                .wheel(PointF::new(150.0, 80.0), PointF::new(0.0, 30.0))
        );
        // One token a thread: the first page goes first.
        drop(page);
        let mut tall =
            Page::new("<!doctype html><body style='margin: 0'><div style='height: 300px'></div>");
        tall.update(SIZE, 1.0);
        assert!(
            tall.view
                .wheel(PointF::new(10.0, 10.0), PointF::new(0.0, 40.0))
        );
        assert_eq!(tall.view.viewport_scroll_offset(), PointF::new(0.0, 40.0));
    }

    /// The green at (10, 10) of `output`'s one layer, as raster draws it.
    fn green_at_10_10(output: &PaintOutput) -> u8 {
        let [Layer::Picture(layer)] = &output.layers[..] else {
            panic!("one layer: {:?}", output.layers);
        };
        let size = gfx::Size {
            width: 100,
            height: 60,
        };
        let mut pixels = vec![0; 100 * 60 * 4];
        raster::draw_into(
            &layer.display_list,
            &raster::RasterCache::default(),
            size,
            true,
            &mut pixels,
        );
        pixels[(10 * 100 + 10) * 4 + 1]
    }

    /// A container only script scrolls (`overflow: hidden`) is no layer,
    /// as one the user can scroll is: scrolled by script, it is painted
    /// again in the layer it is in, where it scrolled to, only its own box
    /// changed; a point in it finds what is there now.
    #[test]
    fn a_container_only_script_scrolls_is_painted_again_where_it_scrolls() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div style='overflow: hidden; height: 50px; width: 100px'>\
             <div style='height: 100px; background: red'></div>\
             <div style='height: 100px; background: lime'></div></div>\
             <div style='height: 20px; background: blue'></div>",
        );
        let document = page.view.document.clone();
        let (container, second) = page.dom.read(|cx| {
            let body = cx
                .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                .unwrap();
            let container = cx.first_child(body).unwrap();
            (
                cx.node_id(container),
                cx.node_id(cx.last_child(container).unwrap()),
            )
        });
        let first = page.update(SIZE, 1.0);
        assert!(page.view.composited.is_empty(), "no layer of its own");
        assert_eq!(green_at_10_10(&first), 0, "the red one");
        let top = page.view.document_node;
        page.view.scroll_to(top, container, PointF::new(0.0, 100.0));
        let scrolled = page.update(SIZE, 1.0);
        assert!(!Arc::ptr_eq(&first, &scrolled), "painted again");
        assert_eq!(green_at_10_10(&scrolled), 255, "the green one");
        let [Layer::Picture(layer)] = &scrolled.layers[..] else {
            panic!("one layer");
        };
        assert_eq!(
            layer.invalidation.as_deref(),
            Some(&[RectF::new(0.0, 0.0, 100.0, 50.0)][..]),
            "the container's box alone"
        );
        assert_eq!(
            page.view.hit_test(PointF::new(10.0, 10.0)).element,
            Some(second)
        );
        // Not scrolled, nothing painted.
        page.view.scroll_to(top, container, PointF::new(0.0, 100.0));
        assert!(Arc::ptr_eq(&scrolled, &page.update(SIZE, 1.0)));
    }

    /// A sticky box in a container only script scrolls is the main
    /// thread's to move: painted where it sticks as the container scrolls.
    #[test]
    fn a_sticky_box_in_a_container_only_script_scrolls_is_painted_where_it_sticks() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div style='overflow: hidden; height: 50px; width: 100px'>\
             <div style='height: 30px; background: red'></div>\
             <div style='position: sticky; top: 0; height: 20px; background: lime'></div>\
             <div style='height: 200px; background: red'></div></div>",
        );
        let document = page.view.document.clone();
        let container = page.dom.read(|cx| {
            let body = cx
                .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                .unwrap();
            cx.node_id(cx.first_child(body).unwrap())
        });
        let first = page.update(SIZE, 1.0);
        assert!(page.view.composited.is_empty());
        assert_eq!(green_at_10_10(&first), 0, "below it");
        let top = page.view.document_node;
        page.view.scroll_to(top, container, PointF::new(0.0, 100.0));
        let scrolled = page.update(SIZE, 1.0);
        assert_eq!(green_at_10_10(&scrolled), 255, "stuck at the top");
    }

    /// A child frame the user can't scroll (`scrolling=no`) has no layer
    /// for its viewport: scrolled by script, it is painted again. One the
    /// user can scroll is a layer, which the compositor moves.
    #[test]
    fn a_child_frame_only_script_scrolls_is_painted_again() {
        let child = "<!doctype html><body style='margin: 0'><div style='height: 200px'></div>";
        for (attributes, layer) in [("scrolling=no", false), ("", true)] {
            let (mut page, document) = page_with_child_of(attributes, child);
            let first = page.update(SIZE, 1.0);
            assert_eq!(
                page.view.composited.contains(&document),
                layer,
                "{attributes}"
            );
            page.view
                .scroll_to(document, document, PointF::new(0.0, 70.0));
            assert_eq!(
                page.view.view_of(document).unwrap().scroll.viewport,
                PointF::new(0.0, 70.0)
            );
            let scrolled = page.update(SIZE, 1.0);
            assert_eq!(Arc::ptr_eq(&first, &scrolled), layer, "{attributes}");
        }
    }

    /// A child frame below a tall page, `src` its document's markup: the
    /// page, the child frame's document's id. The iframe is at (10, 20), its
    /// content box 100×50.
    fn page_with_child(child: &str) -> (Page, NodeId) {
        page_with_child_of("", child)
    }

    /// `page_with_child`, the iframe with the attributes `attributes`.
    fn page_with_child_of(attributes: &str, child: &str) -> (Page, NodeId) {
        let mut page = Page::new(&format!(
            "<!doctype html><body style='margin: 0'>\
             <iframe {attributes} style='position: absolute; left: 10px; top: 20px; width: 100px; height: 50px; border: 0'></iframe>\
             <div style='height: 300px'></div>"
        ));
        let top = page.view.document.clone();
        let iframe = page.dom.read(|cx| {
            let body = cx
                .last_child(cx.last_child(top.get(cx.gc)).unwrap())
                .unwrap();
            cx.node_id(cx.first_child(body).unwrap())
        });
        let document = html::parser::parse_document(&mut page.dom, child, true)
            .root()
            .clone();
        let node = page.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        page.view.show_child(
            None,
            FrameView::new(
                document,
                node,
                DocumentId::default(),
                gfx::SystemColors::DEFAULT,
            )
            .into_child(dom_api::FrameId(1), iframe),
        );
        page.update(SIZE, 1.0);
        (page, node)
    }

    /// The sticky boxes of the frame tree, in the tree's one pre-paint:
    /// a child frame's and its own child frame's stick (each 10 px high at
    /// 100 px, `bottom: 0`, in a viewport 50 and 40 px high) and may move
    /// as their viewports scroll.
    #[test]
    fn child_frames_sticky_boxes_are_in_the_trees_pre_paint() {
        let sticky = "<div style='height: 100px'></div>\
                      <div style='position: sticky; bottom: 0; height: 10px'></div>";
        let (mut page, _) = page_with_child(&format!(
            "<!doctype html><body style='margin: 0'>\
             <iframe style='position: absolute; left: 0; top: 0; width: 50px; height: 40px; border: 0'></iframe>{sticky}"
        ));
        let iframe = page.dom.read(|cx| {
            let child = page.view.children[0].document.get(cx.gc);
            let body = cx.last_child(cx.last_child(child).unwrap()).unwrap();
            cx.node_id(cx.first_child(body).unwrap())
        });
        let document = html::parser::parse_document(
            &mut page.dom,
            &format!("<!doctype html><body style='margin: 0'>{sticky}"),
            true,
        )
        .root()
        .clone();
        let node = page.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        page.view.show_child(
            Some(dom_api::FrameId(1)),
            FrameView::new(
                document,
                node,
                DocumentId::default(),
                gfx::SystemColors::DEFAULT,
            )
            .into_child(dom_api::FrameId(2), iframe),
        );
        page.update(SIZE, 1.0);
        let (_, pre) = page.view.pre.as_ref().expect("pre-painted");
        let mut stuck: Vec<(f32, bool)> = pre
            .trees
            .transform
            .iter()
            .filter_map(|node| {
                let sticky = node.sticky?;
                let at = node.matrix.as_translation().unwrap_or_default();
                Some((at.y, sticky.reach != RectF::default()))
            })
            .collect();
        stuck.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(stuck, [(-70.0, true), (-60.0, true)]);
    }

    /// A sticky box in a child frame the compositor can't move (in a box
    /// scaled to nothing across): as the compositor scrolls the child
    /// frame's viewport (a
    /// layer), nothing is painted until the box sticks elsewhere, then it
    /// is painted again where it sticks.
    #[test]
    fn a_child_frames_sticky_box_is_painted_again_where_it_sticks() {
        let (mut page, child) = page_with_child(
            "<!doctype html><body style='margin: 0'><div style='transform: scale(0, 1)'>\
             <div style='height: 20px'></div>\
             <div style='position: sticky; top: 0; height: 10px; background: green'></div>\
             <div style='height: 300px'></div></div>",
        );
        let first = page.update(SIZE, 1.0);
        let scroll = |page: &mut Page, by: f32| {
            page.view.apply_compositor_scroll(&CompositorScrollDelta {
                document: page.view.document_id(),
                viewport: PointF::new(0.0, 0.0),
                containers: vec![(compositing::element_id(child), PointF::new(0.0, by))],
                scrollend_targets: Vec::new(),
            });
        };
        // 4 px: the box, at 20 px, doesn't stick yet.
        scroll(&mut page, 4.0);
        let second = page.update(SIZE, 1.0);
        assert!(Arc::ptr_eq(&first, &second), "nothing painted");
        scroll(&mut page, 36.0);
        let second = page.update(SIZE, 1.0);
        assert!(!Arc::ptr_eq(&first, &second), "painted again");
        let (_, pre) = page.view.pre.as_ref().expect("pre-painted");
        let at = pre
            .trees
            .transform
            .iter()
            .find(|node| node.sticky.is_some())
            .and_then(|node| node.matrix.as_translation());
        assert_eq!(at, Some(PointF::new(0.0, 20.0)));
    }

    /// Paint records the document only as far as 4000 px past the
    /// viewport, which the compositor scrolls: scrolled less than far
    /// enough from where that was worked out, the frame (the scroll steps
    /// ask for one) takes the last paint; far enough, it records what is
    /// near where it is. A container that is a layer, likewise.
    #[test]
    fn what_the_compositor_scrolls_is_painted_again_once_scrolled_far_enough() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id=s style='overflow: auto; width: 200px; height: 600px'>\
             <div id=in style='margin-top: 4700px; height: 10px; background: green'></div>\
             <div style='height: 9000px'></div></div>\
             <div id=far style='margin-top: 3600px; height: 10px; background: green'></div>\
             <div style='height: 9000px'></div>",
        );
        let document = page.view.document.clone();
        let (s, inside, far) = page.dom.read(|cx| {
            let id = |id| cx.node_id(cx.element_by_id(document.get(cx.gc), id).unwrap());
            (id("s"), id("in"), id("far"))
        });
        let first = page.update(SIZE, 1.0);
        let painted = |page: &Page, node| {
            let artifact = page.view.paint_controller.last_artifact().expect("painted");
            artifact.items.iter().any(|item| item.client == Some(node))
        };
        assert!(!painted(&page, far) && !painted(&page, inside));
        let scroll = |page: &mut Page, viewport: f32, container: f32| {
            page.view.apply_compositor_scroll(&CompositorScrollDelta {
                document: page.view.document_id(),
                viewport: PointF::new(0.0, viewport),
                containers: vec![(compositing::element_id(s), PointF::new(0.0, container))],
                scrollend_targets: Vec::new(),
            })
        };
        scroll(&mut page, 500.0, 500.0);
        let second = page.update(SIZE, 1.0);
        assert!(Arc::ptr_eq(&first, &second), "nothing painted");
        scroll(&mut page, 100.0, 0.0);
        let third = page.update(SIZE, 1.0);
        assert!(!Arc::ptr_eq(&second, &third), "painted again");
        assert!(painted(&page, far) && !painted(&page, inside));
        scroll(&mut page, 0.0, 100.0);
        page.update(SIZE, 1.0);
        assert!(painted(&page, inside));
    }

    /// A wheel over a child frame scrolls it first, then, at its end, the
    /// page; the compositor's delta of its viewport is its. Points map
    /// between the top-level frame's viewport and the child frame's, its
    /// scrolling too, and a child frame's hit test goes through the page's.
    #[test]
    fn wheels_and_points_go_into_child_frames() {
        let (mut page, child) = page_with_child(
            "<!doctype html><body style='margin: 0'><div style='height: 100px'></div>",
        );
        let at = PointF::new(20.0, 30.0);
        assert_eq!(
            page.view.point_in_frame(child, at),
            Some(PointF::new(10.0, 10.0))
        );
        assert_eq!(
            page.view.point_from_frame(child, PointF::new(10.0, 10.0)),
            Some(at)
        );
        assert!(page.view.wheel(at, PointF::new(0.0, 20.0)));
        let child_scroll = |page: &Page| page.view.view_of(child).unwrap().scroll.viewport;
        assert_eq!(child_scroll(&page), PointF::new(0.0, 20.0));
        assert_eq!(
            page.view.viewport_scroll_offset(),
            PointF::new(0.0, 0.0),
            "the child's"
        );
        assert_eq!(
            page.view.point_in_frame(child, at),
            Some(PointF::new(10.0, 10.0)),
            "its viewport's"
        );
        // Past the child frame's end (it scrolls 50 px): the page takes the
        // rest.
        page.update(SIZE, 1.0);
        assert!(page.view.wheel(at, PointF::new(0.0, 60.0)));
        assert_eq!(child_scroll(&page), PointF::new(0.0, 50.0));
        assert_eq!(
            page.view.viewport_scroll_offset(),
            PointF::new(0.0, 30.0),
            "the rest the page's"
        );
        // The page scrolled 30 px: the iframe is 30 px higher.
        assert_eq!(
            page.view.point_in_frame(child, at),
            Some(PointF::new(10.0, 40.0))
        );
        assert_eq!(
            page.view.point_from_frame(child, PointF::new(10.0, 40.0)),
            Some(at)
        );
        // The compositor scrolled the child frame's viewport back.
        let back = CompositorScrollDelta {
            document: page.view.document_id(),
            viewport: PointF::new(0.0, 0.0),
            containers: vec![(compositing::element_id(child), PointF::new(0.0, -5.0))],
            scrollend_targets: Vec::new(),
        };
        let before = child_scroll(&page).y;
        page.view.apply_compositor_scroll(&back);
        assert_eq!(child_scroll(&page).y, before - 5.0);
    }

    /// Another viewport lays out again, though no style changed (no
    /// viewport unit, no media query).
    #[test]
    fn another_viewport_lays_out_again() {
        let mut page = Page::new("<!doctype html><body style='margin: 0'><p>a</p>");
        page.update(SIZE, 1.0);
        assert_eq!(page.width(0), 200.0);
        page.update(SizeF::new(300.0, 100.0), 1.0);
        assert_eq!(page.width(0), 300.0);
    }

    /// A child frame whose rendering a sheet blocks is neither styled nor
    /// laid out, though the page is, its viewport (what its media queries
    /// see) its iframe's all the same; once nothing blocks it, it is, at
    /// that size; blocked again, it keeps its last layout, and takes the
    /// iframe's new size when it goes on.
    #[test]
    fn a_child_frame_whose_rendering_is_blocked_waits() {
        use dom_api::FrameId;
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <iframe style='width: 120px; height: 60px; border: 0'></iframe>",
        );
        let top = page.view.document.clone();
        let iframe = page.dom.read(|cx| {
            let body = cx
                .last_child(cx.last_child(top.get(cx.gc)).unwrap())
                .unwrap();
            cx.node_id(cx.first_child(body).unwrap())
        });
        let document = html::parser::parse_document(
            &mut page.dom,
            "<!doctype html><body style='margin: 0'><div>a</div>",
            true,
        )
        .root()
        .clone();
        let node = page.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let view = FrameView::new(
            document.clone(),
            node,
            DocumentId::default(),
            gfx::SystemColors::DEFAULT,
        )
        .into_child(FrameId(1), iframe);
        // Blocked as a frame's document is (`Cx::render_blocked`): a sheet
        // that blocks its rendering loading, or not.
        let block = |page: &mut Page, blocked: bool| {
            page.dom.mutate(|cx| {
                if blocked {
                    let document = document.get(cx.gc);
                    let link = cx.create_element(document, dom::QualName::html("link"));
                    cx.sheet_sent(
                        link,
                        1,
                        dom::SentSheet {
                            owner: cx.node_id(link),
                            import: None,
                            document: cx.node_id(document),
                            url: "https://example.test/a.css".to_owned(),
                            blocks_render: true,
                            blocks_scripts: false,
                            metadata: Default::default(),
                            integrity: String::new(),
                            request: None,
                        },
                    );
                } else {
                    cx.take_sent_sheets(1);
                }
            });
        };
        block(&mut page, true);
        page.view.show_child(None, view);
        page.update(SIZE, 1.0);
        let child = page.view.view_of(node).unwrap();
        assert!(child.fragment.is_none(), "not laid out while blocked");
        assert_eq!(child.viewport, SizeF::new(120.0, 60.0), "its iframe's size");
        let div_styled = |page: &mut Page| {
            let token = &page.token;
            page.dom.read(|cx| {
                let body = cx
                    .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                    .unwrap();
                cx.computed_style(cx.first_child(body).unwrap(), token)
                    .is_some()
            })
        };
        assert!(!div_styled(&mut page), "not styled while blocked");
        block(&mut page, false);
        page.update(SIZE, 1.0);
        assert!(div_styled(&mut page));
        let laid_out = page.view.view_of(node).unwrap().fragment.clone();
        assert!(laid_out.is_some(), "laid out once nothing blocks it");
        // Blocked again while its iframe grows: its last layout stays, at
        // the new size once it goes on.
        block(&mut page, true);
        page.dom.mutate(|cx| {
            let iframe = cx.node_by_id(iframe).unwrap();
            cx.set_attribute(iframe, "style", "width: 150px; height: 60px; border: 0");
        });
        page.update(SIZE, 1.0);
        let child = page.view.view_of(node).unwrap();
        assert_eq!(child.viewport, SizeF::new(150.0, 60.0));
        assert!(Arc::ptr_eq(
            child.fragment.as_ref().unwrap(),
            laid_out.as_ref().unwrap()
        ));
        block(&mut page, false);
        page.update(SIZE, 1.0);
        let child = page.view.view_of(node).unwrap();
        assert!(!Arc::ptr_eq(
            child.fragment.as_ref().unwrap(),
            laid_out.as_ref().unwrap()
        ));
    }

    /// A child frame's view: laid out at its iframe's content box (again
    /// as that changes), painted into its iframe, the page painted again as
    /// its document changes; one below it at its own iframe's, 0×0 without
    /// one; gone, not painted.
    #[test]
    fn a_child_frame_is_laid_out_at_its_iframes_content_box() {
        use dom_api::FrameId;
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <iframe style='width: 120px; height: 60px; border: 5px solid; padding: 3px'></iframe>",
        );
        let top = page.view.document.clone();
        let iframe = page.dom.read(|cx| {
            let body = cx
                .last_child(cx.last_child(top.get(cx.gc)).unwrap())
                .unwrap();
            cx.node_id(cx.first_child(body).unwrap())
        });
        let child = |page: &mut Page, html: &str| {
            let document = html::parser::parse_document(&mut page.dom, html, true)
                .root()
                .clone();
            let node = page.dom.read(|cx| cx.node_id(document.get(cx.gc)));
            (
                FrameView::new(
                    document,
                    node,
                    DocumentId::default(),
                    gfx::SystemColors::DEFAULT,
                ),
                node,
            )
        };
        let (view, node) = child(
            &mut page,
            "<!doctype html><body style='margin: 0'><div>a</div>",
        );
        page.view
            .show_child(None, view.into_child(FrameId(1), iframe));
        let first = page.update(SIZE, 1.0);
        let body_width = |view: &FrameView| {
            let fragment = view.fragment.as_ref().expect("laid out");
            fragment.children[0].fragment.children[0]
                .fragment
                .size
                .width
        };
        assert_eq!(
            body_width(page.view.view_of(node).unwrap()),
            120.0,
            "the content box's width"
        );
        assert!(page.view.child_frames().contains_key(&iframe));
        assert!(
            Arc::ptr_eq(&first, &page.update(SIZE, 1.0)),
            "nothing changed"
        );
        // Its document changed: the page painted again.
        let document = page.view.view_of(node).unwrap().document.clone();
        page.dom.mutate(|cx| {
            let body = cx
                .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                .unwrap();
            let div = cx.first_child(body).unwrap();
            cx.set_attribute(div, "style", "height: 30px");
        });
        let changed = page.update(SIZE, 1.0);
        assert!(
            !Arc::ptr_eq(&first, &changed),
            "the child's document changed"
        );
        // Scrolled, not laid out again: painted again all the same.
        let target = page.dom.mutate(|cx| {
            let body = cx
                .last_child(cx.last_child(document.get(cx.gc)).unwrap())
                .unwrap();
            let div = cx.first_child(body).unwrap();
            cx.set_attribute(div, "style", "height: 300px");
            let p = cx.create_element(cx.document_of(body), dom::QualName::html("p"));
            cx.append_child(body, p).unwrap();
            cx.append_child(p, cx.create_text(cx.document_of(body), "b"))
                .unwrap();
            cx.node_id(p)
        });
        let tall = page.update(SIZE, 1.0);
        page.view
            .view_of_mut(node)
            .unwrap()
            .scroll_into_view_after_layout(target);
        let scrolled = page.update(SIZE, 1.0);
        assert!(page.view.view_of(node).unwrap().scroll.viewport.y > 0.0);
        assert!(!Arc::ptr_eq(&tall, &scrolled), "painted at its offset");
        // Its iframe narrower: laid out again at its width.
        page.dom.mutate(|cx| {
            let body = cx
                .last_child(cx.last_child(top.get(cx.gc)).unwrap())
                .unwrap();
            let iframe = cx.first_child(body).unwrap();
            cx.set_attribute(iframe, "style", "width: 80px; height: 60px; border: 0");
        });
        page.update(SIZE, 1.0);
        assert_eq!(body_width(page.view.view_of(node).unwrap()), 80.0);
        // Ones below it (their iframes not boxes of their parents'): 0×0,
        // painted with it.
        let (inner, inner_node) =
            child(&mut page, "<!doctype html><body style='margin: 0'><p>b</p>");
        page.view
            .show_child(Some(FrameId(1)), inner.into_child(FrameId(2), node));
        let (deepest, deepest_node) = child(&mut page, "<!doctype html><p>c</p>");
        page.view
            .show_child(Some(FrameId(2)), deepest.into_child(FrameId(3), inner_node));
        page.update(SIZE, 1.0);
        assert_eq!(body_width(page.view.view_of(inner_node).unwrap()), 0.0);
        assert!(page.view.view_of(deepest_node).is_some());
        let frames = page.view.child_frames();
        assert!(frames.contains_key(&node) && frames.contains_key(&inner_node));
        assert!(page.view.remove_child(FrameId(3)), "one two below");
        assert!(page.view.view_of(deepest_node).is_none());
        // Gone: not painted, nor the one below it.
        let shown = page.update(SIZE, 1.0);
        assert!(page.view.remove_child(FrameId(1)));
        let removed = page.update(SIZE, 1.0);
        assert!(!Arc::ptr_eq(&shown, &removed));
        assert!(page.view.child_frames().is_empty());
        assert!(page.view.view_of(inner_node).is_none());
        assert!(!page.view.remove_child(FrameId(2)));
    }

    /// A canvas drawn on is painted again, its new snapshot an image in the
    /// layer it is in (no layer of its own): the layer is invalidated where
    /// the canvas is, so only the tiles it covers are rastered again.
    /// Scaled to nothing, it is painted all the same. One that is gone is
    /// let go of.
    #[test]
    fn a_drawn_canvas_is_painted_again_in_its_layer() {
        use compositor_paint::{PaintFlags, PaintOp};
        use gfx::{Affine, Color};

        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div style='transform: translate(1px, 0)'>\
             <canvas id=c width=2 height=1 style='display: block'></canvas></div>",
        );
        let document = page.view.document.clone();
        let canvas = page.dom.mutate(|cx| {
            let canvas = cx.element_by_id(document.get(cx.gc), "c").unwrap();
            cx.create_canvas_context(canvas, canvas::CanvasSettings::default());
            cx.node_id(canvas)
        });
        let mut raster = crate::canvas_raster::CanvasRaster::default();
        // Fills the bitmap with `color`, as a frame's flush of a `fillRect`
        // does: its new snapshot.
        let mut fill = |dom: &mut Dom, color| {
            let mut items = Vec::new();
            let snapshot = dom.mutate(|cx| {
                let context = cx.canvas_context(cx.node_by_id(canvas).unwrap()).unwrap();
                let settings = cx.canvas_context_settings(context);
                cx.with_canvas_data(context, |data| {
                    data.ops.push(PaintOp::SetMatrix {
                        transform: Affine::IDENTITY,
                    });
                    data.ops.push(PaintOp::DrawRect {
                        rect: RectF::new(0.0, 0.0, 2.0, 1.0),
                        flags: PaintFlags::fill(color),
                    });
                    data.matrix = Some(Affine::IDENTITY);
                    crate::canvas::flush_data(
                        data,
                        settings,
                        canvas::CanvasFlush::Read,
                        CanvasOf::Element(canvas),
                        &mut raster,
                        &mut items,
                    );
                    data.snapshot(canvas::background(settings))
                })
            });
            raster.send(items, true);
            snapshot
        };
        // Each picture layer's invalidation, and the images it draws.
        let pictures = |output: &PaintOutput| {
            output
                .layers
                .iter()
                .filter_map(|layer| layer.as_picture())
                .map(|picture| {
                    let images: Vec<u64> = picture
                        .display_list
                        .ops()
                        .iter()
                        .filter_map(|op| match op {
                            PaintOp::DrawImage { image, .. } => Some(image.id),
                            _ => None,
                        })
                        .collect();
                    (picture.invalidation.clone(), images)
                })
                .collect::<Vec<_>>()
        };
        let red = fill(&mut page.dom, Color::rgb(255, 0, 0));
        page.view
            .canvases_drawn(vec![(canvas, ShownCanvas::InTiles(red))]);
        let first = page.update(SIZE, 1.0);
        let red = page.view.canvases[&canvas].id;
        let first = pictures(&first);
        assert_eq!(first.len(), 1, "no layer of its own: {first:?}");
        assert_eq!(first[0].1, [red]);

        let blue = fill(&mut page.dom, Color::rgb(0, 0, 255));
        page.view
            .canvases_drawn(vec![(canvas, ShownCanvas::InTiles(blue))]);
        assert!(page.view.paint_dirty, "painted again");
        let second = pictures(&page.update(SIZE, 1.0));
        let blue = page.view.canvases[&canvas].id;
        assert_ne!(blue, red);
        assert_eq!(second.len(), 1, "{second:?}");
        assert_eq!(second[0].1, [blue]);
        // Rastered again only where the canvas is: its content box.
        assert_eq!(
            second[0].0.as_deref(),
            Some(&[RectF::new(1.0, 0.0, 2.0, 1.0)][..])
        );

        // Scaled to nothing across: painted again all the same.
        page.dom.mutate(|cx| {
            let wrapper = cx.parent(cx.node_by_id(canvas).unwrap()).unwrap();
            cx.set_attribute(wrapper, "style", "transform: scale(0, 1)");
        });
        page.update(SIZE, 1.0);
        let green = fill(&mut page.dom, Color::rgb(0, 128, 0));
        page.view
            .canvases_drawn(vec![(canvas, ShownCanvas::InTiles(green))]);
        assert!(page.view.paint_dirty, "painted again");
        let fourth = pictures(&page.update(SIZE, 1.0));
        let drawn: Vec<u64> = fourth
            .iter()
            .flat_map(|(_, images)| images.clone())
            .collect();
        assert_eq!(drawn, [page.view.canvases[&canvas].id]);

        page.view.forget_canvases(|id| id == canvas);
        assert!(page.view.canvases.is_empty());
    }

    #[test]
    fn sync_remote_frames_swaps_surface_in_place_without_repaint() {
        let mut page = Page::new(
            "<style>html, body { margin: 0 }</style>\
             <iframe id='f' style='display: block; width: 120px; height: 80px; border: 0'></iframe>",
        );
        let document = page.view.document.clone();
        let iframe = page.dom.read(|cx| {
            let node = cx.element_by_id(document.get(cx.gc), "f").unwrap();
            cx.node_id(node)
        });
        let token = protocol::RemoteFrameToken([0x44; 16]);
        let sid_1 = protocol::viz::SurfaceId {
            frame_sink_id: protocol::viz::FrameSinkId {
                client_id: 2,
                sink_id: 1,
            },
            local_surface_id: protocol::viz::LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: protocol::viz::EmbedToken([0xAA; 16]),
            },
        };
        let sid_2 = protocol::viz::SurfaceId {
            local_surface_id: protocol::viz::LocalSurfaceId {
                parent_sequence_number: 2,
                ..sid_1.local_surface_id
            },
            ..sid_1
        };

        page.view
            .sync_remote_frames(&[dom_api::RemoteFrameAttachment {
                token,
                owner: iframe,
                surface_id: Some(sid_1),
                crashed: false,
            }]);
        let first = page.update(SIZE, 1.0);
        let surface_of = |output: &PaintOutput| {
            output.layers.iter().find_map(|l| match l {
                Layer::Surface(s) => Some(s.clone()),
                _ => None,
            })
        };
        let pictures_of = |output: &PaintOutput| {
            output
                .layers
                .iter()
                .filter_map(|l| l.as_picture())
                .map(|p| p.display_list.clone())
                .collect::<Vec<_>>()
        };
        let s1 = surface_of(&first).expect("surface layer built");
        assert_eq!(s1.surface_range.end, sid_1);

        // Updating only SurfaceId swaps the SurfaceLayer in place without repainting.
        page.view
            .sync_remote_frames(&[dom_api::RemoteFrameAttachment {
                token,
                owner: iframe,
                surface_id: Some(sid_2),
                crashed: false,
            }]);
        assert!(!page.view.paint_dirty);
        let second = page.update(SIZE, 1.0);
        let s2 = surface_of(&second).expect("surface layer preserved");
        assert_eq!(s2.id, s1.id);
        assert_eq!(s2.surface_range.end, sid_2);
        let (p1, p2) = (pictures_of(&first), pictures_of(&second));
        assert_eq!(p1.len(), p2.len());
        assert!(p1.iter().zip(&p2).all(|(a, b)| Arc::ptr_eq(a, b)));

        // Transitioning to crashed invalidates and removes the SurfaceLayer.
        page.view
            .sync_remote_frames(&[dom_api::RemoteFrameAttachment {
                token,
                owner: iframe,
                surface_id: None,
                crashed: true,
            }]);
        assert!(page.view.paint_dirty);
        let third = page.update(SIZE, 1.0);
        assert!(surface_of(&third).is_none());
    }

    /// A video is a layer while something shows its pictures: of another stream, or
    /// turned otherwise, it is the same one, and nothing else is painted again.
    #[test]
    fn what_shows_a_video_is_a_layer_of_its_page() {
        use gfx::VideoRotation;
        use protocol::viz::VideoStreamId;
        let mut page = Page::new(
            "<style>body { margin: 0 } video { display: block }</style>\
             <p>Before</p><video id=v style='width: 120px; height: 80px'></video>\
             <video id=other></video><p>After</p>",
        );
        let video = page.dom.read(|cx| {
            let document = page.view.document.get(cx.gc);
            cx.node_id(cx.element_by_id(document, "v").unwrap())
        });
        let videos_of = |output: &PaintOutput| -> Vec<compositor::VideoLayer> {
            let layers = output.layers.iter();
            layers
                .filter_map(|layer| match layer {
                    Layer::Video(video) => Some(video.clone()),
                    _ => None,
                })
                .collect()
        };
        let first = page.update(SIZE, 1.0);
        assert!(videos_of(&first).is_empty());
        let shown = |stream, rotation| {
            HashMap::from([(
                video,
                ShownVideo {
                    stream: VideoStreamId(stream),
                    rotation,
                },
            )])
        };
        page.view.sync_videos(shown(7, VideoRotation::None));
        let [layer] = &videos_of(&page.update(SIZE, 1.0))[..] else {
            panic!("one video");
        };
        assert_eq!(layer.bounds, SizeF::new(120.0, 80.0));
        assert_eq!(layer.stream, VideoStreamId(7));

        // Told of the same: nothing to do.
        page.view.sync_videos(shown(7, VideoRotation::None));
        assert!(!page.view.paint_dirty);
        for (stream, rotation) in [(7, VideoRotation::Quarter), (8, VideoRotation::Quarter)] {
            page.view.sync_videos(shown(stream, rotation));
            let [now] = &videos_of(&page.update(SIZE, 1.0))[..] else {
                panic!("one video");
            };
            assert_eq!(now.id, layer.id);
            assert_eq!(
                (now.stream, now.rotation),
                (VideoStreamId(stream), rotation)
            );
        }
        // With none, nothing parts what is before and after it.
        page.view.sync_videos(HashMap::new());
        let last = page.update(SIZE, 1.0);
        assert!(videos_of(&last).is_empty());
        assert_eq!(last.layers.len(), first.layers.len());
    }

    /// A GPU process that draws nothing, and gives its pictures numbers.
    #[derive(Default)]
    struct Pictures {
        last: base::AtomicSequenceNumber<u64>,
        is_lost: Arc<std::sync::atomic::AtomicBool>,
    }

    impl webgl::Gpu for Pictures {
        fn run(&self, _: protocol::BoundedBigBuffer<{ protocol::webgl::MAX_BATCH_BYTES }>) {}
        fn show(&self) -> Option<webgl::WebGlPictureId> {
            let number = self.last.get_next();
            let context = protocol::webgl::WebGlContextId(1);
            Some(webgl::WebGlPictureId { context, number })
        }
        fn present(&self) -> Option<()> {
            None
        }
        fn snapshot(&self, _: gfx::Size) -> Option<gfx::ImageData> {
            None
        }
        fn submit(&self) {}
        fn video(&self, _: &gfx::ImageData, _: protocol::webgl::VideoConversion) -> bool {
            false
        }
        fn canvas(&self, _: &gfx::ImageData, _: protocol::webgl::CanvasConversion) -> bool {
            false
        }
        fn presented(&self) -> Arc<dyn webgl::Presented> {
            unreachable!("the page's thread draws")
        }
        fn is_behind(&self) -> bool {
            false
        }
        fn ask(&self, _: webgl::Question) -> Option<webgl::Answer> {
            None
        }
        fn loss(&self) -> Option<webgl::Loss> {
            let is_lost = self.is_lost.load(std::sync::atomic::Ordering::Relaxed);
            is_lost.then_some(webgl::Loss::Gpu)
        }
    }

    /// A canvas that WebGL draws on is a layer that shows what it drew: once there is
    /// another picture that is shown, and nothing is painted again. One that isn't seen
    /// keeps what it drew, and there is nothing on one whose context is lost.
    #[test]
    fn what_webgl_draws_on_a_canvas_is_a_layer_of_its_page() {
        let mut page = Page::new(
            "<style>body { margin: 0 } canvas { display: block }</style><p>Before</p>\
             <canvas id=c width=20 height=10 style='width: 120px; height: 80px'></canvas>\
             <p>After</p>",
        );
        let (images, sent) = {
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let said = sent.clone();
            let images = SharedImages::new(move |msg| {
                said.lock().unwrap().push(msg);
                Ok(())
            });
            (images, sent)
        };
        let gpu = Pictures::default();
        let is_lost = Arc::clone(&gpu.is_lost);
        let canvas = page.dom.mutate(|cx| {
            let document = page.view.document.get(cx.gc);
            let canvas = cx.element_by_id(document, "c").unwrap();
            let created = webgl::Created {
                limits: webgl::Limits {
                    max_texture_size: 2048,
                    max_renderbuffer_size: 2048,
                    max_viewport_dims: [2048; 2],
                    ..webgl::Limits::LEAST
                },
                extensions: webgl::Extensions::NONE,
                webgl_2: None,
                has_astc_hdr: false,
                has_coherent_planes: false,
                is_antialiased: false,
            };
            let attributes = webgl::Attributes {
                alpha: true,
                depth: false,
                stencil: false,
                antialias: false,
                premultiplied_alpha: true,
                preserve_drawing_buffer: false,
                power_preference: webgl::PowerPreference::Default,
                fail_if_major_performance_caveat: false,
                desynchronized: false,
            };
            let context = webgl::Context::new(
                Box::new(gpu),
                webgl::WebGlVersion::One,
                created,
                attributes,
                gfx::Size::new(20, 10),
            );
            cx.create_webgl_context(canvas, context);
            cx.node_id(canvas)
        });
        let layers_of = |output: &PaintOutput| -> Vec<(LayerId, SizeF)> {
            let layers = output.layers.iter();
            layers
                .filter_map(|layer| match layer {
                    Layer::Texture(layer) => Some((layer.id, layer.bounds)),
                    _ => None,
                })
                .collect()
        };
        let shows = |page: &mut Page| -> Vec<(LayerId, Texture)> {
            let shown = page.view.show_canvas_layers(&page.dom, &images);
            shown
                .filter_map(|(layer, texture)| Some((layer, texture?.clone())))
                .collect()
        };
        assert!(layers_of(&page.update(SIZE, 1.0)).is_empty());
        assert!(shows(&mut page).is_empty());
        page.view.add_canvas_layer(canvas);
        assert!(page.view.paint_dirty);
        let painted = page.update(SIZE, 1.0);
        let [(layer, bounds)] = layers_of(&painted)[..] else {
            panic!("one canvas");
        };
        assert_eq!(bounds, SizeF::new(120.0, 80.0));
        let first = shows(&mut page);
        assert!(matches!(&first[..], [(its, Texture::Image { size, .. })]
            if *its == layer && *size == gfx::Size::new(20, 10)));
        assert_eq!(shows(&mut page), first, "it drew nothing since");

        let draw = |page: &mut Page| {
            page.dom.read(|cx| {
                let context = cx.webgl_context(cx.node_by_id(canvas).unwrap()).unwrap();
                cx.webgl_drew(context);
            });
        };
        draw(&mut page);
        page.view.add_canvas_layer(canvas);
        assert!(!page.view.paint_dirty);
        assert!(Arc::ptr_eq(&page.update(SIZE, 1.0), &painted));
        let second = shows(&mut page);
        assert_eq!(second[0].0, layer);
        assert_ne!(second[0].1, first[0].1);

        // Not seen, it has no layer.
        let set_style = |page: &mut Page, style: &str| {
            page.dom.mutate(|cx| {
                cx.set_attribute(cx.node_by_id(canvas).unwrap(), "style", style);
            });
        };
        draw(&mut page);
        set_style(&mut page, "display: none");
        assert!(layers_of(&page.update(SIZE, 1.0)).is_empty());
        assert!(shows(&mut page).is_empty());
        set_style(&mut page, "");
        page.update(SIZE, 1.0);
        let third = shows(&mut page);
        assert_ne!(third[0].1, second[0].1);

        is_lost.store(true, std::sync::atomic::Ordering::Relaxed);
        page.dom.mutate(|cx| cx.webgl_news());
        for _ in 0..2 {
            let shown: Vec<_> = page.view.show_canvas_layers(&page.dom, &images).collect();
            assert_eq!(shown, [(third[0].0, None)]);
        }
        page.view.forget_canvases(|id| id == canvas);
        page.update(SIZE, 1.0);
        assert!(shows(&mut page).is_empty());
        drop((first, second, third));
        let sent = sent.lock().unwrap();
        let count = |is: fn(&protocol::viz::CompositorFrameSinkMsg) -> bool| {
            sent.iter().filter(|msg| is(msg)).count()
        };
        use protocol::viz::CompositorFrameSinkMsg::{CreateWebGlImage, DestroySharedImage};
        assert_eq!(count(|msg| matches!(msg, CreateWebGlImage { .. })), 3);
        assert_eq!(count(|msg| matches!(msg, DestroySharedImage { .. })), 3);
    }

    /// What is presented on a canvas that an `OffscreenCanvas` draws on is its layer's, which
    /// has it kept.
    #[test]
    fn what_is_presented_past_the_page_is_on_a_layer() {
        #[derive(Debug)]
        struct Presents;
        impl canvas::PresentedCanvas for Presents {
            fn id(&self) -> u64 {
                6
            }
            fn image(&self) -> Option<gfx::ImageData> {
                unreachable!("nobody draws it")
            }
        }
        let mut page = Page::new("<canvas id=c width=20 height=10></canvas>");
        let images = SharedImages::new(|_| Ok(()));
        let presents = Arc::new(Presents);
        let canvas = page.dom.mutate(|cx| {
            let document = page.view.document.get(cx.gc);
            let canvas = cx.element_by_id(document, "c").unwrap();
            let window = cx.create_window(document);
            let offscreen = cx.transfer_control_to_offscreen(canvas, cx.window_context(window));
            let frame = dom::PlaceholderFrame {
                size: (20, 10),
                image: None,
                origin_clean: true,
                presented: Some(PresentedBy::Canvas {
                    canvas: presents.clone(),
                    opaque: false,
                }),
            };
            cx.commit_offscreen_placeholder(offscreen, frame);
            assert!(cx.apply_placeholder_frames());
            cx.node_id(canvas)
        });
        page.view.add_canvas_layer(canvas);
        page.update(SIZE, 1.0);
        let held = Arc::strong_count(&presents);
        let shown: Vec<_> = page.view.show_canvas_layers(&page.dom, &images).collect();
        let [(_, Some(Texture::Presented(PresentedTexture { by, .. })))] = shown[..] else {
            panic!("{shown:?}");
        };
        assert_eq!(*by, Presenter::Canvas(PresentedCanvasId(6)));
        assert_eq!(Arc::strong_count(&presents), held + 1);
    }

    /// Nor is a 2D one painted again that the GPU process draws, as long as it does: it is
    /// in the tiles once that doesn't any more, and before.
    #[test]
    fn a_canvas_goes_from_the_tiles_to_a_layer_and_back() {
        let mut page = Page::new(
            "<style>body { margin: 0 } canvas { display: block }</style><p>Before</p>\
             <canvas id=c width=20 height=10 style='image-rendering: pixelated'></canvas>",
        );
        let images = SharedImages::new(|_| Ok(()));
        let canvas = page.dom.read(|cx| {
            let document = page.view.document.get(cx.gc);
            cx.node_id(cx.element_by_id(document, "c").unwrap())
        });
        // The images painted, and the layers of canvases.
        let shown = |output: &PaintOutput| {
            let is_image = |op: &compositor_paint::PaintOp| {
                matches!(op, compositor_paint::PaintOp::DrawImage { .. })
            };
            let (mut painted, mut layers) = (0, Vec::new());
            for layer in &output.layers {
                match layer {
                    Layer::Picture(layer) => {
                        let ops = layer.display_list.ops().iter();
                        painted += ops.filter(|op| is_image(op)).count();
                    }
                    Layer::Texture(layer) => layers.push(layer.nearest_neighbor),
                    _ => {}
                }
            }
            (painted, layers)
        };
        let size = gfx::Size::new(20, 10);
        let mut snapshots = (0..).map(|at| {
            let pixels = [at, 0, 0, 255].repeat(20 * 10);
            ShownCanvas::InTiles(Some(gfx::ImageData::decoded(size, pixels)))
        });
        let mut pictures = (1..).map(|number| {
            let context = protocol::webgl::WebGlContextId(1);
            let image = images.create_webgl(webgl::WebGlPictureId { context, number });
            Texture::Image { image, size }
        });
        let mut snapshot = || snapshots.next().unwrap();
        let mut picture = || pictures.next().unwrap();

        page.view.canvases_drawn(vec![(canvas, snapshot())]);
        assert_eq!(shown(&page.update(SIZE, 1.0)), (1, Vec::new()));

        let (first, second) = (picture(), picture());
        let on_layer = |picture: &Texture| ShownCanvas::OnLayer(picture.clone());
        page.view.canvases_drawn(vec![(canvas, on_layer(&first))]);
        let painted = page.update(SIZE, 1.0);
        assert_eq!(shown(&painted), (0, vec![true]));
        page.view.canvases_drawn(vec![(canvas, on_layer(&second))]);
        assert!(Arc::ptr_eq(&page.update(SIZE, 1.0), &painted));
        let texture: Vec<_> = page.view.show_canvas_layers(&page.dom, &images).collect();
        assert!(matches!(texture[..], [(_, Some(it))] if *it == second));

        for (canvases, wanted) in [
            (snapshot(), (1, Vec::new())),
            (on_layer(&first), (0, vec![true])),
            (ShownCanvas::InTiles(None), (0, Vec::new())),
        ] {
            page.view.canvases_drawn(vec![(canvas, canvases)]);
            assert_eq!(shown(&page.update(SIZE, 1.0)), wanted);
        }
    }

    /// The id of the element `id` names in `document`, then its
    /// ancestors' and the document's: a key's chain from it.
    fn chain(page: &Page, document: &NodeRoot, id: &str) -> Vec<NodeId> {
        page.dom.read(|cx| {
            let document = document.get(cx.gc);
            let element = cx.element_by_id(document, id).expect("there");
            std::iter::successors(Some(element), |&node| cx.parent(node))
                .map(|node| cx.node_id(node))
                .collect()
        })
    }

    /// A composited `rtl` container goes to the compositor at its scroll
    /// origin: painted from its overflow's left, its scroll translation's
    /// offset the origin, and its position the offset and the origin (cc's
    /// scroll position), one never scrolled too.
    #[test]
    fn an_rtl_container_goes_to_the_compositor_at_its_origin() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id=box style='direction: rtl; overflow: auto; width: 100px; height: 50px'>\
             <div id=in style='width: 300px; height: 10px'></div></div>",
        );
        let output = page.update(SIZE, 1.0);
        let document = page.view.document.clone();
        let container = chain(&page, &document, "in")[1];
        let element = compositing::element_id(container);
        assert_eq!(
            page.view.compositor_scroll_offsets().get(&element),
            Some(&PointF::new(200.0, 0.0))
        );
        let translation = output
            .property_trees
            .transform
            .iter()
            .find(|node| node.scroll == Some(element))
            .expect("composited");
        assert_eq!(
            translation.matrix.as_translation(),
            Some(PointF::new(200.0, 0.0))
        );
        let document_node = page.view.document_node;
        page.view
            .scroll_to(document_node, container, PointF::new(-30.0, 0.0));
        assert_eq!(
            page.view.compositor_scroll_offsets().get(&element),
            Some(&PointF::new(170.0, 0.0))
        );
    }

    /// A key scrolls one box: the first around the chain that can move
    /// that way (by a line: 40 px for an arrow), not split as a wheel's
    /// delta is; at its end, the viewport; another key's step is its own
    /// (End: to the end). Nothing to scroll: nothing moved.
    #[test]
    fn a_key_scrolls_the_first_box_around_the_chain_that_moves() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id=box style='overflow: auto; height: 50px'><div id=in style='height: 70px'></div></div>\
             <div style='height: 300px'></div>",
        );
        page.update(SIZE, 1.0);
        let document = page.view.document.clone();
        let chain = chain(&page, &document, "in");
        let container = chain[1];
        let offset = |page: &Page| page.view.scroll.containers.get(&container).copied();
        assert!(
            page.view
                .keyboard_scroll(&chain, ScrollKey::ArrowDown, false)
        );
        assert_eq!(
            offset(&page),
            Some(PointF::new(0.0, 20.0)),
            "as far as it can"
        );
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 0.0));
        assert!(page.view.take_scrolled_by_script(), "a frame commits it");
        // At its end: the viewport.
        assert!(
            page.view
                .keyboard_scroll(&chain, ScrollKey::ArrowDown, false)
        );
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 40.0));
        assert!(page.view.keyboard_scroll(&chain, ScrollKey::End, false));
        assert_eq!(
            page.view.viewport_scroll_offset(),
            PointF::new(0.0, 250.0),
            "350 high in 100"
        );
        assert!(!page.view.keyboard_scroll(&chain, ScrollKey::End, false));
        // Shift+Space goes up a page: the container can.
        assert!(page.view.keyboard_scroll(&chain, ScrollKey::Space, true));
        assert_eq!(offset(&page), Some(PointF::new(0.0, 0.0)));
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 250.0));
    }

    /// A page's keys scroll by what `scroll-padding` leaves of the port: a
    /// container's own, and for the viewport the root element's.
    #[test]
    fn a_page_is_what_scroll_padding_leaves() {
        for (style, root, container, viewport) in [
            ("", "", 43.75, 87.5),
            ("scroll-padding: 10px 0", "", 26.25, 87.5),
            ("", "scroll-padding-top: 20%", 43.75, 70.0),
            ("scroll-padding: 50px", "scroll-padding: 500px", 1.0, 1.0),
        ] {
            let mut page = Page::new(&format!(
                "<!doctype html><style>body {{ margin: 0; scroll-padding: 40px }}
                   html {{ {root} }} #box {{ overflow: auto; height: 50px; {style} }}</style>\
                 <div id=box><div id=in style='height: 300px'></div></div>\
                 <div style='height: 300px'></div>"
            ));
            page.update(SIZE, 1.0);
            let document = page.view.document.clone();
            let chain = chain(&page, &document, "in");
            assert!(
                page.view
                    .keyboard_scroll(&chain, ScrollKey::PageDown, false)
            );
            let offset = page.view.scroll.containers[&chain[1]];
            assert_eq!(offset, PointF::new(0.0, container), "{style}");
            let document = page.view.document_node;
            assert!(
                page.view
                    .keyboard_scroll(&[document], ScrollKey::Space, false)
            );
            let offset = page.view.viewport_scroll_offset();
            assert_eq!(offset, PointF::new(0.0, viewport), "{root}");
        }
        // A child frame's, its root element's.
        for (root, by) in [("", 43.75), ("scroll-padding-top: 20px", 26.25)] {
            let (mut page, child) = page_with_child(&format!(
                "<!doctype html><style>html {{ {root} }} body {{ margin: 0 }}</style>\
                 <div style='height: 300px'></div>"
            ));
            assert!(
                page.view
                    .keyboard_scroll(&[child], ScrollKey::PageDown, false)
            );
            let offset = page.view.view_of(child).expect("shown").scroll.viewport;
            assert_eq!(offset, PointF::new(0.0, by), "{root}");
        }
    }

    /// A key that a container can't take goes no further out if its
    /// `overscroll-behavior` keeps that axis, even one that has nothing to
    /// scroll: it is done with, so the page around this one doesn't get it
    /// either. The viewport's is the root element's.
    #[test]
    fn overscroll_behavior_keeps_a_key() {
        let key_in = |sheet: &str, style: &str, key: ScrollKey| {
            let mut page = Page::new(&format!(
                "<!doctype html><style>{sheet}</style><body style='margin: 0'>\
                 <div id=box style='overflow: auto; height: 50px; width: 50px; {style}'>\
                 <div id=in style='height: 10px; width: 10px'></div></div>\
                 <div style='height: 300px; width: 600px'></div>"
            ));
            page.update(SIZE, 1.0);
            let document = page.view.document.clone();
            let chain = chain(&page, &document, "in");
            let done = page.view.keyboard_scroll(&chain, key, false);
            (done, page.view.viewport_scroll_offset())
        };
        let key = |style: &str, key: ScrollKey| key_in("", style, key);
        let (down, right) = (PointF::new(0.0, 40.0), PointF::new(40.0, 0.0));
        let still = PointF::new(0.0, 0.0);
        use ScrollKey::{ArrowDown, ArrowRight, ArrowUp};
        assert_eq!(key("", ArrowDown), (true, down));
        assert_eq!(key("", ArrowUp), (false, still), "the page around may");
        let contain = "overscroll-behavior: contain";
        assert_eq!(key(contain, ArrowDown), (true, still));
        assert_eq!(key(contain, ArrowUp), (true, still));
        assert_eq!(key("overscroll-behavior-y: none", ArrowDown), (true, still));
        assert_eq!(
            key("overscroll-behavior-y: none", ArrowRight),
            (true, right)
        );
        assert_eq!(key("overscroll-behavior-x: none", ArrowDown), (true, down));
        for (sheet, done) in [
            ("html { overscroll-behavior-y: contain }", true),
            ("html { overscroll-behavior-x: contain }", false),
            ("body { overscroll-behavior: contain }", false),
        ] {
            assert_eq!(key_in(sheet, "", ArrowUp), (done, still), "{sheet}");
            assert_eq!(key_in(sheet, "", ArrowDown), (true, down), "{sheet}");
        }
    }

    /// A style that changes only what the scrollbars look like moves no box,
    /// and is seen all the same. The viewport's are the root element's alone.
    #[test]
    fn a_change_of_the_scrollbars_alone_is_seen() {
        use gfx::{Color, ScrollbarThickness};
        let mut page = Page::new(
            "<!doctype html><style>
               .thin { scrollbar-width: thin }
               .none { scrollbar-width: none }
               .red { scrollbar-color: red white }
               .black { color: red; scrollbar-color: black white }
               .ours::-webkit-scrollbar { width: 8px }
               .ours.wide::-webkit-scrollbar { width: 9px }
               .ours::-webkit-scrollbar-thumb { background: red }
               #box { overflow: auto; height: 50px }</style>\
             <body><div id=box><div style='height: 300px'></div></div>\
             <div style='height: 300px'></div>",
        );
        // How thick, and the thumb's color.
        let of = |style: Option<&gfx::ScrollbarStyle>| {
            style.map(|style| {
                let bar = style.vertical;
                (bar.thickness, bar.thumb.map(|thumb| thumb.color))
            })
        };
        let seen = |page: &Page| {
            let (_, pre) = page.view.pre.as_ref().expect("pre-painted");
            let (_, node) = pre.trees.scroll_nodes().next().expect("the box's");
            (
                of(page.view.viewport_scrollbars().as_deref()),
                of(node.scrollbars.as_deref()),
            )
        };
        page.update(SIZE, 1.0);
        assert_eq!(seen(&page), (None, None));
        let document = page.view.document.clone();
        let (auto, thin, none) = (
            ScrollbarThickness::Auto,
            ScrollbarThickness::Thin,
            ScrollbarThickness::None,
        );
        let (red, black) = (Color::rgb(255, 0, 0), Color::BLACK);
        let ours = |px| Some((ScrollbarThickness::Px(px), Some(red)));
        // (the root element's class, `<body>`'s, the box's), and what each
        // has: `scrollbar-color` inherits, `scrollbar-width` doesn't.
        for (classes, expected) in [
            (["", "none", "thin"], (None, Some((thin, None)))),
            (
                ["thin", "", "none"],
                (Some((thin, None)), Some((none, None))),
            ),
            (["", "red", ""], (None, Some((auto, Some(red))))),
            (
                ["red", "", "black"],
                (Some((auto, Some(red))), Some((auto, Some(black)))),
            ),
            (["", "", ""], (None, None)),
            // Of `::-webkit-scrollbar` rules, `<body>`'s come first. The
            // standard properties win over them where they are, which for
            // the viewport is the root element alone.
            (["", "", "ours"], (None, ours(8.0))),
            (["ours", "", "ours wide"], (ours(8.0), ours(9.0))),
            (["ours", "ours wide", ""], (ours(9.0), None)),
            (["", "ours", ""], (ours(8.0), None)),
            (["ours", "ours wide thin", ""], (ours(8.0), None)),
            (
                ["ours thin", "ours", "ours none"],
                (Some((thin, None)), Some((none, None))),
            ),
            (["", "", ""], (None, None)),
        ] {
            page.dom.mutate(|cx| {
                let root = cx
                    .last_child(document.get(cx.gc))
                    .expect("the root element");
                let body = cx.last_child(root).expect("the body");
                let container = cx.element_by_id(document.get(cx.gc), "box").expect("there");
                for (element, class) in [root, body, container].into_iter().zip(classes) {
                    cx.set_attribute(element, "class", class);
                }
            });
            page.update(SIZE, 1.0);
            assert_eq!(seen(&page), expected, "{classes:?}");
        }
    }

    /// A style that changes only where scrolling goes moves no box, and is
    /// seen all the same: by the viewport, and by a container's scroll node.
    #[test]
    fn a_change_of_overscroll_behavior_or_scroll_padding_alone_is_seen() {
        let mut page = Page::new(
            "<!doctype html><style>body { margin: 0 }
               html.on { overscroll-behavior: contain; scroll-padding-top: 20px }
               #box { overflow: auto; height: 50px }
               #box.on { overscroll-behavior-y: none; scroll-padding-top: 10px }</style>\
             <div id=box><div id=in style='height: 300px'></div></div>\
             <div style='height: 300px'></div>",
        );
        let seen = |page: &Page| {
            let viewport = page.view.viewport_scroll_node().expect("laid out");
            let (_, pre) = page.view.pre.as_ref().expect("pre-painted");
            let (_, node) = pre.trees.scroll_nodes().next().expect("the box's");
            let keeps = viewport.overscroll_behavior;
            (
                (keeps.propagates_x, keeps.propagates_y),
                (node.overscroll_behavior_y.propagates(), node.viewing_height),
            )
        };
        page.update(SIZE, 1.0);
        assert_eq!(seen(&page), ((true, true), (true, 50.0)));
        let document = page.view.document.clone();
        for (class, expected) in [
            ("on", ((false, false), (false, 40.0))),
            ("", ((true, true), (true, 50.0))),
        ] {
            page.dom.mutate(|cx| {
                let document = document.get(cx.gc);
                let root = cx.last_child(document).expect("the root element");
                let container = cx.element_by_id(document, "box").expect("there");
                cx.set_attribute(root, "class", class);
                cx.set_attribute(container, "class", class);
            });
            page.update(SIZE, 1.0);
            assert_eq!(seen(&page), expected, "{class}");
        }
        // And the keys' page, which the root element's padding shortens.
        page.dom.mutate(|cx| {
            let root = cx
                .last_child(document.get(cx.gc))
                .expect("the root element");
            cx.set_attribute(root, "class", "on");
        });
        page.update(SIZE, 1.0);
        let document = page.view.document_node;
        assert!(
            page.view
                .keyboard_scroll(&[document], ScrollKey::Space, false)
        );
        let offset = page.view.viewport_scroll_offset();
        assert_eq!(offset, PointF::new(0.0, (SIZE.height - 20.0) * 0.875));
    }

    /// In a child frame, its root element's `overscroll-behavior` (not its
    /// `<body>`'s) keeps wheels and keys from the page around it; what its
    /// own target is shown with is its `scroll-margin` there, and the
    /// `<iframe>`'s own in the page.
    #[test]
    fn a_child_frames_root_keeps_overscroll_and_its_iframe_has_its_own_margin() {
        for (style, kept) in [
            ("", false),
            ("body { overscroll-behavior: contain }", false),
            ("html { overscroll-behavior: contain }", true),
            (
                "html { overscroll-behavior: contain; overflow: hidden }",
                true,
            ),
        ] {
            let (mut page, child) = page_with_child(&format!(
                "<!doctype html><style>{style}</style><body style='margin: 0'>\
                 <div style='height: 50px'></div>"
            ));
            let (at, down) = (PointF::new(20.0, 30.0), PointF::new(0.0, 10.0));
            assert_eq!(page.view.wheel(at, down), !kept, "{style}");
            let moved = if kept { 0.0 } else { 10.0 };
            assert_eq!(page.view.viewport_scroll_offset().y, moved, "{style}");
            page.update(SIZE, 1.0);
            let key = page
                .view
                .keyboard_scroll(&[child], ScrollKey::ArrowDown, false);
            assert!(key, "{style}");
            let moved = if kept { 0.0 } else { 50.0 };
            assert_eq!(page.view.viewport_scroll_offset().y, moved, "{style}");
        }

        let (mut page, child) = page_with_child_of(
            "style='position: absolute; top: 120px; width: 100px; height: 50px; border: 0;
                    scroll-margin-top: 7px'",
            "<!doctype html><body style='margin: 0'><div style='height: 300px'></div>\
             <div id=t style='height: 10px; scroll-margin-top: 4px'></div>\
             <div style='height: 300px'></div>",
        );
        let (top, target) = page.dom.read(|cx| {
            let document = page.view.view_of(child).expect("shown").document.clone();
            let target = cx.element_by_id(document.get(cx.gc), "t").expect("there");
            (page.view.document_node, cx.node_id(target))
        });
        let iframe = page
            .view
            .view_of(child)
            .expect("shown")
            .owner
            .expect("has one")
            .0;
        let document_of = |node: NodeId| Some(if node == iframe { top } else { child });
        let start = gfx::ScrollIntoViewParams {
            block: gfx::ScrollAlignment::Start,
            inline: gfx::ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        page.view.scroll_into_view(target, &document_of, start);
        let inner = page.view.view_of(child).expect("shown").scroll.viewport;
        assert_eq!(inner.y, 300.0 - 4.0);
        // The target is 4px down in the iframe.
        assert_eq!(page.view.viewport_scroll_offset().y, 120.0 + 4.0 - 7.0);
    }

    /// A key in a child frame scrolls its viewport, then (at its end) the
    /// page's, through its iframe; `scrolling=no` keeps the user from
    /// scrolling a child frame, by keys and by wheels (either way: the
    /// scroll tree's node for its viewport isn't user-scrollable on either
    /// axis): the page scrolls.
    #[test]
    fn keys_and_scrolling_no_in_child_frames() {
        let child = "<!doctype html><body style='margin: 0'><div id=x style='height: 70px'></div>";
        let (mut page, child_document) = page_with_child(child);
        // The child frame's document, its iframe and the iframe's
        // ancestors.
        let iframe_chain = |page: &Page, child_document: NodeId| {
            let mut chain = vec![child_document];
            chain.extend(page.dom.read(|cx| {
                let top = page.view.document.get(cx.gc);
                let body = cx.last_child(cx.last_child(top).unwrap()).unwrap();
                let iframe = cx.first_child(body).unwrap();
                std::iter::successors(Some(iframe), |&node| cx.parent(node))
                    .map(|node| cx.node_id(node))
                    .collect::<Vec<_>>()
            }));
            chain
        };
        let chain = iframe_chain(&page, child_document);
        let child_scroll = |page: &Page| page.view.view_of(child_document).unwrap().scroll.viewport;
        assert!(
            page.view
                .keyboard_scroll(&chain, ScrollKey::ArrowDown, false)
        );
        assert_eq!(child_scroll(&page), PointF::new(0.0, 20.0));
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 0.0));
        page.update(SIZE, 1.0);
        assert!(
            page.view
                .keyboard_scroll(&chain, ScrollKey::ArrowDown, false)
        );
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 40.0));
        drop(page);

        for scrolling in ["no", "NoScroll", "off"] {
            let (mut page, child_document) =
                page_with_child_of(&format!("scrolling={scrolling}"), child);
            let chain = iframe_chain(&page, child_document);
            let child_scroll =
                |page: &Page| page.view.view_of(child_document).unwrap().scroll.viewport;
            assert!(
                page.view
                    .keyboard_scroll(&chain, ScrollKey::ArrowDown, false)
            );
            assert_eq!(child_scroll(&page), PointF::new(0.0, 0.0), "{scrolling}");
            assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 40.0));
            assert!(
                page.view
                    .wheel(PointF::new(20.0, 30.0), PointF::new(0.0, 10.0))
            );
            assert_eq!(child_scroll(&page), PointF::new(0.0, 0.0), "{scrolling}");
            assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 50.0));
            let frames = page.view.child_frames();
            let frame = frames.values().next().expect("the child frame");
            assert_eq!(
                (frame.user_scrollable_x, frame.user_scrollable_y),
                (false, false),
                "{scrolling}"
            );
        }
        let (mut page, child_document) = page_with_child_of("scrolling=auto", child);
        assert!(
            page.view
                .wheel(PointF::new(20.0, 30.0), PointF::new(0.0, 10.0))
        );
        assert_eq!(
            page.view.view_of(child_document).unwrap().scroll.viewport,
            PointF::new(0.0, 10.0)
        );
        let frames = page.view.child_frames();
        let frame = frames.values().next().expect("the child frame");
        assert_eq!(
            (frame.user_scrollable_x, frame.user_scrollable_y),
            (true, true)
        );
    }

    #[test]
    fn scrolling_disabled_blocks_viewport_wheel_while_keeping_inner_container_scrollable() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id='box' style='width: 100px; height: 50px; overflow: auto'>\
               <div style='height: 90px'></div>\
             </div>\
             <div style='height: 400px'></div>",
        );
        page.update(SIZE, 1.0);
        page.view.set_scrolling_disabled(true);

        // Viewport scroll node marks both axes non-user-scrollable for compositor + main thread.
        let vp = page.view.viewport_scroll_node().expect("viewport node");
        assert!(!vp.user_scrollable_horizontal);
        assert!(!vp.user_scrollable_vertical);

        // Wheel outside inner container moves nothing and returns full unconsumed delta.
        let (moved, remaining) = page
            .view
            .wheel_with_remaining(PointF::new(10.0, 80.0), PointF::new(0.0, 100.0));
        assert!(!moved);
        assert_eq!(remaining, PointF::new(0.0, 100.0));
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 0.0));

        // Wheel over inner container (40px scrollable range) consumes 40px and returns 60px
        // without scrolling the disabled viewport.
        let (moved, remaining) = page
            .view
            .wheel_with_remaining(PointF::new(10.0, 10.0), PointF::new(0.0, 100.0));
        assert!(moved);
        assert_eq!(remaining, PointF::new(0.0, 60.0));
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 0.0));

        // Re-enabling scrolling restores viewport wheel scrolling.
        page.view.set_scrolling_disabled(false);
        let (moved, remaining) = page
            .view
            .wheel_with_remaining(PointF::new(10.0, 80.0), PointF::new(0.0, 60.0));
        assert!(moved);
        assert_eq!(remaining, PointF::new(0.0, 0.0));
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 60.0));
    }

    /// A hit test says whether what it hit is a run of the element's text
    /// (the cursor's I-beam), not beside it.
    #[test]
    fn a_hit_test_tells_text_from_its_box() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'><p style='margin: 0; font: 20px/1 Ahem'>XX</p>",
        );
        page.update(SIZE, 1.0);
        let over = page.view.hit_test(PointF::new(10.0, 10.0));
        let beside = page.view.hit_test(PointF::new(150.0, 10.0));
        assert!(over.element.is_some() && over.text.is_some());
        assert_eq!(over.element, beside.element, "the paragraph");
        assert!(beside.text.is_none());
    }

    /// The document scrolled into view once laid out: its viewport to the
    /// top (a fragment of `top`, or empty).
    #[test]
    fn the_top_of_the_document() {
        let mut page =
            Page::new("<!doctype html><body style='margin: 0'><div style='height: 300px'></div>");
        page.update(SIZE, 1.0);
        assert!(
            page.view
                .wheel(PointF::new(10.0, 10.0), PointF::new(0.0, 40.0))
        );
        let document = page.view.document_node;
        page.view.scroll_into_view_after_layout(document);
        page.update(SIZE, 1.0);
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 0.0));
    }

    /// A page for scroll anchoring: laid out at 800x600, its elements by
    /// `id`.
    struct Anchoring {
        token: LocalToken,
        text: TextContext,
        view: FrameView,
        ids: HashMap<String, NodeId>,
        device_scale_factor: f32,
        /// Last: the view's root goes before its heap.
        dom: Dom,
    }

    /// Three 100px blocks, `a`, `b` and `c`, and 2000px after them.
    const ANCHORING: &str = "<style>html, body { margin: 0 } div { height: 100px }</style>\
        <div id=a></div><div id=b></div><div id=c></div><div id=filler style='height: 2000px'></div>";

    impl Anchoring {
        fn new(html: &str) -> Self {
            Self::at_scale(html, 1.0)
        }

        fn at_scale(html: &str, device_scale_factor: f32) -> Self {
            let mut dom = Dom::new();
            let document = html::parser::parse_document(&mut dom, html, true)
                .root()
                .clone();
            let (node, ids) = dom.read(|cx| {
                let mut ids = HashMap::new();
                let mut stack = vec![document.get(cx.gc)];
                while let Some(node) = stack.pop() {
                    if let Some(id) = cx.attribute_value(node, "id") {
                        ids.insert(id.borrow().to_string(), cx.node_id(node));
                    }
                    stack.extend(std::iter::successors(cx.first_child(node), |&child| {
                        cx.next_sibling(child)
                    }));
                }
                (cx.node_id(document.get(cx.gc)), ids)
            });
            let mut page = Self {
                token: LocalToken::new(),
                text: TextContext::new(true),
                view: FrameView::new(
                    document,
                    node,
                    DocumentId::default(),
                    gfx::SystemColors::DEFAULT,
                ),
                ids,
                device_scale_factor,
                dom,
            };
            page.lay_out();
            page
        }

        fn lay_out(&mut self) {
            let Self {
                token,
                text,
                view,
                device_scale_factor,
                dom,
                ..
            } = self;
            dom.mutate(|cx| {
                view.update_style_and_layout(
                    cx,
                    token,
                    text,
                    SizeF::new(800.0, 600.0),
                    *device_scale_factor,
                );
            });
        }

        /// Scrolls `scroller` (`None`: the viewport) to `y` as script does.
        fn scroll_to(&mut self, scroller: Option<&str>, y: f32) {
            let fragment = self.view.fragment.clone().unwrap();
            let target = scroller.map(|name| self.ids[name]);
            self.view
                .scroll
                .scroll_to(&fragment, target, PointF::new(0.0, y));
        }

        fn offset(&self, scroller: Option<&str>) -> f32 {
            match scroller {
                None => self.view.scroll.viewport.y,
                Some(name) => self
                    .view
                    .scroll
                    .containers
                    .get(&self.ids[name])
                    .map_or(0.0, |offset| offset.y),
            }
        }

        /// `f` with the element whose `id` is `name`, in a DOM operation.
        fn with(&mut self, name: &str, f: impl for<'gc> FnOnce(&Cx<'_, 'gc>, NodeRef<'gc>)) {
            let id = self.ids[name];
            self.dom
                .mutate(|cx| f(cx, cx.node_by_id(id).expect("in the page")));
        }

        fn set_style(&mut self, name: &str, style: &str) {
            self.with(name, |cx, element| {
                cx.set_attribute(element, "style", style)
            });
        }

        /// Puts a block `height` high before `name`.
        fn insert_before(&mut self, name: &str, height: &str) {
            self.with(name, |cx, reference| {
                let parent = cx.parent(reference).unwrap();
                let block =
                    cx.create_element(cx.document_of(reference), dom::QualName::html("div"));
                cx.set_attribute(block, "style", &format!("height: {height}"));
                cx.insert(parent, block, Some(reference));
            });
        }

        fn remove(&mut self, name: &str) {
            self.with(name, |cx, element| cx.remove(element));
        }

        /// Gives `name` its document's focus.
        fn focus(&mut self, name: &str) {
            self.with(name, |cx, element| {
                cx.set_focused_element(cx.document_of(element), Some(element), true);
            });
        }
    }

    /// Content added above what the viewport shows, or growing there,
    /// scrolls it by as much: what was shown stays where it was (`b`,
    /// partly in view, is the anchor). The move is a scroll for its
    /// event.
    #[test]
    fn content_above_the_anchor_scrolls_the_viewport() {
        let mut page = Anchoring::new(ANCHORING);
        page.scroll_to(None, 150.0);
        page.view.scroll.take_scrolled();
        page.insert_before("a", "30px");
        page.lay_out();
        assert_eq!(page.offset(None), 180.0);
        assert_eq!(page.view.scroll.take_scrolled(), [None]);
        page.set_style("a", "height: 150px");
        page.lay_out();
        assert_eq!(page.offset(None), 230.0);
        // Less above: back up.
        page.set_style("a", "height: 0");
        page.lay_out();
        assert_eq!(page.offset(None), 80.0);
        // Below: nothing.
        page.set_style("filler", "height: 3000px");
        page.lay_out();
        assert_eq!(page.offset(None), 80.0);
    }

    /// At the top, nothing is anchored: content added above shows.
    #[test]
    fn at_the_top_nothing_is_anchored() {
        let mut page = Anchoring::new(ANCHORING);
        page.insert_before("a", "30px");
        page.lay_out();
        assert_eq!(page.offset(None), 0.0);
        // Scrolled back to the top: the anchor goes.
        page.scroll_to(None, 150.0);
        page.lay_out();
        page.scroll_to(None, 0.0);
        page.insert_before("a", "30px");
        page.lay_out();
        assert_eq!(page.offset(None), 0.0);
    }

    /// A scroll other than anchoring's picks the anchor again, where it
    /// scrolled to; the clamp keeps it.
    #[test]
    fn a_scroll_picks_the_anchor_again() {
        let mut page = Anchoring::new(ANCHORING);
        page.scroll_to(None, 150.0);
        page.insert_before("a", "30px");
        page.lay_out();
        assert_eq!(page.offset(None), 180.0);
        // `b` (at 130) was 50px above the top: from 260, it is 130.
        page.scroll_to(None, 260.0);
        page.set_style("filler", "height: 3000px");
        page.lay_out();
        assert_eq!(page.offset(None), 260.0);
        // The document shrinks: the clamp moves up, to 830 - 600, and the
        // anchor (`b` 130px above the top) stays. With room again, it is
        // shown where it was.
        page.set_style("filler", "height: 500px");
        page.lay_out();
        assert_eq!(page.offset(None), 230.0);
        page.set_style("filler", "height: 3000px");
        page.lay_out();
        assert_eq!(page.offset(None), 260.0);
    }

    /// A container keeps what it shows as the viewport does. The
    /// viewport's anchor is in it too, `s2` (the search goes into scroll
    /// containers), and is measured first, before the container moves: the
    /// viewport moves as far.
    #[test]
    fn a_scroll_container_keeps_what_it_shows() {
        let mut page = Anchoring::new(
            "<style>html, body { margin: 0 } div { height: 100px }</style>\
             <div id=s style='height: 200px; overflow: auto'>\
             <div id=s1></div><div id=s2></div><div id=s3></div><div id=s4></div></div>\
             <div style='height: 2000px'></div>",
        );
        page.scroll_to(Some("s"), 150.0);
        page.scroll_to(None, 10.0);
        page.insert_before("s1", "30px");
        page.lay_out();
        assert_eq!(page.offset(Some("s")), 180.0);
        assert_eq!(page.offset(None), 40.0);
    }

    /// How far the anchor moved, in device pixels: 10.3px at 2x is 21
    /// device pixels from where `b` was, -100 device pixels (Blink rounds
    /// both ends).
    #[test]
    fn the_scroll_is_in_device_pixels() {
        let mut page = Anchoring::at_scale(ANCHORING, 2.0);
        page.scroll_to(None, 150.0);
        page.insert_before("a", "10.3px");
        page.lay_out();
        assert_eq!(page.offset(None), 160.5);
    }

    /// A change on the way from the anchor to its scroller to what moves
    /// boxes (the anchor's margin here) isn't scrolled for: the page meant
    /// it. The anchor goes, and is picked again: `b`, 10px above the top.
    /// A change elsewhere, or to what doesn't move boxes (a border), is.
    #[test]
    fn a_change_on_the_way_to_the_scroller_is_not_scrolled_for() {
        let mut page = Anchoring::new(ANCHORING);
        page.scroll_to(None, 150.0);
        page.set_style("b", "margin-top: 40px");
        page.lay_out();
        assert_eq!(page.offset(None), 150.0);
        page.insert_before("a", "30px");
        page.lay_out();
        assert_eq!(page.offset(None), 180.0);

        drop(page);
        let mut page = Anchoring::new(
            "<style>html, body { margin: 0 } div { height: 100px }</style>\
             <div id=a></div><div id=w style='height: auto'><div id=b></div></div>\
             <div id=filler style='height: 2000px'></div>",
        );
        page.scroll_to(None, 150.0);
        page.set_style("w", "height: auto; padding-top: 20px");
        page.lay_out();
        assert_eq!(page.offset(None), 150.0, "padding");
        page.scroll_to(None, 160.0);
        page.set_style(
            "w",
            "height: auto; padding-top: 20px; border-top: 20px solid",
        );
        page.lay_out();
        assert_eq!(page.offset(None), 180.0, "a border");
    }

    /// A box going out of the flow, or into it, anywhere in the scroller
    /// isn't scrolled for (the spec's second suppression trigger): `a`,
    /// above the anchor, not on its way up.
    #[test]
    fn a_box_leaving_the_flow_is_not_scrolled_for() {
        let mut page = Anchoring::new(ANCHORING);
        page.scroll_to(None, 150.0);
        page.set_style("a", "position: absolute; width: 10px");
        page.lay_out();
        assert_eq!(page.offset(None), 150.0);
        // In a container: its own anchor, not the viewport's.
        drop(page);
        let mut page = Anchoring::new(
            "<style>html, body { margin: 0 } div { height: 100px }</style>\
             <div id=s style='height: 200px; overflow: auto'>\
             <div id=s1></div><div id=s2></div><div id=s3></div><div id=s4></div>\
             <div id=s5></div></div><div id=a></div><div style='height: 2000px'></div>",
        );
        page.scroll_to(Some("s"), 150.0);
        page.scroll_to(None, 250.0);
        page.set_style("s1", "position: absolute; width: 10px");
        page.lay_out();
        assert_eq!(page.offset(Some("s")), 150.0);
        page.set_style("s", "height: 300px; overflow: auto");
        page.lay_out();
        assert_eq!(page.offset(None), 350.0, "the viewport's anchor, `a`");
        // A scroll container itself: noted for the scroller around it.
        drop(page);
        let read = run(
            "<style>html, body { margin: 0 } div { height: 100px }</style>\
             <div id=a></div><div id=s style='overflow: auto'></div><div id=b></div>\
             <div id=filler style='height: 2000px'></div>",
            &[
                Step::Scroll(None, 210.0),
                Step::Style("s", "position: absolute; overflow: auto; width: 10px"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [210.0], "a scroll container");
    }

    /// The whole box tree built again for the viewport's `overflow` keeps
    /// the anchor, and what keeps a move from being followed: `b`'s
    /// margin; for the root element's box, it drops the anchors. As
    /// Chrome 152 does.
    #[test]
    fn the_whole_box_tree_built_again() {
        let html = "<style>html, body { margin: 0 } div { height: 100px }</style>\
            <body id=body><div id=a></div><div id=b></div><div id=c></div>\
            <div id=filler style='height: 2000px'></div></body>";
        let read = run(
            html,
            &[
                Step::Scroll(None, 150.0),
                Step::Insert("a", "30px"),
                Step::Style("body", "overflow-y: scroll"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [180.0], "followed");
        let read = run(
            html,
            &[
                Step::Scroll(None, 150.0),
                Step::Style("b", "margin-top: 40px"),
                Step::Style("body", "overflow-y: scroll"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [150.0], "not followed");
        // The root element's box built again: every box is new, and
        // nothing is followed.
        let html = "<style>html, body { margin: 0 } div { height: 100px }</style>\
            <html id=html><body><div id=a></div><div id=b></div><div id=c></div>\
            <div id=filler style='height: 2000px'></div></body></html>";
        let read = run(
            html,
            &[
                Step::Scroll(None, 150.0),
                Step::Insert("a", "30px"),
                Step::Style("html", "display: flow-root"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [150.0], "the root's box");
    }

    /// An anchor that has no box any more is picked again, before layout,
    /// from what is left where it was: `c`, 50px down, now 50px up.
    #[test]
    fn an_anchor_without_a_box_is_picked_again() {
        for gone in ["remove", "display: none"] {
            let mut page = Anchoring::new(ANCHORING);
            page.scroll_to(None, 150.0);
            match gone {
                "remove" => page.remove("b"),
                style => page.set_style("b", style),
            }
            page.lay_out();
            assert_eq!(page.offset(None), 50.0, "{gone}");
        }
    }

    /// `overflow-anchor: none` on the anchor picks another: `c`, which
    /// `b` growing moves (on `b`'s way up, not `c`'s). On an inline
    /// element, its text isn't picked: the next line's is, which moves
    /// 20px down in its taller line. As Chrome 152 does.
    #[test]
    fn overflow_anchor_none_picks_another() {
        let mut page = Anchoring::new(ANCHORING);
        page.scroll_to(None, 150.0);
        page.set_style("b", "overflow-anchor: none; height: 130px");
        page.lay_out();
        assert_eq!(page.offset(None), 180.0);

        let text = "<style>html, body { margin: 0 } div { height: 100px }</style>\
            <div id=a></div><div id=t style='height: auto; line-height: 20px'>\
            <span id=s>Text</span><br><span id=u>Text</span></div>\
            <div id=filler style='height: 2000px'></div>";
        let taller = Step::Style("u", "line-height: 60px");
        drop(page);
        let read = run(text, &[Step::Scroll(None, 105.0), taller, Step::Read(None)]);
        assert_eq!(read, [105.0], "the first line's text");
        let read = run(
            text,
            &[
                Step::Scroll(None, 105.0),
                Step::Style("s", "overflow-anchor: none"),
                Step::Style("u", "line-height: 60px"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [125.0], "the next line's");
    }

    /// What a scroll anchoring case does, as the Chrome 152 probe for it
    /// does it.
    #[derive(Clone, Copy)]
    enum Step {
        /// Scrolls the viewport (`None`) or a container to a y, as script.
        Scroll(Option<&'static str>, f32),
        /// Puts a block that high before an element.
        Insert(&'static str, &'static str),
        Style(&'static str, &'static str),
        Remove(&'static str),
        /// Gives an element the document's focus.
        Focus(&'static str),
        /// Lays out and reads the viewport's or a container's offset.
        Read(Option<&'static str>),
    }

    fn run(html: &str, steps: &[Step]) -> Vec<f32> {
        let mut page = Anchoring::new(html);
        let mut read = Vec::new();
        for step in steps {
            match *step {
                Step::Scroll(scroller, y) => page.scroll_to(scroller, y),
                Step::Insert(before, height) => page.insert_before(before, height),
                Step::Style(name, style) => page.set_style(name, style),
                Step::Remove(name) => page.remove(name),
                Step::Focus(name) => page.focus(name),
                Step::Read(scroller) => {
                    page.lay_out();
                    read.push(page.offset(scroller));
                }
            }
        }
        read
    }

    /// The anchor stays until it has no box as it had: removed, or built
    /// again (another `display`, its parent's too), when one is picked
    /// again before layout, where things were (`c`, which moves). Styled
    /// again in place, or with `overflow-anchor: none` on it (picked
    /// again), as Chrome 152 does. One not moved by a change to it (no
    /// height) stays, though the change would have kept a move from
    /// being followed: content added under it moves nothing.
    #[test]
    fn an_anchor_stays_until_its_box_goes() {
        use Step::*;
        let anchored = [Scroll(None, 150.0), Insert("a", "30px"), Read(None)];
        let wrapped = "<style>html, body { margin: 0 } div { height: 100px }</style>\
            <div id=a></div><div id=w style='height: auto'><div id=b></div></div>\
            <div id=filler style='height: 2000px'></div>";
        let cases: [(&str, &str, Vec<Step>, Vec<f32>); 6] = [
            (
                "removed",
                ANCHORING,
                vec![Remove("b"), Read(None)],
                vec![180.0, 80.0],
            ),
            (
                "another display",
                ANCHORING,
                vec![Style("b", "display: flex"), Insert("c", "30px"), Read(None)],
                vec![180.0, 210.0],
            ),
            (
                "its parent's display",
                wrapped,
                vec![
                    Style("w", "height: auto; display: flex; flex-direction: column"),
                    Insert("filler", "30px"),
                    Read(None),
                ],
                vec![180.0, 210.0],
            ),
            (
                "painted again",
                ANCHORING,
                vec![
                    Style("b", "background: red"),
                    Insert("c", "30px"),
                    Read(None),
                ],
                vec![180.0, 180.0],
            ),
            (
                "overflow-anchor: none",
                ANCHORING,
                vec![
                    Style("b", "overflow-anchor: none; height: 130px"),
                    Read(None),
                ],
                vec![180.0, 210.0],
            ),
            (
                "no height",
                ANCHORING,
                vec![
                    Style("b", "height: 0"),
                    Read(None),
                    Insert("c", "30px"),
                    Read(None),
                ],
                vec![180.0, 180.0, 180.0],
            ),
        ];
        for (name, html, steps, expected) in cases {
            let steps: Vec<Step> = anchored.iter().copied().chain(steps).collect();
            assert_eq!(run(html, &steps), expected, "{name}");
        }
    }

    /// Each kind of property the suppression triggers name, changed on
    /// `b`'s parent so that `b` moves 20px down, isn't followed; a border
    /// (not one of them) is. A change outside a container doesn't keep its
    /// own anchoring from following. As Chrome 152 does.
    #[test]
    fn what_keeps_a_move_from_being_followed() {
        let page = |w: &str| {
            format!(
                "<style>html, body {{ margin: 0 }} div {{ height: 100px }}</style>\
                 <div id=a></div><div id=w style='{w}'><div id=b style='flex: none'></div>\
                 </div><div id=filler style='height: 2000px'></div>"
            )
        };
        // `b` at its parent's bottom.
        macro_rules! flex {
            ($sizes:literal) => {
                concat!(
                    $sizes,
                    "; display: flex; flex-direction: column; justify-content: flex-end"
                )
            };
        }
        let cases = [
            ("height: auto", "height: auto; padding-top: 20px", 150.0),
            ("height: auto", "height: auto; margin-top: 20px", 150.0),
            (
                "height: auto; position: relative",
                "height: auto; position: relative; top: 20px",
                150.0,
            ),
            (
                "height: auto",
                "height: auto; transform: translateY(20px)",
                150.0,
            ),
            (flex!("height: 100px"), flex!("height: 120px"), 150.0),
            (
                flex!("height: 100px"),
                flex!("height: 100px; min-height: 120px"),
                150.0,
            ),
            (
                flex!("height: 140px; max-height: 100px"),
                flex!("height: 140px; max-height: 120px"),
                150.0,
            ),
            (
                "height: auto",
                "height: auto; border-top: 20px solid",
                170.0,
            ),
        ];
        for (before, after, expected) in cases {
            let read = run(
                &page(before),
                &[
                    Step::Scroll(None, 150.0),
                    Step::Style("w", after),
                    Step::Read(None),
                ],
            );
            assert_eq!(read, [expected], "{after}");
        }
        // Two 300px inline-blocks before `b`: on one line at 800px, on two
        // at 400px, which moves `b` 20px down.
        let wide = |w: &str| {
            format!(
                "<style>html, body {{ margin: 0 }} div {{ height: 100px }}</style>\
                 <div id=a></div><div id=w style='height: auto; {w}'>\
                 <span style='display: inline-block; width: 300px; height: 20px'></span>\
                 <span style='display: inline-block; width: 300px; height: 20px'></span>\
                 <div id=b></div></div><div id=filler style='height: 2000px'></div>"
            )
        };
        for (before, after, expected) in [
            ("width: 800px", "height: auto; width: 400px", 150.0),
            (
                "width: 400px",
                "height: auto; width: 400px; min-width: 800px",
                150.0,
            ),
            (
                "width: 800px",
                "height: auto; width: 800px; max-width: 400px",
                150.0,
            ),
            (
                "width: 800px",
                "height: auto; width: 800px; border-top: 20px solid",
                170.0,
            ),
        ] {
            let read = run(
                &wide(before),
                &[
                    Step::Scroll(None, 150.0),
                    Step::Style("w", after),
                    Step::Read(None),
                ],
            );
            assert_eq!(read, [expected], "{after}");
        }
        // An inline element on the way up from the anchor, its text.
        let text = "<style>html, body { margin: 0 } div { height: 100px }</style>\
            <div id=a></div><div id=t style='height: auto'><span id=s>Text</span></div>\
            <div id=filler style='height: 2000px'></div>";
        let read = run(
            text,
            &[
                Step::Scroll(None, 105.0),
                Step::Style("s", "position: relative; top: 20px"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [105.0], "an inline element");
        let read = run(
            text,
            &[
                Step::Scroll(None, 105.0),
                Step::Insert("a", "20px"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [125.0], "the text followed");
        // `position` on the way up, with something above moving.
        let read = run(
            &page("height: auto"),
            &[
                Step::Scroll(None, 150.0),
                Step::Style("w", "height: auto; position: relative"),
                Step::Style("a", "height: 130px"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [150.0], "position");
        let read = run(
            "<style>html, body { margin: 0 } div { height: 100px }</style>\
             <div id=o style='height: auto'><div id=s style='height: 200px; overflow: auto'>\
             <div id=s1></div><div id=s2></div><div id=s3></div><div id=s4></div></div></div>\
             <div style='height: 2000px'></div>",
            &[
                Step::Scroll(Some("s"), 150.0),
                Step::Style("o", "height: auto; padding-top: 20px"),
                Step::Insert("s1", "30px"),
                Step::Read(Some("s")),
            ],
        );
        assert_eq!(read, [180.0], "outside the container");
    }

    /// A container's anchor goes as the viewport's does: with a scroll by
    /// script, then picked again there (`s3`, which nothing moves); not
    /// with the clamp, so it comes back as there is room. As Chrome 152
    /// does.
    #[test]
    fn a_containers_anchor_goes_as_the_viewports() {
        let html = "<style>html, body { margin: 0 } div { height: 100px }</style>\
            <div id=s style='height: 200px; overflow: auto'><div id=s1></div><div id=s2></div>\
            <div id=s3></div><div id=s4 style='height: 300px'></div></div>\
            <div style='height: 2000px'></div>";
        let anchored = || {
            vec![
                Step::Scroll(Some("s"), 150.0),
                Step::Insert("s1", "30px"),
                Step::Read(Some("s")),
            ]
        };
        let mut steps = anchored();
        steps.extend([
            Step::Scroll(Some("s"), 260.0),
            Step::Style("s4", "height: 400px"),
            Step::Read(Some("s")),
        ]);
        assert_eq!(run(html, &steps), [180.0, 260.0], "a scroll");
        let mut steps = anchored();
        steps.extend([
            Step::Style("s4", "height: 0"),
            Step::Read(Some("s")),
            Step::Style("s4", "height: 300px"),
            Step::Read(Some("s")),
        ]);
        assert_eq!(run(html, &steps), [180.0, 130.0, 180.0], "the clamp");
    }

    /// The focused element in editable content is the anchor first (the
    /// priority candidate), where it is in view, even partly: it stays
    /// where it was as what is above grows by 2900px. Not a text control,
    /// nor an element focusable but not editable; not one in a box with
    /// `overflow-anchor: none` or a sticky one. An inline editing host's
    /// is the box around it. As Chrome 152 does.
    #[test]
    fn the_focused_editable_element_first() {
        let page = |focused: &str| {
            format!(
                "<style>html, body {{ margin: 0 }} body {{ height: 4000px }} .s {{ height: 100px }}</style>\
                 <div class=s></div><div class=s></div><div class=s></div><div class=s></div>\
                 <div id=growing class=s></div><div class=s></div>{focused}<div class=s></div>"
            )
        };
        for (focused, expected) in [
            (
                "<div id=focused contenteditable style='height: 10px'></div>",
                3050.0,
            ),
            (
                "<div contenteditable style='height: auto'>\
                 <p id=focused style='margin: 0; height: 10px'>x</p></div>",
                3050.0,
            ),
            (
                "<div id=focused contenteditable style='height: 300px'></div>",
                3050.0,
            ),
            (
                "<div id=box style='height: auto'><span id=focused contenteditable>x</span></div>",
                3050.0,
            ),
            (
                "<textarea id=focused style='height: 10px; display: block'></textarea>",
                150.0,
            ),
            (
                "<input id=focused style='height: 10px; display: block'>",
                150.0,
            ),
            (
                "<div id=focused tabindex=0 style='height: 10px'></div>",
                150.0,
            ),
            (
                "<div style='overflow-anchor: none; height: auto'>\
                 <div id=focused contenteditable style='height: 10px'></div></div>",
                150.0,
            ),
            (
                "<div style='position: sticky; top: 0; height: auto'>\
                 <div id=focused contenteditable style='height: 10px'></div></div>",
                150.0,
            ),
        ] {
            let read = run(
                &page(focused),
                &[
                    Step::Scroll(None, 150.0),
                    Step::Focus("focused"),
                    Step::Style("growing", "height: 3000px"),
                    Step::Read(None),
                ],
            );
            assert_eq!(read, [expected], "{focused}");
        }
        // Partly in view, it is searched: `p`, all in view in it, is the
        // anchor, and moves 50px down.
        let read = run(
            &page(
                "<div id=focused contenteditable style='height: auto'>\
                 <div id=growing2 style='height: 50px'></div>\
                 <p style='margin: 0; height: 10px'>x</p><div style='height: 200px'></div></div>",
            ),
            &[
                Step::Focus("focused"),
                Step::Scroll(None, 650.0),
                Step::Style("growing2", "height: 100px"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [700.0], "what is in it");
    }

    /// A container with `overflow-anchor: none` isn't anchored, though
    /// the viewport is; set later, its anchor goes; set around it, its
    /// anchoring goes on. An inline element with
    /// it isn't gone through: its text, though an element in it is `auto`.
    /// As Chrome 152 does (WPT's `opt-out*` and `exclude-inline`).
    #[test]
    fn overflow_anchor_none_on_the_scroller_and_an_inline() {
        let html = "<style>html, body { margin: 0 } div { height: 100px }</style>\
            <div id=s style='height: 200px; overflow: auto'><div id=s1></div><div id=s2></div>\
            <div id=s3></div><div id=s4 style='height: 300px'></div></div>\
            <div style='height: 2000px'></div>";
        let read = run(
            html,
            &[
                Step::Scroll(Some("s"), 150.0),
                Step::Style("s", "height: 200px; overflow: auto; overflow-anchor: none"),
                Step::Insert("s1", "30px"),
                Step::Read(Some("s")),
            ],
        );
        assert_eq!(read, [150.0], "set first");
        let read = run(
            html,
            &[
                Step::Scroll(Some("s"), 150.0),
                Step::Insert("s1", "30px"),
                Step::Read(Some("s")),
                Step::Style("s", "height: 200px; overflow: auto; overflow-anchor: none"),
                Step::Insert("s1", "30px"),
                Step::Read(Some("s")),
            ],
        );
        assert_eq!(read, [180.0, 180.0], "set later");
        // On `<body>`, around the container: the container's own anchoring
        // goes on (WPT's `opt-out`).
        let read = run(
            &html.replace("</style>", "body { overflow-anchor: none }</style>"),
            &[
                Step::Scroll(Some("s"), 150.0),
                Step::Insert("s1", "30px"),
                Step::Read(Some("s")),
            ],
        );
        assert_eq!(read, [180.0], "around the container");
        let read = run(
            "<style>html, body { margin: 0 } #expander { margin-bottom: 50px }\
             #no { overflow-anchor: none } #spacing { margin-bottom: 1800px }</style>\
             <span>out of view</span><div id=expander></div>\
             <span id=no>excluded subtree <span>[nested inline]</span></span>\
             <div id=spacing></div>",
            &[
                Step::Scroll(None, 50.0),
                Step::Style("expander", "margin-bottom: 100px"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [50.0], "an inline element");
    }

    /// The move scroll anchoring makes is clamped: `c` moves 30px down
    /// with the document no longer, at its end.
    #[test]
    fn the_move_is_clamped() {
        let read = run(
            "<style>html, body { margin: 0 } div { height: 100px }</style>\
             <div id=a></div><div id=b style='height: 1000px'></div>\
             <div id=c style='height: 1000px'></div><div id=d></div>",
            &[
                Step::Scroll(None, 1600.0),
                Step::Read(None),
                Step::Style("a", "height: 130px"),
                Step::Style("d", "height: 70px"),
                Step::Read(None),
            ],
        );
        assert_eq!(read, [1600.0, 1600.0]);
    }

    /// `ThreadShared` lends the thread's single `LocalToken` and `TextContext`
    /// to multiple callers in turn and restores both even if a closure unwinds.
    #[test]
    fn thread_shared_restores_token_and_text_after_unwind() {
        let shared = Rc::new(ThreadShared::new(LocalToken::new(), TextContext::new(true)));
        let shared_b = Rc::clone(&shared);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            shared.with_both(|_token, _text| -> () {
                panic!("simulated unwind");
            });
        }));
        assert!(panicked.is_err());
        let ok = shared_b.with_both(|_token, _text| true);
        assert!(ok);
    }

    /// `ThreadShared::lazy` skips running its initializer until text is first
    /// accessed, and runs it at most once across subsequent calls.
    #[test]
    fn thread_shared_lazy_defers_text_context_init() {
        let calls = Rc::new(Cell::new(0u32));
        let calls_init = Rc::clone(&calls);
        let shared = ThreadShared::lazy(LocalToken::new(), move || {
            calls_init.set(calls_init.get().saturating_add(1));
            TextContext::new(true)
        });
        shared.with_token(|_| {});
        assert_eq!(calls.get(), 0, "token-only access must not initialize text");
        shared.with_text(|_| {});
        shared.with_both(|_, _| {});
        assert_eq!(calls.get(), 1, "initializer runs once");
    }

    /// Active selection colors and caret rendering require both `page_focused`
    /// and `FocusedFrameState::Local(document)` (`FrameIsFocusedAndActive`);
    /// transitioning the local root to `Elsewhere` or `Remote` hides the caret
    /// and downgrades selection to inactive while preserving the DOM range.
    #[test]
    fn selection_active_and_caret_require_focused_frame_state_local() {
        let mut page = Anchoring::new(
            "<div id=ed contenteditable>hello</div><p id=p>world</p><iframe id=f></iframe>",
        );
        let ed_id = page.ids["ed"];
        let p_id = page.ids["p"];
        let iframe_id = page.ids["f"];

        let update_selection = |page: &mut Anchoring| {
            page.lay_out();
            let Anchoring {
                token,
                text,
                view,
                dom,
                ..
            } = page;
            dom.mutate(|cx| {
                view.update_selection_and_caret(cx, token, text);
            });
        };

        // Attach a focused window and place a collapsed caret in `ed`.
        page.dom.mutate(|cx| {
            let doc = page.view.document().get(cx.gc);
            let win = cx.create_window(doc);
            // The window's page: a document of none has no focus.
            if cx.document_page(cx.window_document(win)).is_none() {
                let page = cx.create_page(None, false, false);
                cx.set_frame_document(cx.create_frame(Some(page)), cx.window_document(win));
            }
            cx.set_page_focused(win, true);
            let ed = cx.node_by_id(ed_id).unwrap();
            let text = cx.first_child(ed).unwrap();
            cx.set_focused_element(doc, Some(ed), false);
            let selection = cx.document_selection(doc);
            let range = cx.create_range((text, 2), (text, 2));
            cx.set_selection(selection, Some(range), false);
        });
        update_selection(&mut page);
        assert!(
            page.view.has_caret(),
            "Local focused document shows caret in contenteditable"
        );

        // Moving focused frame state to Elsewhere hides the caret even while page_focused == true.
        page.dom.mutate(|cx| {
            let doc = page.view.document().get(cx.gc);
            cx.set_focused_frame_elsewhere(doc);
        });
        update_selection(&mut page);
        assert!(
            !page.view.has_caret(),
            "Elsewhere local root must not paint a caret"
        );

        // Moving to Remote(iframe) also hides the caret and paints non-collapsed
        // document selection in inactive colors without clearing the selection range.
        page.dom.mutate(|cx| {
            let doc = page.view.document().get(cx.gc);
            let p = cx.node_by_id(p_id).unwrap();
            let p_text = cx.first_child(p).unwrap();
            let iframe = cx.node_by_id(iframe_id).unwrap();
            cx.set_focused_element(doc, None, false);
            let selection = cx.document_selection(doc);
            let range = cx.create_range((p_text, 0), (p_text, 5));
            cx.set_selection(selection, Some(range), false);
            cx.create_remote_window(
                [46; 16],
                String::new(),
                dom::RemoteWindowParent::Owner(iframe),
            );
            cx.set_focused_frame_remote(doc, iframe);
        });
        update_selection(&mut page);
        assert!(!page.view.has_caret());
        assert_eq!(page.view.selected.len(), 1);
        assert!(
            page.view.selected.values().all(|s| !s.active),
            "Remote local root selection must be painted inactive"
        );

        // Restoring Local(doc) upgrades the preserved selection back to active!
        page.dom.mutate(|cx| {
            let doc = page.view.document().get(cx.gc);
            cx.set_focused_frame(doc, doc);
        });
        update_selection(&mut page);
        assert_eq!(page.view.selected.len(), 1);
        assert!(
            page.view.selected.values().all(|s| s.active),
            "Restoring Local focused frame upgrades preserved selection to active"
        );
    }

    /// `PrePaint -> Paint` advances each remote `<iframe>`'s parent-side
    /// `ParentLocalSurfaceIdAllocator` inside the same frame so Frame #1
    /// already carries `SurfaceRange` and `deadline_in_frames`, skips
    /// activation waiting for offscreen or 0x0 iframes, advances on DSF
    /// changes without CSS resize, reallocates on `EmbedToken` swaps, and
    /// never regresses when `sync_remote_frames` repeats the browser's initial
    /// sequence number.
    #[test]
    fn pre_paint_to_paint_allocates_remote_surface_id_in_single_frame_and_skips_offscreen_deadline()
    {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <iframe id=vis style='display: block; width: 120px; height: 80px; border: 0'></iframe>\
             <iframe id=empty style='display: block; width: 0px; height: 0px; border: 0'></iframe>\
             <div style='height: 1500px'></div>\
             <iframe id=off style='display: block; width: 100px; height: 60px; border: 0'></iframe>\
             </body>",
        );
        let (vis_id, empty_id, off_id) = page.dom.read(|cx| {
            let doc = page.view.document().get(cx.gc);
            (
                cx.node_id(cx.element_by_id(doc, "vis").unwrap()),
                cx.node_id(cx.element_by_id(doc, "empty").unwrap()),
                cx.node_id(cx.element_by_id(doc, "off").unwrap()),
            )
        });
        let tok_vis = protocol::RemoteFrameToken([0x11; 16]);
        let tok_empty = protocol::RemoteFrameToken([0x22; 16]);
        let tok_off = protocol::RemoteFrameToken([0x33; 16]);
        let sink_vis = protocol::viz::FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let sink_empty = protocol::viz::FrameSinkId {
            client_id: 2,
            sink_id: 2,
        };
        let sink_off = protocol::viz::FrameSinkId {
            client_id: 2,
            sink_id: 3,
        };
        let embed_vis = protocol::viz::EmbedToken([0xA1; 16]);
        let embed_empty = protocol::viz::EmbedToken([0xA2; 16]);
        let embed_off = protocol::viz::EmbedToken([0xA3; 16]);
        let initial_attachments = vec![
            dom_api::RemoteFrameAttachment {
                token: tok_vis,
                owner: vis_id,
                surface_id: Some(protocol::viz::SurfaceId {
                    frame_sink_id: sink_vis,
                    local_surface_id: protocol::viz::LocalSurfaceId {
                        parent_sequence_number: 0,
                        child_sequence_number: 0,
                        embed_token: embed_vis,
                    },
                }),
                crashed: false,
            },
            dom_api::RemoteFrameAttachment {
                token: tok_empty,
                owner: empty_id,
                surface_id: Some(protocol::viz::SurfaceId {
                    frame_sink_id: sink_empty,
                    local_surface_id: protocol::viz::LocalSurfaceId {
                        parent_sequence_number: 0,
                        child_sequence_number: 0,
                        embed_token: embed_empty,
                    },
                }),
                crashed: false,
            },
            dom_api::RemoteFrameAttachment {
                token: tok_off,
                owner: off_id,
                surface_id: Some(protocol::viz::SurfaceId {
                    frame_sink_id: sink_off,
                    local_surface_id: protocol::viz::LocalSurfaceId {
                        parent_sequence_number: 0,
                        child_sequence_number: 0,
                        embed_token: embed_off,
                    },
                }),
                crashed: false,
            },
        ];

        let surface_for = |output: &PaintOutput, sink: protocol::viz::FrameSinkId| {
            output.layers.iter().find_map(|layer| match layer {
                Layer::Surface(s) if s.surface_range.end.frame_sink_id == sink => Some(s.clone()),
                _ => None,
            })
        };

        // Frame #1: initial promotion (seq=0) advances visible + offscreen to seq=1
        // in the same lifecycle pass; only visible gets a 4-frame deadline.
        page.view.sync_remote_frames(&initial_attachments);
        let first = page.update(SizeF::new(200.0, 150.0), 1.0);
        let vis_layer = surface_for(&first, sink_vis).expect("visible remote layer");
        assert_eq!(
            vis_layer
                .surface_range
                .end
                .local_surface_id
                .parent_sequence_number,
            1
        );
        assert_eq!(
            vis_layer
                .surface_range
                .start
                .expect("same-token range start")
                .local_surface_id
                .parent_sequence_number,
            0
        );
        assert_eq!(
            vis_layer.deadline_in_frames,
            Some(protocol::viz::DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES)
        );
        if let Some(off_layer) = surface_for(&first, sink_off) {
            assert_eq!(
                off_layer
                    .surface_range
                    .end
                    .local_surface_id
                    .parent_sequence_number,
                1
            );
            assert_eq!(
                off_layer.deadline_in_frames, None,
                "offscreen throttled iframe must not declare an activation deadline"
            );
        }
        assert!(
            surface_for(&first, sink_empty).is_none_or(|s| s.deadline_in_frames.is_none()
                && s.surface_range.end.local_surface_id.parent_sequence_number == 0),
            "0x0 iframe must stay at seq=0 with no deadline"
        );
        let sync_1 = page.view.take_pending_child_visual_sync();
        let vis_sync_1 = sync_1.iter().find(|u| u.remote == tok_vis).unwrap();
        assert_eq!(vis_sync_1.size, SizeF::new(120.0, 80.0));
        assert_eq!(
            vis_sync_1
                .local_surface_id
                .map(|id| id.parent_sequence_number),
            Some(1)
        );
        let off_sync_1 = sync_1.iter().find(|u| u.remote == tok_off).unwrap();
        assert!(off_sync_1.viewport_intersection.is_empty());
        assert_eq!(
            off_sync_1
                .local_surface_id
                .map(|id| id.parent_sequence_number),
            Some(1)
        );
        let empty_sync_1 = sync_1.iter().find(|u| u.remote == tok_empty).unwrap();
        assert_eq!(empty_sync_1.local_surface_id, None);

        // Repeating `sync_remote_frames` with the browser's original seq=0 must
        // preserve parent-allocated seq=1 and emit no redundant IPCs.
        page.view.sync_remote_frames(&initial_attachments);
        let idle = page.update(SizeF::new(200.0, 150.0), 1.0);
        assert!(Arc::ptr_eq(&first, &idle));
        assert!(page.view.take_pending_child_visual_sync().is_empty());

        // Resizing `#vis` in DOM advances seq 1 -> 2 in Frame #1 itself.
        page.dom.mutate(|cx| {
            let doc = page.view.document().get(cx.gc);
            let el = cx.element_by_id(doc, "vis").unwrap();
            cx.set_attribute(
                el,
                "style",
                "display: block; width: 160px; height: 100px; border: 0",
            );
        });
        page.view.sync_remote_frames(&initial_attachments);
        let resized = page.update(SizeF::new(200.0, 150.0), 1.0);
        let vis_layer_2 = surface_for(&resized, sink_vis).unwrap();
        assert_eq!(
            vis_layer_2
                .surface_range
                .end
                .local_surface_id
                .parent_sequence_number,
            2
        );
        assert_eq!(
            vis_layer_2.deadline_in_frames,
            Some(protocol::viz::DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES)
        );
        let sync_2 = page.view.take_pending_child_visual_sync();
        assert_eq!(sync_2.len(), 1);
        assert_eq!(sync_2[0].remote, tok_vis);
        assert_eq!(sync_2[0].size, SizeF::new(160.0, 100.0));
        assert_eq!(
            sync_2[0]
                .local_surface_id
                .map(|id| id.parent_sequence_number),
            Some(2)
        );

        // Changing DSF 1.0 -> 2.0 with unchanged CSS size advances seq 2 -> 3
        // and still emits `SynchronizeChildVisualProperties` despite debounce.
        page.view.sync_remote_frames(&initial_attachments);
        let hidpi = page.update(SizeF::new(200.0, 150.0), 2.0);
        let vis_layer_3 = surface_for(&hidpi, sink_vis).unwrap();
        assert_eq!(
            vis_layer_3
                .surface_range
                .end
                .local_surface_id
                .parent_sequence_number,
            3
        );
        let sync_3 = page.view.take_pending_child_visual_sync();
        let vis_sync_3 = sync_3.iter().find(|u| u.remote == tok_vis).unwrap();
        assert_eq!(
            vis_sync_3
                .local_surface_id
                .map(|id| id.parent_sequence_number),
            Some(3)
        );

        // Changing DSF 2.0 -> 1.0 while doubling CSS size (160x100 @ 2x -> 320x200 @ 1x)
        // keeps physical_size identical (320x200) yet MUST still allocate seq 3 -> 4
        // so the child updates its device_scale_factor.
        page.dom.mutate(|cx| {
            let doc = page.view.document().get(cx.gc);
            let el = cx.element_by_id(doc, "vis").unwrap();
            cx.set_attribute(
                el,
                "style",
                "display: block; width: 320px; height: 200px; border: 0",
            );
        });
        page.view.sync_remote_frames(&initial_attachments);
        let same_phys_new_dsf = page.update(SizeF::new(400.0, 300.0), 1.0);
        let vis_layer_3b = surface_for(&same_phys_new_dsf, sink_vis).unwrap();
        assert_eq!(
            vis_layer_3b
                .surface_range
                .end
                .local_surface_id
                .parent_sequence_number,
            4
        );
        let sync_3b = page.view.take_pending_child_visual_sync();
        let vis_sync_3b = sync_3b.iter().find(|u| u.remote == tok_vis).unwrap();
        assert_eq!(
            vis_sync_3b
                .local_surface_id
                .map(|id| id.parent_sequence_number),
            Some(4)
        );

        // Remote -> Remote swap (new EmbedToken at seq=1) forces reallocation
        // to seq=2 so any concurrent resize is delivered under the fresh token.
        let mut swapped_attachments = initial_attachments;
        let embed_vis_new = protocol::viz::EmbedToken([0xB1; 16]);
        let sink_vis_new = protocol::viz::FrameSinkId {
            client_id: 2,
            sink_id: 9,
        };
        swapped_attachments[0].surface_id = Some(protocol::viz::SurfaceId {
            frame_sink_id: sink_vis_new,
            local_surface_id: protocol::viz::LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: embed_vis_new,
            },
        });
        page.view.sync_remote_frames(&swapped_attachments);
        let swapped = page.update(SizeF::new(200.0, 150.0), 2.0);
        let vis_layer_4 = surface_for(&swapped, sink_vis_new).unwrap();
        assert_eq!(
            vis_layer_4.surface_range.end.local_surface_id.embed_token,
            embed_vis_new
        );
        assert_eq!(
            vis_layer_4
                .surface_range
                .end
                .local_surface_id
                .parent_sequence_number,
            2
        );
        let sync_4 = page.view.take_pending_child_visual_sync();
        let vis_sync_4 = sync_4.iter().find(|u| u.remote == tok_vis).unwrap();
        assert_eq!(
            vis_sync_4.local_surface_id,
            Some(protocol::viz::LocalSurfaceId {
                parent_sequence_number: 2,
                child_sequence_number: 0,
                embed_token: embed_vis_new,
            })
        );
    }

    #[test]
    fn update_style_and_layout_for_updates_only_target_chain_and_skips_clean_box_tree() {
        use dom_api::FrameId;
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <iframe id=fa style='display: block; width: 100px; height: 50px; border: 0'></iframe>\
             <iframe id=fb style='display: block; width: 100px; height: 50px; border: 0'></iframe>",
        );
        let top = page.view.document.clone();
        let top_node = page.view.document_node;
        let (iframe_a, iframe_b) = page.dom.read(|cx| {
            let doc = top.get(cx.gc);
            (
                cx.node_id(cx.element_by_id(doc, "fa").unwrap()),
                cx.node_id(cx.element_by_id(doc, "fb").unwrap()),
            )
        });
        let make_child = |page: &mut Page, html: &str| {
            let document = html::parser::parse_document(&mut page.dom, html, true)
                .root()
                .clone();
            let node = page.dom.read(|cx| cx.node_id(document.get(cx.gc)));
            (
                FrameView::new(
                    document,
                    node,
                    DocumentId::default(),
                    gfx::SystemColors::DEFAULT,
                ),
                node,
            )
        };
        let (view_a, node_a) = make_child(
            &mut page,
            "<!doctype html><body style='margin: 0'><div id=a style='width: 10px; height: 10px'></div>",
        );
        let (view_b, node_b) = make_child(
            &mut page,
            "<!doctype html><body style='margin: 0'><div id=b style='width: 10px; height: 10px'></div>",
        );
        page.view
            .show_child(None, view_a.into_child(FrameId(1), iframe_a));
        page.view
            .show_child(None, view_b.into_child(FrameId(2), iframe_b));
        page.update(SIZE, 1.0);

        let width_of = |page: &Page, doc_node: NodeId, id: &str| {
            let view = page.view.view_of(doc_node).unwrap();
            let elem = page
                .dom
                .read(|cx| cx.node_id(cx.element_by_id(view.document.get(cx.gc), id).unwrap()));
            view.element_box(elem).unwrap().border_box.width
        };
        assert_eq!(width_of(&page, node_a, "a"), 10.0);
        assert_eq!(width_of(&page, node_b, "b"), 10.0);

        // Mutate both iframes, then update only iframe A's chain: A updates,
        // unrelated sibling B stays dirty and retains its old layout box.
        let doc_a = page.view.view_of(node_a).unwrap().document.clone();
        let doc_b = page.view.view_of(node_b).unwrap().document.clone();
        page.dom.mutate(|cx| {
            let a = cx.element_by_id(doc_a.get(cx.gc), "a").unwrap();
            cx.set_attribute(a, "style", "width: 40px; height: 10px");
            let b = cx.element_by_id(doc_b.get(cx.gc), "b").unwrap();
            cx.set_attribute(b, "style", "width: 70px; height: 10px");
        });
        let top_frag_before = page.view.fragment.clone().unwrap();
        let b_frag_before = page.view.view_of(node_b).unwrap().fragment.clone().unwrap();
        assert!(
            page.view.box_tree.as_ref().unwrap().last_layout().laid_out > 0,
            "initial layout laid out top-level boxes"
        );
        page.dom.read(|cx| {
            page.view.update_style_and_layout_for(
                cx,
                &mut page.token,
                &mut page.text,
                SIZE,
                1.0,
                node_a,
            );
        });
        assert_eq!(width_of(&page, node_a, "a"), 40.0);
        assert_eq!(
            width_of(&page, node_b, "b"),
            10.0,
            "sibling iframe B was skipped"
        );
        assert!(
            Arc::ptr_eq(&top_frag_before, page.view.fragment.as_ref().unwrap()),
            "clean parent fragment was reused"
        );
        assert!(
            page.view.box_tree.as_ref().unwrap().last_layout().laid_out > 0,
            "clean parent skipped BoxTree::update and BoxTree::layout"
        );
        assert!(
            Arc::ptr_eq(
                &b_frag_before,
                page.view
                    .view_of(node_b)
                    .unwrap()
                    .fragment
                    .as_ref()
                    .unwrap()
            ),
            "sibling iframe B fragment was untouched"
        );

        // Mutate iframe A again, then update only iframe B (second child): B
        // updates while earlier dirty sibling A is skipped.
        page.dom.mutate(|cx| {
            let a = cx.element_by_id(doc_a.get(cx.gc), "a").unwrap();
            cx.set_attribute(a, "style", "width: 55px; height: 10px");
        });
        page.dom.read(|cx| {
            page.view.update_style_and_layout_for(
                cx,
                &mut page.token,
                &mut page.text,
                SIZE,
                1.0,
                node_b,
            );
        });
        assert_eq!(width_of(&page, node_b, "b"), 70.0);
        assert_eq!(
            width_of(&page, node_a, "a"),
            40.0,
            "earlier sibling iframe A was skipped when updating B"
        );

        // Mutate iframe B, then update top only: both child iframes stay skipped.
        page.dom.mutate(|cx| {
            let b = cx.element_by_id(doc_b.get(cx.gc), "b").unwrap();
            cx.set_attribute(b, "style", "width: 85px; height: 10px");
        });
        page.dom.read(|cx| {
            page.view.update_style_and_layout_for(
                cx,
                &mut page.token,
                &mut page.text,
                SIZE,
                1.0,
                top_node,
            );
        });
        assert_eq!(width_of(&page, node_a, "a"), 40.0);
        assert_eq!(width_of(&page, node_b, "b"), 70.0);

        // Resizing iframe A in the parent and updating for A lays out the parent
        // first so A gets its new viewport width, while B still stays skipped.
        page.dom.mutate(|cx| {
            let fa = cx.element_by_id(top.get(cx.gc), "fa").unwrap();
            cx.set_attribute(
                fa,
                "style",
                "display: block; width: 180px; height: 50px; border: 0",
            );
        });
        page.dom.read(|cx| {
            page.view.update_style_and_layout_for(
                cx,
                &mut page.token,
                &mut page.text,
                SIZE,
                1.0,
                node_a,
            );
        });
        assert_eq!(page.view.view_of(node_a).unwrap().viewport.width, 180.0);
        assert_eq!(width_of(&page, node_a, "a"), 55.0);
        assert_eq!(width_of(&page, node_b, "b"), 70.0);

        // Full update brings sibling B up to date.
        page.dom.read(|cx| {
            page.view
                .update_style_and_layout(cx, &mut page.token, &mut page.text, SIZE, 1.0);
        });
        assert_eq!(width_of(&page, node_b, "b"), 85.0);
    }

    #[test]
    fn screen_orientation_precedence_and_transitions() {
        let landscape = protocol::renderer::ScreenInfo {
            rect: RectF::new(0.0, 0.0, 1920.0, 1080.0),
            color_depth: 24,
        };
        let portrait = protocol::renderer::ScreenInfo {
            rect: RectF::new(0.0, 0.0, 1080.0, 1920.0),
            color_depth: 24,
        };
        let win_portrait = RectF::new(0.0, 0.0, 400.0, 800.0);
        let vp_landscape = SizeF::new(800.0, 600.0);

        assert_eq!(
            effective_screen_portrait(Some(landscape), Some(win_portrait), vp_landscape),
            Some(false)
        );
        assert_eq!(
            effective_screen_portrait(None, Some(win_portrait), vp_landscape),
            Some(true)
        );
        assert_eq!(
            effective_screen_portrait(None, None, vp_landscape),
            Some(false)
        );
        assert_eq!(
            effective_screen_portrait(None, None, SizeF::default()),
            None
        );
        assert_eq!(
            effective_screen_portrait(Some(portrait), None, SizeF::default()),
            Some(true)
        );

        let mut last = None;
        assert!(!advance_screen_portrait(&mut last, None));
        assert_eq!(last, None);
        assert!(!advance_screen_portrait(&mut last, Some(false)));
        assert_eq!(last, Some(false));
        assert!(!advance_screen_portrait(&mut last, Some(false)));
        assert!(advance_screen_portrait(&mut last, Some(true)));
        assert_eq!(last, Some(true));
        assert!(!advance_screen_portrait(&mut last, None));
        assert_eq!(last, Some(true));
        assert!(advance_screen_portrait(&mut last, Some(false)));
        assert_eq!(last, Some(false));
    }

    #[test]
    fn root_viewport_resize_ignores_initial_and_unchanged_sizes() {
        let mut last = None;
        assert!(!update_root_viewport_resize(&mut last, SizeF::default()));
        assert_eq!(last, None);
        assert!(!update_root_viewport_resize(
            &mut last,
            SizeF::new(800.0, 600.0)
        ));
        assert_eq!(last, Some(SizeF::new(800.0, 600.0)));
        assert!(!update_root_viewport_resize(
            &mut last,
            SizeF::new(800.0, 600.0)
        ));
        assert!(update_root_viewport_resize(
            &mut last,
            SizeF::new(1024.0, 600.0)
        ));
        assert_eq!(last, Some(SizeF::new(1024.0, 600.0)));
        assert!(update_root_viewport_resize(
            &mut last,
            SizeF::new(1024.0, 768.0)
        ));
        assert_eq!(last, Some(SizeF::new(1024.0, 768.0)));

        let mut child_init = false;
        assert!(!record_child_viewport_change(
            &mut child_init,
            SizeF::default(),
            SizeF::new(300.0, 150.0)
        ));
        assert!(child_init);
        assert!(!record_child_viewport_change(
            &mut child_init,
            SizeF::new(300.0, 150.0),
            SizeF::new(300.0, 150.0)
        ));
        assert!(record_child_viewport_change(
            &mut child_init,
            SizeF::new(300.0, 150.0),
            SizeF::new(200.0, 150.0)
        ));

        // A `display: none` iframe establishes `0x0` on its first layout, so showing it emits `resize`.
        let mut hidden_init = false;
        assert!(!record_child_viewport_change(
            &mut hidden_init,
            SizeF::default(),
            SizeF::default()
        ));
        assert!(record_child_viewport_change(
            &mut hidden_init,
            SizeF::default(),
            SizeF::new(300.0, 150.0)
        ));
    }

    #[test]
    fn placeholder_email_and_number_inputs_paint_visible_caret() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <input id=p placeholder='Search' style='caret-color: rgb(255, 0, 0); color: rgb(0, 0, 0)'>\
             <input id=e type=email value='a@b.co'>\
             <input id=n type=number value='42'>\
             </body>",
        );
        let document = page.view.document.clone();
        let (p_id, e_id, n_id) = page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let win = cx.create_window(doc);
            if cx.document_page(cx.window_document(win)).is_none() {
                let p = cx.create_page(None, false, false);
                cx.set_frame_document(cx.create_frame(Some(p)), cx.window_document(win));
            }
            cx.set_page_focused(win, true);
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            let p = cx.first_child(body).unwrap();
            let e = cx.next_sibling(p).unwrap();
            let n = cx.next_sibling(e).unwrap();
            cx.set_focused_element(doc, Some(p), false);
            (cx.node_id(p), cx.node_id(e), cx.node_id(n))
        });

        // Placeholder input: caret is active and painted in editor's red `caret-color`.
        page.update(SIZE, 1.0);
        assert!(
            page.view.has_caret(),
            "focused empty input with placeholder must show a caret"
        );
        let artifact = page.view.paint_controller.last_artifact().expect("painted");
        let red = gfx::Color::rgb(255, 0, 0);
        let red_caret_rect = artifact.items.iter().find_map(|item| match &item.op {
            compositor_paint::PaintOp::DrawRect { rect, flags }
                if flags.color == red
                    && rect.width > 0.0
                    && rect.width <= 2.0
                    && rect.height > 4.0 =>
            {
                Some(*rect)
            }
            _ => None,
        });
        let input_box = page.view.element_box(p_id).expect("input box").border_box;
        let holder_box = page.dom.read(|cx| {
            let p = cx.node_by_id(p_id).unwrap();
            let holder = cx.placeholder_element(p).expect("placeholder element");
            page.view
                .element_box(cx.node_id(holder))
                .expect("placeholder box")
                .border_box
        });
        let caret = red_caret_rect
            .expect("placeholder caret must be drawn with the input's red caret-color");
        assert!(
            caret.y >= input_box.y
                && caret.y + caret.height <= input_box.y + input_box.height + 1.0,
            "placeholder caret {caret:?} must sit inside visible input box {input_box:?}"
        );
        assert!(
            (caret.y - holder_box.y).abs() <= 4.0,
            "placeholder caret {caret:?} must align vertically with placeholder {holder_box:?}"
        );

        // `<input type=email>` and `<input type=number>` also paint carets when focused.
        for (label, id) in [("email", e_id), ("number", n_id)] {
            page.dom.mutate(|cx| {
                let doc = document.get(cx.gc);
                let node = cx.node_by_id(id).unwrap();
                cx.set_focused_element(doc, Some(node), false);
            });
            page.update(SIZE, 1.0);
            assert!(
                page.view.has_caret(),
                "focused <input type={label}> must paint a caret"
            );
        }
        let _ = p_id;
    }

    #[test]
    fn single_line_input_scrolls_inner_editor_and_hides_ellipsis_on_focus() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <input id=i style='width: 60px; font-size: 16px; text-overflow: ellipsis' \
                    value='abcdefghijklmnopqrstuvwxyz0123456789'>\
             </body>",
        );
        let document = page.view.document.clone();
        let input_id = page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let win = cx.create_window(doc);
            if cx.document_page(cx.window_document(win)).is_none() {
                let p = cx.create_page(None, false, false);
                cx.set_frame_document(cx.create_frame(Some(p)), cx.window_document(win));
            }
            cx.set_page_focused(win, true);
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            let input = cx.first_child(body).unwrap();
            cx.node_id(input)
        });

        // Unfocused: `text-overflow: ellipsis` inherited into inner editor, scroll_x == 0.
        page.update(SIZE, 1.0);
        let editor_id = page.dom.read(|cx| {
            let input = cx.node_by_id(input_id).unwrap();
            cx.node_id(cx.inner_editor(input).expect("UA inner editor"))
        });
        let unfocused_overflow = page.dom.read(|cx| {
            let editor = cx.node_by_id(editor_id).unwrap();
            cx.computed_style(editor, &page.token)
                .expect("editor style")
                .text_overflow
        });
        assert_eq!(unfocused_overflow, computed_style::TextOverflow::Ellipsis);
        assert_eq!(
            page.view
                .element_box(editor_id)
                .and_then(|b| b.block)
                .and_then(|b| b.scroll)
                .map(|s| s.x),
            Some(0.0)
        );
        let editor_scroll_w = page.view.scroll_size(editor_id).expect("scroll size").width;
        let editor_client_w = page
            .view
            .element_box(editor_id)
            .expect("editor box")
            .border_box
            .width;
        assert!(
            editor_scroll_w > editor_client_w,
            "long input text must overflow inner editor horizontally: {editor_scroll_w} vs {editor_client_w}"
        );

        // Focused: `text-overflow` flips to `clip`, and revealing offset at end scrolls right.
        page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let input = cx.node_by_id(input_id).unwrap();
            cx.set_focused_element(doc, Some(input), false);
        });
        page.update(SIZE, 1.0);
        let focused_overflow = page.dom.read(|cx| {
            let editor = cx.node_by_id(editor_id).unwrap();
            cx.computed_style(editor, &page.token)
                .expect("editor style")
                .text_overflow
        });
        assert_eq!(focused_overflow, computed_style::TextOverflow::Clip);

        let params = gfx::ScrollIntoViewParams {
            block: gfx::ScrollAlignment::Nearest,
            inline: gfx::ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: ScrollBehaviorOption::Instant,
        };
        let scrolled = page.dom.read(|cx| {
            let input = cx.node_by_id(input_id).unwrap();
            let len = u32::try_from(cx.text_control_display_value(input).utf16_len()).unwrap();
            let caret = control_caret(
                cx,
                &page.token,
                input,
                len,
                page.view.box_tree.as_ref().unwrap(),
                &mut page.text,
            )
            .expect("end caret");
            let rect = caret_rect(
                page.view.box_tree.as_ref().unwrap(),
                page.view.fragment.as_ref().unwrap(),
                caret,
            )
            .expect("end caret rect");
            let doc_of = |node: NodeId| {
                cx.node_by_id(node)
                    .map(|node| cx.node_id(cx.document_of(node)))
            };
            page.view
                .scroll_rect_into_view(caret.block, Some(rect), &doc_of, params);
            page.view
                .element_box(editor_id)
                .and_then(|b| b.block)
                .and_then(|b| b.scroll)
                .map(|s| s.x)
                .unwrap_or(0.0)
        });
        assert!(
            scrolled > 10.0,
            "revealing end caret must scroll inner editor right (got {scrolled})"
        );

        // Revealing offset 0 scrolls inner editor back to 0.
        let back_to_start = page.dom.read(|cx| {
            let input = cx.node_by_id(input_id).unwrap();
            let caret = control_caret(
                cx,
                &page.token,
                input,
                0,
                page.view.box_tree.as_ref().unwrap(),
                &mut page.text,
            )
            .expect("start caret");
            let rect = caret_rect(
                page.view.box_tree.as_ref().unwrap(),
                page.view.fragment.as_ref().unwrap(),
                caret,
            )
            .expect("start caret rect");
            let doc_of = |node: NodeId| {
                cx.node_by_id(node)
                    .map(|node| cx.node_id(cx.document_of(node)))
            };
            page.view
                .scroll_rect_into_view(caret.block, Some(rect), &doc_of, params);
            page.view
                .element_box(editor_id)
                .and_then(|b| b.block)
                .and_then(|b| b.scroll)
                .map(|s| s.x)
                .unwrap_or(-1.0)
        });
        assert_eq!(back_to_start, 0.0);
    }

    #[test]
    fn text_fragment_offset_for_x_handles_ascii_surrogates_and_rtl() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0; font-size: 16px'>\
             <div id=ltr>abcd</div>\
             <div id=sur>a\u{1F600}b</div>\
             <div id=rtl dir=rtl>\u{05D0}\u{05D1}\u{05D2}</div>\
             </body>",
        );
        page.update(SIZE, 1.0);
        let root = page.view.fragment.as_ref().expect("fragment");
        let box_tree = page.view.box_tree.as_ref().expect("box tree");
        let (ltr_id, sur_id, rtl_id) = page.dom.read(|cx| {
            let doc = page.view.document.get(cx.gc);
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            let ltr = cx.first_child(body).unwrap();
            let sur = cx.next_sibling(ltr).unwrap();
            let rtl = cx.next_sibling(sur).unwrap();
            (cx.node_id(ltr), cx.node_id(sur), cx.node_id(rtl))
        });

        // LTR ASCII: left edge -> 0, right edge -> 4, cluster midpoints round cleanly.
        let ltr_run = &box_tree.fragment_of(root, ltr_id).unwrap().lines[0].runs[0];
        assert_eq!(
            ltr_run.offset_for_x(ltr_run.x - 5.0),
            Some((0, gfx::CaretAffinity::Downstream))
        );
        assert_eq!(
            ltr_run.offset_for_x(ltr_run.x + ltr_run.advance + 5.0),
            Some((4, gfx::CaretAffinity::Upstream))
        );
        let (x1, _) = ltr_run.x_range(1, 1);
        let (x2, _) = ltr_run.x_range(2, 2);
        assert_eq!(ltr_run.offset_for_x(x1 + (x2 - x1) * 0.2).unwrap().0, 1);
        assert_eq!(ltr_run.offset_for_x(x1 + (x2 - x1) * 0.8).unwrap().0, 2);

        // Surrogate-pair emoji (UTF-16 offsets: 'a'=0..1, emoji=1..3, 'b'=3..4):
        // sweeping across the run must never produce the lone-surrogate offset 2.
        let sur_frag = box_tree.fragment_of(root, sur_id).unwrap();
        let sur_line = &sur_frag.lines[0];
        for step in 0..=40 {
            let x = sur_line.rect.x + (step as f32 / 40.0) * sur_line.rect.width;
            for run in &sur_line.runs {
                if x >= run.x && x <= run.x + run.advance {
                    let (offset, _) = run.offset_for_x(x).unwrap();
                    assert_ne!(
                        offset, 2,
                        "offset_for_x must never split a UTF-16 surrogate pair"
                    );
                }
            }
        }

        // RTL Hebrew ("\u{05D0}\u{05D1}\u{05D2}"): visual left edge is logical end (3),
        // visual right edge is logical start (0).
        let rtl_run = &box_tree.fragment_of(root, rtl_id).unwrap().lines[0].runs[0];
        assert_eq!(
            rtl_run.offset_for_x(rtl_run.x - 5.0),
            Some((3, gfx::CaretAffinity::Upstream))
        );
        assert_eq!(
            rtl_run.offset_for_x(rtl_run.x + rtl_run.advance + 5.0),
            Some((0, gfx::CaretAffinity::Downstream))
        );
    }

    #[test]
    fn textarea_wrapped_visual_lines_vertical_move_and_upstream_caret_paint() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <textarea id=ta style='width: 75px; height: 90px; font-size: 16px; padding: 0; border: 0'>\
             hello world foo bar\n\
             </textarea>\
             </body>",
        );
        let document = page.view.document.clone();
        let ta_id = page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let win = cx.create_window(doc);
            if cx.document_page(cx.window_document(win)).is_none() {
                let p = cx.create_page(None, false, false);
                cx.set_frame_document(cx.create_frame(Some(p)), cx.window_document(win));
            }
            cx.set_page_focused(win, true);
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            let ta = cx.first_child(body).unwrap();
            cx.set_focused_element(doc, Some(ta), false);
            cx.node_id(ta)
        });
        page.update(SIZE, 1.0);

        let (editor_id, text_id, text_len) = page.dom.read(|cx| {
            let ta = cx.node_by_id(ta_id).unwrap();
            let ed = cx.inner_editor(ta).unwrap();
            let txt = cx.inner_editor_text(ta).unwrap();
            let len = u32::try_from(cx.text_control_display_value(ta).utf16_len()).unwrap();
            (cx.node_id(ed), cx.node_id(txt), len)
        });
        let root = page.view.fragment.as_ref().unwrap();
        let box_tree = page.view.box_tree.as_ref().unwrap();
        let editor_frag = box_tree.fragment_of(root, editor_id).unwrap();
        assert!(
            editor_frag.lines.len() >= 3,
            "narrow textarea must soft-wrap into >= 3 visual lines (plus trailing empty line), got {}",
            editor_frag.lines.len()
        );

        // Visual bounds of line 0 vs line 1 split at the soft-wrap offset.
        let (l0_start, l0_end) = layout::text_control_visual_line_bounds(
            editor_frag,
            text_id,
            text_len,
            0,
            gfx::CaretAffinity::Downstream,
        )
        .expect("line 0 bounds");
        assert_eq!(l0_start, 0);
        assert!(l0_end > 0 && l0_end < text_len);
        let (l1_start, l1_end) = layout::text_control_visual_line_bounds(
            editor_frag,
            text_id,
            text_len,
            l0_end,
            gfx::CaretAffinity::Downstream,
        )
        .expect("line 1 bounds");
        assert_eq!(l1_start, l0_end);
        assert!(l1_end > l1_start);

        // At the soft-wrap boundary `l0_end`, Upstream caret paints on line 0 while
        // Downstream caret paints on line 1 (strictly lower Y).
        let up_rect = paint::caret_rect(
            editor_frag,
            paint::CaretPosition::Text {
                text: text_id,
                offset: l0_end,
                affinity: gfx::CaretAffinity::Upstream,
            },
        )
        .expect("upstream caret rect");
        let down_rect = paint::caret_rect(
            editor_frag,
            paint::CaretPosition::Text {
                text: text_id,
                offset: l0_end,
                affinity: gfx::CaretAffinity::Downstream,
            },
        )
        .expect("downstream caret rect");
        assert!(
            down_rect.y > up_rect.y + 4.0,
            "Downstream caret {down_rect:?} must paint on the next line below Upstream caret {up_rect:?}"
        );

        // Vertical navigation down from line 0 lands inside line 1 and returns preferred_x,
        // and moving back up lands back on line 0.
        let (o1, a1, px) = layout::text_control_move_vertical(
            editor_frag,
            text_id,
            text_len,
            2,
            gfx::CaretAffinity::Downstream,
            None,
            1,
        )
        .expect("move down to line 1");
        assert!(
            o1 >= l1_start && o1 <= l1_end,
            "o1={o1} not in {l1_start}..={l1_end}"
        );
        assert!(px > 0.0);
        let (o0, _, _) = layout::text_control_move_vertical(
            editor_frag,
            text_id,
            text_len,
            o1,
            a1,
            Some(px),
            -1,
        )
        .expect("move back up to line 0");
        assert!(
            o0 <= l0_end,
            "o0={o0} should return to line 0 (<= {l0_end})"
        );

        // Clicking above line 0 clamps to 0; clicking below the last line clamps to text_len.
        assert_eq!(
            layout::text_control_offset_for_local_point(
                editor_frag,
                text_id,
                text_len,
                PointF::new(20.0, -5.0),
                false,
            ),
            (0, gfx::CaretAffinity::Downstream)
        );
        assert_eq!(
            layout::text_control_offset_for_local_point(
                editor_frag,
                text_id,
                text_len,
                PointF::new(20.0, 500.0),
                false,
            ),
            (text_len, gfx::CaretAffinity::Upstream)
        );

        // Hard newlines with a short middle line: preferred_x survives moving
        // across the short line from col 5 on line 0 -> end of line 1 -> col 5 on line 2.
        page.dom.mutate(|cx| {
            let ta = cx.node_by_id(ta_id).unwrap();
            cx.set_textarea_value(ta, "abcdef\nx\nabcdef");
        });
        page.update(SIZE, 1.0);
        let root = page.view.fragment.as_ref().unwrap();
        let box_tree = page.view.box_tree.as_ref().unwrap();
        let editor_frag = box_tree.fragment_of(root, editor_id).unwrap();
        let (s1, sa1, saved_x) = layout::text_control_move_vertical(
            editor_frag,
            text_id,
            15,
            5,
            gfx::CaretAffinity::Downstream,
            None,
            1,
        )
        .expect("down to short line");
        assert_eq!(s1, 8, "short middle line 'x' ends at offset 8");
        let (s2, _, _) =
            layout::text_control_move_vertical(editor_frag, text_id, 15, s1, sa1, Some(saved_x), 1)
                .expect("down past short line");
        assert!(
            s2 >= 13,
            "preferred_x must restore column ~5 on line 2 (offset >= 13), got {s2}"
        );
    }

    #[test]
    fn composition_underline_and_text_input_state() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <input id=t value='ab' style='margin: 10px'>\
             <input id=pw type=password value='sec'>\
             <input id=ro readonly value='lock'>\
             <textarea id=ta>hi</textarea>\
             </body>",
        );
        let document = page.view.document.clone();
        let (t_id, pw_id, ro_id, ta_id) = page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let win = cx.create_window(doc);
            if cx.document_page(cx.window_document(win)).is_none() {
                let p = cx.create_page(None, false, false);
                cx.set_frame_document(cx.create_frame(Some(p)), cx.window_document(win));
            }
            cx.set_page_focused(win, true);
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            let t = cx.first_child(body).unwrap();
            let pw = cx.next_sibling(t).unwrap();
            let ro = cx.next_sibling(pw).unwrap();
            let ta = cx.next_sibling(ro).unwrap();
            (
                cx.node_id(t),
                cx.node_id(pw),
                cx.node_id(ro),
                cx.node_id(ta),
            )
        });

        // Unfocused: not editable, IME disabled, no caret rect.
        page.update(SIZE, 1.0);
        let state = page
            .dom
            .read(|cx| page.view.text_input_state(cx, &page.token, &mut page.text));
        assert_eq!(state, protocol::renderer::TextInputState::default());

        // Focus `<input id=t>`: editable, IME enabled, caret rect sits inside input box.
        page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let t = cx.node_by_id(t_id).unwrap();
            cx.set_focused_element(doc, Some(t), false);
            cx.set_editable_selection_range(t, 2, 2, dom::SelectionDirection::None);
        });
        page.update(SIZE, 1.0);
        let state = page
            .dom
            .read(|cx| page.view.text_input_state(cx, &page.token, &mut page.text));
        assert!(state.editable);
        assert!(state.ime_enabled);
        let caret_rect = state.caret_rect.expect("focused text input caret rect");
        let input_box = page.view.element_box(t_id).expect("input box").border_box;
        assert!(
            caret_rect.x >= input_box.x
                && caret_rect.x <= input_box.x + input_box.width
                && caret_rect.y >= input_box.y
                && caret_rect.y + caret_rect.height <= input_box.y + input_box.height + 2.0,
            "caret rect {caret_rect:?} must fall inside input box {input_box:?}"
        );

        // Active IME composition draws both a 1 CSS px solid underline covering the
        // preedit span and a 2 CSS px thick underline covering the active clause.
        let text_decorations = |page: &Page| -> Vec<RectF> {
            page.view
                .paint_controller
                .last_artifact()
                .expect("painted")
                .items
                .iter()
                .filter(|item| item.kind == paint::DisplayItemKind::TextDecoration)
                .filter_map(|item| match &item.op {
                    compositor_paint::PaintOp::DrawRect { rect, .. } => Some(*rect),
                    _ => None,
                })
                .collect()
        };
        assert!(
            text_decorations(&page).is_empty(),
            "no composition underline before composing"
        );
        page.dom.mutate(|cx| {
            let t = cx.node_by_id(t_id).unwrap();
            let _ = cx.update_composition_text(t, "hello", Some((0, 2)));
        });
        page.update(SIZE, 1.0);
        let decos = text_decorations(&page);
        let thin = decos
            .iter()
            .find(|r| (r.height - 1.0).abs() < 0.1 && r.width > 4.0)
            .copied()
            .expect("1px composition underline");
        let thick = decos
            .iter()
            .find(|r| (r.height - 2.0).abs() < 0.1 && r.width > 1.0)
            .copied()
            .expect("2px active clause underline");
        assert!(
            thick.width < thin.width,
            "active clause underline {thick:?} must be narrower than full preedit {thin:?}"
        );

        // Committing removes both underlines.
        page.dom.mutate(|cx| {
            let t = cx.node_by_id(t_id).unwrap();
            assert!(cx.commit_composition(t, "world"));
        });
        page.update(SIZE, 1.0);
        assert!(
            text_decorations(&page).is_empty(),
            "composition underline must clear after commit"
        );

        // `<input type=password>`: editable is true, but IME is disabled.
        page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let pw = cx.node_by_id(pw_id).unwrap();
            cx.set_focused_element(doc, Some(pw), false);
        });
        page.update(SIZE, 1.0);
        let pw_state = page
            .dom
            .read(|cx| page.view.text_input_state(cx, &page.token, &mut page.text));
        assert!(pw_state.editable);
        assert!(!pw_state.ime_enabled);
        assert!(pw_state.caret_rect.is_some());

        // `<input readonly>`: not editable, IME disabled.
        page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let ro = cx.node_by_id(ro_id).unwrap();
            cx.set_focused_element(doc, Some(ro), false);
        });
        page.update(SIZE, 1.0);
        let ro_state = page
            .dom
            .read(|cx| page.view.text_input_state(cx, &page.token, &mut page.text));
        assert!(!ro_state.editable);
        assert!(!ro_state.ime_enabled);
        assert_eq!(ro_state.caret_rect, None);

        // `<textarea>`: editable, IME enabled, caret rect present.
        page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let ta = cx.node_by_id(ta_id).unwrap();
            cx.set_focused_element(doc, Some(ta), false);
        });
        page.update(SIZE, 1.0);
        let ta_state = page
            .dom
            .read(|cx| page.view.text_input_state(cx, &page.token, &mut page.text));
        assert!(ta_state.editable);
        assert!(ta_state.ime_enabled);
        assert!(ta_state.caret_rect.is_some());
    }

    /// Calling `elements_at()` directly on an in-process child `FrameView`
    /// populates `child.pre`. When the child DOM subsequently mutates and the
    /// parent's `update_style_and_layout` lays out the child and clears
    /// `child.needs_pre_paint`, `child.pre` must also be cleared so subsequent
    /// `elements_at()` calls rebuild against the new fragment tree instead of
    /// returning stale pre-mutation hits.
    #[test]
    fn child_frame_elements_at_invalidates_pre_paint_cache_after_mutation() {
        let (mut page, child_doc) = page_with_child(
            "<!doctype html><body style='margin: 0'>\
             <div id=under style='position: fixed; left: 0; top: 0; width: 100px; height: 50px'></div>\
             <div id=cover style='position: fixed; left: 0; top: 0; width: 100px; height: 50px'></div>\
             </body>",
        );
        let (under_id, cover_id) = page.dom.read(|cx| {
            let doc = cx.node_by_id(child_doc).unwrap();
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            let under = cx.first_child(body).unwrap();
            let cover = cx.next_sibling(under).unwrap();
            (cx.node_id(under), cx.node_id(cover))
        });

        // Populate child's standalone `pre` cache via `elements_at`.
        let initial = page
            .view
            .children
            .first_mut()
            .expect("child view")
            .elements_at(PointF::new(20.0, 20.0));
        assert_eq!(initial.first().copied(), Some(cover_id));

        // Hide `#cover` in the child document and run the parent's layout update
        // (which clears `child.needs_pre_paint` after propagating to parent).
        page.dom.mutate(|cx| {
            let cover = cx.node_by_id(cover_id).unwrap();
            cx.set_attribute(
                cover,
                "style",
                "display: none; position: fixed; left: 0; top: 0; width: 100px; height: 50px",
            );
        });
        page.update(SIZE, 1.0);

        // `elements_at` must rebuild `child.pre` and hit `#under`, NOT `#cover`.
        let after = page
            .view
            .children
            .first_mut()
            .expect("child view")
            .elements_at(PointF::new(20.0, 20.0));
        assert_eq!(
            after.first().copied(),
            Some(under_id),
            "stale child FrameView::pre cache must not return removed/hidden #cover: {after:?}"
        );
    }

    #[test]
    fn contenteditable_text_input_state_and_child_iframe_caret_and_composition() {
        let (mut page, child_doc_id) = page_with_child(
            "<!doctype html><body style='margin: 0; font: 20px/1 Ahem'>\
             <div id=ce contenteditable style='margin: 4px; white-space: nowrap'>hello</div>\
             <input id=inp value='ab' style='margin: 4px'>\
             </body>",
        );
        let root_doc = page.view.document.clone();
        let (ce_id, ce_text_id, inp_id) = page.dom.mutate(|cx| {
            let rdoc = root_doc.get(cx.gc);
            let cdoc = cx.node_by_id(child_doc_id).unwrap();
            let rbody = cx.last_child(cx.last_child(rdoc).unwrap()).unwrap();
            let iframe = cx.first_child(rbody).unwrap();
            let win = cx.create_window(rdoc);
            let p = cx.create_page(None, false, false);
            let top_frame = cx.create_frame(Some(p));
            cx.set_frame_document(top_frame, rdoc);
            let _ = cx.create_window(cdoc);
            let child_frame = cx.create_child_frame(iframe);
            cx.set_frame_document(child_frame, cdoc);
            cx.set_page_focused(win, true);
            let body = cx.last_child(cx.last_child(cdoc).unwrap()).unwrap();
            let ce = cx.first_child(body).unwrap();
            let ce_text = cx.first_child(ce).unwrap();
            let inp = cx.next_sibling(ce).unwrap();
            // `page_with_child` ran one layout pass before `cdoc` had a window,
            // draining the scheduled UA shadow tree creation queue.
            cx.ensure_shadow_tree(inp);
            (cx.node_id(ce), cx.node_id(ce_text), cx.node_id(inp))
        });

        // Focus `contenteditable` inside the same-process child iframe.
        page.dom.mutate(|cx| {
            let rdoc = root_doc.get(cx.gc);
            let cdoc = cx.node_by_id(child_doc_id).unwrap();
            let ce = cx.node_by_id(ce_id).unwrap();
            let ce_text = cx.node_by_id(ce_text_id).unwrap();
            cx.set_focused_frame(rdoc, cdoc);
            cx.set_focused_element(cdoc, Some(ce), false);
            let sel = cx.document_selection(cdoc);
            let r = cx.create_range((ce_text, 2), (ce_text, 2));
            cx.set_selection(sel, Some(r), false);
        });
        page.update(SIZE, 1.0);
        assert!(
            page.view.has_caret(),
            "local root must hold and blink caret from focused same-process child iframe contenteditable"
        );
        let flags = page.dom.read(|cx| page.view.text_input_flags(cx));
        assert_eq!(flags, (true, true));
        let state = page
            .dom
            .read(|cx| page.view.text_input_state(cx, &page.token, &mut page.text));
        assert!(state.editable);
        assert!(state.ime_enabled);
        let collapsed_rect = state
            .caret_rect
            .expect("contenteditable in child iframe must report caret_rect");
        assert!(collapsed_rect.height >= 16.0);

        // Active IME composition on `contenteditable` inside child iframe lifts its
        // thin + thick underline up to the local root.
        page.dom.mutate(|cx| {
            let cdoc = cx.node_by_id(child_doc_id).unwrap();
            let ce = cx.node_by_id(ce_id).unwrap();
            let ce_text = cx.node_by_id(ce_text_id).unwrap();
            cx.set_dom_composition(cdoc, ce, ce_text, None, 1, 4, Some((1, 3)), false);
        });
        page.update(SIZE, 1.0);
        assert_eq!(
            page.view.composition,
            Some((
                ce_text_id,
                paint::CompositionUnderline {
                    range: 1..4,
                    thick: Some(2..4),
                },
            )),
            "child iframe contenteditable IME composition underline must lift to local root"
        );
        page.dom.mutate(|cx| {
            let cdoc = cx.node_by_id(child_doc_id).unwrap();
            cx.clear_dom_composition(cdoc);
        });
        page.update(SIZE, 1.0);
        assert!(page.view.composition.is_none());

        // Non-collapsed selection inside contenteditable still reports focus caret_rect for IME.
        page.dom.mutate(|cx| {
            let cdoc = cx.node_by_id(child_doc_id).unwrap();
            let ce_text = cx.node_by_id(ce_text_id).unwrap();
            let sel = cx.document_selection(cdoc);
            let r = cx.create_range((ce_text, 1), (ce_text, 4));
            cx.set_selection(sel, Some(r), false);
        });
        page.update(SIZE, 1.0);
        assert!(
            !page.view.has_caret(),
            "non-collapsed contenteditable selection must not paint a caret"
        );
        let non_collapsed_state = page
            .dom
            .read(|cx| page.view.text_input_state(cx, &page.token, &mut page.text));
        assert!(non_collapsed_state.editable);
        assert!(non_collapsed_state.ime_enabled);
        let focus_rect = non_collapsed_state
            .caret_rect
            .expect("non-collapsed contenteditable must still report focus caret_rect");
        assert!(
            focus_rect.x > collapsed_rect.x,
            "focus caret at offset 4 ({focus_rect:?}) must be right of offset 2 ({collapsed_rect:?})"
        );

        // Focus `<input>` in child iframe: caret, selection, and IME composition underline all lift to local root.
        page.dom.mutate(|cx| {
            let cdoc = cx.node_by_id(child_doc_id).unwrap();
            let inp = cx.node_by_id(inp_id).unwrap();
            cx.set_focused_element(cdoc, Some(inp), false);
            cx.set_editable_selection_range(inp, 1, 1, dom::SelectionDirection::None);
        });
        page.update(SIZE, 1.0);
        assert!(
            page.view.has_caret(),
            "child iframe `<input>` collapsed caret must lift to local root"
        );

        page.dom.mutate(|cx| {
            let inp = cx.node_by_id(inp_id).unwrap();
            let _ = cx.update_composition_text(inp, "hi", Some((0, 1)));
        });
        page.update(SIZE, 1.0);
        assert!(
            page.view.composition.is_some(),
            "child iframe `<input>` IME composition underline must lift to local root"
        );

        // Moving focus back to unfocused root clears child iframe caret & composition cleanly.
        page.dom.mutate(|cx| {
            let rdoc = root_doc.get(cx.gc);
            let inp = cx.node_by_id(inp_id).unwrap();
            let _ = cx.commit_composition(inp, "hi");
            cx.set_focused_frame(rdoc, rdoc);
        });
        page.update(SIZE, 1.0);
        assert!(!page.view.has_caret());
        assert!(page.view.composition.is_none());
    }

    /// 140-byte lossless 2-frame 4x2 animated WebP: frame 0 red, frame 1 blue,
    /// 100 ms per frame, `loop_count = 0` (patched to infinite below for tests).
    #[rustfmt::skip]
    const ANIM_WEBP_RED_BLUE_INF: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x84, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x58,
        0x0a, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00, 0x41, 0x4e,
        0x49, 0x4d, 0x06, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x41, 0x4e, 0x4d, 0x46,
        0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x64, 0x00, 0x00, 0x02, 0x56, 0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x03, 0x40, 0x00,
        0x00, 0x07, 0x10, 0xfd, 0x8f, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00, 0x41, 0x4e, 0x4d, 0x46,
        0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x64, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x03, 0x40, 0x00,
        0x00, 0x07, 0x10, 0xd1, 0xff, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00,
    ];

    fn painted_frame_indices(page: &Page, image_id: u64) -> Vec<u32> {
        use compositor_paint::{PaintOp, PaintShader, ShaderImage};
        let artifact = page.view.paint_controller.last_artifact().expect("painted");
        artifact
            .items
            .iter()
            .filter_map(|item| match &item.op {
                PaintOp::DrawImage { image, .. } if image.id == image_id => Some(image.frame_index),
                PaintOp::DrawRect { flags, .. } | PaintOp::DrawRRect { flags, .. } => {
                    match flags.shader.as_deref() {
                        Some(PaintShader::Tiled(tiled)) => match &tiled.image {
                            ShaderImage::Image(image) if image.id == image_id => {
                                Some(image.frame_index)
                            }
                            _ => None,
                        },
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect()
    }

    fn load_animated_webp(page: &mut Page, url: &str) -> u64 {
        let data = gfx::ImageData::new(ANIM_WEBP_RED_BLUE_INF.to_vec());
        let id = data.id;
        let image = dom::Image::Raster(data, gfx::Size::new(4, 2));
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let win = cx.create_window(doc);
            if cx.document_page(cx.window_document(win)).is_none() {
                let p = cx.create_page(None, false, false);
                cx.set_frame_document(cx.create_frame(Some(p)), cx.window_document(win));
            }
            let updates = cx.take_image_updates();
            for el in updates {
                let selected = cx.image_src(el);
                cx.run_image_update(el, selected);
            }
            cx.image_fetched(url, Some(image), true);
        });
        page.view.images_changed();
        id
    }

    /// An `<img>` and a CSS `background-image` referencing the same animated
    /// URL share one timeline per local root, advance frames via paint-only
    /// invalidation with zero layout/pre-paint, and sync the active frame into
    /// `dom::Cx::image_for_canvas`.
    #[test]
    fn animated_img_and_background_share_timeline_and_advance_with_zero_layout() {
        let mut page = Page::new(
            "<!doctype html><style>.bg { width: 20px; height: 10px; background-image: url(anim.webp); }</style>\
             <body style='margin:0'><img id=i src='anim.webp' width=20 height=10><div class=bg></div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        // First update collects background URL + runs `<img>` fetch.
        page.update(SIZE, 1.0);
        let image_id = load_animated_webp(&mut page, "https://example.test/anim.webp");
        page.update(SIZE, 1.0);

        assert_eq!(page.view.active_animated_images(), 1);
        assert_eq!(page.view.animated_image_frame(image_id), 0);
        assert_eq!(painted_frame_indices(&page, image_id), vec![0, 0]);

        let frag_before = Arc::clone(page.view.fragment.as_ref().expect("laid out"));
        let pre_paints_before = page.view.pre_paints();

        let due = page
            .view
            .next_animated_image_due()
            .expect("animated image scheduled");
        let (changed, next_due) = page.view.advance_animated_images(&page.dom, due);
        assert!(changed);
        // Paint backpressure: no timer is re-armed until the advanced frame paints.
        assert!(next_due.is_none());
        assert_eq!(page.view.animated_image_frame(image_id), 1);

        // `canvas.drawImage` / `createImageBitmap` source immediately sees frame 1.
        let canvas_frame = page.dom.read(|cx| {
            let doc = document.get(cx.gc);
            let img = cx.element_by_id(doc, "i").unwrap();
            match cx.image_for_canvas(img) {
                dom::ImageForCanvas::Image { data, .. } => data.frame_index,
                _ => panic!("expected available raster image"),
            }
        });
        assert_eq!(canvas_frame, 1);

        // Next lifecycle update repaints both items to frame 1 with ZERO layout and ZERO pre-paint,
        // and re-arms the next transition deadline.
        page.update(SIZE, 1.0);
        assert_eq!(painted_frame_indices(&page, image_id), vec![1, 1]);
        assert!(page.view.next_animated_image_due().is_some());
        assert!(Arc::ptr_eq(
            &frag_before,
            page.view.fragment.as_ref().expect("laid out")
        ));
        assert_eq!(page.view.pre_paints(), pre_paints_before);
    }

    /// An animated border image plays, all its pieces tiled (its record in a
    /// shader) or not.
    #[test]
    fn an_animated_border_image_plays() {
        for repeat in ["stretch", "round"] {
            // No corners: the top and the bottom have no width.
            let mut page = Page::new(&format!(
                "<!doctype html><body style='margin:0'><div style='width: 20px; height: 20px; \
                   border-image: url(anim.webp) 0 1 / 0 5px {repeat}'></div>"
            ));
            let document = page.view.document.clone();
            page.dom.mutate(|cx| {
                cx.set_document_url(document.get(cx.gc), "https://example.test/");
            });
            page.update(SIZE, 1.0);
            let image_id = load_animated_webp(&mut page, "https://example.test/anim.webp");
            page.update(SIZE, 1.0);
            let artifact = page.view.paint_controller.last_artifact().expect("painted");
            assert_eq!(artifact.items.len(), 2, "{repeat}");
            assert_eq!(page.view.active_animated_images(), 1, "{repeat}");
            let due = page.view.next_animated_image_due().expect("it plays");
            assert!(page.view.advance_animated_images(&page.dom, due).0);
            assert_eq!(page.view.animated_image_frame(image_id), 1);
            page.update(SIZE, 1.0);
            assert!(page.view.next_animated_image_due().is_some(), "{repeat}");
        }
    }

    /// Where the parts that move of the page's progress bars are, in paint
    /// order.
    fn moving_parts(page: &Page) -> Vec<f32> {
        let artifact = page.view.paint_controller.last_artifact().expect("painted");
        let accent = gfx::Color::rgb(0x00, 0x75, 0xFF);
        artifact
            .items
            .iter()
            .filter_map(|item| match &item.op {
                compositor_paint::PaintOp::DrawRRect { rrect, flags }
                    if item.kind == paint::DisplayItemKind::AnimatedProgressBar
                        && flags.color == accent =>
                {
                    Some(rrect.rect.x)
                }
                _ => None,
            })
            .collect()
    }

    /// A progress bar whose position isn't known moves eight times a second,
    /// from where it began again after 2.5 seconds, painted again alone;
    /// one that begins later has its own time. It stops as it has a value.
    #[test]
    fn progress_bars_without_a_position_move() {
        const TICK: std::time::Duration = std::time::Duration::from_millis(125);
        let mut page = Page::new(
            "<!doctype html><body style='margin:0'>\
             <style>progress { display: block; width: 100px }</style>\
             <progress id=a></progress><progress id=b value=1></progress>",
        );
        assert!(page.view.next_progress_bar_due().is_none());
        page.update(SIZE, 1.0);
        assert_eq!(moving_parts(&page), [0.0]);
        let due = page.view.next_progress_bar_due().expect("it moves");
        assert!(!page.view.advance_progress_bars(due - TICK / 2));
        assert_eq!(page.view.next_progress_bar_due(), Some(due));
        let pre_paints = page.view.pre_paints();
        // Of the 80 it can go, in ten steps; two late, a step missed.
        let mut at = due;
        for (ticks, x) in [
            (1, 8.0),
            (1, 16.0),
            (2, 32.0),
            (6, 80.0),
            (3, 56.0),
            (7, 0.0),
        ] {
            at += TICK * (ticks - 1);
            assert!(page.view.advance_progress_bars(at));
            page.update(SIZE, 1.0);
            assert_eq!(moving_parts(&page), [x]);
            at += TICK;
            assert_eq!(page.view.next_progress_bar_due(), Some(at));
        }
        assert_eq!(page.view.pre_paints(), pre_paints, "only painted");
        // Another begins, at its own start.
        let document = page.view.document.clone();
        let set = |page: &mut Page, id: &str, value: Option<&str>| {
            page.dom.mutate(|cx| {
                let bar = cx.element_by_id(document.get(cx.gc), id).expect("a bar");
                match value {
                    Some(value) => cx.set_attribute(bar, "value", value),
                    None => {
                        cx.remove_attribute(bar, "value");
                    }
                }
            });
        };
        set(&mut page, "b", None);
        page.update(SIZE, 1.0);
        assert_eq!(moving_parts(&page), [0.0, 0.0]);
        assert!(page.view.advance_progress_bars(at));
        page.update(SIZE, 1.0);
        assert_eq!(moving_parts(&page)[0], 8.0);
        for id in ["a", "b"] {
            set(&mut page, id, Some("1"));
        }
        page.update(SIZE, 1.0);
        assert!(moving_parts(&page).is_empty());
        assert!(page.view.next_progress_bar_due().is_none());
    }

    /// One out of the viewport, or of a page that isn't shown, asks for no
    /// time, and is where its time has it once it is seen again.
    #[test]
    fn progress_bars_move_while_they_are_seen() {
        const TICK: std::time::Duration = std::time::Duration::from_millis(125);
        let mut page = Page::new(
            "<!doctype html><body style='margin:0'><div style='height:1500px'></div>\
             <progress id=a style='width: 100px'></progress>",
        );
        let scroll_by = |page: &mut Page, y| {
            page.view.apply_compositor_scroll(&CompositorScrollDelta {
                document: page.view.document_id(),
                viewport: PointF::new(0.0, y),
                containers: Vec::new(),
                scrollend_targets: Vec::new(),
            });
            page.update(SIZE, 1.0);
        };
        page.update(SIZE, 1.0);
        assert_eq!(moving_parts(&page), [0.0], "painted, out of the viewport");
        assert!(page.view.next_progress_bar_due().is_none());
        scroll_by(&mut page, 1480.0);
        let due = page.view.next_progress_bar_due().expect("it is seen");
        let _ = page.view.set_visible(false, due);
        assert!(page.view.next_progress_bar_due().is_none());
        assert!(!page.view.advance_progress_bars(due));
        let _ = page.view.set_visible(true, due);
        assert_eq!(page.view.next_progress_bar_due(), Some(due));
        assert!(page.view.advance_progress_bars(due + TICK * 4));
        page.update(SIZE, 1.0);
        assert_eq!(moving_parts(&page), [40.0]);
        scroll_by(&mut page, -1480.0);
        assert!(page.view.next_progress_bar_due().is_none());
        assert!(!page.view.advance_progress_bars(due + TICK * 5));
    }

    /// An animated image in a mask plays: alone, in one of its layers, and
    /// clipped to the text.
    #[test]
    fn an_animated_mask_plays() {
        for mask in [
            "mask: url(anim.webp)",
            "mask: linear-gradient(red, blue), url(anim.webp)",
            "mask: url(anim.webp), linear-gradient(red, blue); mask-composite: exclude",
            "mask-image: url(anim.webp); -webkit-mask-clip: text",
            "mask-image: url(anim.webp), linear-gradient(red, blue); -webkit-mask-clip: text",
        ] {
            let mut page = Page::new(&format!(
                "<!doctype html><body style='margin:0'><div style='width: 20px; height: 20px; \
                   background: green; {mask}'>text</div>"
            ));
            let document = page.view.document.clone();
            page.dom.mutate(|cx| {
                cx.set_document_url(document.get(cx.gc), "https://example.test/");
            });
            page.update(SIZE, 1.0);
            let fetches = page.dom.take_image_fetches();
            let [fetch] = &fetches[..] else {
                panic!("{mask}: {fetches:?}")
            };
            let data = gfx::ImageData::new(ANIM_WEBP_RED_BLUE_INF.to_vec());
            let image_id = data.id;
            page.dom.mutate(|cx| {
                let image = dom::Image::Raster(data, gfx::Size::new(4, 2));
                cx.image_fetched_for(&fetch.key, Some(image), true);
            });
            page.view.images_changed();
            page.update(SIZE, 1.0);
            assert_eq!(page.view.active_animated_images(), 1, "{mask}");
            let due = page.view.next_animated_image_due().expect("it plays");
            assert!(page.view.advance_animated_images(&page.dom, due).0);
            assert_eq!(page.view.animated_image_frame(image_id), 1);
            page.update(SIZE, 1.0);
            assert!(page.view.next_animated_image_due().is_some(), "{mask}");
        }
    }

    /// An animated image below the viewport (even while inside `cull_rect`'s
    /// 4000 px expansion) schedules no timers until scrolled into view, pauses
    /// at its current frame when scrolled back out, and resumes from that
    /// paused frame on scroll-in.
    #[test]
    fn offscreen_animated_image_throttles_until_scrolled_into_view() {
        let mut page = Page::new(
            "<!doctype html><body style='margin:0'>\
             <div style='height:1500px'></div>\
             <img id=i src='anim.webp' width=20 height=20>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        let image_id = load_animated_webp(&mut page, "https://example.test/anim.webp");
        page.update(SIZE, 1.0);

        // At scroll y=0 in a 200x100 viewport, y=1500 is inside cull_rect (4000 px)
        // yet outside the visible viewport -> must be throttled!
        assert_eq!(painted_frame_indices(&page, image_id), vec![0]);
        assert_eq!(page.view.active_animated_images(), 0);
        assert!(page.view.next_animated_image_due().is_none());

        // Scroll viewport down to y=1480 via compositor scroll delta (fast path, no repaint!).
        page.view.apply_compositor_scroll(&CompositorScrollDelta {
            document: page.view.document_id(),
            viewport: PointF::new(0.0, 1480.0),
            containers: Vec::new(),
            scrollend_targets: Vec::new(),
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.view.active_animated_images(), 1);
        let due = page
            .view
            .next_animated_image_due()
            .expect("scheduled once visible");
        let (changed, _) = page.view.advance_animated_images(&page.dom, due);
        assert!(changed);
        assert_eq!(page.view.animated_image_frame(image_id), 1);

        // Scroll back to y=0: pauses at frame 1 with zero timers.
        page.view.apply_compositor_scroll(&CompositorScrollDelta {
            document: page.view.document_id(),
            viewport: PointF::new(0.0, -1480.0),
            containers: Vec::new(),
            scrollend_targets: Vec::new(),
        });
        assert_eq!(page.view.scroll.viewport.y, 0.0);
        page.update(SIZE, 1.0);
        assert_eq!(page.view.active_animated_images(), 0);
        assert!(page.view.next_animated_image_due().is_none());
        assert_eq!(page.view.animated_image_frame(image_id), 1);

        // Scroll back to y=1480: resumes from frame 1 (does not reset to 0).
        page.view.apply_compositor_scroll(&CompositorScrollDelta {
            document: page.view.document_id(),
            viewport: PointF::new(0.0, 1480.0),
            containers: Vec::new(),
            scrollend_targets: Vec::new(),
        });
        assert!(page.view.scroll.viewport.y > 1400.0);
        page.update(SIZE, 1.0);
        assert_eq!(page.view.active_animated_images(), 1);
        assert_eq!(page.view.animated_image_frame(image_id), 1);
    }

    /// An animated image clipped outside an `overflow: auto` scroll container's
    /// viewport (while still inside the page viewport `SIZE`) is throttled
    /// until the container scrolls it into view.
    #[test]
    fn animated_image_clipped_inside_overflow_scroll_container_throttles() {
        let mut page = Page::new(
            "<!doctype html><body style='margin:0'>\
             <div id=sc style='width:100px;height:40px;overflow:auto'>\
               <div style='height:50px'></div>\
               <img src='anim.webp' width=20 height=20>\
             </div>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        let _image_id = load_animated_webp(&mut page, "https://example.test/anim.webp");
        page.update(SIZE, 1.0);

        // At scroll y=0 the image sits at y=50..70, which is inside `SIZE`
        // (200x100) yet clipped by `#sc` (height 40px) -> must be throttled.
        assert_eq!(page.view.active_animated_images(), 0);
        assert!(page.view.next_animated_image_due().is_none());

        let sc_node = page.dom.read(|cx| {
            let doc = document.get(cx.gc);
            cx.node_id(cx.element_by_id(doc, "sc").unwrap())
        });
        page.view.apply_compositor_scroll(&CompositorScrollDelta {
            document: page.view.document_id(),
            viewport: PointF::new(0.0, 0.0),
            containers: vec![(compositing::element_id(sc_node), PointF::new(0.0, 40.0))],
            scrollend_targets: Vec::new(),
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.view.active_animated_images(), 1);
        assert!(page.view.next_animated_image_due().is_some());
    }

    /// When one `<img>` is inside the viewport and a second `<img>` sharing the
    /// same animated URL sits inside `cull_rect` below the viewport, advancing
    /// invalidates both clients so incremental paint matches a full paint.
    #[test]
    fn animated_image_shared_visible_and_offviewport_invalidates_both_clients() {
        let mut page = Page::new(
            "<!doctype html><body style='margin:0'>\
             <img src='anim.webp' width=20 height=20>\
             <div style='height:1500px'></div>\
             <img src='anim.webp' width=20 height=20>",
        );
        let document = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.set_document_url(document.get(cx.gc), "https://example.test/");
        });
        page.update(SIZE, 1.0);
        let image_id = load_animated_webp(&mut page, "https://example.test/anim.webp");
        page.update(SIZE, 1.0);

        assert_eq!(painted_frame_indices(&page, image_id), vec![0, 0]);
        let due = page
            .view
            .next_animated_image_due()
            .expect("visible copy drives animation");
        let (changed, _) = page.view.advance_animated_images(&page.dom, due);
        assert!(changed);
        // Debug cross-check asserts incremental paint == fresh full paint here!
        page.update(SIZE, 1.0);
        assert_eq!(painted_frame_indices(&page, image_id), vec![1, 1]);
    }

    #[test]
    fn font_relative_units_real_metrics_and_web_font_invalidation() {
        static AHEM: &[u8] = include_bytes!("../../../resources/test_fonts/Ahem.ttf");

        let mut page = Page::new(
            "<!doctype html><style>
                @font-face { font-family: LocalAhem; src: local('Ahem'); }
                html { font-family: CustomAhem; font-size: 20px; }
                body { margin: 0; }
                #ahem { font: 20px/1 Ahem; width: 5ch; height: 2lh; }
                #lato_ref { font: 20px Lato; }
                #lato_lh { font: 20px Lato; height: 1lh; }
                #web { font-family: CustomAhem; font-size: 20px; width: 10ch; height: 10px; }
                #rweb { width: 10rch; height: 10px; }
                #local_face { font-family: LocalAhem; font-size: 20px; width: 10ch; height: 10px; }
            </style>
            <body>
                <div id=ahem></div>
                <div id=lato_ref>x</div>
                <div id=lato_lh></div>
                <div id=web></div>
                <div id=rweb></div>
                <div id=local_face></div>
            </body>",
        );
        // Style-only update (what `getComputedStyle` runs before layout) must
        // synchronously activate `local('Ahem')` triggered by `#local_face`'s
        // `10ch` even though `#local_face` has no text children.
        {
            let Page {
                dom,
                token,
                text,
                view,
                ..
            } = &mut page;
            dom.mutate(|cx| view.update_style(cx, token, text));
            let local_width = dom.read(|cx| {
                let doc = view.document.get(cx.gc);
                let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
                let local_face =
                    std::iter::successors(cx.first_child(body), |&n| cx.next_sibling(n))
                        .filter(|&n| cx.kind(n) == dom::NodeKind::Element)
                        .nth(5)
                        .unwrap();
                cx.computed_style(local_face, token)
                    .unwrap()
                    .box_data
                    .width
                    .clone()
            });
            assert_eq!(local_width, computed_style::Size::Px(200.0));
        }

        page.update(SizeF::new(400.0, 400.0), 1.0);

        let body = &page.view.fragment.as_ref().unwrap().children[0]
            .fragment
            .children[0]
            .fragment;
        assert_eq!(body.children[0].fragment.size.width, 100.0);
        assert_eq!(body.children[0].fragment.size.height, 40.0);
        let lato_line_height = body.children[1].fragment.size.height;
        assert_eq!(
            body.children[2].fragment.size.height, lato_line_height,
            "1lh with line-height: normal must match the single line-box height"
        );
        // Before `CustomAhem` loads, both `#web` (10ch) and `#rweb` (10rch) use
        // the fallback font (Lato, whose '0' advance != 20px).
        let web_before = body.children[3].fragment.size.width;
        let rweb_before = body.children[4].fragment.size.width;
        assert_eq!(web_before, rweb_before);
        assert!((web_before - 200.0).abs() > 1.0, "web_before={web_before}");
        // Empty `#local_face` triggers `local('Ahem')` activation synchronously
        // during `update_style`, settling to exact `10ch = 200px` on pass 1.
        assert_eq!(body.children[5].fragment.size.width, 200.0);

        // Load `CustomAhem` with Ahem bytes via the document's `WebFontStore`
        // and notify `FrameView::web_fonts_changed`.
        let doc_id = page.view.document_node;
        {
            let mut store = page.view.web_fonts().borrow_mut();
            let mut rule = css::FontFaceRule::default();
            assert_eq!(
                rule.parse_and_set_descriptor("font-family", "CustomAhem", || None),
                Some(true)
            );
            let face_id = store.register_script_face(doc_id, rule, Some(AHEM.to_vec()));
            assert!(store.attach_script_face(doc_id, doc_id, face_id));
            let decodes = store.take_binary_decodes();
            assert_eq!(decodes.len(), 1);
            let update = store.on_decoded(
                decodes[0].0,
                Some(decodes[0].1.clone()),
                std::time::Instant::now(),
                |_| None,
            );
            assert!(update.affected_documents.contains(&doc_id));
        }
        assert!(page.view.web_fonts_changed(doc_id));
        page.update(SizeF::new(400.0, 400.0), 1.0);

        let body_after = &page.view.fragment.as_ref().unwrap().children[0]
            .fragment
            .children[0]
            .fragment;
        assert_eq!(body_after.children[3].fragment.size.width, 200.0);
        assert_eq!(body_after.children[4].fragment.size.width, 200.0);
    }

    #[test]
    fn container_queries_get_computed_style_conditional_layout_upgrade() {
        let mut page = Page::new(
            "<!doctype html><style>\
               body { margin: 0; }\
               #c { container-type: inline-size; width: 200px; }\
               #inside { color: rgb(1, 0, 0); width: 50cqw; }\
               #outside { color: rgb(2, 0, 0); }\
               @container (width >= 400px) {\
                 #inside { color: rgb(0, 128, 0); }\
                 #c.show::before { content: 'hi'; width: 10cqw; }\
               }\
             </style>\
             <body>\
               <div id=c><div id=inside></div></div>\
               <div id=outside></div>\
             </body>",
        );
        let doc = page.view.document.clone();
        let doc_id = page.view.document_node;
        let (c_id, inside_id, outside_id) = page.dom.read(|cx| {
            let doc_ref = doc.get(cx.gc);
            (
                cx.node_id(cx.element_by_id(doc_ref, "c").unwrap()),
                cx.node_id(cx.element_by_id(doc_ref, "inside").unwrap()),
                cx.node_id(cx.element_by_id(doc_ref, "outside").unwrap()),
            )
        });
        let vp = SizeF::new(800.0, 600.0);
        let query = |page: &mut Page, node: NodeId| {
            let Page {
                dom,
                token,
                text,
                view,
                ..
            } = page;
            dom.mutate(|cx| view.update_style_for_element(cx, token, text, vp, 1.0, doc_id, node));
        };

        // First query on `#inside` upgrades to layout and resolves 50cqw of 200px = 100px.
        query(&mut page, inside_id);
        let frag_after_first = page.view.fragment.clone().expect("upgraded to layout");
        let inside_style = page.dom.read(|cx| {
            cx.computed_style(cx.node_by_id(inside_id).unwrap(), &page.token)
                .cloned()
                .unwrap()
        });
        assert_eq!(inside_style.color.to_srgb(), gfx::Color::rgb(1, 0, 0));
        assert_eq!(inside_style.box_data.width, computed_style::Size::Px(100.0));

        // Resize `#c` to 500px, then query unrelated `#outside`: must NOT trigger layout!
        page.dom.mutate(|cx| {
            let c = cx.node_by_id(c_id).unwrap();
            cx.set_attribute(c, "style", "width: 500px");
        });
        query(&mut page, outside_id);
        assert!(
            Arc::ptr_eq(&frag_after_first, page.view.fragment.as_ref().unwrap()),
            "getComputedStyle on outside sibling must not trigger layout"
        );
        assert!(
            page.view.style.is_container_pending(c_id),
            "container stays pending until queried or frame lays out"
        );

        // Now query `#inside`: upgrades to layout -> green and 50cqw of 500px = 250px!
        query(&mut page, inside_id);
        let frag_after_resize = page.view.fragment.clone().unwrap();
        assert!(!Arc::ptr_eq(&frag_after_first, &frag_after_resize));
        let inside_style = page.dom.read(|cx| {
            cx.computed_style(cx.node_by_id(inside_id).unwrap(), &page.token)
                .cloned()
                .unwrap()
        });
        assert_eq!(inside_style.color.to_srgb(), gfx::Color::rgb(0, 128, 0));
        assert_eq!(inside_style.box_data.width, computed_style::Size::Px(250.0));

        // Paint-only edit strictly inside `#c`: querying `#inside` updates style WITHOUT layout!
        page.dom.mutate(|cx| {
            let inside = cx.node_by_id(inside_id).unwrap();
            cx.set_attribute(inside, "style", "opacity: 0.5");
        });
        query(&mut page, inside_id);
        assert!(
            Arc::ptr_eq(&frag_after_resize, page.view.fragment.as_ref().unwrap()),
            "paint-only mutation strictly inside sized container must not trigger layout"
        );
        let inside_style = page.dom.read(|cx| {
            cx.computed_style(cx.node_by_id(inside_id).unwrap(), &page.token)
                .cloned()
                .unwrap()
        });
        assert_eq!(inside_style.opacity, 0.5);

        // Adding class on `#c` toggles `#c::before` querying `#c` itself (10cqw = 50px).
        page.dom.mutate(|cx| {
            let c = cx.node_by_id(c_id).unwrap();
            cx.set_attribute(c, "class", "show");
        });
        query(&mut page, c_id);
        let before_width = page.dom.read(|cx| {
            let c = cx.node_by_id(c_id).unwrap();
            cx.element_style(c, &page.token)
                .and_then(|s| s.pseudo.as_ref())
                .and_then(|p| p.get(computed_style::PseudoId::Before))
                .map(|s| s.box_data.width.clone())
        });
        assert_eq!(before_width, Some(computed_style::Size::Px(50.0)));
    }

    #[test]
    fn container_queries_single_style_change_event_starts_transition() {
        let mut page = Page::new(
            "<!doctype html><style>\
               body { margin: 0; }\
               #flex { display: flex; width: 500px; }\
               #sib { width: 300px; flex: none; }\
               #c { container-type: inline-size; flex: 1; }\
               #t { color: rgb(255, 0, 0); transition: color 1s linear; }\
               #noop { color: rgb(255, 0, 0); transition: color 1s linear; }\
               #noop.alt { color: rgb(0, 255, 0); }\
               @container (width >= 350px) {\
                 #t { color: rgb(0, 0, 255); }\
                 #noop.alt { color: rgb(255, 0, 0); }\
               }\
             </style>\
             <body>\
               <div id=flex>\
                 <div id=c><div id=t></div><div id=noop></div></div>\
                 <div id=sib></div>\
               </div>\
             </body>",
        );
        let doc = page.view.document.clone();
        page.dom.mutate(|cx| {
            cx.start_timeline(doc.get(cx.gc), 0.0);
        });
        page.update(SizeF::new(800.0, 600.0), 1.0);
        let (t_id, noop_id) = page.dom.read(|cx| {
            let doc_ref = doc.get(cx.gc);
            (
                cx.node_id(cx.element_by_id(doc_ref, "t").unwrap()),
                cx.node_id(cx.element_by_id(doc_ref, "noop").unwrap()),
            )
        });
        let initial_color = page.dom.read(|cx| {
            cx.computed_style(cx.node_by_id(t_id).unwrap(), &page.token)
                .unwrap()
                .color
                .to_srgb()
        });
        assert_eq!(initial_color, gfx::Color::rgb(255, 0, 0));

        // Simultaneously shrink following flex sibling `#sib` (growing `#c` from 200px to 400px)
        // AND dirty `#t` and `#noop`: pre-layout must defer `#c` so `#noop` never sees the
        // intermediate green color (single style change event -> no spurious transition on `#noop`),
        // while `#t` transitions cleanly from red to blue.
        page.dom.mutate(|cx| {
            let doc_ref = doc.get(cx.gc);
            let sib = cx.element_by_id(doc_ref, "sib").unwrap();
            let t = cx.element_by_id(doc_ref, "t").unwrap();
            let noop = cx.element_by_id(doc_ref, "noop").unwrap();
            cx.set_attribute(sib, "style", "width: 100px; flex: none");
            cx.set_attribute(t, "class", "touched");
            cx.set_attribute(noop, "class", "alt");
        });
        page.update(SizeF::new(800.0, 600.0), 1.0);
        page.dom.mutate(|cx| {
            let doc_ref = doc.get(cx.gc);
            cx.start_pending_animations(doc_ref);
        });
        let (t_anims, noop_anims) = page.dom.read(|cx| {
            (
                cx.element_has_animations(cx.node_by_id(t_id).unwrap()),
                cx.element_has_animations(cx.node_by_id(noop_id).unwrap()),
            )
        });
        assert!(
            t_anims,
            "transition must start on single style change event"
        );
        assert!(
            !noop_anims,
            "pre-layout deferral must prevent spurious intermediate style change event on `#noop`"
        );

        // Advance timeline to 500ms (half of 1s): color must be midpoint between red and blue.
        page.dom.mutate(|cx| {
            cx.tick_animations(doc.get(cx.gc), 500.0);
        });
        page.update(SizeF::new(800.0, 600.0), 1.0);
        let mid = page.dom.read(|cx| {
            cx.computed_style(cx.node_by_id(t_id).unwrap(), &page.token)
                .unwrap()
                .color
                .to_srgb()
        });
        assert!(
            mid.r > 100 && mid.r < 160 && mid.b > 100 && mid.b < 160,
            "expected midpoint transition color, got {mid:?}"
        );
    }

    #[test]
    fn container_queries_child_iframe_resize_updates_on_get_computed_style() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
               <iframe id=f style='display: block; width: 200px; height: 80px; border: 0'></iframe>\
             </body>",
        );
        let top = page.view.document.clone();
        let iframe_id = page
            .dom
            .read(|cx| cx.node_id(cx.element_by_id(top.get(cx.gc), "f").unwrap()));
        let child_doc = html::parser::parse_document(
            &mut page.dom,
            "<!doctype html><style>\
               body { margin: 0; }\
               #c { container-type: inline-size; }\
               #t { color: rgb(255, 0, 0); margin-top: 10cqh; }\
               @container (width >= 300px) { #t { color: rgb(0, 128, 0); } }\
             </style>\
             <body><div id=c><div id=t></div></div></body>",
            true,
        )
        .root()
        .clone();
        let child_doc_id = page.dom.read(|cx| cx.node_id(child_doc.get(cx.gc)));
        let child_view = FrameView::new(
            child_doc.clone(),
            child_doc_id,
            DocumentId::default(),
            gfx::SystemColors::DEFAULT,
        );
        page.view
            .show_child(None, child_view.into_child(dom_api::FrameId(1), iframe_id));
        let t_id = page
            .dom
            .read(|cx| cx.node_id(cx.element_by_id(child_doc.get(cx.gc), "t").unwrap()));

        // Before first parent layout, querying `#t` inside child iframe must lay out the
        // ancestor frame so `#c` gets the 200px iframe width and `10cqh` gets 8px.
        let query_t = |page: &mut Page| {
            let Page {
                dom,
                token,
                text,
                view,
                ..
            } = page;
            dom.mutate(|cx| {
                view.update_style_for_element(
                    cx,
                    token,
                    text,
                    SizeF::new(800.0, 600.0),
                    1.0,
                    child_doc_id,
                    t_id,
                );
            });
            page.dom.read(|cx| {
                cx.computed_style(cx.node_by_id(t_id).unwrap(), &page.token)
                    .unwrap()
                    .clone()
            })
        };
        let initial = query_t(&mut page);
        assert_eq!(initial.color.to_srgb(), gfx::Color::rgb(255, 0, 0));
        assert_eq!(
            initial.surround.margin.top,
            computed_style::LengthPercentageOrAuto::LengthPercentage(
                computed_style::LengthPercentage::Px(8.0)
            )
        );

        // Mutate parent iframe width & height (parent has style dirty, layout not run yet)
        // and immediately query `#t` inside the child iframe.
        page.dom.mutate(|cx| {
            let iframe = cx.node_by_id(iframe_id).unwrap();
            cx.set_attribute(
                iframe,
                "style",
                "display: block; width: 400px; height: 120px; border: 0",
            );
        });
        let resized = query_t(&mut page);
        assert_eq!(resized.color.to_srgb(), gfx::Color::rgb(0, 128, 0));
        assert_eq!(
            resized.surround.margin.top,
            computed_style::LengthPercentageOrAuto::LengthPercentage(
                computed_style::LengthPercentage::Px(12.0)
            )
        );
    }

    #[test]
    fn update_style_for_element_in_child_iframe_without_containers_skips_child_layout() {
        let mut page = Page::new(
            "<!doctype html><body style='margin:0'>\
               <iframe id=f style='display:block;width:200px;height:80px;border:0'></iframe>\
             </body>",
        );
        let top = page.view.document.clone();
        let iframe_id = page
            .dom
            .read(|cx| cx.node_id(cx.element_by_id(top.get(cx.gc), "f").unwrap()));
        let child_doc = html::parser::parse_document(
            &mut page.dom,
            "<!doctype html><style>\
               #t { color: rgb(255, 0, 0); }\
               @media (min-width: 300px) { #t { color: rgb(0, 128, 0); } }\
             </style>\
             <body><div id=t>hello</div></body>",
            true,
        )
        .root()
        .clone();
        let child_doc_id = page.dom.read(|cx| cx.node_id(child_doc.get(cx.gc)));
        let child_view = FrameView::new(
            child_doc.clone(),
            child_doc_id,
            DocumentId::default(),
            gfx::SystemColors::DEFAULT,
        );
        page.view
            .show_child(None, child_view.into_child(dom_api::FrameId(1), iframe_id));
        let t_id = page
            .dom
            .read(|cx| cx.node_id(cx.element_by_id(child_doc.get(cx.gc), "t").unwrap()));

        // Mutating parent iframe width leaves parent layout dirty; style-only
        // query in the child iframe must lay out the parent to propagate the
        // new viewport and resolve `@media`, without laying out the child.
        page.dom.mutate(|cx| {
            let iframe = cx.node_by_id(iframe_id).unwrap();
            cx.set_attribute(
                iframe,
                "style",
                "display: block; width: 400px; height: 120px; border: 0",
            );
        });
        {
            let Page {
                dom,
                token,
                text,
                view,
                ..
            } = &mut page;
            dom.mutate(|cx| {
                view.update_style_for_element(
                    cx,
                    token,
                    text,
                    SizeF::new(800.0, 600.0),
                    1.0,
                    child_doc_id,
                    t_id,
                );
            });
        }
        let color = page.dom.read(|cx| {
            cx.computed_style(cx.node_by_id(t_id).unwrap(), &page.token)
                .unwrap()
                .color
                .to_srgb()
        });
        assert_eq!(color, gfx::Color::rgb(0, 128, 0));
        let child = page.view.view_of(child_doc_id).unwrap();
        assert!(
            child.fragment.is_none(),
            "style-only query in container-free child iframe must not lay out the child"
        );
    }

    #[test]
    fn history_scroll_restoration_retries_across_layouts_and_clears_after_load() {
        {
            let mut page = Page::new(
                "<!doctype html><body style='margin: 0'><div id=s style='height: 200px'></div>",
            );
            let doc_id = page.view.document_node;
            page.view.configure_history_scroll_restoration(
                protocol::renderer::FrameLoadType::BackForward,
                false,
                Some(PointF::new(0.0, 250.0)),
            );
            // Before first layout, history_scroll_offset is withheld and fragment
            // scrolling is suppressed so the saved offset takes precedence.
            assert_eq!(page.view.history_scroll_offset(), None);
            assert!(!page.view.should_scroll_to_fragment(doc_id));
            assert!(page.view.has_pending_history_scroll(doc_id));

            // Layout #1: document is only 200px tall in a 100px viewport -> clamped
            // to y=100, pending target stays active for later layouts.
            page.update(SIZE, 1.0);
            assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 100.0));
            assert!(page.view.has_pending_history_scroll(doc_id));
            assert_eq!(page.view.history_scroll_offset(), None);

            // Grow content to 500px -> Layout #2 reaches y=250 and clears pending.
            let spacer = page.dom.read(|cx| {
                let doc = page.view.document.get(cx.gc);
                let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
                cx.root(cx.first_child(body).unwrap())
            });
            page.dom.mutate(|cx| {
                cx.set_attribute(spacer.get(cx.gc), "style", "height: 500px");
            });
            page.update(SIZE, 1.0);
            assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 250.0));
            assert!(!page.view.has_pending_history_scroll(doc_id));
            assert_eq!(
                page.view.history_scroll_offset(),
                Some(PointF::new(0.0, 250.0))
            );
        }

        // Reload whose document stays shorter than saved offset clears pending
        // after `load` completes so subsequent DOM growth does not jump.
        let mut short = Page::new(
            "<!doctype html><body style='margin: 0'><div id=s style='height: 200px'></div>",
        );
        let short_doc_id = short.view.document_node;
        short.view.configure_history_scroll_restoration(
            protocol::renderer::FrameLoadType::Reload,
            false,
            Some(PointF::new(0.0, 500.0)),
        );
        short.update(SIZE, 1.0);
        assert_eq!(short.view.viewport_scroll_offset(), PointF::new(0.0, 100.0));
        assert!(short.view.has_pending_history_scroll(short_doc_id));
        short.dom.read(|cx| {
            cx.set_completely_loaded(short.view.document.get(cx.gc));
        });
        short.view.finish_history_scroll_restoration(short_doc_id);
        assert!(!short.view.has_pending_history_scroll(short_doc_id));

        let short_spacer = short.dom.read(|cx| {
            let doc = short.view.document.get(cx.gc);
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            cx.root(cx.first_child(body).unwrap())
        });
        short.dom.mutate(|cx| {
            cx.set_attribute(short_spacer.get(cx.gc), "style", "height: 900px");
        });
        short.update(SIZE, 1.0);
        assert_eq!(short.view.viewport_scroll_offset(), PointF::new(0.0, 100.0));
    }

    #[test]
    fn history_scroll_restoration_cancelled_by_user_script_or_manual_mode() {
        {
            let mut page = Page::new(
                "<!doctype html><body style='margin: 0'><div style='height: 200px'></div>",
            );
            let doc_id = page.view.document_node;
            page.view.configure_history_scroll_restoration(
                protocol::renderer::FrameLoadType::BackForward,
                false,
                Some(PointF::new(0.0, 300.0)),
            );
            page.update(SIZE, 1.0);
            assert!(page.view.has_pending_history_scroll(doc_id));

            // Explicit script viewport scroll cancels pending history restoration.
            page.view.scroll_to(doc_id, doc_id, PointF::new(0.0, 20.0));
            assert!(!page.view.has_pending_history_scroll(doc_id));
            let spacer = page.dom.read(|cx| {
                let doc = page.view.document.get(cx.gc);
                let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
                cx.root(cx.first_child(body).unwrap())
            });
            page.dom.mutate(|cx| {
                cx.set_attribute(spacer.get(cx.gc), "style", "height: 600px");
            });
            page.update(SIZE, 1.0);
            assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 20.0));
        }

        // Manual scroll restoration suppresses both pending offset and fragment.
        {
            let mut manual = Page::new(
                "<!doctype html><body style='margin: 0'><div style='height: 600px'></div>",
            );
            let manual_id = manual.view.document_node;
            manual.view.configure_history_scroll_restoration(
                protocol::renderer::FrameLoadType::BackForward,
                true,
                Some(PointF::new(0.0, 300.0)),
            );
            assert!(!manual.view.should_scroll_to_fragment(manual_id));
            assert!(!manual.view.has_pending_history_scroll(manual_id));
            manual.update(SIZE, 1.0);
            assert_eq!(manual.view.viewport_scroll_offset(), PointF::new(0.0, 0.0));
        }

        // Switching to manual mid-load cancels an active pending restoration.
        let mut switched =
            Page::new("<!doctype html><body style='margin: 0'><div style='height: 600px'></div>");
        let switched_id = switched.view.document_node;
        switched.view.configure_history_scroll_restoration(
            protocol::renderer::FrameLoadType::BackForward,
            false,
            Some(PointF::new(0.0, 300.0)),
        );
        assert!(switched.view.has_pending_history_scroll(switched_id));
        switched
            .view
            .set_manual_scroll_restoration(switched_id, true);
        assert!(!switched.view.has_pending_history_scroll(switched_id));
        assert!(!switched.view.should_scroll_to_fragment(switched_id));
        switched.update(SIZE, 1.0);
        assert_eq!(
            switched.view.viewport_scroll_offset(),
            PointF::new(0.0, 0.0)
        );
    }

    #[test]
    fn history_scroll_restoration_preserves_scroll_anchoring_after_reach() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id=changer style='height: 0px'></div>\
             <div style='height: 200px'></div>\
             <div id=anchor style='height: 400px'></div>",
        );
        let doc_id = page.view.document_node;
        page.view.configure_history_scroll_restoration(
            protocol::renderer::FrameLoadType::Reload,
            false,
            Some(PointF::new(0.0, 200.0)),
        );
        page.update(SIZE, 1.0);
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 200.0));
        assert!(!page.view.has_pending_history_scroll(doc_id));

        let changer = page.dom.read(|cx| {
            let doc = page.view.document.get(cx.gc);
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            cx.root(cx.first_child(body).unwrap())
        });
        page.dom.mutate(|cx| {
            cx.set_attribute(changer.get(cx.gc), "style", "height: 50px");
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.view.viewport_scroll_offset(), PointF::new(0.0, 250.0));
    }

    #[test]
    fn main_thread_smooth_scroll_overflow_hidden_and_instant_interruption() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id=box style='width: 100px; height: 50px; overflow: hidden; scroll-behavior: smooth'>\
               <div style='height: 450px'></div>\
             </div>",
        );
        page.update(SIZE, 1.0);
        let doc_id = page.view.document_node;
        let box_id = page.dom.read(|cx| {
            let doc = page.view.document.get(cx.gc);
            let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
            cx.node_id(cx.first_child(body).unwrap())
        });
        let t0 = Instant::now();
        // `Auto` respects CSS `scroll-behavior: smooth` on `overflow: hidden`.
        page.view.scroll_to_with_behavior_at(
            doc_id,
            box_id,
            PointF::new(0.0, 300.0),
            ScrollBehaviorOption::Auto,
            t0,
        );
        assert!(page.view.has_active_smooth_scrolls());
        assert_eq!(
            page.view
                .scroll
                .containers
                .get(&box_id)
                .copied()
                .unwrap_or_default(),
            PointF::new(0.0, 0.0),
            "smooth scroll must not jump synchronously"
        );
        // Halfway tick advances monotonically without firing scrollend yet.
        assert!(
            page.view
                .tick_smooth_scrolls(t0 + Duration::from_millis(80), false)
        );
        let mid_y = page.view.scroll.containers[&box_id].y;
        assert!(mid_y > 0.0 && mid_y < 300.0, "mid_y={mid_y}");
        let mut ends = Vec::new();
        page.view.take_scrollend_events(&mut ends);
        assert!(ends.is_empty());

        // Instant scroll interrupts mid-animation and queues scrollend once.
        page.view.scroll_to_with_behavior_at(
            doc_id,
            box_id,
            PointF::new(0.0, 120.0),
            ScrollBehaviorOption::Instant,
            t0 + Duration::from_millis(90),
        );
        assert!(!page.view.has_active_smooth_scrolls());
        assert_eq!(page.view.scroll.containers[&box_id].y, 120.0);
        let mut scrolls = Vec::new();
        page.view.take_scroll_events(&mut scrolls);
        assert_eq!(scrolls, vec![box_id]);
        page.view.take_scrollend_events(&mut ends);
        assert_eq!(ends, vec![box_id]);

        // Smooth scroll to completion fires scrollend upon arrival.
        let t1 = t0 + Duration::from_millis(100);
        page.view.scroll_to_with_behavior_at(
            doc_id,
            box_id,
            PointF::new(0.0, 350.0),
            ScrollBehaviorOption::Smooth,
            t1,
        );
        assert!(
            page.view
                .tick_smooth_scrolls(t1 + Duration::from_millis(500), false)
        );
        assert!(!page.view.has_active_smooth_scrolls());
        assert_eq!(page.view.scroll.containers[&box_id].y, 350.0);
        scrolls.clear();
        page.view.take_scroll_events(&mut scrolls);
        assert_eq!(scrolls, vec![box_id]);
        ends.clear();
        page.view.take_scrollend_events(&mut ends);
        assert_eq!(ends, vec![box_id]);
    }

    #[test]
    fn scroll_into_view_respects_nested_behavior_and_noop_does_not_interrupt() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id=outer style='width: 100px; height: 50px; overflow: hidden; scroll-behavior: smooth'>\
               <div id=visible style='height: 10px'></div>\
               <div style='height: 190px'></div>\
               <div id=inner style='width: 100px; height: 50px; overflow: hidden'>\
                 <div style='height: 150px'></div>\
                 <div id=target style='height: 10px'></div>\
               </div>\
             </div>\
             <div style='height: 400px'></div>",
        );
        page.update(SIZE, 1.0);
        let doc_id = page.view.document_node;
        let (outer, visible, inner, target) = page.dom.read(|cx| {
            let doc = page.view.document.get(cx.gc);
            let id = |s| cx.node_id(cx.element_by_id(doc, s).unwrap());
            (id("outer"), id("visible"), id("inner"), id("target"))
        });
        let doc_of = |_: NodeId| Some(doc_id);
        // `Auto`: inner (auto) jumps immediately, outer (smooth) starts animation.
        page.view.scroll_into_view(
            target,
            &doc_of,
            gfx::ScrollIntoViewParams {
                block: gfx::ScrollAlignment::Start,
                inline: gfx::ScrollAlignment::Nearest,
                nearest_only: false,
                behavior: ScrollBehaviorOption::Auto,
            },
        );
        assert_eq!(page.view.scroll.containers[&inner].y, 110.0);
        assert_eq!(
            page.view
                .scroll
                .containers
                .get(&outer)
                .copied()
                .unwrap_or_default()
                .y,
            0.0,
            "outer should animate smoothly rather than jumping"
        );
        assert!(page.view.scroll.is_animating(Some(outer)));

        // A no-op `scrollIntoView` on `#visible` (already in view) must NOT
        // interrupt `#outer`'s active smooth scroll.
        page.view.scroll_into_view(
            visible,
            &doc_of,
            gfx::ScrollIntoViewParams {
                block: gfx::ScrollAlignment::Nearest,
                inline: gfx::ScrollAlignment::Nearest,
                nearest_only: false,
                behavior: ScrollBehaviorOption::Auto,
            },
        );
        assert!(page.view.scroll.is_animating(Some(outer)));

        // Likewise, a no-op `scrollIntoView` on the viewport must NOT cancel
        // an active viewport smooth scroll, whereas explicit `Instant` must.
        page.view.scroll_to_with_behavior(
            doc_id,
            doc_id,
            PointF::new(0.0, 200.0),
            ScrollBehaviorOption::Smooth,
        );
        assert!(page.view.scroll.is_animating(None));
        page.view.scroll_into_view(
            visible,
            &doc_of,
            gfx::ScrollIntoViewParams {
                block: gfx::ScrollAlignment::Nearest,
                inline: gfx::ScrollAlignment::Nearest,
                nearest_only: false,
                behavior: ScrollBehaviorOption::Auto,
            },
        );
        assert!(page.view.scroll.is_animating(None));
        page.view.scroll_into_view(
            visible,
            &doc_of,
            gfx::ScrollIntoViewParams {
                block: gfx::ScrollAlignment::Nearest,
                inline: gfx::ScrollAlignment::Nearest,
                nearest_only: false,
                behavior: ScrollBehaviorOption::Instant,
            },
        );
        assert!(!page.view.scroll.is_animating(None));
    }

    #[test]
    fn keyboard_scroll_hold_suppresses_scrollend_until_keyup_or_timeout() {
        let mut page =
            Page::new("<!doctype html><body style='margin: 0'><div style='height: 400px'></div>");
        page.update(SIZE, 1.0);
        let doc_id = page.view.document_node;
        let t0 = Instant::now();
        assert!(
            page.view
                .keyboard_scroll_at(&[doc_id], ScrollKey::PageDown, false, t0)
        );
        // Still held: `scroll` fires, `scrollend` is held back.
        let mut scrolls = Vec::new();
        page.view.take_scroll_events(&mut scrolls);
        assert_eq!(scrolls, vec![doc_id]);
        let mut ends = Vec::new();
        page.view.take_scrollend_events(&mut ends);
        assert!(ends.is_empty());

        // Repeat presses reaching the end keep refreshing hold without firing scrollend.
        let t1 = t0 + Duration::from_millis(50);
        let _ = page
            .view
            .keyboard_scroll_at(&[doc_id], ScrollKey::End, false, t1);
        let t2 = t0 + Duration::from_millis(100);
        assert!(
            !page
                .view
                .keyboard_scroll_at(&[doc_id], ScrollKey::End, false, t2)
        );
        let refreshed = page.view.refresh_held_scroll_key(ScrollKey::End, t2);
        assert!(refreshed.is_some());
        scrolls.clear();
        page.view.take_scroll_events(&mut scrolls);
        page.view.take_scrollend_events(&mut ends);
        assert!(ends.is_empty());

        // `keyup` releases the hold and immediately queues ONE `scrollend`.
        assert!(page.view.on_key_scroll_up(ScrollKey::End));
        page.view.take_scrollend_events(&mut ends);
        assert_eq!(ends, vec![doc_id]);

        // Missed `keyup`: fallback timeout fires `scrollend`.
        let t3 = t0 + Duration::from_millis(200);
        assert!(
            page.view
                .keyboard_scroll_at(&[doc_id], ScrollKey::Home, false, t3)
        );
        page.view.take_scroll_events(&mut scrolls);
        assert!(
            !page
                .view
                .on_key_scroll_deadline(t3 + Duration::from_millis(50))
        );
        assert!(
            page.view
                .on_key_scroll_deadline(t3 + Duration::from_millis(200))
        );
        ends.clear();
        page.view.take_scrollend_events(&mut ends);
        assert_eq!(ends, vec![doc_id]);
    }

    #[test]
    fn layout_clamping_queues_scrollend_and_reentrant_scroll_defers_scrollend() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id=tall style='height: 500px'></div>",
        );
        page.update(SIZE, 1.0);
        let doc_id = page.view.document_node;
        page.view.scroll_to(doc_id, doc_id, PointF::new(0.0, 350.0));
        let mut scrolls = Vec::new();
        let mut ends = Vec::new();
        page.view.take_scroll_events(&mut scrolls);
        page.view.take_scrollend_events(&mut ends);
        assert_eq!(scrolls, vec![doc_id]);
        assert_eq!(ends, vec![doc_id]);

        // First shrink: layout clamps viewport offset from 350 -> 150 -> queues
        // both `scroll` and `scrollend` with no extra `scroll_to`.
        let tall = page.dom.read(|cx| {
            let doc = page.view.document.get(cx.gc);
            cx.root(cx.element_by_id(doc, "tall").unwrap())
        });
        page.dom.mutate(|cx| {
            cx.set_attribute(tall.get(cx.gc), "style", "height: 250px");
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.view.viewport_scroll_offset().y, 150.0);
        scrolls.clear();
        ends.clear();
        page.view.take_scroll_events(&mut scrolls);
        assert_eq!(scrolls, vec![doc_id]);
        page.view.take_scrollend_events(&mut ends);
        assert_eq!(ends, vec![doc_id]);

        // Second shrink: simulate a re-entrant `scroll` listener moving viewport
        // to 10px before `take_scrollend_events` runs -> `scrollend` must defer!
        page.dom.mutate(|cx| {
            cx.set_attribute(tall.get(cx.gc), "style", "height: 150px");
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.view.viewport_scroll_offset().y, 50.0);
        scrolls.clear();
        page.view.take_scroll_events(&mut scrolls);
        assert_eq!(scrolls, vec![doc_id]);
        page.view.scroll_to(doc_id, doc_id, PointF::new(0.0, 10.0));
        ends.clear();
        page.view.take_scrollend_events(&mut ends);
        assert!(
            ends.is_empty(),
            "scrollend must not overtake re-entrant scroll"
        );
        // Next frame: `scroll` drains, then `scrollend` fires.
        scrolls.clear();
        page.view.take_scroll_events(&mut scrolls);
        assert_eq!(scrolls, vec![doc_id]);
        page.view.take_scrollend_events(&mut ends);
        assert_eq!(ends, vec![doc_id]);
    }

    #[test]
    fn demoted_composited_smooth_scroll_emits_scrollend_when_clamped_to_zero() {
        let mut page = Page::new(
            "<!doctype html><body style='margin: 0'>\
             <div id=box style='width: 100px; height: 100px; overflow: scroll'>\
               <div id=inner style='height: 1000px'></div>\
             </div>",
        );
        page.update(SIZE, 1.0);
        let doc_id = page.view.document_node;
        let (box_id, inner_root) = page.dom.read(|cx| {
            let doc = page.view.document.get(cx.gc);
            let box_el = cx.element_by_id(doc, "box").unwrap();
            let inner_el = cx.element_by_id(doc, "inner").unwrap();
            (cx.node_id(box_el), cx.root(inner_el))
        });

        // Start smooth scroll on the composited container and hand it to compositor.
        page.view.scroll_to_with_behavior(
            doc_id,
            box_id,
            PointF::new(0.0, 800.0),
            gfx::ScrollBehaviorOption::Smooth,
        );
        let cmds = page.view.take_compositor_smooth_scrolls();
        assert_eq!(cmds.len(), 1);
        assert!(
            page.view
                .scroll
                .composited_animating
                .contains_key(&Some(box_id))
        );

        // Compositor advances halfway and notifies main thread.
        page.view.apply_compositor_scroll(&CompositorScrollDelta {
            document: compositor::DocumentId(0),
            viewport: PointF::new(0.0, 0.0),
            containers: vec![(compositing::element_id(box_id), PointF::new(0.0, 400.0))],
            scrollend_targets: Vec::new(),
        });
        let mut scrolls = Vec::new();
        page.view.take_scroll_events(&mut scrolls);
        assert_eq!(scrolls, vec![box_id]);

        // Removing the descendant shrinks scroll height to 0 -> layout clamps to 0
        // and paint demotes `box` out of `composited_origins`.
        page.dom.mutate(|cx| {
            let inner = inner_root.get(cx.gc);
            cx.remove(inner);
        });
        page.update(SIZE, 1.0);
        assert!(!page.view.composited_origins.contains_key(&box_id));
        let _ = page.view.take_compositor_smooth_scrolls();
        assert!(
            !page
                .view
                .scroll
                .composited_animating
                .contains_key(&Some(box_id))
        );

        // Next rendering update delivers the clamp `scroll` followed by `scrollend`.
        scrolls.clear();
        page.view.take_scroll_events(&mut scrolls);
        assert_eq!(scrolls, vec![box_id]);
        let mut ends = Vec::new();
        page.view.take_scrollend_events(&mut ends);
        assert_eq!(ends, vec![box_id]);
    }

    #[test]
    fn web_font_context_version_refreshes_origin_and_policies_on_change() {
        use site::csp::{Delivery, Disposition, Policy, SelfSource};
        use site::mixed_content::InsecureRequestPolicy;

        let mut page = Page::new("<style>p { color: black }</style><p id=t>hi</p>");
        let doc = page.view.document.clone();
        page.update(SIZE, 1.0);
        let initial_version = page.view.web_font_context_version;
        assert!(initial_version.is_some());

        // Unchanged style updates keep the cached version without bumping.
        page.dom.mutate(|cx| {
            let p = cx.element_by_id(doc.get(cx.gc), "t").unwrap();
            cx.set_attribute(p, "class", "a");
        });
        page.update(SIZE, 1.0);
        assert_eq!(page.view.web_font_context_version, initial_version);

        // Committing origin without changing URL (inherited `source` origin,
        // e.g. `about:blank` iframe) must still bump the version and refresh
        // `origin_key`.
        page.dom.mutate(|cx| {
            let d = doc.get(cx.gc);
            let creator = cx.create_document(true);
            cx.commit_document_origin(creator, Some("https://example.test/creator"), false, None);
            cx.commit_document_origin(d, None, false, Some(creator));
        });
        page.update(SIZE, 1.0);
        assert_eq!(
            page.view.origin_key,
            crate::web_fonts::FontOriginKey::Tuple("https://example.test".to_owned())
        );
        let after_origin = page.view.web_font_context_version;
        assert_ne!(after_origin, initial_version);

        page.dom.mutate(|cx| {
            let d = doc.get(cx.gc);
            let policies: Arc<[Policy]> = [Policy::parse(
                "font-src 'none'",
                Disposition::Enforce,
                Delivery::Header,
                &SelfSource::new("https", "example.test", Some(443)),
            )]
            .into();
            cx.set_document_content_security_policies(d, policies);
            cx.set_document_prohibits_mixed_security_contexts(d, true);
            cx.set_document_insecure_requests_policy(
                d,
                InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
            );
        });
        page.update(SIZE, 1.0);
        assert_ne!(page.view.web_font_context_version, after_origin);

        // Swapping the shared `WebFonts` store invalidates the cached version
        // so the new store is populated on the next style update.
        page.view
            .set_web_fonts(crate::web_fonts::WebFonts::default());
        assert_eq!(page.view.web_font_context_version, None);
        page.update(SIZE, 1.0);
        assert!(page.view.web_font_context_version.is_some());
    }
}

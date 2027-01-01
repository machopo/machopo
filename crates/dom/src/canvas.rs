//! `<canvas>` (Blink's `HTMLCanvasElement`) and its 2D context (Blink's
//! `CanvasRenderingContext2D`) on the DOM: the element keeps its
//! context in its `ElementData` (Blink's `HTMLCanvasElement::context_`),
//! made by the first `getContext("2d")` and the same one after; the
//! context points back at its element, and keeps its settings and its data
//! (the `canvas` crate's [`CanvasData`]: the state
//! stack, the ops recorded and not drawn yet, the bitmap). HTML's
//! algorithms are `dom_api`'s (with `canvas::context`'s), drawing
//! the ops the renderer's. A state's style that is a gradient or a pattern
//! is in the context's slots, two a level (Blink's
//! `CanvasRenderingContext2DState` holds its `CanvasStyle`'s gradient or
//! pattern), kept in step with the state stack (`save_canvas_state`,
//! `restore_canvas_state`, `reset_canvas_context`).
//!
//! `ImageData`, `CanvasGradient` and `CanvasPattern` are the context's
//! script objects: an `ImageData`'s pixels are the engine's array, which
//! it holds (a `JsEdge`: Blink's `ImageData` holds its
//! `DOMUint8ClampedArray`); a gradient's geometry and stops, and a
//! pattern's image and tiling, are plain data, taken out and put back.
//!
//! A `toBlob` call waits for its file (`request_canvas_blob`): the DOM submits
//! what to encode immediately through [`crate::DomSink::submit_canvas_encode`],
//! the host encodes it off the main thread, and hands the file back
//! (`canvas_encoded`), which queues the element task that calls the callback
//! with a `Blob` of it.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use canvas::bitmap::{ImageBitmapData, ImageBitmapOptions, ImageBitmapSourceData};
use canvas::export::{ExportBitmap, ImageEncoding};
use canvas::{
    CanvasColorStop, CanvasData, CanvasGradientKind, CanvasPatternData, CanvasResource,
    CanvasSettings, CanvasStyle, CanvasStyleTarget, DEFAULT_CANVAS_HEIGHT, DEFAULT_CANVAS_WIDTH,
    PredefinedColorSpace, TextMetricsValues, parse_non_negative_integer,
};
use elise::{External, Gc, GcObject, HeapVector, JsEdge, Member, Persistent, WeakMember};

use crate::{
    Blob, BlobData, Cx, EventTargetImpl, ExecutionContext, Node, NodeId, NodeRef,
    WebGlRenderingContext, names, sites,
};

/// An `OffscreenCanvas`'s context mode (HTML's "offscreen context mode").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OffscreenCanvasMode {
    None = 0,
    Context2d = 1,
    Detached = 2,
    BitmapRenderer = 3,
    WebGl = 4,
}

impl OffscreenCanvasMode {
    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Context2d,
            2 => Self::Detached,
            3 => Self::BitmapRenderer,
            4 => Self::WebGl,
            _ => Self::None,
        }
    }
}

/// When placeholder-linked `OffscreenCanvas` objects are brought to their
/// `<canvas>` elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceholderFlush {
    /// A task is over. What WebGL draws waits on: to show it takes it off the
    /// `OffscreenCanvas`, and tasks may draw one picture together.
    Task,
    /// A frame is made.
    Frame,
}

/// Snapshot committed from a placeholder-linked `OffscreenCanvas` to its
/// owning `<canvas>` element (`blink::OffscreenCanvasPlaceholder`).
#[derive(Debug, Clone)]
pub struct PlaceholderFrame {
    /// Committed intrinsic `width` × `height` (`u32`, saturated from `u64`).
    pub size: (u32, u32),
    /// Premultiplied RGBA8 bitmap (or `None` when transparent blank / zero /
    /// invalid size) and whether it is opaque (`!alpha`).
    pub image: Option<(gfx::ImageData, bool)>,
    /// Whether the committed bitmap is origin-clean.
    pub origin_clean: bool,
    /// What draws on it past the page, if anything does: whatever is presented there is on the
    /// canvas, with no other frame of these, and there is no bitmap.
    pub presented: Option<PresentedBy>,
}

/// What is shown on a placeholder's canvas past its page.
#[derive(Debug, Clone)]
pub enum PresentedBy {
    /// What a WebGL context draws.
    WebGl(Arc<dyn webgl::Presented>),
    /// What the GPU draws for a 2D context.
    Context2d {
        canvas: Arc<dyn canvas::PresentedCanvas>,
        /// Whether it has no alpha.
        opaque: bool,
    },
}

impl PresentedBy {
    fn is_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::WebGl(one), Self::WebGl(other)) => one.context() == other.context(),
            (
                Self::Context2d { canvas, opaque },
                Self::Context2d {
                    canvas: other,
                    opaque: its,
                },
            ) => canvas.id() == other.id() && opaque == its,
            _ => false,
        }
    }
}

impl PlaceholderFrame {
    /// Whether it shows the page nothing that `other` doesn't.
    fn is_as(&self, other: &Self) -> bool {
        let is_by_the_same = match (&self.presented, &other.presented) {
            (Some(one), Some(other)) => one.is_as(other),
            _ => false,
        };
        is_by_the_same && (self.size, self.origin_clean) == (other.size, other.origin_clean)
    }
}

#[derive(Default)]
struct PlaceholderState {
    latest: Option<PlaceholderFrame>,
    version: u64,
}

#[derive(Default)]
struct PlaceholderQueue {
    nodes: Vec<NodeId>,
    notified: bool,
}

/// Per-DOM cross-thread inbox collecting `<canvas>` node ids that have a new
/// committed placeholder frame. Shared via `Arc` because a [`PlaceholderSink`]
/// can move to a dedicated worker thread; `Mutex` holds only `NodeId` pushes
/// coalesced by each canvas's `AtomicBool`.
#[derive(Default)]
pub(crate) struct PlaceholderInbox {
    queue: Mutex<PlaceholderQueue>,
    waker: Mutex<Option<crate::PortWaker>>,
}

impl PlaceholderInbox {
    pub(crate) fn set_waker(&self, waker: crate::PortWaker) {
        *self.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    fn enqueue(&self, node: NodeId) {
        let should_wake = {
            let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            queue.nodes.push(node);
            if queue.notified {
                false
            } else {
                queue.notified = true;
                true
            }
        };
        if should_wake {
            let waker = self
                .waker
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(waker) = waker {
                waker();
            }
        }
    }

    fn drain(&self) -> Vec<NodeId> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.notified = false;
        std::mem::take(&mut queue.nodes)
    }
}

struct PlaceholderShared {
    state: Mutex<PlaceholderState>,
    /// Coalesces repeated commits on the same canvas so a fast worker only
    /// locks `inbox.queue` once per main-thread drain.
    queued: AtomicBool,
    node: NodeId,
    inbox: Arc<PlaceholderInbox>,
}

/// Sender half held by a placeholder-linked `OffscreenCanvas`. Moves with the
/// canvas on same-process transfer (`DedicatedWorker` / same-site iframe);
/// cross-process messages containing a `PlaceholderSink` degrade to
/// `locked_to_agent_cluster` (`messageerror`).
pub struct PlaceholderSink {
    shared: Arc<PlaceholderShared>,
}

impl PlaceholderSink {
    fn presented(&self) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        let state = self.shared.state.lock();
        let state = state.unwrap_or_else(PoisonError::into_inner);
        match state.latest.as_ref()?.presented.as_ref()? {
            PresentedBy::Context2d { canvas, .. } => Some(Arc::clone(canvas)),
            PresentedBy::WebGl(_) => None,
        }
    }

    fn commit(&self, frame: PlaceholderFrame) {
        {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.latest.as_ref().is_some_and(|last| last.is_as(&frame)) {
                return;
            }
            state.latest = Some(frame);
            state.version = state.version.wrapping_add(1);
        }
        // `SeqCst` pairs with the `SeqCst` clear before reading `state` in
        // `apply_placeholder_frames` so an update committed concurrently with a
        // drain is never lost.
        if !self.shared.queued.swap(true, Ordering::SeqCst) {
            self.shared.inbox.enqueue(self.shared.node);
        }
    }
}

struct PlaceholderApplied {
    frame: PlaceholderFrame,
    version: u64,
}

/// Receiver half stored on `ElementData::canvas_placeholder` once
/// `HTMLCanvasElement.transferControlToOffscreen()` succeeds (Blink's
/// `OffscreenCanvasPlaceholder`).
#[derive(GcObject)]
pub struct CanvasPlaceholder {
    shared: External<Arc<PlaceholderShared>>,
    applied: External<Cell<Option<Box<PlaceholderApplied>>>>,
}

/// Payload moved when transferring an `OffscreenCanvas` via `postMessage` or
/// `structuredClone`.
pub struct TransferredOffscreenCanvas {
    pub width: u64,
    pub height: u64,
    pub placeholder: Option<PlaceholderSink>,
    /// Preserves pending pre-transfer resizes on a placeholder-linked canvas
    /// so the receiver commits the updated dimensions at the end of its task.
    pub dirty: bool,
}

/// An `OffscreenCanvas`'s state on an [`EventTargetImpl`] (Blink's
/// `OffscreenCanvas`).
#[derive(GcObject)]
pub struct OffscreenCanvasData {
    width: Cell<u64>,
    height: Cell<u64>,
    /// [`OffscreenCanvasMode`] as a byte.
    mode: Cell<u8>,
    /// Fast-path flag mirroring `placeholder.is_some()` so 2D draw calls on
    /// ordinary offscreen canvases avoid touching the `External` cell.
    has_placeholder: Cell<bool>,
    placeholder_dirty: Cell<bool>,
    placeholder: External<Cell<Option<PlaceholderSink>>>,
    context_2d: Member<OffscreenCanvasRenderingContext2d>,
    bitmap_renderer: Member<ImageBitmapRenderingContext>,
    webgl_context: Member<WebGlRenderingContext>,
}

/// An immutable decoded bitmap ready for painting (Blink's `ImageBitmap`).
/// `data` becomes `None` once closed (`close()`) or consumed
/// (`transferFromImageBitmap()` / transfer).
#[derive(GcObject)]
pub struct ImageBitmap {
    data: External<Cell<Option<Box<ImageBitmapData>>>>,
    wrapper: JsEdge,
}

/// A canvas that has a context: an element, or an `OffscreenCanvas` (Blink's
/// `CanvasRenderingContextHost`).
#[derive(Clone, Copy)]
pub enum CanvasHost<'gc> {
    Html(NodeRef<'gc>),
    Offscreen(Gc<'gc, EventTargetImpl>),
}

impl<'gc> From<NodeRef<'gc>> for CanvasHost<'gc> {
    fn from(canvas: NodeRef<'gc>) -> Self {
        Self::Html(canvas)
    }
}

impl<'gc> From<Gc<'gc, EventTargetImpl>> for CanvasHost<'gc> {
    fn from(canvas: Gc<'gc, EventTargetImpl>) -> Self {
        Self::Offscreen(canvas)
    }
}

/// HTML's `ImageBitmapRenderingContext` (`getContext("bitmaprenderer")`,
/// Blink's `ImageBitmapRenderingContext`). Holds the transferred output bitmap
/// (if any) at its own intrinsic dimensions; `None` represents a blank bitmap
/// at the owning canvas's `width` × `height` attribute size.
#[derive(GcObject)]
pub struct ImageBitmapRenderingContext {
    html_canvas: Member<Node>,
    offscreen_canvas: Member<EventTargetImpl>,
    alpha: bool,
    bitmap: External<Cell<Option<Box<ImageBitmapData>>>>,
    wrapper: JsEdge,
}

/// A pending `createImageBitmap()` call waiting for off-thread pixel work.
#[derive(GcObject)]
pub(crate) struct ImageBitmapPending {
    id: u64,
    context: Member<ExecutionContext>,
    promise: u64,
    bitmap: External<Cell<Option<Box<ImageBitmapData>>>>,
}

/// Off-thread `createImageBitmap()` work item submitted to the host
/// ([`crate::DomSink::submit_image_bitmap_job`]).
#[derive(Debug)]
pub struct ImageBitmapJob {
    pub id: u64,
    pub source: ImageBitmapSourceData,
    pub options: ImageBitmapOptions,
}

/// A `<canvas>`'s 2D context (Blink's `CanvasRenderingContext2D`).
#[derive(GcObject)]
pub struct CanvasRenderingContext2d {
    /// Its canvas element (HTML's `canvas` attribute), which keeps it.
    canvas: Member<Node>,
    settings: External<Box<CanvasSettings>>,
    /// Taken and put back (a move, no borrow).
    data: External<Cell<Option<Box<CanvasData>>>>,
    /// Each level's styles' gradients and patterns, fill and stroke
    /// (`style_slot`), for every level the stack has had: those above the
    /// current one empty.
    styles: Member<HeapVector<CanvasStyleSlot>>,
    wrapper: JsEdge,
}

/// An `OffscreenCanvas`'s 2D context (Blink's
/// `OffscreenCanvasRenderingContext2D`), kept as a distinct GC type so its
/// prototype and receiver checks stay statically separated from
/// [`CanvasRenderingContext2d`].
#[derive(GcObject)]
pub struct OffscreenCanvasRenderingContext2d {
    /// Its `OffscreenCanvas` event target (HTML's `canvas` attribute).
    canvas: Member<EventTargetImpl>,
    settings: External<Box<CanvasSettings>>,
    /// Taken and put back (a move, no borrow).
    data: External<Cell<Option<Box<CanvasData>>>>,
    /// Same per-level fill/stroke style slot layout as
    /// [`CanvasRenderingContext2d`].
    styles: Member<HeapVector<CanvasStyleSlot>>,
    wrapper: JsEdge,
}

/// The 2D context of one of a DOM's `OffscreenCanvas`es, as long as its page can reach it.
#[derive(GcObject)]
pub(crate) struct OffscreenContextRef {
    context: WeakMember<OffscreenCanvasRenderingContext2d>,
}

/// Either a `<canvas>` or an `OffscreenCanvas` 2D context (Blink's
/// `BaseRenderingContext2D` handle).
#[derive(Clone, Copy)]
pub enum CanvasContext2dRef<'gc> {
    Html(Gc<'gc, CanvasRenderingContext2d>),
    Offscreen(Gc<'gc, OffscreenCanvasRenderingContext2d>),
}

/// One of a level's two styles' objects: its gradient or its pattern, if
/// it is one (the other empty).
#[derive(GcObject)]
pub struct CanvasStyleSlot {
    gradient: Member<CanvasGradient>,
    pattern: Member<CanvasPattern>,
}

/// A style's object, a gradient or a pattern.
#[derive(Clone, Copy)]
pub enum CanvasStyleObject<'gc> {
    Gradient(Gc<'gc, CanvasGradient>),
    Pattern(Gc<'gc, CanvasPattern>),
}

/// A `CanvasGradient` (Blink's): its geometry and stops, added to by
/// `addColorStop`; of no realm (no window keeps it).
#[derive(GcObject)]
pub struct CanvasGradient {
    /// Taken and put back.
    data: External<Cell<Option<Box<CanvasGradientData>>>>,
    wrapper: JsEdge,
}

/// A `CanvasPattern` (Blink's): its image as it was when made, how it
/// tiles, and its transform (`setTransform`); of no realm.
#[derive(GcObject)]
pub struct CanvasPattern {
    /// Taken and put back.
    data: External<Cell<Option<Box<CanvasPatternData>>>>,
    wrapper: JsEdge,
}

/// A `Path2D` (Blink's `Path2D`): its path, which its `CanvasPath`
/// methods build and a context fills, strokes, clips to or hit tests as it
/// is then; taken out and put back; of no realm.
#[derive(GcObject)]
pub struct Path2d {
    path: External<Cell<Option<Box<gfx::Path>>>>,
    wrapper: JsEdge,
}

/// A `TextMetrics` (Blink's): `measureText`'s numbers, as they were when it
/// was made; of no realm.
#[derive(GcObject)]
pub struct TextMetrics {
    values: External<TextMetricsValues>,
    wrapper: JsEdge,
}

/// The fonts a document's canvases were given, parsed (Blink's
/// `CanvasFontCache`): a context that is set one again, or another
/// canvas's, doesn't parse it again; none for a string that isn't a font.
/// Up to `MAX_CACHED_FONTS`, the first parsed let go first.
#[derive(Default)]
pub struct CanvasFontCache {
    fonts: std::collections::HashMap<String, Option<css::SpecifiedCanvasFont>>,
    order: std::collections::VecDeque<String>,
}

/// How many fonts a document's cache keeps (Blink's
/// `CanvasFontCache::MaxFonts` for a page in the foreground).
pub const MAX_CACHED_FONTS: usize = 50;

/// A gradient's geometry, and its stops in the order they were added.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasGradientData {
    pub kind: CanvasGradientKind,
    pub stops: Vec<CanvasColorStop>,
}

/// An `ImageData` (Blink's): its size, color space, and its pixels, the
/// engine's `Uint8ClampedArray` (set as it is made, by the front end).
#[derive(GcObject)]
pub struct ImageData {
    width: u32,
    height: u32,
    /// `PredefinedColorSpace` as a byte (`color_space_code`).
    color_space: u8,
    data: JsEdge,
    wrapper: JsEdge,
}

/// A `toBlob` callback or `OffscreenCanvas.convertToBlob` promise call
/// waiting for its encoded file (HTML's "serialize as a file"): its number,
/// either its `<canvas>` (`toBlob`) or execution context + promise id
/// (`convertToBlob`), the file's encoding kind (`PNG`, `JPEG`, or `WebP`),
/// and the resulting `Blob` once encoded (none if encoding failed).
#[derive(GcObject)]
pub struct CanvasBlobCallback {
    id: u64,
    canvas: Member<Node>,
    context: Member<ExecutionContext>,
    has_promise: bool,
    promise: u64,
    encoding_kind: u8,
    blob: Member<Blob>,
    callback: JsEdge,
}

fn encoding_kind(encoding: ImageEncoding) -> u8 {
    match encoding {
        ImageEncoding::Png => 0,
        ImageEncoding::Jpeg { .. } => 1,
        ImageEncoding::Webp => 2,
    }
}

fn encoding_mime(kind: u8) -> &'static str {
    match kind {
        1 => "image/jpeg",
        2 => "image/webp",
        _ => "image/png",
    }
}

/// What a `toBlob` call is to encode ([`crate::DomSink::submit_canvas_encode`]):
/// the call's number, the bitmap (none for one with no pixels: no file), and
/// the encoding.
#[derive(Debug, Clone)]
pub struct CanvasEncode {
    pub id: u64,
    pub bitmap: Option<ExportBitmap>,
    pub encoding: ImageEncoding,
}

fn color_space_code(space: PredefinedColorSpace) -> u8 {
    match space {
        PredefinedColorSpace::Srgb => 0,
        PredefinedColorSpace::DisplayP3 => 1,
    }
}

/// The slot of `level`'s `target` style.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "level < states.len() <= isize::MAX, so level * 2 + 1 <= usize::MAX"
)]
fn style_slot(level: usize, target: CanvasStyleTarget) -> usize {
    level * 2
        + match target {
            CanvasStyleTarget::Fill => 0,
            CanvasStyleTarget::Stroke => 1,
        }
}

fn offscreen_bitmap_size((width, height): (u64, u64)) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    match (u32::try_from(width), u32::try_from(height)) {
        (Ok(w), Ok(h)) => (w, h),
        // Non-zero size beyond `u32::MAX`: exceeds `is_valid_bitmap_size` while
        // staying distinct from zero-sized canvases.
        _ => (u32::MAX, u32::MAX),
    }
}

fn parse_canvas_font_cached(
    cell: &Cell<Option<Box<CanvasFontCache>>>,
    text: &str,
) -> Option<css::SpecifiedCanvasFont> {
    let mut cache = cell.take().unwrap_or_default();
    let parsed = match cache.fonts.get(text) {
        Some(parsed) => parsed.clone(),
        None => {
            let parsed = css::parse_canvas_font(text);
            if cache.order.len() >= MAX_CACHED_FONTS
                && let Some(oldest) = cache.order.pop_front()
            {
                cache.fonts.remove(&oldest);
            }
            cache.fonts.insert(text.to_owned(), parsed.clone());
            cache.order.push_back(text.to_owned());
            parsed
        }
    };
    cell.set(Some(cache));
    parsed
}

fn offscreen_placeholder_size((width, height): (u64, u64)) -> (u32, u32) {
    (
        u32::try_from(width).unwrap_or(u32::MAX),
        u32::try_from(height).unwrap_or(u32::MAX),
    )
}

impl<'gc> Cx<'_, 'gc> {
    /// A new `OffscreenCanvas` belonging to `context`, with initial bitmap
    /// dimensions `width` × `height` (`0..=2^53 - 1`).
    pub fn create_offscreen_canvas(
        &self,
        context: Gc<'gc, ExecutionContext>,
        width: u64,
        height: u64,
    ) -> Gc<'gc, EventTargetImpl> {
        self.alloc_offscreen_canvas(context, width, height, None, false)
    }

    /// Creates a new `OffscreenCanvas` in `context` from a transferred payload.
    pub fn create_offscreen_canvas_from_transfer(
        &self,
        context: Gc<'gc, ExecutionContext>,
        transferred: TransferredOffscreenCanvas,
    ) -> Gc<'gc, EventTargetImpl> {
        self.alloc_offscreen_canvas(
            context,
            transferred.width,
            transferred.height,
            transferred.placeholder,
            transferred.dirty,
        )
    }

    fn alloc_offscreen_canvas(
        &self,
        context: Gc<'gc, ExecutionContext>,
        width: u64,
        height: u64,
        placeholder: Option<PlaceholderSink>,
        dirty: bool,
    ) -> Gc<'gc, EventTargetImpl> {
        let has_placeholder = placeholder.is_some();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            OffscreenCanvasDataInit {
                width: Cell::new(width),
                height: Cell::new(height),
                mode: Cell::new(OffscreenCanvasMode::None as u8),
                has_placeholder: Cell::new(has_placeholder),
                placeholder_dirty: Cell::new(false),
                placeholder: External::new(Cell::new(placeholder)),
                context_2d: None,
                bitmap_renderer: None,
                webgl_context: None,
            },
        );
        let target = self.create_event_target();
        target.offscreen_canvas.set(self.gc, Some(data));
        self.set_event_target_context(target, Some(context));
        if has_placeholder && dirty {
            self.mark_offscreen_placeholder_dirty(target);
        }
        target
    }

    /// Whether `target` is an `OffscreenCanvas`.
    pub fn is_offscreen_canvas(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.offscreen_canvas.get(self.gc).is_some()
    }

    fn offscreen_canvas_data(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
    ) -> Gc<'gc, OffscreenCanvasData> {
        canvas
            .offscreen_canvas
            .get(self.gc)
            .expect("an OffscreenCanvas's data")
    }

    /// `canvas`'s stored `[EnforceRange] unsigned long long` dimensions.
    pub fn offscreen_canvas_size(&self, canvas: Gc<'gc, EventTargetImpl>) -> (u64, u64) {
        let data = self.offscreen_canvas_data(canvas);
        (data.width.get(), data.height.get())
    }

    /// `canvas`'s dimensions mapped to `u32` for bitmap allocation checks.
    pub fn offscreen_canvas_bitmap_size(&self, canvas: Gc<'gc, EventTargetImpl>) -> (u32, u32) {
        offscreen_bitmap_size(self.offscreen_canvas_size(canvas))
    }

    /// `canvas`'s dimensions mapped to `u32` preserving each axis independently
    /// when updating a placeholder `<canvas>` (so `0 × 40` stays `0 × 40`).
    pub fn offscreen_canvas_placeholder_size(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
    ) -> (u32, u32) {
        offscreen_placeholder_size(self.offscreen_canvas_size(canvas))
    }

    /// The size of `canvas`, whichever it is, for whoever draws on it.
    pub fn canvas_host_size(&self, canvas: CanvasHost<'gc>) -> gfx::Size {
        let (width, height) = match canvas {
            CanvasHost::Html(canvas) => self.canvas_size(canvas),
            CanvasHost::Offscreen(canvas) => self.offscreen_canvas_placeholder_size(canvas),
        };
        gfx::Size::new(width, height)
    }

    /// The document that `canvas` is in: none in a worker.
    pub fn canvas_host_document(&self, canvas: CanvasHost<'gc>) -> Option<NodeId> {
        match canvas {
            CanvasHost::Html(canvas) => Some(self.node_id(self.document_of(canvas))),
            CanvasHost::Offscreen(canvas) => {
                self.context_document_id(self.offscreen_canvas_execution_context(canvas)?)
            }
        }
    }

    /// `canvas`'s current offscreen context mode.
    pub fn offscreen_canvas_mode(&self, canvas: Gc<'gc, EventTargetImpl>) -> OffscreenCanvasMode {
        OffscreenCanvasMode::from_code(self.offscreen_canvas_data(canvas).mode.get())
    }

    /// Marks `canvas` detached (neutered): size becomes 0 × 0 and no context
    /// may be created or exported afterwards.
    pub fn set_offscreen_canvas_detached(&self, canvas: Gc<'gc, EventTargetImpl>) {
        let data = self.offscreen_canvas_data(canvas);
        data.width.set(0);
        data.height.set(0);
        data.mode.set(OffscreenCanvasMode::Detached as u8);
        data.has_placeholder.set(false);
        data.placeholder_dirty.set(false);
        let _ = data.placeholder.take();
        data.context_2d.set(self.gc, None);
        data.bitmap_renderer.set(self.gc, None);
        data.webgl_context.set(self.gc, None);
    }

    /// Moves `canvas`'s `(width, height, placeholder)` out and detaches it
    /// (`OffscreenCanvas` transfer steps; caller has verified `mode == None`).
    pub fn take_offscreen_canvas_for_transfer(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
    ) -> TransferredOffscreenCanvas {
        let data = self.offscreen_canvas_data(canvas);
        let transferred = TransferredOffscreenCanvas {
            width: data.width.get(),
            height: data.height.get(),
            placeholder: data.placeholder.take(),
            dirty: data.placeholder_dirty.get(),
        };
        data.width.set(0);
        data.height.set(0);
        data.mode.set(OffscreenCanvasMode::Detached as u8);
        data.has_placeholder.set(false);
        data.placeholder_dirty.set(false);
        data.context_2d.set(self.gc, None);
        data.bitmap_renderer.set(self.gc, None);
        transferred
    }

    /// Marks a placeholder-linked `OffscreenCanvas` dirty so the end-of-task
    /// flush commits its latest frame to its placeholder `<canvas>`.
    pub fn mark_offscreen_placeholder_dirty(&self, canvas: Gc<'gc, EventTargetImpl>) {
        let data = self.offscreen_canvas_data(canvas);
        if !data.has_placeholder.get() || data.placeholder_dirty.get() {
            return;
        }
        data.placeholder_dirty.set(true);
        if OffscreenCanvasMode::from_code(data.mode.get()) == OffscreenCanvasMode::WebGl {
            // It waits for the next frame, which there is to be.
            self.canvases_drew();
        }
        let slot = &self.changes.dirty_placeholders;
        let list = match slot.take() {
            Some(list) => list,
            None => Persistent::new(self.gc, HeapVector::new(self.gc, 1)),
        };
        list.get(self.gc).push(self.gc, canvas);
        slot.set(Some(list));
    }

    /// Whether any live (still attached, non-detached) placeholder-linked
    /// `OffscreenCanvas` is waiting to be flushed to its placeholder `<canvas>`.
    /// Drops a stale queue whose entries were all transferred away before flush.
    pub fn has_dirty_offscreen_placeholders(&self) -> bool {
        let slot = &self.changes.dirty_placeholders;
        let Some(list) = slot.take() else {
            return false;
        };
        let entries = list.get(self.gc);
        let has_live = (0..entries.len()).any(|index| {
            entries.get(self.gc, index).is_some_and(|canvas| {
                let data = self.offscreen_canvas_data(canvas);
                data.placeholder_dirty.get()
                    && data.has_placeholder.get()
                    && OffscreenCanvasMode::from_code(data.mode.get())
                        != OffscreenCanvasMode::Detached
            })
        });
        if has_live {
            slot.set(Some(list));
        }
        has_live
    }

    /// Drains all dirty placeholder-linked `OffscreenCanvas` objects queued
    /// since the last flush (clearing each object's dirty flag), but those
    /// that wait for what `flush` isn't.
    pub fn take_dirty_offscreen_placeholders(
        &self,
        flush: PlaceholderFlush,
    ) -> Vec<Gc<'gc, EventTargetImpl>> {
        let Some(list) = self.changes.dirty_placeholders.take() else {
            return Vec::new();
        };
        let entries = list.get(self.gc);
        let mut out = Vec::with_capacity(entries.len());
        let waiting = HeapVector::new(self.gc, 0);
        for index in 0..entries.len() {
            if let Some(canvas) = entries.get(self.gc, index) {
                let data = self.offscreen_canvas_data(canvas);
                let mode = OffscreenCanvasMode::from_code(data.mode.get());
                if mode == OffscreenCanvasMode::WebGl && flush == PlaceholderFlush::Task {
                    waiting.push(self.gc, canvas);
                    continue;
                }
                data.placeholder_dirty.set(false);
                if data.has_placeholder.get() && mode != OffscreenCanvasMode::Detached {
                    out.push(canvas);
                }
            }
        }
        if !waiting.is_empty() {
            let waiting = Persistent::new(self.gc, waiting);
            self.changes.dirty_placeholders.set(Some(waiting));
        }
        out
    }

    /// Publishes `frame` to `canvas`'s linked placeholder `<canvas>`, if any.
    pub fn commit_offscreen_placeholder(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
        frame: PlaceholderFrame,
    ) {
        let cell = &self.offscreen_canvas_data(canvas).placeholder;
        if let Some(sink) = cell.take() {
            sink.commit(frame);
            cell.set(Some(sink));
        }
    }

    /// What `canvas`'s linked placeholder `<canvas>` was told last to show of its 2D context,
    /// if that is drawn past the page: the next goes there too.
    pub fn offscreen_presented(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        let cell = &self.offscreen_canvas_data(canvas).placeholder;
        let sink = cell.take()?;
        let presented = sink.presented();
        cell.set(Some(sink));
        presented
    }

    /// Sets `canvas`'s `width` (no-op if detached) and resets any attached 2D
    /// context and `origin_clean` flag even when the value is unchanged.
    pub fn set_offscreen_canvas_width(&self, canvas: Gc<'gc, EventTargetImpl>, width: u64) {
        let data = self.offscreen_canvas_data(canvas);
        if OffscreenCanvasMode::from_code(data.mode.get()) == OffscreenCanvasMode::Detached {
            return;
        }
        data.width.set(width);
        self.reset_offscreen_context_for_resize(canvas, data);
    }

    /// Sets `canvas`'s `height` (no-op if detached) and resets any attached 2D
    /// context and `origin_clean` flag even when the value is unchanged.
    pub fn set_offscreen_canvas_height(&self, canvas: Gc<'gc, EventTargetImpl>, height: u64) {
        let data = self.offscreen_canvas_data(canvas);
        if OffscreenCanvasMode::from_code(data.mode.get()) == OffscreenCanvasMode::Detached {
            return;
        }
        data.height.set(height);
        self.reset_offscreen_context_for_resize(canvas, data);
    }

    fn reset_offscreen_context_for_resize(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
        data: Gc<'gc, OffscreenCanvasData>,
    ) {
        if let Some(context) = data.context_2d.get(self.gc) {
            let size = self.offscreen_canvas_bitmap_size(canvas);
            let ctx_ref = CanvasContext2dRef::Offscreen(context);
            self.reset_canvas_2d_context(ctx_ref, size);
            self.with_canvas_2d_data(ctx_ref, |canvas_data| canvas_data.origin_clean = true);
        }
        if let Some(renderer) = data.bitmap_renderer.get(self.gc) {
            renderer.into_ref().bitmap.set(None);
        }
        if let Some(context) = data.webgl_context.get(self.gc) {
            self.resize_webgl(context);
        }
        self.mark_offscreen_placeholder_dirty(canvas);
    }

    pub(crate) fn offscreen_canvas_webgl(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
    ) -> &'gc Member<WebGlRenderingContext> {
        let data = self.offscreen_canvas_data(canvas);
        &data.into_ref().webgl_context
    }

    pub(crate) fn set_offscreen_canvas_webgl(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
        context: Gc<'gc, WebGlRenderingContext>,
    ) {
        let data = self.offscreen_canvas_data(canvas);
        data.mode.set(OffscreenCanvasMode::WebGl as u8);
        data.webgl_context.set(self.gc, Some(context));
    }

    /// `canvas`'s 2D context, if `getContext("2d")` created one.
    pub fn offscreen_canvas_context_2d(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, OffscreenCanvasRenderingContext2d>> {
        self.offscreen_canvas_data(canvas).context_2d.get(self.gc)
    }

    /// Creates and binds `canvas`'s 2D context with `settings`.
    pub fn create_offscreen_canvas_context_2d(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
        settings: CanvasSettings,
    ) -> Gc<'gc, OffscreenCanvasRenderingContext2d> {
        let bitmap_size = self.offscreen_canvas_bitmap_size(canvas);
        let data = CanvasData::new(bitmap_size);
        let styles = HeapVector::new(self.gc, 2);
        for _ in 0..2 {
            styles.push(self.gc, self.new_style_slot());
        }
        let context = self.gc.alloc_in(
            &sites::OTHER,
            OffscreenCanvasRenderingContext2dInit {
                canvas: Some(canvas),
                settings: External::new(Box::new(settings)),
                data: External::new(Cell::new(Some(Box::new(data)))),
                styles: Some(styles),
                wrapper: (),
            },
        );
        let host = self.offscreen_canvas_data(canvas);
        host.mode.set(OffscreenCanvasMode::Context2d as u8);
        host.context_2d.set(self.gc, Some(context));
        self.remember_offscreen_context(context);
        if !settings.alpha {
            self.mark_offscreen_placeholder_dirty(canvas);
        }
        context
    }

    /// `context` is found by its bitmap from now on ([`Self::lose_offscreen_contexts`]).
    fn remember_offscreen_context(&self, context: Gc<'gc, OffscreenCanvasRenderingContext2d>) {
        let slot = &self.changes.offscreen_contexts;
        let contexts = slot
            .take()
            .unwrap_or_else(|| Persistent::new(self.gc, HeapVector::new(self.gc, 1)));
        let all = contexts.get(self.gc);
        crate::intersection::prune(self, all, |one: Gc<'gc, OffscreenContextRef>| {
            one.context.get(self.gc).is_some()
        });
        let one = OffscreenContextRefInit {
            context: Some(context),
        };
        all.push(self.gc, self.gc.alloc_in(&sites::OTHER, one));
        slot.set(Some(contexts));
    }

    /// The `OffscreenCanvas` owning `context`.
    pub fn offscreen_canvas_context_canvas(
        &self,
        context: Gc<'gc, OffscreenCanvasRenderingContext2d>,
    ) -> Gc<'gc, EventTargetImpl> {
        context
            .canvas
            .get(self.gc)
            .expect("an offscreen context's canvas")
    }

    /// `canvas`'s owning execution context (window or worker).
    pub fn offscreen_canvas_execution_context(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        self.target_context(crate::TargetRef::EventTarget(canvas))
    }

    pub(crate) fn offscreen_canvas_context_wrapper_edge(
        &self,
        context: Gc<'gc, OffscreenCanvasRenderingContext2d>,
    ) -> &'gc JsEdge {
        &context.into_ref().wrapper
    }

    /// Settings of either a `<canvas>` or an `OffscreenCanvas` 2D context.
    pub fn canvas_2d_settings(&self, context: CanvasContext2dRef<'gc>) -> CanvasSettings {
        match context {
            CanvasContext2dRef::Html(context) => **context.into_ref().settings,
            CanvasContext2dRef::Offscreen(context) => **context.into_ref().settings,
        }
    }

    /// Runs `f` on `context`'s [`CanvasData`] (moved out and restored).
    ///
    /// # Panics
    ///
    /// If `f` re-enters the same context's data.
    pub fn with_canvas_2d_data<R>(
        &self,
        context: CanvasContext2dRef<'gc>,
        f: impl FnOnce(&mut CanvasData) -> R,
    ) -> R {
        let cell = match context {
            CanvasContext2dRef::Html(context) => context.into_ref().data.get(),
            CanvasContext2dRef::Offscreen(context) => context.into_ref().data.get(),
        };
        let mut data = cell.take().expect("a context's data, not taken already");
        let result = f(&mut data);
        cell.set(Some(data));
        result
    }

    /// Whether `element` is an HTML `<canvas>`.
    pub fn is_canvas(&self, element: NodeRef<'gc>) -> bool {
        self.is_html_named(element, names::local::CANVAS)
    }

    /// A `<canvas>`'s bitmap size, in CSS px (Blink's
    /// `HTMLCanvasElement::Size`): for a placeholder canvas, the latest
    /// committed offscreen size; otherwise its `width` and `height` attributes,
    /// each by HTML's rules for non-negative integers, 300 and 150 where
    /// missing or not one.
    pub fn canvas_size(&self, element: NodeRef<'gc>) -> (u32, u32) {
        if let Some(size) = self.canvas_placeholder_size(element) {
            return size;
        }
        let dimension = |name, default| {
            self.attribute_value_by_id(element, name)
                .and_then(|value| parse_non_negative_integer(&value.borrow().to_str()))
                .unwrap_or(default)
        };
        (
            dimension(names::local::WIDTH, DEFAULT_CANVAS_WIDTH),
            dimension(names::local::HEIGHT, DEFAULT_CANVAS_HEIGHT),
        )
    }

    /// Whether `canvas` has transferred its control to an `OffscreenCanvas`.
    pub fn is_canvas_placeholder(&self, canvas: NodeRef<'gc>) -> bool {
        self.existing_element_data(canvas)
            .and_then(|data| data.canvas_placeholder.get(self.gc))
            .is_some()
    }

    fn with_canvas_placeholder_applied<R>(
        &self,
        canvas: NodeRef<'gc>,
        f: impl FnOnce(&mut PlaceholderApplied) -> R,
    ) -> Option<R> {
        let placeholder = self
            .existing_element_data(canvas)?
            .canvas_placeholder
            .get(self.gc)?;
        let cell = &placeholder.into_ref().applied;
        let mut applied = cell.take()?;
        let result = f(&mut applied);
        cell.set(Some(applied));
        Some(result)
    }

    /// Committed `(width, height)` of a placeholder `<canvas>`, or `None` if
    /// `canvas` is not a placeholder.
    pub fn canvas_placeholder_size(&self, canvas: NodeRef<'gc>) -> Option<(u32, u32)> {
        self.with_canvas_placeholder_applied(canvas, |applied| applied.frame.size)
    }

    /// Latest applied [`PlaceholderFrame`] of a placeholder `<canvas>`, or
    /// `None` if `canvas` is not a placeholder.
    pub fn canvas_placeholder_snapshot(&self, canvas: NodeRef<'gc>) -> Option<PlaceholderFrame> {
        self.with_canvas_placeholder_applied(canvas, |applied| applied.frame.clone())
    }

    /// What is shown on a placeholder `<canvas>` past the page, if anything is.
    pub fn canvas_presented(&self, canvas: NodeRef<'gc>) -> Option<PresentedBy> {
        self.with_canvas_placeholder_applied(canvas, |applied| applied.frame.presented.clone())
            .flatten()
    }

    /// Transitions `canvas` (caller verified mode is `none`) into placeholder
    /// mode and returns its linked `OffscreenCanvas` owned by `exec_context`.
    pub fn transfer_control_to_offscreen(
        &self,
        canvas: NodeRef<'gc>,
        exec_context: Gc<'gc, ExecutionContext>,
    ) -> Gc<'gc, EventTargetImpl> {
        let size = self.canvas_size(canvas);
        let shared = Arc::new(PlaceholderShared {
            state: Mutex::new(PlaceholderState::default()),
            queued: AtomicBool::new(false),
            node: self.node_id(canvas),
            inbox: Arc::clone(&self.changes.placeholder_inbox),
        });
        let placeholder = self.gc.alloc_in(
            &sites::OTHER,
            CanvasPlaceholderInit {
                shared: External::new(Arc::clone(&shared)),
                applied: External::new(Cell::new(Some(Box::new(PlaceholderApplied {
                    frame: PlaceholderFrame {
                        size,
                        image: None,
                        origin_clean: true,
                        presented: None,
                    },
                    version: 0,
                })))),
            },
        );
        self.element_data(canvas)
            .canvas_placeholder
            .set(self.gc, Some(placeholder));
        self.alloc_offscreen_canvas(
            exec_context,
            u64::from(size.0),
            u64::from(size.1),
            Some(PlaceholderSink { shared }),
            false,
        )
    }

    /// Applies any newly committed frames waiting in this DOM's placeholder
    /// inbox to their `<canvas>` elements, returning whether any changed.
    pub fn apply_placeholder_frames(&self) -> bool {
        let nodes = self.changes.placeholder_inbox.drain();
        let mut changed = false;
        for node_id in nodes {
            let Some(element) = self.node_by_id(node_id) else {
                continue;
            };
            let Some(placeholder) = self
                .existing_element_data(element)
                .and_then(|data| data.canvas_placeholder.get(self.gc))
            else {
                continue;
            };
            let shared = placeholder.into_ref().shared.get();
            shared.queued.store(false, Ordering::SeqCst);
            let cell = &placeholder.into_ref().applied;
            let Some(mut applied) = cell.take() else {
                continue;
            };
            let incoming = {
                let state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.version != applied.version {
                    state.latest.clone().map(|frame| (state.version, frame))
                } else {
                    None
                }
            };
            let mut resized = false;
            let mut updated = false;
            if let Some((version, frame)) = incoming {
                resized = frame.size != applied.frame.size;
                *applied = PlaceholderApplied { frame, version };
                updated = true;
            }
            cell.set(Some(applied));
            if updated {
                if resized {
                    self.set_needs_reattach(element);
                }
                self.record_canvas_draw(element);
                changed = true;
            }
        }
        changed
    }

    /// `canvas`'s 2D context, if `getContext("2d")` made it one.
    pub fn canvas_context(
        &self,
        canvas: NodeRef<'gc>,
    ) -> Option<Gc<'gc, CanvasRenderingContext2d>> {
        self.existing_element_data(canvas)?
            .canvas_context
            .get(self.gc)
    }

    /// `canvas`'s 2D context made, with `settings`, for a bitmap of its
    /// size.
    pub fn create_canvas_context(
        &self,
        canvas: NodeRef<'gc>,
        settings: CanvasSettings,
    ) -> Gc<'gc, CanvasRenderingContext2d> {
        let data = CanvasData::new(self.canvas_size(canvas));
        let styles = HeapVector::new(self.gc, 2);
        for _ in 0..2 {
            styles.push(self.gc, self.new_style_slot());
        }
        let context = self.gc.alloc_in(
            &sites::OTHER,
            CanvasRenderingContext2dInit {
                canvas: Some(canvas),
                settings: External::new(Box::new(settings)),
                data: External::new(Cell::new(Some(Box::new(data)))),
                styles: Some(styles),
                wrapper: (),
            },
        );
        self.element_data(canvas)
            .canvas_context
            .set(self.gc, Some(context));
        context
    }

    pub fn canvas_context_canvas(
        &self,
        context: Gc<'gc, CanvasRenderingContext2d>,
    ) -> NodeRef<'gc> {
        context.canvas.get(self.gc).expect("a context's canvas")
    }

    pub fn canvas_context_settings(
        &self,
        context: Gc<'gc, CanvasRenderingContext2d>,
    ) -> CanvasSettings {
        **context.into_ref().settings
    }

    pub(crate) fn canvas_context_wrapper_edge(
        &self,
        context: Gc<'gc, CanvasRenderingContext2d>,
    ) -> &'gc JsEdge {
        &context.into_ref().wrapper
    }

    /// `f` on `context`'s data (taken out and put back: `f` can't reach
    /// it again).
    ///
    /// # Panics
    ///
    /// If `f` asks for the same context's data.
    pub fn with_canvas_data<R>(
        &self,
        context: Gc<'gc, CanvasRenderingContext2d>,
        f: impl FnOnce(&mut CanvasData) -> R,
    ) -> R {
        let cell = context.into_ref().data.get();
        let mut data = cell.take().expect("a context's data, not taken already");
        let result = f(&mut data);
        cell.set(Some(data));
        result
    }

    /// `canvas`'s context drew, or its bitmap was reset: the renderer
    /// draws it before the next frame (`take_canvas_draws`), and asks for
    /// that frame.
    pub fn record_canvas_draw(&self, canvas: NodeRef<'gc>) {
        let id = self.node_id(canvas);
        let mut draws = self.changes.canvas_draws.borrow_mut();
        if !draws.contains(&id) {
            draws.push(id);
        }
        self.canvases_drew();
    }

    /// There is something of a canvas's to show: the renderer asks for a
    /// frame.
    fn canvases_drew(&self) {
        let version = &self.changes.canvas_draws_version;
        version.set(version.get().wrapping_add(1));
    }

    /// How many times canvases drew: the rendering is asked for when it
    /// changes.
    pub fn canvas_draws_version(&self) -> u64 {
        self.changes.canvas_draws_version.get()
    }

    /// The canvases that drew since last taken, in the order they first
    /// did.
    pub fn take_canvas_draws(&self) -> Vec<NodeId> {
        std::mem::take(&mut *self.changes.canvas_draws.borrow_mut())
    }

    /// `canvases` keep waiting to be drawn (not shown in a frame yet),
    /// before any that drew since.
    pub fn keep_canvas_draws(&self, canvases: Vec<NodeId>) {
        let mut draws = self.changes.canvas_draws.borrow_mut();
        let since = std::mem::replace(&mut *draws, canvases);
        for id in since {
            if !draws.contains(&id) {
                draws.push(id);
            }
        }
    }

    fn new_style_slot(&self) -> Gc<'gc, CanvasStyleSlot> {
        self.gc.alloc_in(
            &sites::OTHER,
            CanvasStyleSlotInit {
                gradient: None,
                pattern: None,
            },
        )
    }

    fn style_slots_2d(
        &self,
        context: CanvasContext2dRef<'gc>,
    ) -> Gc<'gc, HeapVector<CanvasStyleSlot>> {
        match context {
            CanvasContext2dRef::Html(context) => context.styles.get(self.gc),
            CanvasContext2dRef::Offscreen(context) => context.styles.get(self.gc),
        }
        .expect("a context's slots")
    }

    fn slot(
        &self,
        slots: Gc<'gc, HeapVector<CanvasStyleSlot>>,
        level: usize,
        target: CanvasStyleTarget,
    ) -> Gc<'gc, CanvasStyleSlot> {
        slots
            .get(self.gc, style_slot(level, target))
            .expect("a slot for each level the stack has had")
    }

    /// `save()`: the state pushed (`canvas::context::save`), its styles'
    /// gradients and patterns with it.
    pub fn save_canvas_2d_state(&self, context: CanvasContext2dRef<'gc>) {
        let (below, level) = self.with_canvas_2d_data(context, |data| {
            let below = data.level();
            canvas::context::save(data);
            (below, data.level())
        });
        let slots = self.style_slots_2d(context);
        while slots.len() <= style_slot(level, CanvasStyleTarget::Stroke) {
            slots.push(self.gc, self.new_style_slot());
        }
        for target in [CanvasStyleTarget::Fill, CanvasStyleTarget::Stroke] {
            let (from, to) = (
                self.slot(slots, below, target),
                self.slot(slots, level, target),
            );
            to.gradient.set(self.gc, from.gradient.get(self.gc));
            to.pattern.set(self.gc, from.pattern.get(self.gc));
        }
    }

    /// `save()` on an HTML `<canvas>` 2D context.
    pub fn save_canvas_state(&self, context: Gc<'gc, CanvasRenderingContext2d>) {
        self.save_canvas_2d_state(CanvasContext2dRef::Html(context));
    }

    /// `restore()`: the state popped (`canvas::context::restore`), its
    /// styles' gradients and patterns let go of; `false` (and nothing) with none pushed.
    pub fn restore_canvas_2d_state(&self, context: CanvasContext2dRef<'gc>) -> bool {
        let popped = self.with_canvas_2d_data(context, |data| {
            let popped = data.level();
            canvas::context::restore(data).then_some(popped)
        });
        let Some(popped) = popped else {
            return false;
        };
        self.clear_canvas_2d_styles(context, popped..=popped);
        true
    }

    /// `restore()` on an HTML `<canvas>` 2D context.
    pub fn restore_canvas_state(&self, context: Gc<'gc, CanvasRenderingContext2d>) -> bool {
        self.restore_canvas_2d_state(CanvasContext2dRef::Html(context))
    }

    /// HTML's "reset the rendering context to its default state", for a
    /// bitmap of `size` (`CanvasData::reset`), every level's gradients and
    /// patterns let go of.
    pub fn reset_canvas_2d_context(&self, context: CanvasContext2dRef<'gc>, size: (u32, u32)) {
        let levels = self.with_canvas_2d_data(context, |data| {
            let levels = data.states.len();
            data.reset(size);
            levels
        });
        self.clear_canvas_2d_styles(context, 0..levels);
    }

    /// The context of `canvas` is lost, if `bitmap` is its: that is gone (HTML's "context
    /// lost steps"). Its page hears of it in a task of its own, and it has another after that
    /// if script lets it ([`Self::restore_canvas_context`]); at once if there is no one to
    /// hear it.
    pub fn lose_canvas_context(&self, canvas: NodeRef<'gc>, bitmap: &Arc<CanvasResource>) {
        if let Some(context) = self.canvas_context(canvas) {
            let context = CanvasContext2dRef::Html(context);
            self.lose_context_2d(context, |its| Arc::ptr_eq(its, bitmap));
        }
    }

    /// As [`Self::lose_canvas_context`], of each `OffscreenCanvas` whose bitmap is one of
    /// `lost`.
    pub fn lose_offscreen_contexts(&self, lost: &[Arc<CanvasResource>]) {
        let slot = &self.changes.offscreen_contexts;
        let Some(contexts) = slot.take() else {
            return;
        };
        let all = contexts.get(self.gc);
        slot.set(Some(contexts));
        for index in 0..all.len() {
            let context = all.get(self.gc, index);
            if let Some(context) = context.and_then(|it| it.context.get(self.gc)) {
                let context = CanvasContext2dRef::Offscreen(context);
                self.lose_context_2d(context, |its| {
                    lost.iter().any(|bitmap| Arc::ptr_eq(its, bitmap))
                });
            }
        }
    }

    /// How many contexts, or places of those that are gone, [`Self::lose_offscreen_contexts`]
    /// looks at.
    pub fn offscreen_contexts_for_testing(&self) -> usize {
        let slot = &self.changes.offscreen_contexts;
        let contexts = slot.take();
        let count = contexts.as_ref().map_or(0, |it| it.get(self.gc).len());
        slot.set(contexts);
        count
    }

    fn lose_context_2d(
        &self,
        context: CanvasContext2dRef<'gc>,
        is_lost: impl FnOnce(&Arc<CanvasResource>) -> bool,
    ) {
        let size = self.with_canvas_2d_data(context, |data| {
            let its = data.resource.as_ref();
            its.is_some_and(is_lost).then_some(data.size)
        });
        let Some(size) = size else {
            return;
        };
        self.reset_canvas_2d_context(context, size);
        let canvas = match context {
            CanvasContext2dRef::Html(context) => self.canvas_context_canvas(context).into(),
            CanvasContext2dRef::Offscreen(context) => {
                self.offscreen_canvas_context_canvas(context).into()
            }
        };
        let is_to_hear = self.queue_canvas_lost_task(canvas);
        self.with_canvas_2d_data(context, |data| data.is_lost = is_to_hear);
        // There is nothing on it.
        match canvas {
            CanvasHost::Html(canvas) => self.record_canvas_draw(canvas),
            CanvasHost::Offscreen(canvas) => self.mark_offscreen_placeholder_dirty(canvas),
        }
    }

    /// The context of `canvas`, which is lost, has another bitmap, with nothing on it.
    pub fn restore_canvas_context(&self, canvas: CanvasHost<'gc>) {
        let context = match canvas {
            CanvasHost::Html(canvas) => self.canvas_context(canvas).map(CanvasContext2dRef::Html),
            CanvasHost::Offscreen(canvas) => self
                .offscreen_canvas_context_2d(canvas)
                .map(CanvasContext2dRef::Offscreen),
        };
        if let Some(context) = context {
            self.with_canvas_2d_data(context, |data| {
                data.drop_drawn();
                data.is_lost = false;
            });
        }
    }

    /// Resets an HTML `<canvas>` 2D context.
    pub fn reset_canvas_context(
        &self,
        context: Gc<'gc, CanvasRenderingContext2d>,
        size: (u32, u32),
    ) {
        self.reset_canvas_2d_context(CanvasContext2dRef::Html(context), size);
    }

    fn clear_canvas_2d_styles(
        &self,
        context: CanvasContext2dRef<'gc>,
        levels: impl IntoIterator<Item = usize>,
    ) {
        let slots = self.style_slots_2d(context);
        for level in levels {
            for target in [CanvasStyleTarget::Fill, CanvasStyleTarget::Stroke] {
                if let Some(slot) = slots.get(self.gc, style_slot(level, target)) {
                    slot.gradient.set(self.gc, None);
                    slot.pattern.set(self.gc, None);
                }
            }
        }
    }

    /// The current state's `target` style's gradient or pattern, if it is
    /// one.
    pub fn canvas_2d_style_object(
        &self,
        context: CanvasContext2dRef<'gc>,
        target: CanvasStyleTarget,
    ) -> Option<CanvasStyleObject<'gc>> {
        let level = self.with_canvas_2d_data(context, |data| data.level());
        let slot = self.slot(self.style_slots_2d(context), level, target);
        match slot.gradient.get(self.gc) {
            Some(gradient) => Some(CanvasStyleObject::Gradient(gradient)),
            None => slot.pattern.get(self.gc).map(CanvasStyleObject::Pattern),
        }
    }

    /// The current state's `target` style's object on an HTML `<canvas>` 2D context.
    pub fn canvas_style_object(
        &self,
        context: Gc<'gc, CanvasRenderingContext2d>,
        target: CanvasStyleTarget,
    ) -> Option<CanvasStyleObject<'gc>> {
        self.canvas_2d_style_object(CanvasContext2dRef::Html(context), target)
    }

    /// The current state's `target` style made `style`, its gradient or
    /// pattern (if it is one: `CanvasStyle::Gradient`, `Pattern`) kept in
    /// its slot.
    pub fn set_canvas_2d_style(
        &self,
        context: CanvasContext2dRef<'gc>,
        target: CanvasStyleTarget,
        style: CanvasStyle,
        object: Option<CanvasStyleObject<'gc>>,
    ) {
        let level = self.with_canvas_2d_data(context, |data| {
            let state = data.state_mut();
            match target {
                CanvasStyleTarget::Fill => state.fill_style = style,
                CanvasStyleTarget::Stroke => state.stroke_style = style,
            }
            data.level()
        });
        let slot = self.slot(self.style_slots_2d(context), level, target);
        let (gradient, pattern) = match object {
            Some(CanvasStyleObject::Gradient(gradient)) => (Some(gradient), None),
            Some(CanvasStyleObject::Pattern(pattern)) => (None, Some(pattern)),
            None => (None, None),
        };
        slot.gradient.set(self.gc, gradient);
        slot.pattern.set(self.gc, pattern);
    }

    /// Sets a style on an HTML `<canvas>` 2D context.
    pub fn set_canvas_style(
        &self,
        context: Gc<'gc, CanvasRenderingContext2d>,
        target: CanvasStyleTarget,
        style: CanvasStyle,
        object: Option<CanvasStyleObject<'gc>>,
    ) {
        self.set_canvas_2d_style(CanvasContext2dRef::Html(context), target, style, object);
    }

    /// A new `CanvasGradient` of `kind`, with no stops.
    pub fn create_canvas_gradient(&self, kind: CanvasGradientKind) -> Gc<'gc, CanvasGradient> {
        let data = CanvasGradientData {
            kind,
            stops: Vec::new(),
        };
        self.gc.alloc_in(
            &sites::OTHER,
            CanvasGradientInit {
                data: External::new(Cell::new(Some(Box::new(data)))),
                wrapper: (),
            },
        )
    }

    /// `f` on `gradient`'s data (taken out and put back).
    ///
    /// # Panics
    ///
    /// If `f` asks for the same gradient's data.
    pub fn with_canvas_gradient<R>(
        &self,
        gradient: Gc<'gc, CanvasGradient>,
        f: impl FnOnce(&mut CanvasGradientData) -> R,
    ) -> R {
        let cell = gradient.into_ref().data.get();
        let mut data = cell.take().expect("a gradient's data, not taken already");
        let result = f(&mut data);
        cell.set(Some(data));
        result
    }

    pub(crate) fn canvas_gradient_wrapper_edge(
        &self,
        gradient: Gc<'gc, CanvasGradient>,
    ) -> &'gc JsEdge {
        &gradient.into_ref().wrapper
    }

    /// A new `CanvasPattern` of `data`.
    pub fn create_canvas_pattern(&self, data: CanvasPatternData) -> Gc<'gc, CanvasPattern> {
        self.gc.alloc_in(
            &sites::OTHER,
            CanvasPatternInit {
                data: External::new(Cell::new(Some(Box::new(data)))),
                wrapper: (),
            },
        )
    }

    /// `f` on `pattern`'s data (taken out and put back).
    ///
    /// # Panics
    ///
    /// If `f` asks for the same pattern's data.
    pub fn with_canvas_pattern<R>(
        &self,
        pattern: Gc<'gc, CanvasPattern>,
        f: impl FnOnce(&mut CanvasPatternData) -> R,
    ) -> R {
        let cell = pattern.into_ref().data.get();
        let mut data = cell.take().expect("a pattern's data, not taken already");
        let result = f(&mut data);
        cell.set(Some(data));
        result
    }

    pub(crate) fn canvas_pattern_wrapper_edge(
        &self,
        pattern: Gc<'gc, CanvasPattern>,
    ) -> &'gc JsEdge {
        &pattern.into_ref().wrapper
    }

    /// A new `TextMetrics` of `values`.
    pub fn create_text_metrics(&self, values: TextMetricsValues) -> Gc<'gc, TextMetrics> {
        self.gc.alloc_in(
            &sites::OTHER,
            TextMetricsInit {
                values: External::new(values),
                wrapper: (),
            },
        )
    }

    pub fn text_metrics(&self, metrics: Gc<'gc, TextMetrics>) -> TextMetricsValues {
        *metrics.into_ref().values.get()
    }

    pub(crate) fn text_metrics_wrapper_edge(&self, metrics: Gc<'gc, TextMetrics>) -> &'gc JsEdge {
        &metrics.into_ref().wrapper
    }

    /// `text` as a canvas's `font` (`css::parse_canvas_font`), through
    /// `document`'s cache (`CanvasFontCache`); parsed each time for a node
    /// that isn't a document.
    pub fn parse_canvas_font(
        &self,
        document: NodeRef<'gc>,
        text: &str,
    ) -> Option<css::SpecifiedCanvasFont> {
        let Some(data) = self.document_data(document) else {
            return css::parse_canvas_font(text);
        };
        parse_canvas_font_cached(data.into_ref().canvas_fonts.get(), text)
    }

    /// `text` as a canvas `font` cached on `context`'s document or worker
    /// global scope.
    pub fn parse_canvas_font_in(
        &self,
        context: Option<Gc<'gc, ExecutionContext>>,
        text: &str,
    ) -> Option<css::SpecifiedCanvasFont> {
        let Some(context) = context else {
            return css::parse_canvas_font(text);
        };
        if let Some(window) = self.context_window(context) {
            return self.parse_canvas_font(self.window_document(window), text);
        }
        if let Some(worker) = self.context_worker_global(context) {
            return parse_canvas_font_cached(worker.into_ref().canvas_fonts.get(), text);
        }
        css::parse_canvas_font(text)
    }

    /// How many fonts `document`'s cache has. For tests.
    pub fn cached_canvas_fonts(&self, document: NodeRef<'gc>) -> usize {
        let Some(data) = self.document_data(document) else {
            return 0;
        };
        let cell = data.into_ref().canvas_fonts.get();
        let cache = cell.take();
        let count = cache.as_ref().map_or(0, |cache| cache.fonts.len());
        cell.set(cache);
        count
    }

    /// A new `Path2D` of `path`.
    pub fn create_path_2d(&self, path: gfx::Path) -> Gc<'gc, Path2d> {
        self.gc.alloc_in(
            &sites::OTHER,
            Path2dInit {
                path: External::new(Cell::new(Some(Box::new(path)))),
                wrapper: (),
            },
        )
    }

    /// `f` on `path`'s path (taken out and put back).
    ///
    /// # Panics
    ///
    /// If `f` asks for the same path's.
    pub fn with_path_2d<R>(&self, path: Gc<'gc, Path2d>, f: impl FnOnce(&mut gfx::Path) -> R) -> R {
        let cell = path.into_ref().path.get();
        let mut taken = cell.take().expect("a path's, not taken already");
        let result = f(&mut taken);
        cell.set(Some(taken));
        result
    }

    pub(crate) fn path_2d_wrapper_edge(&self, path: Gc<'gc, Path2d>) -> &'gc JsEdge {
        &path.into_ref().wrapper
    }

    /// A new `ImageData` of `width` × `height` pixels in `space`, its array
    /// not set yet: the front end sets it (`image_data_array_edge`).
    pub fn create_image_data(
        &self,
        width: u32,
        height: u32,
        space: PredefinedColorSpace,
    ) -> Gc<'gc, ImageData> {
        self.gc.alloc_in(
            &sites::OTHER,
            ImageDataInit {
                width,
                height,
                color_space: color_space_code(space),
                data: (),
                wrapper: (),
            },
        )
    }

    pub fn image_data_size(&self, image_data: Gc<'gc, ImageData>) -> (u32, u32) {
        let image_data = image_data.into_ref();
        (image_data.width, image_data.height)
    }

    pub fn image_data_color_space(&self, image_data: Gc<'gc, ImageData>) -> PredefinedColorSpace {
        if image_data.into_ref().color_space == color_space_code(PredefinedColorSpace::DisplayP3) {
            PredefinedColorSpace::DisplayP3
        } else {
            PredefinedColorSpace::Srgb
        }
    }

    /// Where `image_data`'s pixels are: the engine's array, which it holds.
    pub fn image_data_array_edge(&self, image_data: Gc<'gc, ImageData>) -> &'gc JsEdge {
        &image_data.into_ref().data
    }

    pub(crate) fn image_data_wrapper_edge(&self, image_data: Gc<'gc, ImageData>) -> &'gc JsEdge {
        &image_data.into_ref().wrapper
    }

    /// A `<canvas>`'s `width` or `height` changed (HTML: its context, if
    /// any, reset to its default state, its bitmap the new size and clean
    /// again (origin-clean), even if the value is the same): drawn again,
    /// and laid out at its new natural size.
    pub(crate) fn canvas_size_changed(&self, canvas: NodeRef<'gc>) {
        if self.is_canvas_placeholder(canvas) {
            return;
        }
        if let Some(context) = self.canvas_context(canvas) {
            let size = self.canvas_size(canvas);
            self.reset_canvas_context(context, size);
            self.with_canvas_data(context, |data| data.origin_clean = true);
            self.record_canvas_draw(canvas);
        } else if let Some(renderer) = self.canvas_bitmap_renderer(canvas) {
            renderer.into_ref().bitmap.set(None);
            self.record_canvas_draw(canvas);
        } else if let Some(context) = self.webgl_context(canvas) {
            self.resize_webgl(context);
        }
        self.set_needs_reattach(canvas);
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// A `toBlob` call of `canvas` (whose document has a window), to encode
    /// `bitmap` as `encoding` ([`crate::DomSink::submit_canvas_encode`]): the
    /// edge its callback goes in, which the front end sets.
    pub fn request_canvas_blob(
        &self,
        canvas: NodeRef<'gc>,
        bitmap: Option<ExportBitmap>,
        encoding: ImageEncoding,
    ) -> &'gc JsEdge {
        let made = &self.changes.canvas_blobs_made;
        let id = made.get().wrapping_add(1);
        made.set(id);
        let callback = self.gc.alloc_in(
            &sites::OTHER,
            CanvasBlobCallbackInit {
                id,
                canvas: Some(canvas),
                context: None,
                has_promise: false,
                promise: 0,
                encoding_kind: encoding_kind(encoding),
                blob: None,
                callback: (),
            },
        );
        self.push_canvas_encode(callback, id, bitmap, encoding);
        &callback.into_ref().callback
    }

    /// An `OffscreenCanvas.convertToBlob` call in `context`, returning the
    /// promise id queued to resolve with a `Blob` (or reject with
    /// `EncodingError` if encoding returns `None`).
    pub fn request_offscreen_canvas_blob(
        &self,
        context: Gc<'gc, ExecutionContext>,
        bitmap: Option<ExportBitmap>,
        encoding: ImageEncoding,
    ) -> u64 {
        let promise = self.new_promise_number();
        let made = &self.changes.canvas_blobs_made;
        let id = made.get().wrapping_add(1);
        made.set(id);
        let entry = self.gc.alloc_in(
            &sites::OTHER,
            CanvasBlobCallbackInit {
                id,
                canvas: None,
                context: Some(context),
                has_promise: true,
                promise,
                encoding_kind: encoding_kind(encoding),
                blob: None,
                callback: (),
            },
        );
        self.push_canvas_encode(entry, id, bitmap, encoding);
        promise
    }

    fn push_canvas_encode(
        &self,
        entry: Gc<'gc, CanvasBlobCallback>,
        id: u64,
        bitmap: Option<ExportBitmap>,
        encoding: ImageEncoding,
    ) {
        let waiting = &self.changes.canvas_blobs;
        let list = match waiting.take() {
            Some(list) => list,
            None => Persistent::new(self.gc, HeapVector::new(self.gc, 1)),
        };
        list.get(self.gc).push(self.gc, entry);
        waiting.set(Some(list));
        if let Some(sink) = &self.changes.sink {
            sink.submit_canvas_encode(CanvasEncode {
                id,
                bitmap,
                encoding,
            });
        }
    }

    /// The waiting `toBlob` call `id` names (taken out if `take`).
    fn find_canvas_blob(&self, id: u64, take: bool) -> Option<Gc<'gc, CanvasBlobCallback>> {
        let waiting = &self.changes.canvas_blobs;
        let list = waiting.take()?;
        let callbacks = list.get(self.gc);
        let found = (0..callbacks.len()).find_map(|index| {
            let callback = callbacks.get(self.gc, index)?;
            (callback.id == id).then_some((index, callback))
        });
        if take && let Some((index, _)) = found {
            callbacks.remove(self.gc, index);
        }
        waiting.set(Some(list));
        found.map(|(_, callback)| callback)
    }

    /// The host encoded the bitmap of the `toBlob` call `id` names
    /// ([`crate::DomSink::submit_canvas_encode`]): `file`, or none if it
    /// couldn't. A `Blob` of it made, of its type, and the element task that
    /// calls the callback with it queued; the call dropped if its canvas's
    /// document has no window now.
    pub fn canvas_encoded(&self, id: u64, file: Option<Vec<u8>>) {
        let Some(callback) = self.find_canvas_blob(id, false) else {
            return;
        };
        let callback = callback.into_ref();
        if let Some(bytes) = file {
            let mime = encoding_mime(callback.encoding_kind);
            let blob = self.create_blob(BlobData::new(bytes, mime.to_owned()));
            callback.blob.set(self.gc, Some(blob));
        }
        if callback.has_promise {
            if let Some(context) = callback.context.get(self.gc) {
                self.push_context_task(context, crate::window::CANVAS_BLOB, id);
            } else {
                self.find_canvas_blob(id, true);
            }
            return;
        }
        let canvas = callback.canvas.get(self.gc).expect("a call's canvas");
        if !self.queue_canvas_blob_task(canvas, id) {
            self.find_canvas_blob(id, true);
        }
    }

    /// The `toBlob` call `id` names, its file come, taken out
    /// (`ElementTaskKind::CanvasBlob`'s task): what its callback is called
    /// with (`canvas_blob_parts`).
    pub fn take_canvas_blob(&self, id: u64) -> Option<Gc<'gc, CanvasBlobCallback>> {
        self.find_canvas_blob(id, true)
    }

    /// If `callback` is an `OffscreenCanvas.convertToBlob` promise call, its
    /// promise id and encoded `Blob` (`None` if encoding failed).
    pub fn canvas_blob_promise(
        &self,
        callback: Gc<'gc, CanvasBlobCallback>,
    ) -> Option<(u64, Option<Gc<'gc, Blob>>)> {
        let callback = callback.into_ref();
        callback
            .has_promise
            .then(|| (callback.promise, callback.blob.get(self.gc)))
    }

    /// A `toBlob` call's callback, and the blob it is called with (none:
    /// null).
    pub fn canvas_blob_parts(
        &self,
        callback: Gc<'gc, CanvasBlobCallback>,
    ) -> (&'gc JsEdge, Option<Gc<'gc, Blob>>) {
        let callback = callback.into_ref();
        (&callback.callback, callback.blob.get(self.gc))
    }

    // --- ImageBitmap & ImageBitmapRenderingContext --------------------------

    /// Creates a new `ImageBitmap` wrapping `data`.
    pub fn create_image_bitmap_object(&self, data: ImageBitmapData) -> Gc<'gc, ImageBitmap> {
        self.gc.alloc_in(
            &sites::OTHER,
            ImageBitmapInit {
                data: External::new(Cell::new(Some(Box::new(data)))),
                wrapper: (),
            },
        )
    }

    /// `bitmap`'s intrinsic `(width, height)`, or `(0, 0)` when closed/detached.
    pub fn image_bitmap_size(&self, bitmap: Gc<'gc, ImageBitmap>) -> (u32, u32) {
        self.with_image_bitmap_data(bitmap, |data| data.size)
            .unwrap_or((0, 0))
    }

    /// Whether `bitmap` has been closed (`close()`) or transferred/consumed.
    pub fn image_bitmap_is_closed(&self, bitmap: Gc<'gc, ImageBitmap>) -> bool {
        let cell = &bitmap.into_ref().data;
        let data = cell.take();
        let closed = data.is_none();
        cell.set(data);
        closed
    }

    /// Closes/detaches `bitmap`, releasing its pixel buffer.
    pub fn close_image_bitmap(&self, bitmap: Gc<'gc, ImageBitmap>) {
        let _ = bitmap.into_ref().data.take();
    }

    /// Consumes and detaches `bitmap`, returning its pixel data if still open.
    pub fn take_image_bitmap_data(&self, bitmap: Gc<'gc, ImageBitmap>) -> Option<ImageBitmapData> {
        bitmap.into_ref().data.take().map(|boxed| *boxed)
    }

    /// Runs `f` on `bitmap`'s data (taken out and returned) if not closed.
    pub fn with_image_bitmap_data<R>(
        &self,
        bitmap: Gc<'gc, ImageBitmap>,
        f: impl FnOnce(&mut ImageBitmapData) -> R,
    ) -> Option<R> {
        let cell = &bitmap.into_ref().data;
        let mut data = cell.take()?;
        let result = f(&mut data);
        cell.set(Some(data));
        Some(result)
    }

    pub(crate) fn image_bitmap_wrapper_edge(&self, bitmap: Gc<'gc, ImageBitmap>) -> &'gc JsEdge {
        &bitmap.into_ref().wrapper
    }

    /// `canvas`'s `ImageBitmapRenderingContext`, if `getContext("bitmaprenderer")` created one.
    pub fn canvas_bitmap_renderer(
        &self,
        canvas: NodeRef<'gc>,
    ) -> Option<Gc<'gc, ImageBitmapRenderingContext>> {
        self.existing_element_data(canvas)?
            .bitmap_renderer
            .get(self.gc)
    }

    /// Creates and binds an `ImageBitmapRenderingContext` on `<canvas>`.
    pub fn create_canvas_bitmap_renderer(
        &self,
        canvas: NodeRef<'gc>,
        alpha: bool,
    ) -> Gc<'gc, ImageBitmapRenderingContext> {
        let context = self.gc.alloc_in(
            &sites::OTHER,
            ImageBitmapRenderingContextInit {
                html_canvas: Some(canvas),
                offscreen_canvas: None,
                alpha,
                bitmap: External::new(Cell::new(None)),
                wrapper: (),
            },
        );
        self.element_data(canvas)
            .bitmap_renderer
            .set(self.gc, Some(context));
        if !alpha {
            self.record_canvas_draw(canvas);
        }
        context
    }

    /// `canvas`'s `ImageBitmapRenderingContext`, if created on this `OffscreenCanvas`.
    pub fn offscreen_canvas_bitmap_renderer(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, ImageBitmapRenderingContext>> {
        self.offscreen_canvas_data(canvas)
            .bitmap_renderer
            .get(self.gc)
    }

    /// Creates and binds an `ImageBitmapRenderingContext` on `OffscreenCanvas`.
    pub fn create_offscreen_canvas_bitmap_renderer(
        &self,
        canvas: Gc<'gc, EventTargetImpl>,
        alpha: bool,
    ) -> Gc<'gc, ImageBitmapRenderingContext> {
        let context = self.gc.alloc_in(
            &sites::OTHER,
            ImageBitmapRenderingContextInit {
                html_canvas: None,
                offscreen_canvas: Some(canvas),
                alpha,
                bitmap: External::new(Cell::new(None)),
                wrapper: (),
            },
        );
        let host = self.offscreen_canvas_data(canvas);
        host.mode.set(OffscreenCanvasMode::BitmapRenderer as u8);
        host.bitmap_renderer.set(self.gc, Some(context));
        if !alpha {
            self.mark_offscreen_placeholder_dirty(canvas);
        }
        context
    }

    /// Owning `<canvas>` or `OffscreenCanvas` of `context`.
    pub fn bitmap_renderer_canvas(
        &self,
        context: Gc<'gc, ImageBitmapRenderingContext>,
    ) -> CanvasHost<'gc> {
        if let Some(node) = context.html_canvas.get(self.gc) {
            CanvasHost::Html(node)
        } else {
            CanvasHost::Offscreen(
                context
                    .offscreen_canvas
                    .get(self.gc)
                    .expect("a bitmaprenderer context's canvas"),
            )
        }
    }

    /// Whether `context` was created with `alpha: true`.
    pub fn bitmap_renderer_alpha(&self, context: Gc<'gc, ImageBitmapRenderingContext>) -> bool {
        context.into_ref().alpha
    }

    /// Replaces `context`'s output bitmap (`None` resets to blank at the canvas size).
    pub fn set_bitmap_renderer_bitmap(
        &self,
        context: Gc<'gc, ImageBitmapRenderingContext>,
        bitmap: Option<ImageBitmapData>,
    ) {
        context.into_ref().bitmap.set(bitmap.map(Box::new));
        if let Some(node) = context.html_canvas.get(self.gc) {
            self.record_canvas_draw(node);
        } else if let Some(offscreen) = context.offscreen_canvas.get(self.gc) {
            self.mark_offscreen_placeholder_dirty(offscreen);
        }
    }

    /// Takes `context`'s output bitmap, leaving it reset to blank (`None`).
    pub fn take_bitmap_renderer_bitmap(
        &self,
        context: Gc<'gc, ImageBitmapRenderingContext>,
    ) -> Option<ImageBitmapData> {
        let taken = context.into_ref().bitmap.take().map(|boxed| *boxed);
        if let Some(node) = context.html_canvas.get(self.gc) {
            self.record_canvas_draw(node);
        } else if let Some(offscreen) = context.offscreen_canvas.get(self.gc) {
            self.mark_offscreen_placeholder_dirty(offscreen);
        }
        taken
    }

    /// Runs `f` on `context`'s current output bitmap if one has been transferred.
    pub fn with_bitmap_renderer_bitmap<R>(
        &self,
        context: Gc<'gc, ImageBitmapRenderingContext>,
        f: impl FnOnce(&mut ImageBitmapData) -> R,
    ) -> Option<R> {
        let cell = &context.into_ref().bitmap;
        let mut bitmap = cell.take()?;
        let result = f(&mut bitmap);
        cell.set(Some(bitmap));
        Some(result)
    }

    pub(crate) fn bitmap_renderer_wrapper_edge(
        &self,
        context: Gc<'gc, ImageBitmapRenderingContext>,
    ) -> &'gc JsEdge {
        &context.into_ref().wrapper
    }

    /// Queues an off-thread `createImageBitmap()` job for `context`, returning
    /// Reserves a pending `createImageBitmap()` entry returning `(job_id,
    /// promise_id)` without queuing decode work yet (used while asynchronously
    /// streaming an encoded remote `Blob`).
    pub fn reserve_image_bitmap(&self, context: Gc<'gc, ExecutionContext>) -> (u64, u64) {
        let promise = self.new_promise_number();
        let made = &self.changes.image_bitmaps_made;
        let id = made.get().wrapping_add(1);
        made.set(id);
        let pending = self.gc.alloc_in(
            &sites::OTHER,
            ImageBitmapPendingInit {
                id,
                context: Some(context),
                promise,
                bitmap: External::new(Cell::new(None)),
            },
        );
        let waiting = &self.changes.image_bitmaps;
        let list = match waiting.take() {
            Some(list) => list,
            None => Persistent::new(self.gc, HeapVector::new(self.gc, 1)),
        };
        list.get(self.gc).push(self.gc, pending);
        waiting.set(Some(list));
        (id, promise)
    }

    /// Submits a prepared off-thread decode job for an id returned by
    /// [`Self::reserve_image_bitmap`] to the installed [`crate::DomSink`].
    pub fn enqueue_image_bitmap_job(&self, job: ImageBitmapJob) {
        if let Some(sink) = &self.changes.sink {
            sink.submit_image_bitmap_job(job);
        }
    }

    /// its promise id.
    pub fn request_image_bitmap(
        &self,
        context: Gc<'gc, ExecutionContext>,
        source: ImageBitmapSourceData,
        options: ImageBitmapOptions,
    ) -> u64 {
        let (id, promise) = self.reserve_image_bitmap(context);
        self.enqueue_image_bitmap_job(ImageBitmapJob {
            id,
            source,
            options,
        });
        promise
    }

    fn find_image_bitmap_pending(
        &self,
        id: u64,
        take: bool,
    ) -> Option<Gc<'gc, ImageBitmapPending>> {
        let waiting = &self.changes.image_bitmaps;
        let list = waiting.take()?;
        let entries = list.get(self.gc);
        let found = (0..entries.len()).find_map(|index| {
            let entry = entries.get(self.gc, index)?;
            (entry.id == id).then_some((index, entry))
        });
        if take && let Some((index, _)) = found {
            entries.remove(self.gc, index);
        }
        waiting.set(Some(list));
        found.map(|(_, entry)| entry)
    }

    /// Delivers the off-thread result of `createImageBitmap()` job `id` and
    /// queues a context task (`ElementTaskKind::ImageBitmap`) to settle its promise.
    pub fn image_bitmap_ready(&self, id: u64, bitmap: Option<ImageBitmapData>) {
        let Some(entry) = self.find_image_bitmap_pending(id, false) else {
            return;
        };
        entry.into_ref().bitmap.set(bitmap.map(Box::new));
        if let Some(context) = entry.into_ref().context.get(self.gc) {
            self.push_context_task(context, crate::window::IMAGE_BITMAP, id);
        } else {
            self.find_image_bitmap_pending(id, true);
        }
    }

    /// Takes the finished `createImageBitmap()` entry `id`, returning its
    /// promise id and newly allocated `ImageBitmap` (`None` on decode/resize failure).
    pub fn take_image_bitmap_result(&self, id: u64) -> Option<(u64, Option<Gc<'gc, ImageBitmap>>)> {
        let entry = self.find_image_bitmap_pending(id, true)?;
        let promise = entry.into_ref().promise;
        let bitmap = entry
            .into_ref()
            .bitmap
            .take()
            .map(|data| self.create_image_bitmap_object(*data));
        Some((promise, bitmap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page needn't hear of a frame that only its canvas shows more of.
    #[test]
    fn a_frame_is_as_the_last_if_the_same_is_shown_by_the_same() {
        #[derive(Debug)]
        struct Shown(u64);
        impl canvas::PresentedCanvas for Shown {
            fn id(&self) -> u64 {
                self.0
            }
            fn image(&self) -> Option<gfx::ImageData> {
                None
            }
        }
        #[derive(Debug)]
        struct Drawn(webgl::WebGlContextId);
        impl webgl::Presented for Drawn {
            fn context(&self) -> webgl::WebGlContextId {
                self.0
            }
            fn read(&self, _: u32) -> Option<webgl::PresentedRows> {
                None
            }
        }
        let frame = |by| PlaceholderFrame {
            size: (3, 2),
            image: None,
            origin_clean: true,
            presented: by,
        };
        let by_2d = |id, opaque| {
            let canvas = Arc::new(Shown(id));
            frame(Some(PresentedBy::Context2d { canvas, opaque }))
        };
        let by_webgl = |id| {
            let context = Arc::new(Drawn(webgl::WebGlContextId(id)));
            frame(Some(PresentedBy::WebGl(context)))
        };
        assert!(by_2d(1, true).is_as(&by_2d(1, true)));
        assert!(by_webgl(1).is_as(&by_webgl(1)));
        let tainted = PlaceholderFrame {
            origin_clean: false,
            ..by_2d(1, true)
        };
        let larger = PlaceholderFrame {
            size: (3, 3),
            ..by_2d(1, true)
        };
        for other in [
            by_2d(2, true),
            by_2d(1, false),
            by_webgl(1),
            tainted,
            larger,
            frame(None),
        ] {
            assert!(!by_2d(1, true).is_as(&other) && !other.is_as(&by_2d(1, true)));
        }
        assert!(!by_webgl(1).is_as(&by_webgl(2)));
        assert!(!frame(None).is_as(&frame(None)), "it is another image");
    }
}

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
//! A `toBlob` call waits for its file (`request_canvas_blob`): the host
//! takes what to encode (`Dom::take_canvas_encodes`), encodes it off the
//! main thread, and hands the file back (`canvas_encoded`), which queues
//! the element task that calls the callback with a `Blob` of it.

use std::cell::Cell;

use canvas::bitmap::{ImageBitmapData, ImageBitmapOptions, ImageBitmapSourceData};
use canvas::export::{ExportBitmap, ImageEncoding};
use canvas::{
    CanvasColorStop, CanvasData, CanvasGradientKind, CanvasPatternData, CanvasSettings,
    CanvasStyle, CanvasStyleTarget, DEFAULT_CANVAS_HEIGHT, DEFAULT_CANVAS_WIDTH,
    PredefinedColorSpace, TextMetricsValues, parse_non_negative_integer,
};
use elise::{External, Gc, GcObject, HeapVector, JsEdge, Member, Persistent};

use crate::{
    Blob, BlobData, Cx, Dom, EventTargetImpl, ExecutionContext, Node, NodeId, NodeRef, names, sites,
};

/// An `OffscreenCanvas`'s context mode (HTML's "offscreen context mode").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OffscreenCanvasMode {
    None = 0,
    Context2d = 1,
    Detached = 2,
    BitmapRenderer = 3,
}

impl OffscreenCanvasMode {
    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Context2d,
            2 => Self::Detached,
            3 => Self::BitmapRenderer,
            _ => Self::None,
        }
    }
}

/// An `OffscreenCanvas`'s state on an [`EventTargetImpl`] (Blink's
/// `OffscreenCanvas`).
#[derive(GcObject)]
pub struct OffscreenCanvasData {
    width: Cell<u64>,
    height: Cell<u64>,
    /// [`OffscreenCanvasMode`] as a byte.
    mode: Cell<u8>,
    context_2d: Member<OffscreenCanvasRenderingContext2d>,
    bitmap_renderer: Member<ImageBitmapRenderingContext>,
}

/// An immutable decoded bitmap ready for painting (Blink's `ImageBitmap`).
/// `data` becomes `None` once closed (`close()`) or consumed
/// (`transferFromImageBitmap()` / transfer).
#[derive(GcObject)]
pub struct ImageBitmap {
    data: External<Cell<Option<Box<ImageBitmapData>>>>,
    wrapper: JsEdge,
}

/// The owning canvas of an [`ImageBitmapRenderingContext`].
#[derive(Clone, Copy)]
pub enum BitmapRendererCanvas<'gc> {
    Html(NodeRef<'gc>),
    Offscreen(Gc<'gc, EventTargetImpl>),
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

/// Off-thread `createImageBitmap()` work item drained by the renderer host
/// (`Dom::take_image_bitmap_jobs`).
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
/// (`convertToBlob`), the file's type (`JPEG` or PNG), and the resulting
/// `Blob` once encoded (none if encoding failed).
#[derive(GcObject)]
pub struct CanvasBlobCallback {
    id: u64,
    canvas: Member<Node>,
    context: Member<ExecutionContext>,
    has_promise: bool,
    promise: u64,
    jpeg: bool,
    blob: Member<Blob>,
    callback: JsEdge,
}

/// What a `toBlob` call is to encode (`Dom::take_canvas_encodes`): the
/// call's number, the bitmap (none for one with no pixels: no file), and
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

impl<'gc> Cx<'_, 'gc> {
    /// A new `OffscreenCanvas` belonging to `context`, with initial bitmap
    /// dimensions `width` × `height` (`0..=2^53 - 1`).
    pub fn create_offscreen_canvas(
        &self,
        context: Gc<'gc, ExecutionContext>,
        width: u64,
        height: u64,
    ) -> Gc<'gc, EventTargetImpl> {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            OffscreenCanvasDataInit {
                width: Cell::new(width),
                height: Cell::new(height),
                mode: Cell::new(OffscreenCanvasMode::None as u8),
                context_2d: None,
                bitmap_renderer: None,
            },
        );
        let target = self.create_event_target();
        target.offscreen_canvas.set(self.gc, Some(data));
        self.set_event_target_context(target, Some(context));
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
        data.context_2d.set(self.gc, None);
        data.bitmap_renderer.set(self.gc, None);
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
        context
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
    /// `HTMLCanvasElement::Size`): its `width` and `height` attributes,
    /// each by HTML's rules for non-negative integers, 300 and 150 where
    /// missing or not one.
    pub fn canvas_size(&self, element: NodeRef<'gc>) -> (u32, u32) {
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
        if let Some(context) = self.canvas_context(canvas) {
            let size = self.canvas_size(canvas);
            self.reset_canvas_context(context, size);
            self.with_canvas_data(context, |data| data.origin_clean = true);
            self.record_canvas_draw(canvas);
        } else if let Some(renderer) = self.canvas_bitmap_renderer(canvas) {
            renderer.into_ref().bitmap.set(None);
            self.record_canvas_draw(canvas);
        }
        self.set_needs_reattach(canvas);
    }
}

impl Dom {
    /// What the `toBlob` calls since the last ask are to encode, in order:
    /// the host encodes each (off the main thread, in order) and hands the
    /// file back (`Cx::canvas_encoded`).
    pub fn take_canvas_encodes(&self) -> Vec<CanvasEncode> {
        self.changes.canvas_encodes.take()
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// A `toBlob` call of `canvas` (whose document has a window), to encode
    /// `bitmap` as `encoding` (`Dom::take_canvas_encodes`): the edge its
    /// callback goes in, which the front end sets.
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
                jpeg: matches!(encoding, ImageEncoding::Jpeg { .. }),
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
                jpeg: matches!(encoding, ImageEncoding::Jpeg { .. }),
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
        let mut encodes = self.changes.canvas_encodes.take();
        encodes.push(CanvasEncode {
            id,
            bitmap,
            encoding,
        });
        self.changes.canvas_encodes.set(encodes);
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
    /// (`Dom::take_canvas_encodes`): `file`, or none if it couldn't. A
    /// `Blob` of it made, of its type, and the element task that calls the
    /// callback with it queued; the call dropped if its canvas's document
    /// has no window now.
    pub fn canvas_encoded(&self, id: u64, file: Option<Vec<u8>>) {
        let Some(callback) = self.find_canvas_blob(id, false) else {
            return;
        };
        let callback = callback.into_ref();
        if let Some(bytes) = file {
            let encoding = if callback.jpeg {
                "image/jpeg"
            } else {
                "image/png"
            };
            let blob = self.create_blob(BlobData::new(bytes, encoding.to_owned()));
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
        context
    }

    /// Owning `<canvas>` or `OffscreenCanvas` of `context`.
    pub fn bitmap_renderer_canvas(
        &self,
        context: Gc<'gc, ImageBitmapRenderingContext>,
    ) -> BitmapRendererCanvas<'gc> {
        if let Some(node) = context.html_canvas.get(self.gc) {
            BitmapRendererCanvas::Html(node)
        } else {
            BitmapRendererCanvas::Offscreen(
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
    /// its promise id.
    pub fn request_image_bitmap(
        &self,
        context: Gc<'gc, ExecutionContext>,
        source: ImageBitmapSourceData,
        options: ImageBitmapOptions,
    ) -> u64 {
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
        let mut jobs = self.changes.image_bitmap_jobs.take();
        jobs.push(ImageBitmapJob {
            id,
            source,
            options,
        });
        self.changes.image_bitmap_jobs.set(jobs);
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

impl Dom {
    /// Drains queued off-thread `createImageBitmap()` jobs in order.
    pub fn take_image_bitmap_jobs(&self) -> Vec<ImageBitmapJob> {
        self.changes.image_bitmap_jobs.take()
    }
}

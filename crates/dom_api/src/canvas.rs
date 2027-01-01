//! `<canvas>`'s `HTMLCanvasElement` and its `CanvasRenderingContext2D`
//! (HTML's canvas), over `dom`'s context and the `canvas` crate's
//! data and steps (`canvas::context`, `canvas::path`): each member finds the context's data, converts its arguments,
//! and records that its canvas has ops to draw (`record_canvas_draw`); the
//! renderer draws them (`FrameLayout::flush_canvas`, and before a frame).

use base::numerics::{clamp_round, f32_from_f64};
use canvas::bitmap::{
    ColorSpaceConversion, ImageBitmapData, ImageBitmapOptions, ImageBitmapSourceData,
    ImageOrientation, PremultiplyAlpha, ResizeQuality,
};
use canvas::context;
use canvas::export::{self, ExportBitmap};
use canvas::image::{self, CanvasImage, SourceImage, SvgDrawing};
use canvas::path::{CanvasPath, PathBuilder, PathError};
use canvas::text;
use canvas::{
    CanvasColorType, CanvasData, CanvasDrawingState, CanvasFlush, CanvasSettings, CanvasStyle,
    CanvasStyleTarget, PredefinedColorSpace,
};
use std::sync::Arc;

use canvas::CanvasColorStop;
use compositor_paint::{PaintFlags, PaintOp};
use computed_style::ComputedColor;
use dom::{
    CanvasContext2dRef, CanvasGradient, CanvasHost, CanvasPattern, CanvasRenderingContext2d,
    CanvasStyleObject, EventTargetImpl, ExecutionContext, ImageBitmap, ImageBitmapRenderingContext,
    ImageData, ImageForCanvas, NodeRef, NodeRoot, OffscreenCanvasMode,
    OffscreenCanvasRenderingContext2d, Path2d, PlaceholderFlush, PlaceholderFrame, PresentedBy,
    SvgForCanvas, TargetRoot, Window, WorkerGlobalScope, names,
};
use elise::{Gc, Persistent};
use gfx::{AlphaType, Color, FillRule};
use webgl::WebGlVersion;

use crate::typed::{
    Callback, CanvasImageSourceParam, CanvasStyleParam, CanvasStyleRet, ImageBitmapSourceParam,
    ImageDataWithPixels, OffscreenContextId, OffscreenRenderingContextRet, OpFront, Path2dOrString,
    RenderingContextRet, ScriptHost, Uint8ClampedArg,
};
use crate::{ApiCx, ApiError, DomException, DomStr, ExceptionName};

// --- HTMLCanvasElement ------------------------------------------------------

pub(crate) fn canvas_width<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u32, ApiError> {
    if let Some((width, _)) = cx.canvas_placeholder_size(this) {
        return Ok(width);
    }
    crate::reflect::unsigned::<{ names::local::WIDTH }, 300>(cx, this)
}

pub(crate) fn set_canvas_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: u32,
) -> Result<(), ApiError> {
    if cx.is_canvas_placeholder(this) {
        return Err(invalid_state(
            "Cannot resize canvas after call to transferControlToOffscreen().",
        ));
    }
    crate::reflect::set_unsigned::<{ names::local::WIDTH }, 300>(cx, this, value)
}

pub(crate) fn canvas_height<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u32, ApiError> {
    if let Some((_, height)) = cx.canvas_placeholder_size(this) {
        return Ok(height);
    }
    crate::reflect::unsigned::<{ names::local::HEIGHT }, 150>(cx, this)
}

pub(crate) fn set_canvas_height<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: u32,
) -> Result<(), ApiError> {
    if cx.is_canvas_placeholder(this) {
        return Err(invalid_state(
            "Cannot resize canvas after call to transferControlToOffscreen().",
        ));
    }
    crate::reflect::set_unsigned::<{ names::local::HEIGHT }, 150>(cx, this, value)
}

/// HTML's `HTMLCanvasElement.transferControlToOffscreen()`: puts `this` into
/// placeholder mode (rejecting future `getContext`, `transferControlToOffscreen`,
/// and `width`/`height` IDL writes with `InvalidStateError`) and returns a new
/// `OffscreenCanvas` linked to it in the current realm.
pub(crate) fn transfer_control_to_offscreen<'gc>(
    cx: &ApiCx<'_, 'gc>,
    window: Option<Gc<'gc, Window>>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    if cx.is_canvas_placeholder(this)
        || cx.canvas_context(this).is_some()
        || cx.canvas_bitmap_renderer(this).is_some()
        || cx.webgl_context(this).is_some()
    {
        return Err(invalid_state(
            "Cannot transfer control from a canvas for more than one time or after a rendering context has been created.",
        ));
    }
    let exec_context = cx
        .window_of(cx.document_of(this))
        .or(window)
        .map(|window| cx.window_context(window))
        .ok_or_else(|| invalid_state("no realm to make the OffscreenCanvas in"))?;
    Ok(cx.transfer_control_to_offscreen(this, exec_context))
}

/// HTML's `getContext(contextId, options)`: supports `"2d"`, `"bitmaprenderer"`,
/// `"webgl"` and `"webgl2"` (mutually exclusive on a canvas; later calls with the
/// same id return the existing context and ignore options); `null` for any
/// other id (WebGPU). Throws `InvalidStateError` once control has been
/// transferred to an `OffscreenCanvas`. Options are validated per `contextId`.
///
/// None if there is to be a new WebGL context, which script may hear of ([`get_context`]).
pub(crate) fn get_context_first<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    context_id: &str,
    options: Option<&crate::interfaces::CanvasContextCreationAttributes>,
) -> Result<Option<Option<RenderingContextRet<'gc>>>, ApiError> {
    if cx.is_canvas_placeholder(this) {
        return Err(invalid_state(
            "Cannot call getContext() on a canvas whose control has been transferred to offscreen.",
        ));
    }
    let context = match context_id {
        "2d" => {
            if cx.canvas_bitmap_renderer(this).is_some() || cx.webgl_context(this).is_some() {
                return Ok(Some(None));
            }
            let context_settings = match options {
                Some(options) => settings(options, "HTMLCanvasElement")?,
                None => CanvasSettings::default(),
            };
            let context = cx.canvas_context(this);
            let context =
                context.unwrap_or_else(|| cx.create_canvas_context(this, context_settings));
            Some(RenderingContextRet::TwoD(context))
        }
        "bitmaprenderer" => {
            if cx.canvas_context(this).is_some() || cx.webgl_context(this).is_some() {
                return Ok(Some(None));
            }
            let context = cx.canvas_bitmap_renderer(this).unwrap_or_else(|| {
                let alpha = options.is_none_or(|options| options.alpha);
                cx.create_canvas_bitmap_renderer(this, alpha)
            });
            Some(RenderingContextRet::BitmapRenderer(context))
        }
        _ if let Some(version) = webgl_version(context_id) => {
            if cx.canvas_context(this).is_some() || cx.canvas_bitmap_renderer(this).is_some() {
                return Ok(Some(None));
            }
            if let Some(options) = options {
                crate::webgl::attributes(options, "HTMLCanvasElement")?;
            }
            let Some(context) = cx.webgl_context(this) else {
                return Ok(None);
            };
            let is_it = cx.webgl_version(context) == version;
            is_it.then_some(RenderingContextRet::WebGl(context))
        }
        _ => None,
    };
    Ok(Some(context))
}

/// `getContext` with what [`get_context_first`] leaves.
pub(crate) fn get_context<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    context_id: String,
    options: Option<crate::interfaces::CanvasContextCreationAttributes>,
) -> Result<Option<Persistent<dom::WebGlRenderingContext>>, ApiError> {
    match webgl_version(&context_id) {
        Some(version) => {
            let options = options.unwrap_or_default();
            let attributes = crate::webgl::attributes(&options, "HTMLCanvasElement")?;
            let canvas = TargetRoot::Node(this);
            Ok(crate::webgl::create_context(
                host, &canvas, version, attributes,
            ))
        }
        None => Ok(None),
    }
}

/// Which WebGL `context_id` is, if it is one. Pages still ask for the first by the name that
/// it had before.
fn webgl_version(context_id: &str) -> Option<WebGlVersion> {
    match context_id {
        "webgl" | "experimental-webgl" => Some(WebGlVersion::One),
        "webgl2" => Some(WebGlVersion::Two),
        _ => None,
    }
}

/// The options as a context keeps them: `colorSpace` and `colorType` one
/// of their enumerations' values (WebIDL: another is a `TypeError`).
fn settings(
    options: &crate::interfaces::CanvasContextCreationAttributes,
    interface: &str,
) -> Result<CanvasSettings, ApiError> {
    let invalid = |value: &str, name: &str| {
        ApiError::type_error(format!(
            "Failed to execute 'getContext' on '{interface}': The provided value '{value}' is not a valid enum value of type {name}."
        ))
    };
    let color_space = color_space_of(&options.colorSpace)
        .ok_or_else(|| invalid(&options.colorSpace, "PredefinedColorSpace"))?;
    let color_type = match options.colorType.as_str() {
        "unorm8" => CanvasColorType::Unorm8,
        "float16" => CanvasColorType::Float16,
        other => return Err(invalid(other, "CanvasColorType")),
    };
    Ok(CanvasSettings {
        alpha: options.alpha,
        desynchronized: options.desynchronized,
        color_space,
        color_type,
        will_read_frequently: options.willReadFrequently,
    })
}

fn placeholder_frame_size(image: &gfx::ImageData, fallback: (u32, u32)) -> (u32, u32) {
    image
        .decoded
        .map_or(fallback, |decoded| (decoded.width, decoded.height))
}

/// The last frame that is on `canvas`, if another draws on it: with an image of what is
/// presented there by now, if it is shown past the page.
fn placeholder_snapshot<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: NodeRef<'gc>,
) -> Option<PlaceholderFrame> {
    let mut frame = cx.canvas_placeholder_snapshot(canvas)?;
    match frame.presented.take() {
        Some(PresentedBy::WebGl(presented)) => {
            let image = crate::webgl::presented_image(&*presented);
            let image = image.and_then(|(image, alpha)| {
                let mut bitmap = webgl_bitmap(image, alpha);
                bitmap.premultiplied_for_draw()
            });
            frame.image = image.map(|image| (image, false));
        }
        Some(PresentedBy::Canvas { canvas, opaque }) => {
            frame.image = canvas.image().map(|image| (image, opaque));
        }
        None => {}
    }
    Some(frame)
}

/// HTML's "serialize as a file" of `canvas`'s bitmap as it is now
/// (`canvas::export::export_bitmap`: what was recorded drawn first, or sent
/// to the thread that has the bitmap, its snapshot asked for and not waited
/// for): none if it has no pixels (a width or height of 0, or past what
/// can have them). A `SecurityError` for one that isn't origin-clean.
fn bitmap_to_export<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: NodeRef<'gc>,
) -> Result<Option<ExportBitmap>, ApiError> {
    if let Some(PlaceholderFrame {
        size,
        image: frame,
        origin_clean,
        ..
    }) = placeholder_snapshot(cx, canvas)
    {
        if !origin_clean {
            return Err(ApiError::Dom(DomException {
                name: ExceptionName::Security,
                message: export::TAINTED_MESSAGE.into(),
            }));
        }
        if let Some((pixels, opaque)) = frame {
            let frame_size = placeholder_frame_size(&pixels, size);
            return Ok(Some(ExportBitmap {
                pixels,
                size: frame_size,
                alpha: alpha_type(opaque),
            }));
        }
        if !canvas::is_valid_bitmap_size(size) {
            return Ok(None);
        }
        return Ok(export::export_bitmap(None, [0; 4], size));
    }
    if let Some(renderer) = cx.canvas_bitmap_renderer(canvas) {
        return bitmap_renderer_export(cx, renderer, cx.canvas_size(canvas));
    }
    let context = cx.canvas_context(canvas);
    if let Some(context) = context
        && !with_data(cx, context, |data| data.origin_clean)
    {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::Security,
            message: export::TAINTED_MESSAGE.into(),
        }));
    }
    let size = cx.canvas_size(canvas);
    if !canvas::is_valid_bitmap_size(size) {
        return Ok(None);
    }
    Ok(match context {
        Some(context) => {
            flush(cx, context, CanvasFlush::Read);
            let background = canvas::background(cx.canvas_context_settings(context));
            with_data(cx, context, |data| {
                export::export_bitmap(Some(data), background, size)
            })
        }
        None => webgl_export(cx, canvas.into(), size),
    })
}

/// What a WebGL context has on `canvas`, to encode: nothing, on one of `size`, if there is no
/// such context, or it is lost.
fn webgl_export<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: CanvasHost<'gc>,
    size: (u32, u32),
) -> Option<ExportBitmap> {
    match crate::webgl::canvas_image(cx, canvas) {
        Some((pixels, alpha)) => Some(ExportBitmap {
            size: placeholder_frame_size(&pixels, size),
            pixels,
            alpha,
        }),
        None => export::export_bitmap(None, [0; 4], size),
    }
}

/// What the alpha of a 2D canvas's pixels is.
fn alpha_type(opaque: bool) -> AlphaType {
    if opaque {
        AlphaType::Opaque
    } else {
        AlphaType::Premultiplied
    }
}

fn bitmap_renderer_export<'gc>(
    cx: &ApiCx<'_, 'gc>,
    renderer: Gc<'gc, ImageBitmapRenderingContext>,
    fallback_size: (u32, u32),
) -> Result<Option<ExportBitmap>, ApiError> {
    if let Some(result) = cx.with_bitmap_renderer_bitmap(renderer, |bmp| {
        if !bmp.origin_clean {
            return Err(ApiError::Dom(DomException {
                name: ExceptionName::Security,
                message: export::TAINTED_MESSAGE.into(),
            }));
        }
        Ok(bmp.premultiplied_for_draw().map(|pixels| ExportBitmap {
            pixels,
            size: bmp.size,
            alpha: AlphaType::Premultiplied,
        }))
    }) {
        return result;
    }
    if !canvas::is_valid_bitmap_size(fallback_size) {
        return Ok(None);
    }
    let alpha = cx.bitmap_renderer_alpha(renderer);
    let background = if alpha { [0; 4] } else { [0, 0, 0, 255] };
    Ok(
        canvas::bitmap::solid_pixels(fallback_size, background).map(|bytes| ExportBitmap {
            pixels: gfx::ImageData::decoded(
                gfx::Size::new(fallback_size.0, fallback_size.1),
                bytes,
            ),
            size: fallback_size,
            alpha: alpha_type(!alpha),
        }),
    )
}

/// `toDataURL(type, quality)`: the bitmap (`bitmap_to_export`) as a
/// `data:` URL of the file `type` and `quality` say
/// (`canvas::export::image_encoding`), encoded now, on this thread, as
/// HTML says (a bitmap another thread has waited for: Blink's
/// `GetImage` of an accelerated canvas); `data:,` for one with no pixels,
/// or that can't be encoded (none came, no encoders).
pub(crate) fn to_data_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    mime_type: Option<&str>,
    quality: Option<f64>,
) -> Result<DomStr<'gc>, ApiError> {
    let encoding = export::image_encoding(mime_type.unwrap_or("image/png"), quality);
    let doc_id = cx.node_id(cx.document_of(this));
    let file = bitmap_to_export(cx, this)?
        .and_then(|bitmap| {
            cx.lend_frame_layout(Some(doc_id), |layout| {
                layout.encode_image(&bitmap, encoding)
            })
        })
        .flatten();
    let url = match file {
        Some(bytes) => {
            use base64::Engine;
            let base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            format!("data:{};base64,{base64}", encoding.mime_type())
        }
        None => "data:,".to_owned(),
    };
    Ok(DomStr::fresh(url))
}

/// `toBlob(callback, type, quality)`: the bitmap as it is now
/// (`bitmap_to_export`), to encode as `type` and `quality` say, off this
/// thread (`Cx::request_canvas_blob`: the host's encoder, which waits for
/// a snapshot another thread fills in, where Blink encodes in idle tasks or
/// on a worker thread, `CanvasAsyncBlobCreator`); `callback` called in an
/// element task with a `Blob` of the file, or null for no pixels or no
/// file. Nothing for a canvas whose document has no window, as Blink
/// without an execution context.
pub(crate) fn to_blob<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    callback: Callback<O::Callback>,
    mime_type: Option<&str>,
    quality: Option<f64>,
) -> Result<(), ApiError> {
    let bitmap = bitmap_to_export(cx, this)?;
    if cx.window_of(cx.document_of(this)).is_none() {
        return Ok(());
    }
    let encoding = export::image_encoding(mime_type.unwrap_or("image/png"), quality);
    let edge = cx.request_canvas_blob(this, bitmap, encoding);
    op.store_callback(cx, edge, callback);
    Ok(())
}

/// A `toBlob` callback or `OffscreenCanvas.convertToBlob` promise task for `id`.
pub(crate) fn run_blob_task<H: ScriptHost>(host: &mut H, id: u64) {
    enum Outcome {
        Callback(elise::Persistent<dom::CanvasBlobCallback>),
        Resolve(u64, dom::ObjectRoot),
        Reject(u64),
    }
    let outcome = host.mutate(|cx| {
        let entry = cx.take_canvas_blob(id)?;
        if let Some((promise, blob)) = cx.canvas_blob_promise(entry) {
            Some(match blob {
                Some(blob) => Outcome::Resolve(promise, cx.root_object(dom::ObjectRef::Blob(blob))),
                None => Outcome::Reject(promise),
            })
        } else {
            Some(Outcome::Callback(elise::Persistent::new(cx.gc, entry)))
        }
    });
    match outcome {
        None => {}
        Some(Outcome::Callback(callback)) => host.call_blob_callback(&callback),
        Some(Outcome::Resolve(promise, blob)) => host.resolve_promise_with(promise, &blob),
        Some(Outcome::Reject(promise)) => host.settle_promises(
            &[promise],
            Some(ApiError::Dom(DomException {
                name: ExceptionName::Encoding,
                message: "The source image could not be encoded.".into(),
            })),
        ),
    }
}

/// A `createImageBitmap()` promise task for job `id`.
pub(crate) fn run_image_bitmap_task<H: ScriptHost>(host: &mut H, id: u64) {
    enum Outcome {
        Resolve(u64, dom::ObjectRoot),
        Reject(u64),
    }
    let outcome = host.mutate(|cx| {
        let (promise, bitmap) = cx.take_image_bitmap_result(id)?;
        Some(match bitmap {
            Some(bitmap) => {
                Outcome::Resolve(promise, cx.root_object(dom::ObjectRef::ImageBitmap(bitmap)))
            }
            None => Outcome::Reject(promise),
        })
    });
    match outcome {
        None => {}
        Some(Outcome::Resolve(promise, bitmap)) => host.resolve_promise_with(promise, &bitmap),
        Some(Outcome::Reject(promise)) => host.settle_promises(
            &[promise],
            Some(invalid_state("The source image could not be decoded.")),
        ),
    }
}

// --- OffscreenCanvas --------------------------------------------------------

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "EnforcedU64 guarantees a truncated finite integer in 0..=2^53 - 1"
)]
fn enforced_u64(value: f64) -> u64 {
    value as u64
}

#[expect(
    clippy::cast_precision_loss,
    reason = "OffscreenCanvas dimensions are capped at 2^53 - 1, exact in IEEE-754 f64"
)]
fn u64_to_f64(value: u64) -> f64 {
    value as f64
}

/// `new OffscreenCanvas(width, height)` in the current realm.
pub(crate) fn construct_offscreen<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    width: f64,
    height: f64,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let context = op
        .current_context(cx)
        .ok_or_else(|| invalid_state("no realm to make the OffscreenCanvas in"))?;
    Ok(cx.create_offscreen_canvas(context, enforced_u64(width), enforced_u64(height)))
}

pub(crate) fn offscreen_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(u64_to_f64(cx.offscreen_canvas_size(this).0))
}

pub(crate) fn set_offscreen_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    value: f64,
) -> Result<(), ApiError> {
    cx.set_offscreen_canvas_width(this, enforced_u64(value));
    Ok(())
}

pub(crate) fn offscreen_height<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(u64_to_f64(cx.offscreen_canvas_size(this).1))
}

pub(crate) fn set_offscreen_height<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    value: f64,
) -> Result<(), ApiError> {
    cx.set_offscreen_canvas_height(this, enforced_u64(value));
    Ok(())
}

/// HTML's `OffscreenCanvas.getContext(contextId, options)`: `contextId` has
/// already been validated as `OffscreenRenderingContextId`; a detached canvas
/// throws `InvalidStateError` before returning `null` for unsupported ids.
///
/// None if there is to be a new WebGL context, which script may hear of
/// ([`offscreen_get_context`]).
pub(crate) fn offscreen_get_context_first<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    context_id: OffscreenContextId,
    options: Option<&crate::interfaces::CanvasContextCreationAttributes>,
) -> Result<Option<Option<OffscreenRenderingContextRet<'gc>>>, ApiError> {
    let mode = cx.offscreen_canvas_mode(this);
    if mode == OffscreenCanvasMode::Detached {
        return Err(invalid_state("OffscreenCanvas object is detached."));
    }
    let has_or = |wanted| mode == OffscreenCanvasMode::None || mode == wanted;
    let context = match context_id {
        OffscreenContextId::TwoD => {
            if !has_or(OffscreenCanvasMode::Context2d) {
                return Ok(Some(None));
            }
            let context_settings = match options {
                Some(options) => settings(options, "OffscreenCanvas")?,
                None => CanvasSettings::default(),
            };
            let context = cx
                .offscreen_canvas_context_2d(this)
                .unwrap_or_else(|| cx.create_offscreen_canvas_context_2d(this, context_settings));
            Some(OffscreenRenderingContextRet::TwoD(context))
        }
        OffscreenContextId::BitmapRenderer => {
            if !has_or(OffscreenCanvasMode::BitmapRenderer) {
                return Ok(Some(None));
            }
            let context = cx
                .offscreen_canvas_bitmap_renderer(this)
                .unwrap_or_else(|| {
                    let alpha = options.is_none_or(|options| options.alpha);
                    cx.create_offscreen_canvas_bitmap_renderer(this, alpha)
                });
            Some(OffscreenRenderingContextRet::BitmapRenderer(context))
        }
        OffscreenContextId::WebGl(version) => {
            if !has_or(OffscreenCanvasMode::WebGl) {
                return Ok(Some(None));
            }
            if let Some(options) = options {
                crate::webgl::attributes(options, "OffscreenCanvas")?;
            }
            let Some(context) = cx.webgl_context(this) else {
                return Ok(None);
            };
            let is_it = cx.webgl_version(context) == version;
            is_it.then_some(OffscreenRenderingContextRet::WebGl(context))
        }
        OffscreenContextId::WebGpu => None,
    };
    Ok(Some(context))
}

/// `getContext` with what [`offscreen_get_context_first`] leaves.
pub(crate) fn offscreen_get_context<H: ScriptHost>(
    host: &mut H,
    this: Persistent<EventTargetImpl>,
    context_id: OffscreenContextId,
    options: Option<crate::interfaces::CanvasContextCreationAttributes>,
) -> Result<Option<Persistent<dom::WebGlRenderingContext>>, ApiError> {
    let OffscreenContextId::WebGl(version) = context_id else {
        return Ok(None);
    };
    let attributes = crate::webgl::attributes(&options.unwrap_or_default(), "OffscreenCanvas")?;
    let canvas = TargetRoot::EventTarget(this);
    Ok(crate::webgl::create_context(
        host, &canvas, version, attributes,
    ))
}

/// HTML's `OffscreenCanvas.transferToImageBitmap()`: transfers the current
/// bitmap out as a new `ImageBitmap` and replaces the canvas backing bitmap
/// with a fresh clean one without altering 2D drawing state or current path.
pub(crate) fn offscreen_transfer_to_image_bitmap<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, ImageBitmap>, ApiError> {
    let mode = cx.offscreen_canvas_mode(this);
    match mode {
        OffscreenCanvasMode::Detached => Err(invalid_state("OffscreenCanvas object is detached.")),
        OffscreenCanvasMode::None => Err(invalid_state(
            "Cannot transfer an ImageBitmap from an OffscreenCanvas with no rendering context.",
        )),
        OffscreenCanvasMode::Context2d => {
            let (width, height) = cx.offscreen_canvas_size(this);
            let size = cx.offscreen_canvas_bitmap_size(this);
            if width == 0 || height == 0 || !canvas::is_valid_bitmap_size(size) {
                return Err(invalid_state(
                    "Cannot transfer an ImageBitmap from an OffscreenCanvas with invalid size.",
                ));
            }
            let context = cx
                .offscreen_canvas_context_2d(this)
                .ok_or_else(|| invalid_state("OffscreenCanvas has no 2D context."))?;
            flush(cx, context, CanvasFlush::Read);
            let background = canvas::background(cx.canvas_2d_settings(context.as_2d()));
            let (snapshot, origin_clean) = with_data(cx, context, |data| {
                let snapshot = data.snapshot(background);
                let origin_clean = data.origin_clean;
                data.clear_bitmap();
                (snapshot, origin_clean)
            });
            cx.mark_offscreen_placeholder_dirty(this);
            let data = match snapshot {
                Some(image) => ImageBitmapData::new(size, image, true, origin_clean),
                None => {
                    ImageBitmapData::blank(size, background, origin_clean).ok_or_else(|| {
                        invalid_state("Failed to allocate ImageBitmap for OffscreenCanvas.")
                    })?
                }
            };
            Ok(cx.create_image_bitmap_object(data))
        }
        OffscreenCanvasMode::BitmapRenderer => {
            let renderer = cx
                .offscreen_canvas_bitmap_renderer(this)
                .ok_or_else(|| invalid_state("OffscreenCanvas has no bitmaprenderer context."))?;
            if let Some(bitmap) = cx.take_bitmap_renderer_bitmap(renderer) {
                return Ok(cx.create_image_bitmap_object(bitmap));
            }
            let (width, height) = cx.offscreen_canvas_size(this);
            let size = cx.offscreen_canvas_bitmap_size(this);
            if width == 0 || height == 0 || !canvas::is_valid_bitmap_size(size) {
                return Err(invalid_state(
                    "Cannot transfer an ImageBitmap from an OffscreenCanvas with invalid size.",
                ));
            }
            let background = if cx.bitmap_renderer_alpha(renderer) {
                [0; 4]
            } else {
                [0, 0, 0, 255]
            };
            let data = ImageBitmapData::blank(size, background, true).ok_or_else(|| {
                invalid_state("Failed to allocate ImageBitmap for OffscreenCanvas.")
            })?;
            Ok(cx.create_image_bitmap_object(data))
        }
        OffscreenCanvasMode::WebGl => {
            let (image, alpha) = crate::webgl::take_canvas_image(cx, this).ok_or_else(|| {
                invalid_state(
                    "Cannot transfer an ImageBitmap from an OffscreenCanvas whose WebGL context is lost.",
                )
            })?;
            Ok(cx.create_image_bitmap_object(webgl_bitmap(image, alpha)))
        }
    }
}

/// HTML's `OffscreenCanvas.convertToBlob(options)`: returns a pending promise
/// settled once the shared background encoder produces the PNG/JPEG bytes.
pub(crate) fn convert_to_blob<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    options: &crate::interfaces::ImageEncodeOptions,
) -> Result<u64, ApiError> {
    if cx.offscreen_canvas_mode(this) == OffscreenCanvasMode::Detached {
        return Err(invalid_state("OffscreenCanvas object is detached."));
    }
    let encoding_error = || {
        ApiError::Dom(DomException {
            name: ExceptionName::Encoding,
            message: "The source image could not be encoded.".into(),
        })
    };
    let bitmap = if let Some(renderer) = cx.offscreen_canvas_bitmap_renderer(this) {
        let has_transferred = cx.with_bitmap_renderer_bitmap(renderer, |_| ()).is_some();
        if !has_transferred {
            let (width, height) = cx.offscreen_canvas_size(this);
            if width == 0 || height == 0 {
                return Err(index_size(
                    "The width or height of the OffscreenCanvas is zero.",
                ));
            }
        }
        let size = cx.offscreen_canvas_bitmap_size(this);
        bitmap_renderer_export(cx, renderer, size)?.ok_or_else(encoding_error)?
    } else {
        let context = cx.offscreen_canvas_context_2d(this);
        if let Some(context) = context
            && !with_data(cx, context, |data| data.origin_clean)
        {
            return Err(ApiError::Dom(DomException {
                name: ExceptionName::Security,
                message: export::TAINTED_MESSAGE.into(),
            }));
        }
        let (width, height) = cx.offscreen_canvas_size(this);
        if width == 0 || height == 0 {
            return Err(index_size(
                "The width or height of the OffscreenCanvas is zero.",
            ));
        }
        let size = cx.offscreen_canvas_bitmap_size(this);
        if !canvas::is_valid_bitmap_size(size) {
            return Err(encoding_error());
        }
        match context {
            Some(context) => {
                flush(cx, context, CanvasFlush::Read);
                let background = canvas::background(cx.canvas_2d_settings(context.as_2d()));
                with_data(cx, context, |data| {
                    export::export_bitmap(Some(data), background, size)
                })
            }
            None => webgl_export(cx, this.into(), size),
        }
        .ok_or_else(encoding_error)?
    };
    let exec_context = op
        .current_context(cx)
        .or_else(|| cx.offscreen_canvas_execution_context(this))
        .ok_or_else(|| invalid_state("The OffscreenCanvas has no execution context."))?;
    let encoding = export::image_encoding(&options.r#type, options.quality);
    Ok(cx.request_offscreen_canvas_blob(exec_context, Some(bitmap), encoding))
}

// --- ImageBitmap & ImageBitmapRenderingContext ------------------------------

pub(crate) fn image_bitmap_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageBitmap>,
) -> Result<u32, ApiError> {
    Ok(cx.image_bitmap_size(this).0)
}

pub(crate) fn image_bitmap_height<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageBitmap>,
) -> Result<u32, ApiError> {
    Ok(cx.image_bitmap_size(this).1)
}

pub(crate) fn image_bitmap_close<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageBitmap>,
) -> Result<(), ApiError> {
    cx.close_image_bitmap(this);
    Ok(())
}

pub(crate) fn bitmap_renderer_canvas<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageBitmapRenderingContext>,
) -> Result<CanvasHost<'gc>, ApiError> {
    Ok(cx.bitmap_renderer_canvas(this))
}

/// HTML's `ImageBitmapRenderingContext.transferFromImageBitmap(bitmap)`:
/// consumes and detaches `bitmap` (or clears the output bitmap when `null`).
pub(crate) fn bitmap_renderer_transfer_from_image_bitmap<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageBitmapRenderingContext>,
    bitmap: Option<Gc<'gc, ImageBitmap>>,
) -> Result<(), ApiError> {
    match bitmap {
        Some(bitmap) => {
            let data = cx
                .take_image_bitmap_data(bitmap)
                .ok_or_else(|| invalid_state("The input ImageBitmap has been detached."))?;
            cx.set_bitmap_renderer_bitmap(this, Some(data));
        }
        None => cx.set_bitmap_renderer_bitmap(this, None),
    }
    Ok(())
}

fn parse_image_bitmap_options(
    options: &crate::interfaces::ImageBitmapOptions,
    crop: Option<[i32; 4]>,
) -> Result<ImageBitmapOptions, ApiError> {
    if let Some([sx, sy, sw, sh]) = crop {
        if sw == 0 || sh == 0 {
            return Err(ApiError::Range(
                "The crop rect's width or height is 0.".into(),
            ));
        }
        let (_, _, cw, ch) = canvas::pixels::source_rect(sx, sy, sw, sh);
        if !canvas::is_valid_bitmap_size((cw, ch)) {
            return Err(invalid_state(
                "The crop rect dimensions exceed the maximum bitmap size.",
            ));
        }
    }
    let invalid_enum = |value: &str, name: &str| {
        ApiError::type_error(format!(
            "Failed to execute 'createImageBitmap': The provided value '{value}' is not a valid enum value of type {name}."
        ))
    };
    let color_space_conversion = match options.colorSpaceConversion.as_str() {
        "default" => ColorSpaceConversion::Default,
        "none" => ColorSpaceConversion::None,
        other => return Err(invalid_enum(other, "ColorSpaceConversion")),
    };
    let image_orientation = match options.imageOrientation.as_str() {
        "from-image" => ImageOrientation::FromImage,
        "flipY" => ImageOrientation::FlipY,
        "none" => ImageOrientation::None,
        other => return Err(invalid_enum(other, "ImageOrientation")),
    };
    let premultiply_alpha = match options.premultiplyAlpha.as_str() {
        "default" => PremultiplyAlpha::Default,
        "none" => PremultiplyAlpha::None,
        "premultiply" => PremultiplyAlpha::Premultiply,
        other => return Err(invalid_enum(other, "PremultiplyAlpha")),
    };
    let resize_quality = match options.resizeQuality.as_str() {
        "pixelated" => ResizeQuality::Pixelated,
        "low" => ResizeQuality::Low,
        "medium" => ResizeQuality::Medium,
        "high" => ResizeQuality::High,
        other => return Err(invalid_enum(other, "ResizeQuality")),
    };
    let resize_width = options.resizeWidth.map(|v| v.0);
    let resize_height = options.resizeHeight.map(|v| v.0);
    if resize_width == Some(0) || resize_height == Some(0) {
        return Err(invalid_state(
            "The resizeWidth or resizeHeight option cannot be 0.",
        ));
    }
    Ok(ImageBitmapOptions {
        crop,
        image_orientation,
        premultiply_alpha,
        color_space_conversion,
        color_space: PredefinedColorSpace::Srgb,
        resize_width,
        resize_height,
        resize_quality,
    })
}

/// `svg`, which is `img`'s, drawn `size` big. None if it isn't there.
pub(crate) fn svg_bitmap_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    img: NodeRef<'gc>,
    svg: &SvgForCanvas,
    size: (u32, u32),
) -> Option<ImageBitmapSourceData> {
    Some(ImageBitmapSourceData::Svg {
        drawing: svg_drawing(cx, img, svg, size_f(size))?,
        size,
        origin_clean: svg.origin_clean,
    })
}

/// `svg`, which is `img`'s, painted to be drawn into a box `size` big.
fn svg_drawing<'gc>(
    cx: &ApiCx<'_, 'gc>,
    img: NodeRef<'gc>,
    svg: &SvgForCanvas,
    size: gfx::SizeF,
) -> Option<SvgDrawing> {
    let document = cx.node_id(cx.document_of(img));
    cx.lend_frame_layout(Some(document), |layout| {
        layout.svg_drawing(cx, svg.image.id(), size)
    })
    .flatten()
}

pub(crate) fn size_f((width, height): (u32, u32)) -> gfx::SizeF {
    let side = |side: u32| f32_from_f64(f64::from(side));
    gfx::SizeF::new(side(width), side(height))
}

/// `source`'s pixels, or what they are made of, as they are now: an `InvalidStateError` if it
/// has none. An SVG image that doesn't say how large it is is drawn `svg_size` big, if that
/// is known.
pub(crate) fn snapshot_bitmap_source<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    source: ImageBitmapSourceParam<'gc>,
    svg_size: Option<(u32, u32)>,
) -> Result<ImageBitmapSourceData, ApiError> {
    match source {
        ImageBitmapSourceParam::Node(node) if cx.is_img(node) => match cx.image_for_canvas(node) {
            ImageForCanvas::Nothing => Err(invalid_state(
                "The image element contains no usable image data.",
            )),
            ImageForCanvas::Broken => Err(invalid_state(image::BROKEN_IMAGE_MESSAGE)),
            ImageForCanvas::Svg(svg) => {
                let natural = svg.natural.width.zip(svg.natural.height);
                let own = natural.map(|(width, height)| (clamp_round(width), clamp_round(height)));
                let size = own.or(svg_size).ok_or_else(|| {
                    invalid_state(
                        "The image element contains an SVG image without natural dimensions, and no resize options are specified.",
                    )
                })?;
                if size.0 == 0 || size.1 == 0 {
                    return Err(invalid_state(
                        "The image element has a width or height of 0.",
                    ));
                }
                svg_bitmap_source(cx, node, &svg, size).ok_or_else(|| {
                    invalid_state("The image element contains no usable image data.")
                })
            }
            ImageForCanvas::Image {
                data,
                size,
                origin_clean,
                ..
            } => {
                if size.width == 0 || size.height == 0 {
                    return Err(invalid_state(
                        "The image element has a width or height of 0.",
                    ));
                }
                Ok(match data.file() {
                    None => ImageBitmapSourceData::Pixels {
                        data,
                        size: (size.width, size.height),
                        premultiplied: true,
                        color_space: PredefinedColorSpace::Srgb,
                        origin_clean,
                    },
                    Some(bytes) => ImageBitmapSourceData::Encoded {
                        bytes: Arc::clone(bytes),
                        frame_index: data.frame_index,
                        origin_clean,
                    },
                })
            }
        },
        ImageBitmapSourceParam::Node(node) if cx.is_video(node) => {
            if cx.media_network_state(node) == dom::MediaNetworkState::Empty {
                return Err(invalid_state(
                    "The provided element has not retrieved data.",
                ));
            }
            let picture = cx
                .video_picture(node)
                .ok_or_else(|| invalid_state("The image source is not usable."))?;
            Ok(ImageBitmapSourceData::Pixels {
                data: picture.image,
                size: (picture.size.width, picture.size.height),
                premultiplied: true,
                color_space: PredefinedColorSpace::Srgb,
                origin_clean: picture.origin_clean,
            })
        }
        ImageBitmapSourceParam::Node(canvas) => {
            if let Some(PlaceholderFrame {
                size,
                image: frame,
                origin_clean,
                ..
            }) = placeholder_snapshot(cx, canvas)
            {
                if let Some((data, _opaque)) = frame {
                    let frame_size = placeholder_frame_size(&data, size);
                    if frame_size.0 == 0 || frame_size.1 == 0 {
                        return Err(invalid_state(image::empty_canvas_message(
                            frame_size.0 == 0,
                        )));
                    }
                    return Ok(ImageBitmapSourceData::Pixels {
                        data,
                        size: frame_size,
                        premultiplied: true,
                        color_space: PredefinedColorSpace::Srgb,
                        origin_clean,
                    });
                }
                if size.0 == 0 || size.1 == 0 {
                    return Err(invalid_state(image::empty_canvas_message(size.0 == 0)));
                }
                if !canvas::is_valid_bitmap_size(size) {
                    return Err(invalid_state(
                        "The canvas element's bitmap size is invalid.",
                    ));
                }
                return Ok(ImageBitmapSourceData::Blank {
                    size,
                    background: [0; 4],
                    origin_clean,
                });
            }
            if let Some(renderer) = cx.canvas_bitmap_renderer(canvas) {
                return snapshot_bitmap_renderer(cx, renderer, cx.canvas_size(canvas));
            }
            let size = cx.canvas_size(canvas);
            if size.0 == 0 || size.1 == 0 {
                return Err(invalid_state(image::empty_canvas_message(size.0 == 0)));
            }
            if !canvas::is_valid_bitmap_size(size) {
                return Err(invalid_state(
                    "The canvas element's bitmap size is invalid.",
                ));
            }
            match cx.canvas_context(canvas) {
                Some(context) => {
                    flush(cx, context, CanvasFlush::Read);
                    let background = canvas::background(cx.canvas_context_settings(context));
                    let (snapshot, origin_clean) = with_data(cx, context, |data| {
                        (data.snapshot(background), data.origin_clean)
                    });
                    Ok(match snapshot {
                        Some(data) => ImageBitmapSourceData::Pixels {
                            data,
                            size,
                            premultiplied: true,
                            color_space: PredefinedColorSpace::Srgb,
                            origin_clean,
                        },
                        None => ImageBitmapSourceData::Blank {
                            size,
                            background,
                            origin_clean,
                        },
                    })
                }
                None => Ok(snapshot_webgl(cx, canvas.into(), size)),
            }
        }
        ImageBitmapSourceParam::Offscreen(canvas) => {
            if cx.offscreen_canvas_mode(canvas) == OffscreenCanvasMode::Detached {
                return Err(invalid_state("OffscreenCanvas object is detached."));
            }
            if let Some(renderer) = cx.offscreen_canvas_bitmap_renderer(canvas) {
                let (w, h) = cx.offscreen_canvas_size(canvas);
                let has_transferred = cx.with_bitmap_renderer_bitmap(renderer, |_| ()).is_some();
                if !has_transferred && (w == 0 || h == 0) {
                    return Err(invalid_state(image::empty_canvas_message(w == 0)));
                }
                return snapshot_bitmap_renderer(
                    cx,
                    renderer,
                    cx.offscreen_canvas_bitmap_size(canvas),
                );
            }
            let (width, height) = cx.offscreen_canvas_size(canvas);
            if width == 0 || height == 0 {
                return Err(invalid_state(image::empty_canvas_message(width == 0)));
            }
            let size = cx.offscreen_canvas_bitmap_size(canvas);
            if !canvas::is_valid_bitmap_size(size) {
                return Err(invalid_state("The OffscreenCanvas bitmap size is invalid."));
            }
            match cx.offscreen_canvas_context_2d(canvas) {
                Some(context) => {
                    flush(cx, context, CanvasFlush::Read);
                    let background = canvas::background(cx.canvas_2d_settings(context.as_2d()));
                    let (snapshot, origin_clean) = with_data(cx, context, |data| {
                        (data.snapshot(background), data.origin_clean)
                    });
                    Ok(match snapshot {
                        Some(data) => ImageBitmapSourceData::Pixels {
                            data,
                            size,
                            premultiplied: true,
                            color_space: PredefinedColorSpace::Srgb,
                            origin_clean,
                        },
                        None => ImageBitmapSourceData::Blank {
                            size,
                            background,
                            origin_clean,
                        },
                    })
                }
                None => Ok(snapshot_webgl(cx, canvas.into(), size)),
            }
        }
        ImageBitmapSourceParam::ImageBitmap(bitmap) => cx
            .with_image_bitmap_data(bitmap, |data| ImageBitmapSourceData::Pixels {
                data: data.image.clone(),
                size: data.size,
                premultiplied: data.premultiplied,
                color_space: PredefinedColorSpace::Srgb,
                origin_clean: data.origin_clean,
            })
            .ok_or_else(|| invalid_state("The input ImageBitmap has been detached.")),
        ImageBitmapSourceParam::Blob(blob) => Ok(ImageBitmapSourceData::Encoded {
            bytes: Arc::new(cx.blob_data(blob).shared_bytes()),
            frame_index: 0,
            origin_clean: true,
        }),
        ImageBitmapSourceParam::ImageData(image_data) => {
            let size = cx.image_data_size(image_data);
            let expected = gfx::Size::new(size.0, size.1).checked_byte_size();
            if size.0 == 0 || size.1 == 0 || !canvas::is_valid_bitmap_size(size) {
                return Err(invalid_state("The ImageData size is invalid."));
            }
            let mut copied: Option<Vec<u8>> = None;
            let edge = cx.image_data_array_edge(image_data);
            op.with_array_bytes(cx, edge, &mut |bytes| {
                let Some(bytes) = bytes.filter(|bytes| Some(bytes.len()) == expected) else {
                    return;
                };
                let mut vec = Vec::new();
                if vec.try_reserve_exact(bytes.len()).is_ok() {
                    vec.extend_from_slice(bytes);
                    copied = Some(vec);
                }
            });
            let pixels = copied.ok_or_else(|| {
                invalid_state("The ImageData buffer has been detached or could not be copied.")
            })?;
            Ok(ImageBitmapSourceData::Pixels {
                data: gfx::ImageData::decoded(gfx::Size::new(size.0, size.1), pixels),
                size,
                premultiplied: false,
                color_space: cx.image_data_color_space(image_data),
                origin_clean: true,
            })
        }
    }
}

/// What a WebGL context has on `canvas`, which has the size `size`: nothing, if there is no
/// such context, or it is lost.
fn snapshot_webgl<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: CanvasHost<'gc>,
    size: (u32, u32),
) -> ImageBitmapSourceData {
    if let Some((data, _)) = crate::webgl::canvas_to_keep(cx, canvas) {
        return ImageBitmapSourceData::Pixels {
            data,
            size,
            premultiplied: true,
            color_space: PredefinedColorSpace::Srgb,
            origin_clean: true,
        };
    }
    match crate::webgl::canvas_pixels(cx, canvas) {
        Some(canvas) => ImageBitmapSourceData::Pixels {
            data: gfx::ImageData::decoded(canvas.size, canvas.pixels),
            size,
            premultiplied: canvas.alpha != AlphaType::Unpremultiplied,
            color_space: canvas.color_space,
            origin_clean: true,
        },
        None => ImageBitmapSourceData::Blank {
            size,
            background: [0; 4],
            origin_clean: true,
        },
    }
}

fn snapshot_bitmap_renderer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    renderer: Gc<'gc, ImageBitmapRenderingContext>,
    fallback_size: (u32, u32),
) -> Result<ImageBitmapSourceData, ApiError> {
    if let Some(source) =
        cx.with_bitmap_renderer_bitmap(renderer, |bmp| ImageBitmapSourceData::Pixels {
            data: bmp.image.clone(),
            size: bmp.size,
            premultiplied: bmp.premultiplied,
            color_space: PredefinedColorSpace::Srgb,
            origin_clean: bmp.origin_clean,
        })
    {
        return Ok(source);
    }
    if fallback_size.0 == 0 || fallback_size.1 == 0 {
        return Err(invalid_state(image::empty_canvas_message(
            fallback_size.0 == 0,
        )));
    }
    if !canvas::is_valid_bitmap_size(fallback_size) {
        return Err(invalid_state("The canvas bitmap size is invalid."));
    }
    let background = if cx.bitmap_renderer_alpha(renderer) {
        [0; 4]
    } else {
        [0, 0, 0, 255]
    };
    Ok(ImageBitmapSourceData::Blank {
        size: fallback_size,
        background,
        origin_clean: true,
    })
}

fn create_image_bitmap_in<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    exec_context: Gc<'gc, ExecutionContext>,
    source: ImageBitmapSourceParam<'gc>,
    crop: Option<[i32; 4]>,
    options: &crate::interfaces::ImageBitmapOptions,
) -> Result<u64, ApiError> {
    let options = parse_image_bitmap_options(options, crop)?;
    if let ImageBitmapSourceParam::Blob(blob) = source {
        let data = cx.blob_data(blob);
        match data.backing() {
            dom::BlobBacking::InMemory { .. } => {}
            dom::BlobBacking::Remote { handle, range } => {
                let (job_id, promise) = cx.reserve_image_bitmap(exec_context);
                let pending = crate::blob::PendingRemoteBlobRead {
                    context: elise::Persistent::new(cx.gc, exec_context),
                    consumer: crate::blob::RemoteBlobConsumer::ImageBitmap { job_id, options },
                };
                if op
                    .start_remote_blob_read(handle.clone(), range.start, data.size(), pending)
                    .is_none()
                {
                    cx.image_bitmap_ready(job_id, None);
                }
                return Ok(promise);
            }
            dom::BlobBacking::Broken => {
                let (job_id, promise) = cx.reserve_image_bitmap(exec_context);
                cx.image_bitmap_ready(job_id, None);
                return Ok(promise);
            }
        }
    }
    let resized = options.resize_width.zip(options.resize_height);
    let source = snapshot_bitmap_source(op, cx, source, resized)?;
    Ok(cx.request_image_bitmap(exec_context, source, options))
}

pub(crate) fn create_image_bitmap<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
    image: ImageBitmapSourceParam<'gc>,
    options: &crate::interfaces::ImageBitmapOptions,
) -> Result<u64, ApiError> {
    create_image_bitmap_in(op, cx, cx.window_context(this), image, None, options)
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches WebIDL createImageBitmap(image, sx, sy, sw, sh, options)"
)]
pub(crate) fn create_image_bitmap_cropped<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
    image: ImageBitmapSourceParam<'gc>,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    options: &crate::interfaces::ImageBitmapOptions,
) -> Result<u64, ApiError> {
    create_image_bitmap_in(
        op,
        cx,
        cx.window_context(this),
        image,
        Some([sx, sy, sw, sh]),
        options,
    )
}

pub(crate) fn worker_create_image_bitmap<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
    image: ImageBitmapSourceParam<'gc>,
    options: &crate::interfaces::ImageBitmapOptions,
) -> Result<u64, ApiError> {
    create_image_bitmap_in(op, cx, cx.worker_global_context(this), image, None, options)
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches WebIDL createImageBitmap(image, sx, sy, sw, sh, options)"
)]
pub(crate) fn worker_create_image_bitmap_cropped<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
    image: ImageBitmapSourceParam<'gc>,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    options: &crate::interfaces::ImageBitmapOptions,
) -> Result<u64, ApiError> {
    create_image_bitmap_in(
        op,
        cx,
        cx.worker_global_context(this),
        image,
        Some([sx, sy, sw, sh]),
        options,
    )
}

// --- CanvasRenderingContext2D & OffscreenCanvasRenderingContext2D -----------

/// Shared receiver trait for 2D rendering contexts (Blink's
/// `BaseRenderingContext2D`).
pub(crate) trait CanvasContext<'gc>: Copy {
    fn as_2d(self) -> CanvasContext2dRef<'gc>;
}

impl<'gc> CanvasContext<'gc> for CanvasContext2dRef<'gc> {
    #[inline]
    fn as_2d(self) -> CanvasContext2dRef<'gc> {
        self
    }
}

impl<'gc> CanvasContext<'gc> for Gc<'gc, CanvasRenderingContext2d> {
    #[inline]
    fn as_2d(self) -> CanvasContext2dRef<'gc> {
        CanvasContext2dRef::Html(self)
    }
}

impl<'gc> CanvasContext<'gc> for Gc<'gc, OffscreenCanvasRenderingContext2d> {
    #[inline]
    fn as_2d(self) -> CanvasContext2dRef<'gc> {
        CanvasContext2dRef::Offscreen(self)
    }
}

/// `CanvasRenderingContext2D.canvas`: its `<canvas>` element.
pub(crate) fn canvas<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CanvasRenderingContext2d>,
) -> Result<NodeRef<'gc>, ApiError> {
    Ok(cx.canvas_context_canvas(this))
}

/// `OffscreenCanvasRenderingContext2D.canvas`: its `OffscreenCanvas`.
pub(crate) fn offscreen_canvas<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, OffscreenCanvasRenderingContext2d>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.offscreen_canvas_context_canvas(this))
}

fn with_data<'gc, R>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    f: impl FnOnce(&mut CanvasData) -> R,
) -> R {
    cx.with_canvas_2d_data(this.as_2d(), f)
}

fn record_draw<'gc>(cx: &ApiCx<'_, 'gc>, this: CanvasContext2dRef<'gc>) {
    match this {
        CanvasContext2dRef::Html(context) => {
            cx.record_canvas_draw(cx.canvas_context_canvas(context));
        }
        CanvasContext2dRef::Offscreen(context) => {
            cx.mark_offscreen_placeholder_dirty(cx.offscreen_canvas_context_canvas(context));
        }
    }
}

/// Flushes all dirty placeholder-linked `OffscreenCanvas` objects in the
/// current DOM and commits their latest snapshot to each linked `<canvas>`
/// (`after_task` / `begin_main_frame` on the main thread, and on `BeginFrame`
/// or before closing on dedicated workers), as far as is to be at `time`.
pub fn flush_dirty_placeholders(cx: &ApiCx<'_, '_>, time: PlaceholderFlush) {
    let dirty = cx.take_dirty_offscreen_placeholders(time);
    for canvas in dirty {
        let placeholder_size = cx.offscreen_canvas_placeholder_size(canvas);
        let bitmap_size = cx.offscreen_canvas_bitmap_size(canvas);
        let frame = match cx.offscreen_canvas_mode(canvas) {
            OffscreenCanvasMode::Detached => continue,
            OffscreenCanvasMode::None => PlaceholderFrame {
                size: placeholder_size,
                image: None,
                origin_clean: true,
                presented: None,
            },
            OffscreenCanvasMode::Context2d => {
                let Some(context) = cx.offscreen_canvas_context_2d(canvas) else {
                    continue;
                };
                let settings = cx.canvas_2d_settings(context.as_2d());
                if let Some(presented) = present(cx, context, canvas) {
                    let frame = PlaceholderFrame {
                        size: placeholder_size,
                        image: None,
                        origin_clean: with_data(cx, context, |data| data.origin_clean),
                        presented: Some(PresentedBy::Canvas {
                            canvas: presented,
                            opaque: !settings.alpha,
                        }),
                    };
                    cx.commit_offscreen_placeholder(canvas, frame);
                    continue;
                }
                flush(cx, context, CanvasFlush::Read);
                let background = canvas::background(settings);
                let (snapshot, origin_clean) = with_data(cx, context, |data| {
                    (data.snapshot(background), data.origin_clean)
                });
                let image = snapshot
                    .map(|img| (img, !settings.alpha))
                    .or_else(|| opaque_blank_frame(bitmap_size, settings.alpha));
                PlaceholderFrame {
                    size: placeholder_size,
                    image,
                    origin_clean,
                    presented: None,
                }
            }
            OffscreenCanvasMode::BitmapRenderer => {
                let Some(renderer) = cx.offscreen_canvas_bitmap_renderer(canvas) else {
                    continue;
                };
                let alpha = cx.bitmap_renderer_alpha(renderer);
                if let Some((img, origin_clean)) = cx.with_bitmap_renderer_bitmap(renderer, |bmp| {
                    (bmp.premultiplied_for_draw(), bmp.origin_clean)
                }) {
                    let presented = img.as_ref().and_then(|img| present_image(cx, img, canvas));
                    let presented = presented.map(|canvas| PresentedBy::Canvas {
                        canvas,
                        opaque: false,
                    });
                    PlaceholderFrame {
                        size: placeholder_size,
                        image: img.filter(|_| presented.is_none()).map(|img| (img, false)),
                        origin_clean,
                        presented,
                    }
                } else {
                    PlaceholderFrame {
                        size: placeholder_size,
                        image: opaque_blank_frame(bitmap_size, alpha),
                        origin_clean: true,
                        presented: None,
                    }
                }
            }
            OffscreenCanvasMode::WebGl => PlaceholderFrame {
                size: placeholder_size,
                image: None,
                origin_clean: true,
                presented: cx.present_webgl(canvas).map(PresentedBy::WebGl),
            },
        };
        cx.commit_offscreen_placeholder(canvas, frame);
    }
}

/// Has what `context` of `canvas` draws be shown on the canvas's linked `<canvas>` past the
/// page: `None` if the GPU process doesn't draw it.
fn present<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, OffscreenCanvasRenderingContext2d>,
    canvas: Gc<'gc, EventTargetImpl>,
) -> Option<Arc<dyn canvas::PresentedCanvas>> {
    let this = CanvasContext2dRef::Offscreen(context);
    let settings = cx.canvas_2d_settings(this);
    cx.with_canvas_2d_data(this, |data| {
        present_by(cx, canvas, |layout, on| {
            layout.present_canvas_data(data, settings, on)
        })
    })
}

/// Has `image`, which is on `canvas` now, be shown past the page, if the GPU process has it.
fn present_image<'gc>(
    cx: &ApiCx<'_, 'gc>,
    image: &gfx::ImageData,
    canvas: Gc<'gc, EventTargetImpl>,
) -> Option<Arc<dyn canvas::PresentedCanvas>> {
    if !image.is_on_gpu() {
        return None;
    }
    present_by(cx, canvas, |layout, on| layout.present_image(image, on))
}

/// What `present` has the layout of `canvas`'s document show past the page, where it showed
/// what was on `canvas` before, if it did.
fn present_by<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: Gc<'gc, EventTargetImpl>,
    present: impl FnOnce(
        &mut dyn crate::layout::FrameLayout,
        Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>>,
) -> Option<Arc<dyn canvas::PresentedCanvas>> {
    let on = cx.offscreen_presented(canvas);
    let execution_context = cx.offscreen_canvas_execution_context(canvas);
    let document = execution_context.and_then(|it| cx.context_document_id(it));
    cx.lend_frame_layout(document, |layout| present(layout, on.as_deref()))?
}

fn opaque_blank_frame(size: (u32, u32), alpha: bool) -> Option<(gfx::ImageData, bool)> {
    if alpha || !canvas::is_valid_bitmap_size(size) {
        return None;
    }
    let bytes = canvas::bitmap::solid_pixels(size, [0, 0, 0, 255])?;
    Some((
        gfx::ImageData::decoded(gfx::Size::new(size.0, size.1), bytes),
        true,
    ))
}

/// Records the draw `ops` (`context::record_ops_into`): as one draw,
/// composited and shadowed as the state says unless not `composited`
/// (`clearRect`'s); that the canvas has ops to draw; drawn now once the
/// recording is full.
fn record_ops<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    ops: Vec<PaintOp>,
    composited: bool,
) {
    record_ops_with(cx, this, context::IDENTITY, ops, composited);
}

/// `record_ops` of composited `ops` under the `local` transform (a
/// squeezed text's scale); nothing for none (text with no glyphs).
fn record_ops_under<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    local: [f64; 6],
    ops: Vec<PaintOp>,
) {
    if !ops.is_empty() {
        record_ops_with(cx, this, local, ops, true);
    }
}

fn record_ops_with<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    local: [f64; 6],
    ops: Vec<PaintOp>,
    composited: bool,
) {
    let opaque = !cx.canvas_2d_settings(this.as_2d()).alpha;
    let recorded = with_data(cx, this, |data| {
        context::record_ops_into(data, opaque, local, ops, composited)
    });
    if recorded {
        did_record(cx, this);
    }
}

/// What is recorded is to be drawn for the next frame, or now if it is much.
fn did_record<'gc>(cx: &ApiCx<'_, 'gc>, this: impl CanvasContext<'gc>) {
    record_draw(cx, this.as_2d());
    if with_data(cx, this, |data| data.is_recording_full()) {
        flush(cx, this, CanvasFlush::Draw);
    }
}

/// Has the host draw what the context recorded onto its bitmap now, or send
/// it to the raster thread, as `flush` says.
fn flush<'gc>(cx: &ApiCx<'_, 'gc>, this: impl CanvasContext<'gc>, flush: CanvasFlush) {
    match this.as_2d() {
        CanvasContext2dRef::Html(context) => {
            let canvas = cx.canvas_context_canvas(context);
            let id = cx.node_id(canvas);
            let doc_id = cx.node_id(cx.document_of(canvas));
            cx.lend_frame_layout(Some(doc_id), |layout| layout.flush_canvas(cx, id, flush));
        }
        CanvasContext2dRef::Offscreen(context) => {
            let settings = cx.canvas_2d_settings(CanvasContext2dRef::Offscreen(context));
            let doc_id = cx
                .offscreen_canvas_execution_context(cx.offscreen_canvas_context_canvas(context))
                .and_then(|exec| cx.context_document_id(exec));
            cx.with_canvas_2d_data(CanvasContext2dRef::Offscreen(context), |data| {
                cx.lend_frame_layout(doc_id, |layout| {
                    layout.flush_canvas_data(data, settings, flush);
                });
            });
        }
    }
}

/// `f` with the bitmap's pixels as script reads them, what was recorded
/// drawn first: the context's own, or for a bitmap another thread has, its
/// snapshot's, which the main thread waits for (Blink's `ReadPixels` of an
/// accelerated canvas). `None` for no pixels yet (all the background), or
/// ones that never came.
fn with_read_pixels<'gc, R>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    f: impl FnOnce(&CanvasData, Option<&[u8]>) -> R,
) -> R {
    flush(cx, this, CanvasFlush::Read);
    // Waited for with the data put back: the wait borrows nothing.
    let snapshot = with_data(cx, this, |data| {
        data.resource.as_ref().and(data.snapshot.clone())
    })
    .filter(gfx::ImageData::wait_ready);
    with_data(cx, this, |data| match (&data.resource, &snapshot) {
        (Some(_), Some(snapshot)) => f(data, Some(snapshot.as_bytes())),
        (Some(_), None) => f(data, None),
        (None, _) => f(data, data.pixels.as_deref()),
    })
}

fn record<'gc>(cx: &ApiCx<'_, 'gc>, this: impl CanvasContext<'gc>, op: Option<PaintOp>) {
    if let Some(op) = op {
        record_ops(cx, this, vec![op], true);
    }
}

// CanvasState

pub(crate) fn save<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<(), ApiError> {
    cx.save_canvas_2d_state(this.as_2d());
    Ok(())
}

pub(crate) fn restore<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<(), ApiError> {
    cx.restore_canvas_2d_state(this.as_2d());
    Ok(())
}

/// `reset()`: HTML's "reset the rendering context to its default state":
/// the bitmap cleared, the state stack emptied and the state the default.
pub(crate) fn reset<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<(), ApiError> {
    let size = with_data(cx, this, |data| data.size);
    cx.reset_canvas_2d_context(this.as_2d(), size);
    record_draw(cx, this.as_2d());
    Ok(())
}

/// `isContextLost()`.
pub(crate) fn is_context_lost<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<bool, ApiError> {
    Ok(with_data(cx, this, |data| data.is_lost))
}

/// `canvas` hears that its context is lost, and that it has another bitmap then, unless
/// script prevents that (the rest of HTML's "context lost steps"). There always can be one:
/// where the GPU process draws none, the renderer does.
pub(crate) fn run_lost<H: ScriptHost>(host: &mut H, canvas: &TargetRoot) {
    if crate::fire_event(host, canvas, names::event::CONTEXTLOST, false, true) {
        host.mutate(|cx| cx.restore_canvas_context(crate::webgl::canvas_of(cx, canvas)));
        crate::fire_event(host, canvas, names::event::CONTEXTRESTORED, false, false);
    }
}

// CanvasTransform

pub(crate) fn scale<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    x: f64,
    y: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| context::scale(data, x, y));
    Ok(())
}

pub(crate) fn rotate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    angle: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| context::rotate(data, angle));
    Ok(())
}

pub(crate) fn translate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    x: f64,
    y: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| context::translate(data, x, y));
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "WebIDL's `transform(a, b, c, d, e, f)`"
)]
pub(crate) fn transform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| {
        context::transform_by(data, [a, b, c, d, e, f])
    });
    Ok(())
}

/// `getTransform()`: HTML's current transformation matrix as a fresh 2D
/// `DOMMatrix` (mutating the returned matrix does not affect the context).
pub(crate) fn get_transform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<Gc<'gc, dom::DomMatrix>, ApiError> {
    let [a, b, c, d, e, f] = with_data(cx, this, |data| data.state().transform);
    Ok(cx.new_matrix_of(
        crate::geometry_interfaces::matrix_2d_entries(a, b, c, d, e, f),
        true,
        false,
    ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "WebIDL's `setTransform(a, b, c, d, e, f)`"
)]
pub(crate) fn set_transform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| {
        context::set_transform(data, [a, b, c, d, e, f])
    });
    Ok(())
}

pub(crate) fn reset_transform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<(), ApiError> {
    with_data(cx, this, context::reset_transform_of);
    Ok(())
}

// CanvasCompositing

pub(crate) fn global_alpha<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<f64, ApiError> {
    Ok(with_data(cx, this, |data| data.state().global_alpha))
}

pub(crate) fn set_global_alpha<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| context::set_global_alpha(data, value));
    Ok(())
}

pub(crate) fn global_composite_operation<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let mode = with_data(cx, this, |data| data.state().global_composite);
    Ok(DomStr::fresh(context::composite_name(mode)))
}

pub(crate) fn set_global_composite_operation<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| context::set_composite(data, value));
    Ok(())
}

// CanvasFillStrokeStyles

fn style_of(state: &CanvasDrawingState, target: CanvasStyleTarget) -> CanvasStyle {
    match target {
        CanvasStyleTarget::Fill => state.fill_style.clone(),
        CanvasStyleTarget::Stroke => state.stroke_style.clone(),
    }
}

/// A style as script reads it back: a color serialized, or the gradient or
/// pattern.
fn style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    target: CanvasStyleTarget,
) -> Result<CanvasStyleRet<'gc>, ApiError> {
    let style = with_data(cx, this, |data| style_of(data.state(), target));
    Ok(match style {
        CanvasStyle::Color(color) => {
            CanvasStyleRet::String(DomStr::fresh(css::canvas::serialize_canvas_color(&color)))
        }
        CanvasStyle::Gradient | CanvasStyle::Pattern => CanvasStyleRet::Object(
            cx.canvas_2d_style_object(this.as_2d(), target)
                .expect("a gradient or pattern style's object, in its slot"),
        ),
    })
}

/// The system colors a color names, the frame's (the defaults without
/// one).
fn system_colors<'gc>(cx: &ApiCx<'_, 'gc>) -> gfx::SystemColors {
    cx.lend_frame_layout(None, |layout| layout.system_colors())
        .unwrap_or(gfx::SystemColors::DEFAULT)
}

/// `value` as a CSS color, parsed as it is set; `currentcolor` is the
/// canvas's inline style's `color` then, as in Blink (`GetCurrentColor`):
/// black if it has none, or isn't connected. `None` for what isn't a color.
fn parse_color<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Option<ComputedColor> {
    let system_colors = system_colors(cx);
    let resolve_current = || match this.as_2d() {
        CanvasContext2dRef::Html(context) => {
            let canvas = cx.canvas_context_canvas(context);
            let inline = cx
                .is_connected(canvas)
                .then(|| cx.attribute_value_by_id(canvas, names::local::STYLE))
                .flatten()
                .map(|value| value.borrow().to_str().into_owned());
            css::canvas::canvas_current_color(inline.as_deref(), &system_colors)
        }
        CanvasContext2dRef::Offscreen(_) => css::canvas::canvas_current_color(None, &system_colors),
    };
    match css::canvas::parse_canvas_color(value, &system_colors)? {
        css::canvas::CanvasColor::Color(color) => Some(color),
        css::canvas::CanvasColor::CurrentColor => Some(resolve_current()),
        css::canvas::CanvasColor::Dynamic(style_color) => {
            Some(style_color.resolve_computed(&resolve_current()))
        }
    }
}

/// Setting a style: a gradient or pattern as it is, a string if it is a
/// color (else ignored). A pattern of another origin's pixels makes the
/// canvas not origin-clean from now on (Blink taints as the style is set).
fn set_style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    target: CanvasStyleTarget,
    value: CanvasStyleParam<'_, 'gc>,
) {
    match value {
        CanvasStyleParam::String(value) => {
            if let Some(color) = parse_color(cx, this, value) {
                cx.set_canvas_2d_style(this.as_2d(), target, CanvasStyle::Color(color), None);
            }
        }
        CanvasStyleParam::Object(object) => {
            let style = match object {
                CanvasStyleObject::Gradient(_) => CanvasStyle::Gradient,
                CanvasStyleObject::Pattern(pattern) => {
                    if !cx.with_canvas_pattern(pattern, |pattern| pattern.origin_clean) {
                        with_data(cx, this, |data| data.origin_clean = false);
                    }
                    CanvasStyle::Pattern
                }
            };
            cx.set_canvas_2d_style(this.as_2d(), target, style, Some(object));
        }
    }
}

pub(crate) fn fill_style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<CanvasStyleRet<'gc>, ApiError> {
    style(cx, this, CanvasStyleTarget::Fill)
}

pub(crate) fn set_fill_style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: CanvasStyleParam<'_, 'gc>,
) -> Result<(), ApiError> {
    set_style(cx, this, CanvasStyleTarget::Fill, value);
    Ok(())
}

pub(crate) fn stroke_style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<CanvasStyleRet<'gc>, ApiError> {
    style(cx, this, CanvasStyleTarget::Stroke)
}

pub(crate) fn set_stroke_style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: CanvasStyleParam<'_, 'gc>,
) -> Result<(), ApiError> {
    set_style(cx, this, CanvasStyleTarget::Stroke, value);
    Ok(())
}

/// The flags that paint with the state's `target` style (Blink's
/// `CanvasStyle::ApplyToFlags`): its color with `globalAlpha`, or its
/// gradient or pattern as a shader (a pattern sampled as the image
/// smoothing says), `globalAlpha` its alpha; a stroke's with the line
/// styles too (`canvas::context::paint_flags`).
fn flags<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    target: CanvasStyleTarget,
) -> PaintFlags {
    let style = with_data(cx, this, |data| style_of(data.state(), target));
    let (color, shader) = match style {
        CanvasStyle::Color(color) => (color.to_srgb(), None),
        CanvasStyle::Gradient | CanvasStyle::Pattern => {
            let shader = match cx
                .canvas_2d_style_object(this.as_2d(), target)
                .expect("a gradient or pattern style's object, in its slot")
            {
                CanvasStyleObject::Gradient(gradient) => cx
                    .with_canvas_gradient(gradient, |gradient| {
                        context::gradient_shader(gradient.kind, &gradient.stops)
                    }),
                CanvasStyleObject::Pattern(pattern) => {
                    let filter = with_data(cx, this, |data| data.state().image_filter());
                    cx.with_canvas_pattern(pattern, |pattern| {
                        image::pattern_shader(pattern, filter)
                    })
                }
            };
            (Color::BLACK, Some(Arc::new(shader)))
        }
    };
    with_data(cx, this, |data| {
        context::paint_flags(data.state(), target, color, shader)
    })
}

// CanvasShadowStyles

pub(crate) fn shadow_offset_x<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<f64, ApiError> {
    Ok(with_data(cx, this, |data| data.state().shadow_offset.0))
}

/// Ignored unless finite.
pub(crate) fn set_shadow_offset_x<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| {
        context::set_shadow_offset(data, Some(value), None)
    });
    Ok(())
}

pub(crate) fn shadow_offset_y<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<f64, ApiError> {
    Ok(with_data(cx, this, |data| data.state().shadow_offset.1))
}

/// Ignored unless finite.
pub(crate) fn set_shadow_offset_y<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| {
        context::set_shadow_offset(data, None, Some(value))
    });
    Ok(())
}

pub(crate) fn shadow_blur<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<f64, ApiError> {
    Ok(with_data(cx, this, |data| data.state().shadow_blur))
}

/// Ignored unless finite and not negative.
pub(crate) fn set_shadow_blur<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: f64,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| context::set_shadow_blur(data, value));
    Ok(())
}

/// Serialized as `fillStyle`'s colors are.
pub(crate) fn shadow_color<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let color = with_data(cx, this, |data| data.state().shadow_color.clone());
    Ok(DomStr::fresh(css::canvas::serialize_canvas_color(&color)))
}

/// Parsed as `fillStyle`'s colors are (`currentcolor` too); ignored
/// unless a color.
pub(crate) fn set_shadow_color<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    if let Some(color) = parse_color(cx, this, value) {
        with_data(cx, this, |data| data.state_mut().shadow_color = color);
    }
    Ok(())
}

// CanvasFillStrokeStyles' gradients

/// `createLinearGradient(x0, y0, x1, y1)`: from `(x0, y0)` to `(x1, y1)`,
/// in the space it is drawn in.
pub(crate) fn create_linear_gradient<'gc>(
    cx: &ApiCx<'_, 'gc>,
    _: impl CanvasContext<'gc>,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
) -> Result<Gc<'gc, CanvasGradient>, ApiError> {
    Ok(cx.create_canvas_gradient(context::linear_gradient(x0, y0, x1, y1)))
}

/// `createRadialGradient(x0, y0, r0, x1, y1, r1)`: from one circle to the
/// other; an `IndexSizeError` for a negative radius.
#[expect(clippy::too_many_arguments, reason = "WebIDL's `createRadialGradient`")]
pub(crate) fn create_radial_gradient<'gc>(
    cx: &ApiCx<'_, 'gc>,
    _: impl CanvasContext<'gc>,
    x0: f64,
    y0: f64,
    r0: f64,
    x1: f64,
    y1: f64,
    r1: f64,
) -> Result<Gc<'gc, CanvasGradient>, ApiError> {
    let kind = context::radial_gradient(x0, y0, r0, x1, y1, r1).map_err(|name| {
        ApiError::Dom(DomException {
            name: ExceptionName::IndexSize,
            message: format!("The {name} provided is less than 0."),
        })
    })?;
    Ok(cx.create_canvas_gradient(kind))
}

/// `createConicGradient(startAngle, x, y)`: round `(x, y)`, clockwise
/// from `startAngle` radians off the x axis.
pub(crate) fn create_conic_gradient<'gc>(
    cx: &ApiCx<'_, 'gc>,
    _: impl CanvasContext<'gc>,
    start_angle: f64,
    x: f64,
    y: f64,
) -> Result<Gc<'gc, CanvasGradient>, ApiError> {
    Ok(cx.create_canvas_gradient(context::conic_gradient(start_angle, x, y)))
}

/// `addColorStop(offset, color)`: a stop at `offset`, after those already
/// there; an `IndexSizeError` for an offset outside 0 to 1, a
/// `SyntaxError` for what isn't a color (`currentcolor` is black: a
/// gradient has no element, Blink's `ParseCanvasColorString`).
pub(crate) fn add_color_stop<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CanvasGradient>,
    offset: f64,
    color: &str,
) -> Result<(), ApiError> {
    if !(0.0..=1.0).contains(&offset) {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::IndexSize,
            message: format!("The provided value ({offset}) is outside the range (0.0, 1.0)."),
        }));
    }
    let color = match css::canvas::parse_canvas_color(color, &system_colors(cx)) {
        Some(css::canvas::CanvasColor::Color(color)) => color,
        Some(css::canvas::CanvasColor::CurrentColor) => ComputedColor::BLACK,
        Some(css::canvas::CanvasColor::Dynamic(style_color)) => {
            style_color.resolve_computed(&ComputedColor::BLACK)
        }
        None => {
            return Err(ApiError::Dom(DomException {
                name: ExceptionName::Syntax,
                message: format!("The value provided ('{color}') could not be parsed as a color."),
            }));
        }
    };
    cx.with_canvas_gradient(this, |gradient| {
        gradient.stops.push(CanvasColorStop { offset, color });
    });
    Ok(())
}

// CanvasPathDrawingStyles

pub(crate) fn line_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<f64, ApiError> {
    Ok(with_data(cx, this, |data| data.state().line_width))
}

/// Ignored unless finite and more than 0.
pub(crate) fn set_line_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: f64,
) -> Result<(), ApiError> {
    if let Some(value) = context::positive(value) {
        with_data(cx, this, |data| data.state_mut().line_width = value);
    }
    Ok(())
}

pub(crate) fn line_cap<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let cap = with_data(cx, this, |data| data.state().line_cap);
    let name = context::LINE_CAPS
        .iter()
        .find(|(_, c)| *c == cap)
        .map_or("butt", |(name, _)| name);
    Ok(DomStr::fresh(name))
}

/// Ignored unless one of `CanvasLineCap`'s values (WebIDL's enumeration
/// attribute).
pub(crate) fn set_line_cap<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    if let Some(&(_, cap)) = context::LINE_CAPS.iter().find(|(name, _)| *name == value) {
        with_data(cx, this, |data| data.state_mut().line_cap = cap);
    }
    Ok(())
}

pub(crate) fn line_join<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let join = with_data(cx, this, |data| data.state().line_join);
    let name = context::LINE_JOINS
        .iter()
        .find(|(_, j)| *j == join)
        .map_or("miter", |(name, _)| name);
    Ok(DomStr::fresh(name))
}

/// Ignored unless one of `CanvasLineJoin`'s values.
pub(crate) fn set_line_join<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    if let Some(&(_, join)) = context::LINE_JOINS.iter().find(|(name, _)| *name == value) {
        with_data(cx, this, |data| data.state_mut().line_join = join);
    }
    Ok(())
}

pub(crate) fn miter_limit<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<f64, ApiError> {
    Ok(with_data(cx, this, |data| data.state().miter_limit))
}

/// Ignored unless finite and more than 0.
pub(crate) fn set_miter_limit<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: f64,
) -> Result<(), ApiError> {
    if let Some(value) = context::positive(value) {
        with_data(cx, this, |data| data.state_mut().miter_limit = value);
    }
    Ok(())
}

pub(crate) fn set_line_dash<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    segments: Vec<f64>,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| context::set_line_dash(data, segments));
    Ok(())
}

/// `getLineDash()`: the list `setLineDash` kept, an odd one repeated.
pub(crate) fn get_line_dash<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<Vec<f64>, ApiError> {
    Ok(with_data(cx, this, |data| data.state().line_dash.clone()))
}

pub(crate) fn line_dash_offset<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<f64, ApiError> {
    Ok(with_data(cx, this, |data| data.state().line_dash_offset))
}

/// Ignored unless finite.
pub(crate) fn set_line_dash_offset<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: f64,
) -> Result<(), ApiError> {
    if value.is_finite() {
        with_data(cx, this, |data| data.state_mut().line_dash_offset = value);
    }
    Ok(())
}

// CanvasRect

pub(crate) fn fill_rect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(), ApiError> {
    let flags = flags(cx, this, CanvasStyleTarget::Fill);
    record(cx, this, context::fill_rect_op(x, y, w, h, flags));
    Ok(())
}

pub(crate) fn stroke_rect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(), ApiError> {
    let flags = flags(cx, this, CanvasStyleTarget::Stroke);
    record(cx, this, context::stroke_rect_op(x, y, w, h, flags));
    Ok(())
}

pub(crate) fn clear_rect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(), ApiError> {
    let alpha = cx.canvas_2d_settings(this.as_2d()).alpha;
    if let Some(op) = context::clear_rect_op(x, y, w, h, alpha) {
        record_ops(cx, this, vec![op], false);
    }
    Ok(())
}

// CanvasDrawPath

pub(crate) fn begin_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| data.path = gfx::Path::new());
    Ok(())
}

/// A `CanvasFillRule`, `nonzero` without one (WebIDL: another value is a
/// `TypeError`).
fn fill_rule(rule: Option<&str>, member: &str) -> Result<FillRule, ApiError> {
    match rule.unwrap_or("nonzero") {
        "nonzero" => Ok(FillRule::NonZero),
        "evenodd" => Ok(FillRule::EvenOdd),
        other => Err(ApiError::type_error(format!(
            "Failed to execute '{member}' on 'CanvasRenderingContext2D': The provided value '{other}' is not a valid enum value of type CanvasFillRule."
        ))),
    }
}

fn fill_with<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    path: gfx::Path,
    rule: FillRule,
) {
    let flags = flags(cx, this, CanvasStyleTarget::Fill);
    record(cx, this, context::fill_path_op(path, rule, flags));
}

/// `fill(fillRule)`: the current default path filled by the rule.
pub(crate) fn fill<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    rule: Option<&str>,
) -> Result<(), ApiError> {
    let rule = fill_rule(rule, "fill")?;
    let path = with_data(cx, this, |data| data.path.clone());
    fill_with(cx, this, path, rule);
    Ok(())
}

/// `fill(path, fillRule)`: the `Path2D`'s path as it is now, under the
/// current transform.
pub(crate) fn fill_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    path: Gc<'gc, Path2d>,
    rule: Option<&str>,
) -> Result<(), ApiError> {
    let rule = fill_rule(rule, "fill")?;
    let path = cx.with_path_2d(path, |path| path.clone());
    fill_with(cx, this, path, rule);
    Ok(())
}

fn stroke_with<'gc>(cx: &ApiCx<'_, 'gc>, this: impl CanvasContext<'gc>, path: gfx::Path) {
    let flags = flags(cx, this, CanvasStyleTarget::Stroke);
    record(cx, this, context::stroke_path_op(path, flags));
}

pub(crate) fn stroke<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<(), ApiError> {
    let path = with_data(cx, this, |data| data.path.clone());
    stroke_with(cx, this, path);
    Ok(())
}

/// `stroke(path)`: of the `Path2D`'s path as it is now.
pub(crate) fn stroke_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    path: Gc<'gc, Path2d>,
) -> Result<(), ApiError> {
    let path = cx.with_path_2d(path, |path| path.clone());
    stroke_with(cx, this, path);
    Ok(())
}

pub(crate) fn clip<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    rule: Option<&str>,
) -> Result<(), ApiError> {
    let rule = fill_rule(rule, "clip")?;
    with_data(cx, this, |data| {
        let path = data.path.clone();
        context::clip(data, path, rule);
    });
    Ok(())
}

/// `clip(path, fillRule)`: to the `Path2D`'s path as it is now.
pub(crate) fn clip_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    path: Gc<'gc, Path2d>,
    rule: Option<&str>,
) -> Result<(), ApiError> {
    let rule = fill_rule(rule, "clip")?;
    let path = cx.with_path_2d(path, |path| path.clone());
    with_data(cx, this, |data| context::clip(data, path, rule));
    Ok(())
}

/// `isPointInPath(x, y, fillRule)`: whether the point is in the current
/// default path's fill (`canvas::context::point_in_path`).
pub(crate) fn is_point_in_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    x: f64,
    y: f64,
    rule: Option<&str>,
) -> Result<bool, ApiError> {
    let rule = fill_rule(rule, "isPointInPath")?;
    Ok(with_data(cx, this, |data| {
        context::point_in_path(data, &data.path, x, y, rule)
    }))
}

/// `isPointInPath(path, x, y, fillRule)`: of the `Path2D`'s path.
pub(crate) fn is_point_in_path_of<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    path: Gc<'gc, Path2d>,
    x: f64,
    y: f64,
    rule: Option<&str>,
) -> Result<bool, ApiError> {
    let rule = fill_rule(rule, "isPointInPath")?;
    let path = cx.with_path_2d(path, |path| path.clone());
    Ok(with_data(cx, this, |data| {
        context::point_in_path(data, &path, x, y, rule)
    }))
}

/// `isPointInStroke(x, y)`: whether the point is in the current default
/// path's stroke (`canvas::context::point_in_stroke`).
pub(crate) fn is_point_in_stroke<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    x: f64,
    y: f64,
) -> Result<bool, ApiError> {
    Ok(with_data(cx, this, |data| {
        context::point_in_stroke(data, &data.path, x, y)
    }))
}

/// `isPointInStroke(path, x, y)`: of the `Path2D`'s path.
pub(crate) fn is_point_in_stroke_of<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    path: Gc<'gc, Path2d>,
    x: f64,
    y: f64,
) -> Result<bool, ApiError> {
    let path = cx.with_path_2d(path, |path| path.clone());
    Ok(with_data(cx, this, |data| {
        context::point_in_stroke(data, &path, x, y)
    }))
}

// CanvasPath: `canvas::path`'s, of a context's current default path or a
// `Path2D`'s path, each member's function the same for both.

/// What the `CanvasPath` members build in: a context's data, or a
/// `Path2D`'s path (each taken out and put back for the member).
pub(crate) trait PathOwner<'gc>: Copy {
    fn with_path<R>(self, cx: &ApiCx<'_, 'gc>, f: impl FnOnce(&mut PathBuilder<'_>) -> R) -> R;
}

impl<'gc> PathOwner<'gc> for Gc<'gc, CanvasRenderingContext2d> {
    fn with_path<R>(self, cx: &ApiCx<'_, 'gc>, f: impl FnOnce(&mut PathBuilder<'_>) -> R) -> R {
        with_data(cx, self, |mut data| CanvasPath::with_path(&mut data, f))
    }
}

impl<'gc> PathOwner<'gc> for Gc<'gc, OffscreenCanvasRenderingContext2d> {
    fn with_path<R>(self, cx: &ApiCx<'_, 'gc>, f: impl FnOnce(&mut PathBuilder<'_>) -> R) -> R {
        with_data(cx, self, |mut data| CanvasPath::with_path(&mut data, f))
    }
}

impl<'gc> PathOwner<'gc> for Gc<'gc, Path2d> {
    fn with_path<R>(self, cx: &ApiCx<'_, 'gc>, f: impl FnOnce(&mut PathBuilder<'_>) -> R) -> R {
        cx.with_path_2d(self, |mut path| CanvasPath::with_path(&mut path, f))
    }
}

/// A `PathOwner` as `canvas::path` builds in it.
struct OwnerPath<'a, 'b, 'gc, T> {
    cx: &'a ApiCx<'b, 'gc>,
    this: T,
}

impl<'gc, T: PathOwner<'gc>> CanvasPath for OwnerPath<'_, '_, 'gc, T> {
    fn with_path<R>(&mut self, f: impl FnOnce(&mut PathBuilder<'_>) -> R) -> R {
        self.this.with_path(self.cx, f)
    }
}

fn path_error(error: PathError) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::IndexSize,
        message: error.message(),
    })
}

fn on_path<'a, 'b, 'gc, T: PathOwner<'gc>>(
    cx: &'a ApiCx<'b, 'gc>,
    this: T,
    f: impl FnOnce(&mut OwnerPath<'a, 'b, 'gc, T>) -> Result<(), PathError>,
) -> Result<(), ApiError> {
    f(&mut OwnerPath { cx, this }).map_err(path_error)
}

pub(crate) fn close_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
) -> Result<(), ApiError> {
    on_path(cx, this, canvas::path::close_path)
}

pub(crate) fn move_to<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    x: f64,
    y: f64,
) -> Result<(), ApiError> {
    on_path(cx, this, |path| canvas::path::move_to(path, x, y))
}

pub(crate) fn line_to<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    x: f64,
    y: f64,
) -> Result<(), ApiError> {
    on_path(cx, this, |path| canvas::path::line_to(path, x, y))
}

pub(crate) fn quadratic_curve_to<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    cpx: f64,
    cpy: f64,
    x: f64,
    y: f64,
) -> Result<(), ApiError> {
    on_path(cx, this, |path| {
        canvas::path::quadratic_curve_to(path, cpx, cpy, x, y)
    })
}

#[expect(clippy::too_many_arguments, reason = "WebIDL's `bezierCurveTo`")]
pub(crate) fn bezier_curve_to<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    cp1x: f64,
    cp1y: f64,
    cp2x: f64,
    cp2y: f64,
    x: f64,
    y: f64,
) -> Result<(), ApiError> {
    on_path(cx, this, |path| {
        canvas::path::bezier_curve_to(path, cp1x, cp1y, cp2x, cp2y, x, y)
    })
}

pub(crate) fn arc_to<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    radius: f64,
) -> Result<(), ApiError> {
    on_path(cx, this, |path| {
        canvas::path::arc_to(path, x1, y1, x2, y2, radius)
    })
}

pub(crate) fn rect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(), ApiError> {
    on_path(cx, this, |path| canvas::path::rect_path(path, x, y, w, h))
}

#[expect(clippy::too_many_arguments, reason = "WebIDL's `arc`")]
pub(crate) fn arc<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    x: f64,
    y: f64,
    radius: f64,
    start_angle: f64,
    end_angle: f64,
    counterclockwise: bool,
) -> Result<(), ApiError> {
    on_path(cx, this, |path| {
        canvas::path::arc(path, x, y, radius, start_angle, end_angle, counterclockwise)
    })
}

#[expect(clippy::too_many_arguments, reason = "WebIDL's `ellipse`")]
pub(crate) fn ellipse<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    x: f64,
    y: f64,
    radius_x: f64,
    radius_y: f64,
    rotation: f64,
    start_angle: f64,
    end_angle: f64,
    counterclockwise: bool,
) -> Result<(), ApiError> {
    on_path(cx, this, |path| {
        canvas::path::ellipse(
            path,
            x,
            y,
            radius_x,
            radius_y,
            rotation,
            start_angle,
            end_angle,
            counterclockwise,
        )
    })
}

/// `roundRect(x, y, w, h, radii)`: one to four radii checked
/// (`canvas::path::round_rect_radii`: a `RangeError` for another count, or
/// a negative one), then the path (`canvas::path::round_rect`).
pub(crate) fn round_rect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl PathOwner<'gc>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radii: &[canvas::path::Radius],
) -> Result<(), ApiError> {
    let radii = canvas::path::round_rect_radii(radii).map_err(ApiError::Range)?;
    canvas::path::round_rect(&mut OwnerPath { cx, this }, x, y, w, h, &radii);
    Ok(())
}

// Path2D

/// `new Path2D(path)`: an empty path, a copy of another `Path2D`'s, or
/// path data, read as SVG's `d` is (what comes before an error).
pub(crate) fn construct_path_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    path: Option<Path2dOrString<'_, 'gc>>,
) -> Result<Gc<'gc, Path2d>, ApiError> {
    let path = match path {
        None => gfx::Path::new(),
        Some(Path2dOrString::Path(other)) => cx.with_path_2d(other, |path| path.clone()),
        Some(Path2dOrString::String(data)) => css::path_from_string(data),
    };
    Ok(cx.create_path_2d(path))
}

/// `addPath(path, transform)`: `path`'s subpaths (as they are now, so a
/// path added to itself once) mapped by `transform` added after this
/// one's; a `TypeError` where two names of a value differ, nothing where
/// one isn't finite.
pub(crate) fn add_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Path2d>,
    path: Gc<'gc, Path2d>,
    transform: &crate::interfaces::DOMMatrix2DInit,
) -> Result<(), ApiError> {
    let matrix = matrix_2d(transform, "Path2D")?;
    if !matrix.iter().all(|n| n.is_finite()) {
        return Ok(());
    }
    let other = cx.with_path_2d(path, |path| path.clone());
    cx.with_path_2d(this, |path| path.add_path(&other, &context::to_gfx(matrix)));
    Ok(())
}

// CanvasTextDrawingStyles

/// `font`: the font as Chromium writes it back (`10px sans-serif` until
/// one is set).
pub(crate) fn font<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let font = with_data(cx, this, |data| {
        css::serialize_canvas_font(&data.state().font)
    });
    Ok(DomStr::fresh(font))
}

/// Whether the frame shows `canvas`'s document (Blink's canvas has a
/// frame to resolve fonts in): a canvas in no document a frame shows sets
/// no font and draws no text.
fn in_frame<'gc>(cx: &ApiCx<'_, 'gc>, canvas: NodeRef<'gc>) -> bool {
    let document = cx.node_id(cx.document_of(canvas));
    cx.lend_document_layout(document, |_| true).unwrap_or(false)
}

struct LayoutFontMetrics<'a>(&'a dyn crate::FrameLayout);

impl css::FontMetricsProvider for LayoutFontMetrics<'_> {
    fn font_metrics(&mut self, font: &computed_style::FontDescription) -> css::FontRelativeMetrics {
        self.0.font_relative_metrics(font)
    }
}

fn canvas_font_description(font: &computed_style::CanvasFont) -> computed_style::FontDescription {
    let mut desc = (*computed_style::ComputedStyle::initial().font).clone();
    desc.family = font.family.clone();
    desc.size = font.size;
    desc.weight = font.weight;
    desc.style = font.style;
    desc.stretch = font.stretch.percentage();
    desc.variant_caps = font.variant_caps;
    desc
}

/// Computes `parsed` against `canvas`'s style and the document root's font
/// metrics (Blink's `ResolveFont`): 10px sans-serif and the root's last style
/// (initial 16px with none) for a canvas that isn't connected, which has no
/// style.
fn resolve_canvas_font<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: NodeRef<'gc>,
    parsed: &css::SpecifiedCanvasFont,
) -> computed_style::CanvasFont {
    let document = cx.document_of(canvas);
    let doc_id = cx.node_id(document);
    let root = std::iter::successors(cx.first_child(document), |&node| cx.next_sibling(node))
        .find(|&node| cx.kind(node) == dom::NodeKind::Element);
    let connected = cx.is_connected(canvas);
    cx.lend_document_layout(doc_id, |layout| {
        if connected {
            layout.update_style_and_layout(cx);
        }
        let parent = connected
            .then(|| layout.computed_style(cx, canvas))
            .flatten()
            .unwrap_or_else(|| Arc::new(css::canvas_font_parent()));
        let root_style = root
            .and_then(|root| layout.computed_style(cx, root))
            .unwrap_or_else(|| Arc::new(computed_style::ComputedStyle::initial()));
        let mut provider = LayoutFontMetrics(layout);
        parsed.compute_with_metrics(
            &parent,
            css::RootFontMetrics::unresolved(root_style.font.size),
            Some((&root_style.font, root_style.line_height)),
            Some(&mut provider),
        )
    })
    .unwrap_or_else(|| {
        parsed.compute(
            &css::canvas_font_parent(),
            computed_style::ComputedStyle::initial().font.size,
        )
    })
}

/// Setting `font`: parsed as the `font` shorthand (through the document's
/// cache, `Cx::parse_canvas_font`) and computed against the canvas's style
/// now (Blink's `setFont`, `ResolveFont`); ignored if it isn't a font, if
/// it is the string last set, or if no frame shows the canvas's document
/// (Blink's `WillSetFont`).
pub(crate) fn set_font<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    if let CanvasContext2dRef::Html(context) = this.as_2d()
        && !in_frame(cx, cx.canvas_context_canvas(context))
    {
        return Ok(());
    }
    if with_data(cx, this, |data| {
        data.state().font_source.as_deref() == Some(value)
    }) {
        return Ok(());
    }
    let font = match this.as_2d() {
        CanvasContext2dRef::Html(context) => {
            let canvas = cx.canvas_context_canvas(context);
            let Some(parsed) = cx.parse_canvas_font(cx.document_of(canvas), value) else {
                return Ok(());
            };
            resolve_canvas_font(cx, canvas, &parsed)
        }
        CanvasContext2dRef::Offscreen(context) => {
            let exec =
                cx.offscreen_canvas_execution_context(cx.offscreen_canvas_context_canvas(context));
            let Some(parsed) = cx.parse_canvas_font_in(exec, value) else {
                return Ok(());
            };
            parsed.compute(
                &css::canvas_font_parent(),
                computed_style::ComputedStyle::initial().font.size,
            )
        }
    };
    with_data(cx, this, |data| {
        let state = data.state_mut();
        state.font = font;
        state.font_source = Some(value.to_owned());
    });
    Ok(())
}

/// A keyword attribute's value: the name of what the state has.
fn keyword<T: PartialEq + Copy>(
    table: &[(&'static str, T)],
    value: T,
    default: &'static str,
) -> DomStr<'static> {
    let name = table
        .iter()
        .find(|(_, v)| *v == value)
        .map_or(default, |(name, _)| name);
    DomStr::fresh(name)
}

/// Setting a keyword attribute: what `value` names, if it is one of the
/// enumeration's values (WebIDL's enumeration attribute: else ignored).
fn set_keyword<'gc, T: Copy>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    table: &[(&'static str, T)],
    value: &str,
    set: impl FnOnce(&mut CanvasDrawingState, T),
) -> Result<(), ApiError> {
    if let Some(&(_, value)) = table.iter().find(|(name, _)| *name == value) {
        with_data(cx, this, |data| set(data.state_mut(), value));
    }
    Ok(())
}

pub(crate) fn text_align<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let align = with_data(cx, this, |data| data.state().text_align);
    Ok(keyword(&text::TEXT_ALIGNS, align, "start"))
}

pub(crate) fn set_text_align<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set_keyword(cx, this, &text::TEXT_ALIGNS, value, |state, v| {
        state.text_align = v
    })
}

pub(crate) fn text_baseline<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let baseline = with_data(cx, this, |data| data.state().text_baseline);
    Ok(keyword(&text::TEXT_BASELINES, baseline, "alphabetic"))
}

pub(crate) fn set_text_baseline<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set_keyword(cx, this, &text::TEXT_BASELINES, value, |state, v| {
        state.text_baseline = v
    })
}

/// `direction`: as it was set, `inherit` too.
pub(crate) fn direction<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let direction = with_data(cx, this, |data| data.state().direction);
    Ok(keyword(&text::DIRECTIONS, direction, "inherit"))
}

pub(crate) fn set_direction<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set_keyword(cx, this, &text::DIRECTIONS, value, |state, v| {
        state.direction = v
    })
}

pub(crate) fn letter_spacing<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let spacing = with_data(cx, this, |data| data.state().letter_spacing.clone());
    Ok(DomStr::fresh(spacing))
}

/// Ignored unless one length with a unit (`css::parse_canvas_spacing`); it
/// reads back in that unit.
pub(crate) fn set_letter_spacing<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    if let Some(spacing) = css::parse_canvas_spacing(value) {
        with_data(cx, this, |data| {
            data.state_mut().letter_spacing = spacing.to_css()
        });
    }
    Ok(())
}

pub(crate) fn word_spacing<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let spacing = with_data(cx, this, |data| data.state().word_spacing.clone());
    Ok(DomStr::fresh(spacing))
}

/// As `letterSpacing`.
pub(crate) fn set_word_spacing<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    if let Some(spacing) = css::parse_canvas_spacing(value) {
        with_data(cx, this, |data| {
            data.state_mut().word_spacing = spacing.to_css()
        });
    }
    Ok(())
}

pub(crate) fn font_kerning<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let kerning = with_data(cx, this, |data| data.state().font_kerning);
    Ok(keyword(&text::FONT_KERNINGS, kerning, "auto"))
}

pub(crate) fn set_font_kerning<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set_keyword(cx, this, &text::FONT_KERNINGS, value, |state, v| {
        state.font_kerning = v
    })
}

/// `fontStretch`: the font's (`font` sets it too).
pub(crate) fn font_stretch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let stretch = with_data(cx, this, |data| data.state().font.stretch);
    Ok(keyword(&text::FONT_STRETCHES, stretch, "normal"))
}

pub(crate) fn set_font_stretch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set_keyword(cx, this, &text::FONT_STRETCHES, value, |state, v| {
        state.font.stretch = v
    })
}

/// `fontVariantCaps`: the font's (`font` sets it too, to `small-caps` or
/// `normal`).
pub(crate) fn font_variant_caps<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let caps = with_data(cx, this, |data| data.state().font.variant_caps);
    Ok(keyword(&text::FONT_VARIANT_CAPS, caps, "normal"))
}

pub(crate) fn set_font_variant_caps<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set_keyword(cx, this, &text::FONT_VARIANT_CAPS, value, |state, v| {
        state.font.variant_caps = v
    })
}

pub(crate) fn text_rendering<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let rendering = with_data(cx, this, |data| data.state().text_rendering);
    Ok(keyword(&text::TEXT_RENDERINGS, rendering, "auto"))
}

pub(crate) fn set_text_rendering<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set_keyword(cx, this, &text::TEXT_RENDERINGS, value, |state, v| {
        state.text_rendering = v
    })
}

// CanvasText

/// What the state lays text out in: its font, its direction (`inherit`
/// the canvas's directionality), its spacings in px (`em` and font-relative
/// units against the canvas's current font and `layout`'s metrics), its
/// kerning and `locale`, the canvas element's.
fn text_style(
    state: &CanvasDrawingState,
    direction: computed_style::Direction,
    locale: Option<Arc<str>>,
    layout: &dyn crate::FrameLayout,
) -> computed_style::CanvasTextStyle {
    let letter = css::parse_canvas_spacing(&state.letter_spacing);
    let word = css::parse_canvas_spacing(&state.word_spacing);
    let metrics = (letter
        .as_ref()
        .is_some_and(css::CanvasSpacing::needs_font_metrics)
        || word
            .as_ref()
            .is_some_and(css::CanvasSpacing::needs_font_metrics))
    .then(|| {
        let desc = canvas_font_description(&state.font);
        let font_metrics = layout.font_relative_metrics(&desc);
        let root_metrics = layout.initial_font_metrics();
        (font_metrics, root_metrics)
    });
    let resolve = |spacing: Option<css::CanvasSpacing>| {
        spacing.map_or(0.0, |s| match metrics {
            Some((font_m, root_m)) => s.to_px_with_metrics(state.font.size, font_m, root_m),
            None => s.to_px(state.font.size),
        })
    };
    computed_style::CanvasTextStyle {
        font: state.font.clone(),
        direction,
        letter_spacing: resolve(letter),
        word_spacing: resolve(word),
        kerning: state.font_kerning,
        locale,
    }
}

/// The state, and `text` prepared and laid out in it by the frame (with
/// its ink if `ink`), and the direction it ran; `None` where no frame
/// shows the canvas's document (Blink resolves no fonts there) or the
/// frame lays no text out.
fn lay_out_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    text: &str,
    ink: bool,
) -> Option<(
    CanvasDrawingState,
    computed_style::Direction,
    gfx::ShapedText,
)> {
    match this.as_2d() {
        CanvasContext2dRef::Html(context) => {
            let canvas = cx.canvas_context_canvas(context);
            if !in_frame(cx, canvas) {
                return None;
            }
            let state = with_data(cx, this, |data| data.state().clone());
            let direction = state.direction.unwrap_or_else(|| cx.directionality(canvas));
            let text = text::prepare_text(text);
            let doc_id = cx.node_id(cx.document_of(canvas));
            let shaped = cx
                .lend_document_layout(doc_id, |layout| {
                    // As last styled: Blink sets a canvas's font again when
                    // its element's style changes.
                    let locale = layout
                        .computed_style(cx, canvas)
                        .and_then(|style| style.font.locale.clone());
                    let style = text_style(&state, direction, locale, layout);
                    layout.shape_canvas_text(&text, &style, ink)
                })
                .flatten()?;
            Some((state, direction, shaped))
        }
        CanvasContext2dRef::Offscreen(context) => {
            let state = with_data(cx, this, |data| data.state().clone());
            let direction = state.direction.unwrap_or(computed_style::Direction::Ltr);
            let text = text::prepare_text(text);
            let doc_id = cx
                .offscreen_canvas_execution_context(cx.offscreen_canvas_context_canvas(context))
                .and_then(|exec| cx.context_document_id(exec));
            let shaped = cx
                .lend_frame_layout(doc_id, |layout| {
                    let style = text_style(&state, direction, None, layout);
                    layout.shape_canvas_text(&text, &style, ink)
                })
                .flatten()?;
            Some((state, direction, shaped))
        }
    }
}

/// `fillText` and `strokeText` (`canvas::text::text_ops`): nothing where
/// no frame shows the document, for an `x` or `y` that isn't finite, or a
/// `maxWidth` that isn't finite or > 0.
fn draw_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    text: &str,
    (x, y, max_width): (f64, f64, Option<f64>),
    stroke: bool,
) {
    if !text::text_args_drawable(x, y, max_width) {
        return;
    }
    let Some((state, direction, shaped)) = lay_out_text(cx, this, text, false) else {
        return;
    };
    let target = if stroke {
        CanvasStyleTarget::Stroke
    } else {
        CanvasStyleTarget::Fill
    };
    let flags = flags(cx, this, target);
    let (scale, ops) = text::text_ops(&state, direction, shaped, (x, y, max_width), &flags, stroke);
    record_ops_under(cx, this, [scale, 0.0, 0.0, 1.0, 0.0, 0.0], ops);
}

/// `fillText(text, x, y, maxWidth)`: the text filled with `fillStyle`.
pub(crate) fn fill_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    text: &str,
    x: f64,
    y: f64,
    max_width: Option<f64>,
) -> Result<(), ApiError> {
    draw_text(cx, this, text, (x, y, max_width), false);
    Ok(())
}

/// `strokeText(text, x, y, maxWidth)`: the glyphs' outlines stroked with
/// `strokeStyle` and the line styles.
pub(crate) fn stroke_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    text: &str,
    x: f64,
    y: f64,
    max_width: Option<f64>,
) -> Result<(), ApiError> {
    draw_text(cx, this, text, (x, y, max_width), true);
    Ok(())
}

/// `measureText(text)` (`canvas::text::text_metrics`): all 0 where no
/// frame shows the document, as in Blink.
pub(crate) fn measure_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    text: &str,
) -> Result<Gc<'gc, dom::TextMetrics>, ApiError> {
    let values = lay_out_text(cx, this, text, true)
        .map(|(state, direction, shaped)| text::text_metrics(&state, direction, &shaped))
        .unwrap_or_default();
    Ok(cx.create_text_metrics(values))
}

macro_rules! text_metrics_getters {
    ($($name:ident),* $(,)?) => {
        $(
            pub(crate) fn $name<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Gc<'gc, dom::TextMetrics>,
            ) -> Result<f64, ApiError> {
                Ok(cx.text_metrics(this).$name)
            }
        )*
    };
}

/// `TextMetrics`' attributes, each its number.
pub(crate) mod text_metrics {
    use super::{ApiCx, ApiError, Gc};

    text_metrics_getters!(
        width,
        actual_bounding_box_left,
        actual_bounding_box_right,
        font_bounding_box_ascent,
        font_bounding_box_descent,
        actual_bounding_box_ascent,
        actual_bounding_box_descent,
        hanging_baseline,
        alphabetic_baseline,
        ideographic_baseline,
    );
}

// CanvasDrawImage, CanvasImageSmoothing, patterns

fn invalid_state(message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::InvalidState,
        message: message.into(),
    })
}

/// HTML's "check the usability of the image argument" and Blink's
/// `GetSourceImageForCanvas`: the image, `None` where there is nothing to
/// draw yet (an `<img>` not loaded, or of no size); an `InvalidStateError`
/// for a broken `<img>` or a canvas of no width or height. A canvas's
/// recording is drawn first, then its pixels taken as they are
/// (`canvas::image::canvas_source`); one whose size can't have pixels has
/// none.
fn bitmap_renderer_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    renderer: Gc<'gc, ImageBitmapRenderingContext>,
    fallback_size: (u32, u32),
) -> Result<SourceImage, ApiError> {
    if let Some(source) = cx.with_bitmap_renderer_bitmap(renderer, |bmp| SourceImage {
        data: bmp.premultiplied_for_draw().map(CanvasImage::Raster),
        size: (f64::from(bmp.size.0), f64::from(bmp.size.1)),
        density: (1.0, 1.0),
        origin_clean: bmp.origin_clean,
    }) {
        return Ok(source);
    }
    if fallback_size.0 == 0 || fallback_size.1 == 0 {
        return Err(invalid_state(image::empty_canvas_message(
            fallback_size.0 == 0,
        )));
    }
    if !canvas::is_valid_bitmap_size(fallback_size) {
        return Ok(image::invalid_canvas_source(fallback_size));
    }
    let background = if cx.bitmap_renderer_alpha(renderer) {
        [0; 4]
    } else {
        [0, 0, 0, 255]
    };
    let data = canvas::bitmap::solid_pixels(fallback_size, background).map(|bytes| {
        let size = gfx::Size::new(fallback_size.0, fallback_size.1);
        gfx::ImageData::decoded(size, bytes).into()
    });
    Ok(SourceImage {
        data,
        size: (f64::from(fallback_size.0), f64::from(fallback_size.1)),
        density: (1.0, 1.0),
        origin_clean: true,
    })
}

/// `svg`, which is `img`'s, as a canvas draws it: as large as it says, and where it doesn't, as
/// the `canvas` (CSS's concrete object size, HTML's of an image with no natural dimensions).
/// None if that is nothing.
fn svg_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    img: NodeRef<'gc>,
    svg: &SvgForCanvas,
    canvas: (u32, u32),
) -> Option<SourceImage> {
    let size = svg.natural.concrete_size(size_f(canvas));
    if size.is_empty() {
        return None;
    }
    Some(SourceImage {
        data: Some(CanvasImage::Svg(svg_drawing(cx, img, svg, size)?)),
        size: (f64::from(size.width), f64::from(size.height)),
        density: (1.0, 1.0),
        origin_clean: svg.origin_clean,
    })
}

/// The picture that a `<video>` shows, as large as it is shown, whatever its
/// pixels are.
fn video_source(picture: dom::VideoPicture) -> SourceImage {
    let dom::VideoPicture {
        image,
        size,
        origin_clean,
        ..
    } = picture;
    let size = (f64::from(size.width), f64::from(size.height));
    let pixels = image.decoded.unwrap_or_default();
    SourceImage {
        data: Some(image.into()),
        size,
        density: (
            f64::from(pixels.width) / size.0,
            f64::from(pixels.height) / size.1,
        ),
        origin_clean,
    }
}

fn source_image<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    source: CanvasImageSourceParam<'gc>,
) -> Result<Option<SourceImage>, ApiError> {
    let source = match source {
        CanvasImageSourceParam::Node(node) => node,
        CanvasImageSourceParam::ImageBitmap(bitmap) => {
            return cx
                .with_image_bitmap_data(bitmap, |bmp| SourceImage {
                    data: bmp.premultiplied_for_draw().map(CanvasImage::Raster),
                    size: (f64::from(bmp.size.0), f64::from(bmp.size.1)),
                    density: (1.0, 1.0),
                    origin_clean: bmp.origin_clean,
                })
                .map(Some)
                .ok_or_else(|| invalid_state("The image source is detached."));
        }
        CanvasImageSourceParam::Offscreen(canvas) => {
            if cx.offscreen_canvas_mode(canvas) == OffscreenCanvasMode::Detached {
                return Err(invalid_state("OffscreenCanvas object is detached."));
            }
            if let Some(renderer) = cx.offscreen_canvas_bitmap_renderer(canvas) {
                let has_transferred = cx.with_bitmap_renderer_bitmap(renderer, |_| ()).is_some();
                if !has_transferred {
                    let (width, height) = cx.offscreen_canvas_size(canvas);
                    if width == 0 || height == 0 {
                        return Err(invalid_state(image::empty_canvas_message(width == 0)));
                    }
                }
                return bitmap_renderer_source(
                    cx,
                    renderer,
                    cx.offscreen_canvas_bitmap_size(canvas),
                )
                .map(Some);
            }
            let (width, height) = cx.offscreen_canvas_size(canvas);
            if width == 0 || height == 0 {
                return Err(invalid_state(image::empty_canvas_message(width == 0)));
            }
            let size = cx.offscreen_canvas_bitmap_size(canvas);
            if !canvas::is_valid_bitmap_size(size) {
                return Ok(Some(image::invalid_canvas_source(size)));
            }
            return Ok(Some(match cx.offscreen_canvas_context_2d(canvas) {
                Some(context) => {
                    flush(cx, context, CanvasFlush::Read);
                    let background = canvas::background(cx.canvas_2d_settings(context.as_2d()));
                    with_data(cx, context, |data| {
                        image::canvas_source(Some(data), background, size)
                    })
                }
                None => webgl_source(cx, canvas.into(), size),
            }));
        }
    };
    if cx.is_img(source) {
        return match cx.image_for_canvas(source) {
            ImageForCanvas::Nothing => Ok(None),
            ImageForCanvas::Broken => Err(invalid_state(image::BROKEN_IMAGE_MESSAGE)),
            ImageForCanvas::Image {
                data,
                size,
                density,
                origin_clean,
            } => Ok(Some(SourceImage {
                data: Some(data.into()),
                size: (
                    f64::from(size.width) / density,
                    f64::from(size.height) / density,
                ),
                density: (density, density),
                origin_clean,
            })),
            ImageForCanvas::Svg(svg) => {
                let canvas = with_data(cx, this, |data| data.size);
                Ok(svg_source(cx, source, &svg, canvas))
            }
        };
    }
    if cx.is_video(source) {
        return Ok(cx.video_picture(source).map(video_source));
    }
    if let Some(PlaceholderFrame {
        size,
        image: frame,
        origin_clean,
        ..
    }) = placeholder_snapshot(cx, source)
    {
        if let Some((data, _opaque)) = frame {
            let frame_size = placeholder_frame_size(&data, size);
            if frame_size.0 == 0 || frame_size.1 == 0 {
                return Err(invalid_state(image::empty_canvas_message(
                    frame_size.0 == 0,
                )));
            }
            return Ok(Some(SourceImage {
                data: Some(data.into()),
                size: (f64::from(frame_size.0), f64::from(frame_size.1)),
                density: (1.0, 1.0),
                origin_clean,
            }));
        }
        if size.0 == 0 || size.1 == 0 {
            return Err(invalid_state(image::empty_canvas_message(size.0 == 0)));
        }
        if !canvas::is_valid_bitmap_size(size) {
            return Ok(Some(image::invalid_canvas_source(size)));
        }
        let mut src = image::canvas_source(None, [0; 4], size);
        src.origin_clean = origin_clean;
        return Ok(Some(src));
    }
    if let Some(renderer) = cx.canvas_bitmap_renderer(source) {
        return bitmap_renderer_source(cx, renderer, cx.canvas_size(source)).map(Some);
    }
    let size = cx.canvas_size(source);
    if size.0 == 0 || size.1 == 0 {
        return Err(invalid_state(image::empty_canvas_message(size.0 == 0)));
    }
    if !canvas::is_valid_bitmap_size(size) {
        return Ok(Some(image::invalid_canvas_source(size)));
    }
    Ok(Some(match cx.canvas_context(source) {
        Some(context) => {
            flush(cx, context, CanvasFlush::Read);
            let background = canvas::background(cx.canvas_context_settings(context));
            with_data(cx, context, |data| {
                image::canvas_source(Some(data), background, size)
            })
        }
        None => webgl_source(cx, source.into(), size),
    }))
}

/// What a WebGL context has on `canvas`, which has the size `size`: nothing, if there is no
/// such context, or it is lost.
fn webgl_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: CanvasHost<'gc>,
    size: (u32, u32),
) -> SourceImage {
    let Some((image, alpha)) = crate::webgl::canvas_to_draw(cx, canvas) else {
        return image::canvas_source(None, [0; 4], size);
    };
    let mut bitmap = webgl_bitmap(image, alpha);
    let own = bitmap.size;
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    SourceImage {
        data: bitmap.premultiplied_for_draw().map(CanvasImage::Raster),
        size: (width, height),
        density: (f64::from(own.0) / width, f64::from(own.1) / height),
        origin_clean: true,
    }
}

/// `image`, which was on a canvas by WebGL, with that `alpha`.
fn webgl_bitmap(image: gfx::ImageData, alpha: AlphaType) -> ImageBitmapData {
    let size = placeholder_frame_size(&image, (0, 0));
    let is_premultiplied = alpha != AlphaType::Unpremultiplied;
    ImageBitmapData::new(size, image, is_premultiplied, true)
}

/// `drawImage` (`canvas::image::draw_image_ops`): nothing for a number that
/// isn't finite, or an image with nothing to draw; a canvas that draws an
/// image another origin's isn't origin-clean after.
fn draw_image<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    source: CanvasImageSourceParam<'gc>,
    src: Option<[f64; 4]>,
    dst: ([f64; 2], Option<[f64; 2]>),
) -> Result<(), ApiError> {
    if !image::draw_image_args_finite(src, dst) {
        return Ok(());
    }
    let Some(source) = source_image(cx, this, source)? else {
        return Ok(());
    };
    let ops = with_data(cx, this, |data| {
        let ops = image::draw_image_ops(data.state(), &source, src, dst);
        if !ops.is_empty() && !source.origin_clean {
            data.origin_clean = false;
        }
        ops
    });
    record_ops(cx, this, ops, true);
    Ok(())
}

/// `drawImage(image, dx, dy)`: the whole image at its size.
pub(crate) fn draw_image_at<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    image: CanvasImageSourceParam<'gc>,
    dx: f64,
    dy: f64,
) -> Result<(), ApiError> {
    draw_image(cx, this, image, None, ([dx, dy], None))
}

/// `drawImage(image, dx, dy, dw, dh)`: the whole image, scaled to the
/// rect.
pub(crate) fn draw_image_scaled<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    image: CanvasImageSourceParam<'gc>,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
) -> Result<(), ApiError> {
    draw_image(cx, this, image, None, ([dx, dy], Some([dw, dh])))
}

/// `drawImage(image, sx, sy, sw, sh, dx, dy, dw, dh)`: part of the image,
/// scaled to the rect.
#[expect(clippy::too_many_arguments, reason = "the WebIDL operation's")]
pub(crate) fn draw_image_part<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    image: CanvasImageSourceParam<'gc>,
    sx: f64,
    sy: f64,
    sw: f64,
    sh: f64,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
) -> Result<(), ApiError> {
    draw_image(
        cx,
        this,
        image,
        Some([sx, sy, sw, sh]),
        ([dx, dy], Some([dw, dh])),
    )
}

pub(crate) fn image_smoothing_enabled<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<bool, ApiError> {
    Ok(with_data(cx, this, |data| {
        data.state().image_smoothing_enabled
    }))
}

pub(crate) fn set_image_smoothing_enabled<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: bool,
) -> Result<(), ApiError> {
    with_data(cx, this, |data| {
        data.state_mut().image_smoothing_enabled = value
    });
    Ok(())
}

pub(crate) fn image_smoothing_quality<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let quality = with_data(cx, this, |data| data.state().image_smoothing_quality);
    Ok(DomStr::fresh(image::smoothing_quality_name(quality)))
}

/// `imageSmoothingQuality`'s setter: one of `ImageSmoothingQuality`'s
/// values, anything else ignored (WebIDL's enumeration attribute); kept
/// while smoothing is off.
pub(crate) fn set_image_smoothing_quality<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    if let Some(&(_, quality)) = image::SMOOTHING_QUALITIES
        .iter()
        .find(|(name, _)| *name == value)
    {
        with_data(cx, this, |data| {
            data.state_mut().image_smoothing_quality = quality
        });
    }
    Ok(())
}

/// `createPattern(image, repetition)`: the image as it is now, tiled as
/// `repetition` says (`canvas::image::parse_repetition`: a `SyntaxError`
/// for what isn't one, checked first, as Blink does); `null` while the
/// image has nothing to draw.
pub(crate) fn create_pattern<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    source: CanvasImageSourceParam<'gc>,
    repetition: &str,
) -> Result<Option<Gc<'gc, CanvasPattern>>, ApiError> {
    let repeat = image::parse_repetition(repetition).map_err(|message| {
        ApiError::Dom(DomException {
            name: ExceptionName::Syntax,
            message,
        })
    })?;
    let Some(source) = source_image(cx, this, source)? else {
        return Ok(None);
    };
    Ok(Some(cx.create_canvas_pattern(image::pattern_data(
        source, repeat,
    ))))
}

/// `CanvasPattern`'s `setTransform(transform)`: the pattern drawn through
/// `transform` from now on (any numbers, as Blink keeps them); a
/// `TypeError` where a value's two names differ.
pub(crate) fn set_pattern_transform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CanvasPattern>,
    transform: &crate::interfaces::DOMMatrix2DInit,
) -> Result<(), ApiError> {
    let matrix = matrix_2d(transform, "CanvasPattern")?;
    cx.with_canvas_pattern(this, |pattern| pattern.transform = matrix);
    Ok(())
}

// CanvasTransform's dictionary form, and the settings

/// The matrix a `DOMMatrix2DInit` makes (geometry's "validate and fixup
/// (2D)": a `TypeError` where a value's two names differ), for
/// `interface`'s `setTransform`.
fn matrix_2d(
    transform: &crate::interfaces::DOMMatrix2DInit,
    interface: &str,
) -> Result<[f64; 6], ApiError> {
    let t = transform;
    context::matrix_2d([
        (t.a, t.m11),
        (t.b, t.m12),
        (t.c, t.m21),
        (t.d, t.m22),
        (t.e, t.m41),
        (t.f, t.m42),
    ])
    .map_err(|(short, long)| {
        ApiError::type_error(format!(
            "Failed to execute 'setTransform' on '{interface}': The '{short}' property should equal the '{long}' property."
        ))
    })
}

/// `setTransform(transform)`: the transform a `DOMMatrix2DInit` makes
/// (geometry's "validate and fixup (2D)": a `TypeError` where a value's
/// two names differ), ignored unless every value is finite; with none
/// given, the identity.
pub(crate) fn set_transform_matrix<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    transform: &crate::interfaces::DOMMatrix2DInit,
) -> Result<(), ApiError> {
    let matrix = matrix_2d(transform, "CanvasRenderingContext2D")?;
    with_data(cx, this, |data| context::set_transform(data, matrix));
    Ok(())
}

/// The one of that `name`, if it is one of `PredefinedColorSpace`'s values.
pub(crate) fn color_space_of(name: &str) -> Option<PredefinedColorSpace> {
    match name {
        "srgb" => Some(PredefinedColorSpace::Srgb),
        "display-p3" => Some(PredefinedColorSpace::DisplayP3),
        _ => None,
    }
}

pub(crate) fn color_space_name(space: PredefinedColorSpace) -> &'static str {
    match space {
        PredefinedColorSpace::Srgb => "srgb",
        PredefinedColorSpace::DisplayP3 => "display-p3",
    }
}

/// `getContextAttributes()`: the settings it was made with.
pub(crate) fn get_context_attributes<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
) -> Result<crate::interfaces::CanvasRenderingContext2DSettings, ApiError> {
    let settings = cx.canvas_2d_settings(this.as_2d());
    Ok(crate::interfaces::CanvasRenderingContext2DSettings {
        alpha: settings.alpha,
        colorSpace: color_space_name(settings.color_space).to_owned(),
        colorType: match settings.color_type {
            CanvasColorType::Unorm8 => "unorm8",
            CanvasColorType::Float16 => "float16",
        }
        .to_owned(),
        desynchronized: settings.desynchronized,
        willReadFrequently: settings.will_read_frequently,
    })
}

// CanvasImageData and ImageData

/// The color space `settings` says (WebIDL: one of `PredefinedColorSpace`'s
/// values, else a `TypeError`), none if it says none.
fn settings_color_space(
    settings: &crate::interfaces::ImageDataSettings,
    member: &str,
) -> Result<Option<PredefinedColorSpace>, ApiError> {
    let Some(name) = settings.colorSpace.as_deref() else {
        return Ok(None);
    };
    color_space_of(name).map(Some).ok_or_else(|| {
        ApiError::type_error(format!(
            "Failed to execute '{member}': Failed to read the 'colorSpace' property from 'ImageDataSettings': The provided value '{name}' is not a valid enum value of type PredefinedColorSpace."
        ))
    })
}

fn index_size(message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::IndexSize,
        message: message.into(),
    })
}

fn out_of_memory() -> ApiError {
    ApiError::Range(canvas::pixels::OUT_OF_MEMORY.into())
}

/// An `IndexSizeError` for a width or height of 0.
fn check_size(width: u32, height: u32) -> Result<(), ApiError> {
    if width == 0 || height == 0 {
        let which = if width == 0 { "width" } else { "height" };
        return Err(index_size(format!("The source {which} is 0.")));
    }
    Ok(())
}

/// A new `ImageData` of `bytes`, its array made of them after the
/// operation.
fn new_image_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    (width, height): (u32, u32),
    space: PredefinedColorSpace,
    pixels: Vec<u8>,
) -> ImageDataWithPixels<'gc> {
    ImageDataWithPixels {
        image_data: cx.create_image_data(width, height, space),
        pixels,
    }
}

/// Zeroed pixels of an `ImageData` of `width` × `height`: a `RangeError`
/// where there can't be that many.
fn zeroed_pixels(width: u32, height: u32) -> Result<Vec<u8>, ApiError> {
    canvas::pixels::zeroed_pixels(width, height).ok_or_else(out_of_memory)
}

/// `new ImageData(sw, sh, settings)`: `sw` × `sh` transparent black pixels,
/// in the settings' color space (sRGB by default). An `IndexSizeError` for
/// a width or height of 0, or more bytes than 32 bits count (Blink's
/// `ValidateAndCreate`); a `RangeError` for more than there can be.
pub(crate) fn construct_image_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    sw: u32,
    sh: u32,
    settings: &crate::interfaces::ImageDataSettings,
) -> Result<ImageDataWithPixels<'gc>, ApiError> {
    let space = settings_color_space(settings, "ImageData")?;
    check_size(sw, sh)?;
    // No product of two u32s and 4 is past a u64 but past a u32 too.
    let bytes = u64::from(sw)
        .checked_mul(u64::from(sh))
        .and_then(|area| area.checked_mul(4));
    if bytes.is_none_or(|bytes| bytes > u64::from(u32::MAX)) {
        return Err(index_size(
            "The requested image size exceeds the supported range.",
        ));
    }
    let bytes = zeroed_pixels(sw, sh)?;
    Ok(new_image_data(
        cx,
        (sw, sh),
        space.unwrap_or(PredefinedColorSpace::Srgb),
        bytes,
    ))
}

/// `new ImageData(data, sw, sh, settings)`: an `ImageData` of `data`
/// itself (HTML's, Blink's `ImageData::Create` of an array): its length a
/// nonzero multiple of 4 (else an `InvalidStateError`) and of `sw` pixels
/// (else an `IndexSizeError`), its height the rest, `sh` if given (else an
/// `IndexSizeError`).
pub(crate) fn construct_image_data_of<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    data: Uint8ClampedArg<O::Any>,
    sw: u32,
    sh: Option<u32>,
    settings: &crate::interfaces::ImageDataSettings,
) -> Result<Gc<'gc, ImageData>, ApiError> {
    let space = settings_color_space(settings, "ImageData")?;
    if data.len == 0 || !data.len.is_multiple_of(4) {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message: "The input data length is not a multiple of 4.".into(),
        }));
    }
    let pixels = data.len / 4;
    if sw == 0 {
        return Err(index_size("The source width is 0."));
    }
    let width = sw as usize;
    if !pixels.is_multiple_of(width) {
        return Err(index_size(
            "The input data length is not a multiple of (4 * width).",
        ));
    }
    // A u32 holds it: no more pixels than the bytes, a u32's.
    let height: u32 = base::numerics::saturated_cast(pixels.checked_div(width).unwrap_or(0));
    if sh.is_some_and(|sh| sh != height) {
        return Err(index_size(
            "The input data length is not equal to (4 * width * height).",
        ));
    }
    let image_data = cx.create_image_data(sw, height, space.unwrap_or(PredefinedColorSpace::Srgb));
    op.store_any(
        cx,
        cx.image_data_array_edge(image_data),
        crate::typed::AnyArg(data.array),
    );
    Ok(image_data)
}

pub(crate) fn image_data_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageData>,
) -> Result<u32, ApiError> {
    Ok(cx.image_data_size(this).0)
}

pub(crate) fn image_data_height<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageData>,
) -> Result<u32, ApiError> {
    Ok(cx.image_data_size(this).1)
}

/// `data`: its pixels, the engine's array (the same one each time).
pub(crate) fn image_data_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageData>,
) -> Result<&'gc elise::JsEdge, ApiError> {
    Ok(cx.image_data_array_edge(this))
}

pub(crate) fn image_data_color_space<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ImageData>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(color_space_name(
        cx.image_data_color_space(this),
    )))
}

/// `createImageData(sw, sh, settings)`: transparent black pixels, as many
/// as the sizes say whatever their signs; an `IndexSizeError` for a width
/// or height of 0. The color space is the settings', else the context's.
pub(crate) fn create_image_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    sw: i32,
    sh: i32,
    settings: &crate::interfaces::ImageDataSettings,
) -> Result<ImageDataWithPixels<'gc>, ApiError> {
    let space = settings_color_space(settings, "createImageData")?;
    let (width, height) = (sw.unsigned_abs(), sh.unsigned_abs());
    check_size(width, height)?;
    let bytes = zeroed_pixels(width, height)?;
    let space = space.unwrap_or(cx.canvas_2d_settings(this.as_2d()).color_space);
    Ok(new_image_data(cx, (width, height), space, bytes))
}

/// `createImageData(imageData)`: transparent black pixels of its size and
/// color space.
pub(crate) fn create_image_data_of<'gc>(
    cx: &ApiCx<'_, 'gc>,
    _: impl CanvasContext<'gc>,
    image_data: Gc<'gc, ImageData>,
) -> Result<ImageDataWithPixels<'gc>, ApiError> {
    let size = cx.image_data_size(image_data);
    let bytes = zeroed_pixels(size.0, size.1)?;
    let space = cx.image_data_color_space(image_data);
    Ok(new_image_data(cx, size, space, bytes))
}

/// `getImageData(sx, sy, sw, sh, settings)`: the pixels of that rect of
/// the bitmap (a negative size goes left or up), not premultiplied, what
/// was recorded drawn first; transparent black outside the bitmap. An
/// `IndexSizeError` for a width or height of 0, a `SecurityError` for a
/// canvas that isn't origin-clean. The color space is the settings', else
/// the context's (the pixels aren't converted).
pub(crate) fn get_image_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    settings: &crate::interfaces::ImageDataSettings,
) -> Result<ImageDataWithPixels<'gc>, ApiError> {
    let space = settings_color_space(settings, "getImageData")?;
    if sw == 0 || sh == 0 {
        let which = if sw == 0 { "width" } else { "height" };
        return Err(index_size(format!("The source {which} is 0.")));
    }
    if !with_data(cx, this, |data| data.origin_clean) {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::Security,
            message: "The canvas has been tainted by cross-origin data.".into(),
        }));
    }
    let (x, y, width, height) = canvas::pixels::source_rect(sx, sy, sw, sh);
    let mut bytes = zeroed_pixels(width, height)?;
    let context_settings = cx.canvas_2d_settings(this.as_2d());
    with_read_pixels(cx, this, |data, pixels| {
        canvas::pixels::read_rect(
            data,
            pixels,
            canvas::background(context_settings),
            (x, y),
            width,
            &mut bytes,
        );
    });
    // A bitmap read that often comes back to be drawn here.
    if let Some(snapshot) =
        with_data(cx, this, canvas::pixels::count_readback).filter(gfx::ImageData::wait_ready)
    {
        with_data(cx, this, |data| canvas::pixels::take_back(data, &snapshot));
    }
    let space = space.unwrap_or(context_settings.color_space);
    Ok(new_image_data(cx, (width, height), space, bytes))
}

/// `putImageData(imageData, dx, dy)`: all its pixels at `(dx, dy)`.
pub(crate) fn put_image_data<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    image_data: Gc<'gc, ImageData>,
    dx: i32,
    dy: i32,
) -> Result<(), ApiError> {
    let (width, height) = cx.image_data_size(image_data);
    let side = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
    put_image_data_part(
        op,
        cx,
        this,
        image_data,
        dx,
        dy,
        0,
        0,
        side(width),
        side(height),
    )
}

/// `putImageData(imageData, dx, dy, dirtyX, dirtyY, dirtyWidth,
/// dirtyHeight)`: the pixels of the dirty rect of it written over the
/// bitmap's at `(dx, dy)` past that rect's corner, as they are
/// (`canvas::pixels::put_pixels`), read from its array in place. What was
/// recorded is drawn first, or dropped if the pixels cover the whole
/// bitmap. An `InvalidStateError` for an array that was detached.
#[expect(clippy::too_many_arguments, reason = "WebIDL's `putImageData`")]
pub(crate) fn put_image_data_part<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: impl CanvasContext<'gc>,
    image_data: Gc<'gc, ImageData>,
    dx: i32,
    dy: i32,
    dirty_x: i32,
    dirty_y: i32,
    dirty_width: i32,
    dirty_height: i32,
) -> Result<(), ApiError> {
    let (width, height) = cx.image_data_size(image_data);
    let bitmap = with_data(cx, this, |data| data.size);
    let region = canvas::pixels::put_region(
        (width, height),
        bitmap,
        (dx, dy),
        (dirty_x, dirty_y, dirty_width, dirty_height),
    );
    let expected = gfx::Size::new(width, height).checked_byte_size();
    let mut detached = false;
    let mut put = None;
    let edge = cx.image_data_array_edge(image_data);
    // What was recorded, first: drawn, or (the whole bitmap written over)
    // dropped. A bitmap another thread has gets the pixels after it.
    if let Some(region) = region {
        if region.whole {
            with_data(cx, this, |data| {
                data.ops.clear();
                data.matrix = None;
            });
        } else if with_data(cx, this, |data| data.resource.is_none()) {
            flush(cx, this, CanvasFlush::Draw);
        }
    }
    let settings = cx.canvas_2d_settings(this.as_2d());
    op.with_array_bytes(cx, edge, &mut |bytes| {
        let Some(bytes) = bytes.filter(|bytes| Some(bytes.len()) == expected) else {
            detached = true;
            return;
        };
        if let Some(region) = region {
            put = Some(with_data(cx, this, |data| {
                canvas::pixels::put_pixels(data, settings, (bytes, width), region, (dx, dy))
            }));
        }
    });
    if detached {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message: "The source data has been detached.".into(),
        }));
    }
    match put {
        None | Some(canvas::pixels::Put::NoMemory) => {}
        Some(canvas::pixels::Put::Written) => record_draw(cx, this.as_2d()),
        Some(canvas::pixels::Put::Recorded) => did_record(cx, this),
    }
    Ok(())
}

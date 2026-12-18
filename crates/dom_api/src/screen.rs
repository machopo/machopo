//! CSSOM View's `Screen`, Screen Orientation's read-only `ScreenOrientation`
//! (`lock()` validates its enum and rejects with `InvalidStateError` when not
//! fully active or `NotSupportedError` otherwise), and HTML's legacy `BarProp`
//! reflectors (Blink's `Screen`, `ScreenOrientation`, and `BarProp`).

use base::numerics::saturated_cast;
use dom::{BarProp, BarPropKind, DomString, EventTargetImpl, Screen, Window};
use elise::Gc;
use gfx::RectF;
use protocol::renderer::DEFAULT_SCREEN_COLOR_DEPTH;

use crate::{ApiCx, ApiError, DomException, ExceptionName};

const ORIENTATION_LOCK_TYPES: &[&str] = &[
    "any",
    "natural",
    "landscape",
    "portrait",
    "portrait-primary",
    "portrait-secondary",
    "landscape-primary",
    "landscape-secondary",
];

/// Resolves `window`'s display metrics without flushing layout: explicit
/// monitor `ScreenInfo` takes precedence over `window_screen_rect`, which in
/// turn falls back to the layout viewport size for headless sessions. Returns
/// `None` when no frame shows the document (detached windows).
fn effective_screen<'gc>(cx: &ApiCx<'_, 'gc>, window: Gc<'gc, Window>) -> Option<(RectF, u8)> {
    let document = cx.window_document(window);
    cx.peek_layout(document, |layout| {
        if let Some(info) = layout.screen_info() {
            let info = info.sanitized();
            return (info.rect, info.color_depth);
        }
        if let Some(rect) = layout.window_screen_rect() {
            return (rect, DEFAULT_SCREEN_COLOR_DEPTH);
        }
        let size = layout.viewport().size;
        (
            RectF::new(0.0, 0.0, size.width, size.height),
            DEFAULT_SCREEN_COLOR_DEPTH,
        )
    })
}

pub(crate) fn window_screen<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, Screen>, ApiError> {
    Ok(cx.window_screen(this))
}

pub(crate) fn width<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, Screen>) -> Result<i32, ApiError> {
    let window = cx.screen_window(this);
    Ok(effective_screen(cx, window).map_or(0, |(rect, _)| saturated_cast(rect.width)))
}

pub(crate) fn height<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, Screen>) -> Result<i32, ApiError> {
    let window = cx.screen_window(this);
    Ok(effective_screen(cx, window).map_or(0, |(rect, _)| saturated_cast(rect.height)))
}

pub(crate) fn avail_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Screen>,
) -> Result<i32, ApiError> {
    width(cx, this)
}

pub(crate) fn avail_height<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Screen>,
) -> Result<i32, ApiError> {
    height(cx, this)
}

/// Origin of the available screen work area: the monitor's top-left when real
/// display metrics are present, or `(0, 0)` for headless / detached windows
/// (`window_screen_rect` is the window's own position, not the screen origin).
fn effective_screen_origin<'gc>(cx: &ApiCx<'_, 'gc>, window: Gc<'gc, Window>) -> (f32, f32) {
    let document = cx.window_document(window);
    cx.peek_layout(document, |layout| {
        layout.screen_info().map_or((0.0, 0.0), |info| {
            let rect = info.sanitized().rect;
            (rect.x, rect.y)
        })
    })
    .unwrap_or((0.0, 0.0))
}

pub(crate) fn avail_left<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, Screen>) -> Result<i32, ApiError> {
    let window = cx.screen_window(this);
    Ok(saturated_cast(effective_screen_origin(cx, window).0))
}

pub(crate) fn avail_top<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, Screen>) -> Result<i32, ApiError> {
    let window = cx.screen_window(this);
    Ok(saturated_cast(effective_screen_origin(cx, window).1))
}

pub(crate) fn color_depth<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Screen>,
) -> Result<u32, ApiError> {
    let window = cx.screen_window(this);
    Ok(u32::from(
        effective_screen(cx, window).map_or(DEFAULT_SCREEN_COLOR_DEPTH, |(_, depth)| depth),
    ))
}

pub(crate) fn pixel_depth<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Screen>,
) -> Result<u32, ApiError> {
    color_depth(cx, this)
}

pub(crate) fn orientation<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Screen>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.screen_orientation(this))
}

pub(crate) fn orientation_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomString, ApiError> {
    let window = cx
        .screen_orientation_window(this)
        .expect("a screen orientation's window");
    let portrait = effective_screen(cx, window).is_some_and(|(rect, _)| rect.height > rect.width);
    Ok(if portrait {
        "portrait-primary".into()
    } else {
        "landscape-primary".into()
    })
}

pub(crate) fn orientation_angle<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, EventTargetImpl>,
) -> Result<u16, ApiError> {
    Ok(0)
}

pub(crate) fn orientation_lock<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    orientation: &str,
) -> Result<(), ApiError> {
    if !ORIENTATION_LOCK_TYPES.contains(&orientation) {
        return Err(ApiError::type_error(format!(
            "Failed to execute 'lock' on 'ScreenOrientation': The provided value '{orientation}' is not a valid enum value of type OrientationLockType."
        )));
    }
    let window = cx
        .screen_orientation_window(this)
        .expect("a screen orientation's window");
    if !crate::history::is_fully_active(cx, cx.window_document(window)) {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message: "The object is in an invalid state.".into(),
        }));
    }
    Err(ApiError::Dom(DomException {
        name: ExceptionName::NotSupported,
        message: "screen.orientation.lock() is not available on this device.".into(),
    }))
}

pub(crate) fn orientation_unlock<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    let window = cx
        .screen_orientation_window(this)
        .expect("a screen orientation's window");
    if !crate::history::is_fully_active(cx, cx.window_document(window)) {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message: "The object is in an invalid state.".into(),
        }));
    }
    Ok(())
}

pub(crate) fn locationbar<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, BarProp>, ApiError> {
    Ok(cx.window_bar_prop(this, BarPropKind::Locationbar))
}

pub(crate) fn menubar<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, BarProp>, ApiError> {
    Ok(cx.window_bar_prop(this, BarPropKind::Menubar))
}

pub(crate) fn personalbar<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, BarProp>, ApiError> {
    Ok(cx.window_bar_prop(this, BarPropKind::Personalbar))
}

pub(crate) fn scrollbars<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, BarProp>, ApiError> {
    Ok(cx.window_bar_prop(this, BarPropKind::Scrollbars))
}

pub(crate) fn statusbar<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, BarProp>, ApiError> {
    Ok(cx.window_bar_prop(this, BarPropKind::Statusbar))
}

pub(crate) fn toolbar<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, BarProp>, ApiError> {
    Ok(cx.window_bar_prop(this, BarPropKind::Toolbar))
}

pub(crate) fn bar_prop_visible<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, BarProp>,
) -> Result<bool, ApiError> {
    let window = cx.bar_prop_window(this);
    Ok(crate::history::is_fully_active(
        cx,
        cx.window_document(window),
    ))
}

/// `window.visualViewport` (CSSOM View / Visual Viewport, Blink's
/// `LocalDOMWindow::visualViewport`): returns the cached per-window
/// `VisualViewport` event target.
pub(crate) fn window_visual_viewport<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Option<Gc<'gc, EventTargetImpl>>, ApiError> {
    Ok(Some(cx.window_visual_viewport(this)))
}

pub(crate) fn visual_viewport_offset_left<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(0.0)
}

pub(crate) fn visual_viewport_offset_top<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(0.0)
}

fn active_visual_viewport_doc<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Option<dom::NodeRef<'gc>> {
    let window = cx
        .visual_viewport_window(this)
        .expect("a visual viewport's window");
    let document = cx.window_document(window);
    crate::history::is_fully_active(cx, document).then_some(document)
}

pub(crate) fn visual_viewport_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    let Some(document) = active_visual_viewport_doc(cx, this) else {
        return Ok(0.0);
    };
    Ok(cx
        .viewport_size(document)
        .map_or(0.0, |size| f64::from(size.width)))
}

pub(crate) fn visual_viewport_height<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    let Some(document) = active_visual_viewport_doc(cx, this) else {
        return Ok(0.0);
    };
    Ok(cx
        .viewport_size(document)
        .map_or(0.0, |size| f64::from(size.height)))
}

pub(crate) fn visual_viewport_page_left<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    let Some(document) = active_visual_viewport_doc(cx, this) else {
        return Ok(0.0);
    };
    Ok(cx
        .with_layout(document, |layout| f64::from(layout.viewport().scroll.x))
        .unwrap_or(0.0))
}

pub(crate) fn visual_viewport_page_top<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    let Some(document) = active_visual_viewport_doc(cx, this) else {
        return Ok(0.0);
    };
    Ok(cx
        .with_layout(document, |layout| f64::from(layout.viewport().scroll.y))
        .unwrap_or(0.0))
}

pub(crate) fn visual_viewport_scale<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    let Some(document) = active_visual_viewport_doc(cx, this) else {
        return Ok(0.0);
    };
    Ok(if cx.peek_layout(document, |_| ()).is_some() {
        1.0
    } else {
        0.0
    })
}

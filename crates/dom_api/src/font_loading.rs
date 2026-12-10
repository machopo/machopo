//! CSS Font Loading Level 3 engine-independent API operations (`FontFace`,
//! `FontFaceSet`, `FontFaceSetLoadEvent`, and `Document.fonts`; Blink's
//! `core/css/font_face.cc`, `font_face_set_document.cc`, and
//! `font_face_set_load_event.cc`).

use dom::{
    DomString, Event, EventFlags, EventTargetImpl, FontFace, FontFaceAddOutcome,
    FontFaceDescriptorsInput, FontFaceSetTransition, FontFaceSourceInput, NodeRef, Window, names,
};
use elise::Gc;

use crate::exception::ExceptionName;
use crate::interfaces::{FontFaceDescriptors, FontFaceSetLoadEventInit};
use crate::typed::{FontFaceSourceValue, OpFront};
use crate::{ApiCx, ApiError};

fn document_url_context<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
) -> Option<css::UrlContext> {
    let href = cx.document_url(document)?;
    let base = cx.document_base_url(document)?;
    Some(css::UrlContext::new(base, &href.to_str()))
}

/// `document.fonts` (`[SameObject]`, lazily allocated).
pub(crate) fn document_fonts<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.document_font_face_set(this))
}

/// `new FontFace(family, source, descriptors?)`.
pub(crate) fn construct_font_face<'gc>(
    cx: &ApiCx<'_, 'gc>,
    window: Option<Gc<'gc, Window>>,
    family: &str,
    source: FontFaceSourceValue,
    descriptors: &FontFaceDescriptors,
) -> Result<Gc<'gc, FontFace>, ApiError> {
    let window = window.ok_or_else(|| ApiError::type_error("Illegal constructor"))?;
    let document = cx.window_document(window);
    let source_input = match source {
        FontFaceSourceValue::Text(ref text) => FontFaceSourceInput::CssString(text),
        FontFaceSourceValue::Buffer(bytes) => FontFaceSourceInput::Binary(bytes),
    };
    let descriptor_input = FontFaceDescriptorsInput {
        style: &descriptors.style,
        weight: &descriptors.weight,
        stretch: &descriptors.stretch,
        unicode_range: &descriptors.unicodeRange,
        display: &descriptors.display,
    };
    Ok(
        cx.create_font_face(document, family, source_input, descriptor_input, || {
            document_url_context(cx, document)
        }),
    )
}

fn get_descriptor<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, FontFace>, name: &str) -> DomString {
    DomString::new(&cx.font_face_descriptor(this, name))
}

fn set_descriptor<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    name: &str,
    value: &str,
) -> Result<(), ApiError> {
    if cx.set_font_face_descriptor(this, name, value).is_none() {
        return Err(ApiError::dom(ExceptionName::Syntax));
    }
    Ok(())
}

pub(crate) fn family<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-family"))
}

pub(crate) fn set_family<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-family", value)
}

pub(crate) fn style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-style"))
}

pub(crate) fn set_style<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-style", value)
}

pub(crate) fn weight<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-weight"))
}

pub(crate) fn set_weight<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-weight", value)
}

pub(crate) fn stretch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-stretch"))
}

pub(crate) fn set_stretch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-stretch", value)
}

pub(crate) fn unicode_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "unicode-range"))
}

pub(crate) fn set_unicode_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "unicode-range", value)
}

pub(crate) fn display<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(get_descriptor(cx, this, "font-display"))
}

pub(crate) fn set_display<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
    value: &str,
) -> Result<(), ApiError> {
    set_descriptor(cx, this, "font-display", value)
}

pub(crate) fn status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(cx.font_face_status(this).as_str()))
}

pub(crate) fn loaded<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<Gc<'gc, FontFace>, ApiError> {
    Ok(this)
}

/// `FontFace.prototype.load()`: transitions `unloaded` to `loading` and returns
/// the face's cached `loaded` promise.
pub(crate) fn load<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, FontFace>,
) -> Result<Gc<'gc, FontFace>, ApiError> {
    let _ = cx.begin_font_face_load(this);
    Ok(this)
}

pub(crate) fn set_size<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<u32, ApiError> {
    Ok(cx.font_face_set_size(this))
}

pub(crate) fn set_has<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    font: Gc<'gc, FontFace>,
) -> Result<bool, ApiError> {
    Ok(cx.font_face_set_has(this, font))
}

/// Live `#[setlike]` lookup at `index` (CSS-connected entries first, then
/// script-added entries in insertion order).
pub(crate) fn set_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    index: u32,
) -> Result<Option<Gc<'gc, FontFace>>, ApiError> {
    Ok(cx.font_face_set_item(this, index))
}

pub(crate) fn set_add<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    font: Gc<'gc, FontFace>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    match cx.font_face_set_add(this, font) {
        FontFaceAddOutcome::Added(_) | FontFaceAddOutcome::AlreadyPresent => Ok(this),
        FontFaceAddOutcome::CrossDocumentCssConnected => {
            Err(ApiError::dom(ExceptionName::InvalidModification))
        }
    }
}

pub(crate) fn set_delete<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    font: Gc<'gc, FontFace>,
) -> Result<(bool, Option<Gc<'gc, EventTargetImpl>>), ApiError> {
    let (removed, transition) = cx.font_face_set_delete(this, font);
    let settle = (transition == FontFaceSetTransition::BecameLoaded).then_some(this);
    Ok((removed, settle))
}

pub(crate) fn set_clear<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Option<Gc<'gc, EventTargetImpl>>, ApiError> {
    let transition = cx.font_face_set_clear(this);
    Ok((transition == FontFaceSetTransition::BecameLoaded).then_some(this))
}

pub(crate) fn set_status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(cx.font_face_set_status(this).as_str()))
}

pub(crate) fn set_ready<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(this)
}

/// `FontFaceSet.prototype.load(font, text = " ")`: returns an empty resolved
/// list until wired to the renderer font store for CSS `font` matching.
pub(crate) fn set_load<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, EventTargetImpl>,
    _font: &str,
    _text: Option<&str>,
) -> Result<Vec<Gc<'gc, FontFace>>, ApiError> {
    Ok(Vec::new())
}

/// `FontFaceSet.prototype.check(font, text = " ")`: returns `true` (no matched
/// unloaded author faces) until wired to the renderer font store.
pub(crate) fn set_check<'gc>(
    _cx: &ApiCx<'_, 'gc>,
    _this: Gc<'gc, EventTargetImpl>,
    _font: &str,
    _text: Option<&str>,
) -> Result<bool, ApiError> {
    Ok(true)
}

/// `new FontFaceSetLoadEvent(type, eventInitDict?)`.
pub(crate) fn construct_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &FontFaceSetLoadEventInit<O::Node>,
) -> Result<Gc<'gc, Event>, ApiError> {
    let faces: Vec<Gc<'gc, FontFace>> = match init.fontfaces {
        Some(ref list) => list
            .0
            .iter()
            .map(|handle| op.object::<FontFace>(cx, handle))
            .collect(),
        None => Vec::new(),
    };
    let event = cx.create_event(
        names::intern(event_type),
        EventFlags {
            bubbles: init.bubbles,
            cancelable: init.cancelable,
            composed: init.composed,
            trusted: false,
        },
        op.current_context(cx),
    );
    cx.set_font_face_set_load_event_data(event, &faces);
    Ok(event)
}

/// `FontFaceSetLoadEvent.prototype.fontfaces`.
pub(crate) fn event_fontfaces<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<Vec<Gc<'gc, FontFace>>, ApiError> {
    cx.font_face_set_load_event_faces(this)
        .ok_or_else(|| ApiError::type_error("Illegal invocation"))
}

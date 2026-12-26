//! `MediaSource`, `SourceBuffer` and `SourceBufferList`
//! (https://w3c.github.io/media-source/; Blink's `modules/mediasource`), over `dom`'s: what
//! the standard throws, in its order and with Chrome's messages.

use dom::{AppendMode, EndOfStreamError, EventTargetImpl, MediaSourceReadyState, TimeRanges};
use elise::Gc;

use crate::typed::OpFront;
use crate::{ApiCx, ApiError, DomException, DomStr, ExceptionName};

const NOT_OPEN: &str = "The MediaSource's readyState is not 'open'.";

fn error(name: ExceptionName, message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name,
        message: message.into(),
    })
}

fn invalid_state(message: &str) -> ApiError {
    error(ExceptionName::InvalidState, message)
}

// --- MediaSource ------------------------------------------------------------------------

/// `new MediaSource()`: one of the current realm's window's.
pub(crate) fn construct<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let context = op.current_context(cx);
    let context = context.ok_or_else(|| ApiError::type_error("Illegal constructor"))?;
    Ok(cx.create_media_source(context))
}

/// Files of the type `of_type` as a page may give them: the type itself, and its codecs.
/// None if they can't be played.
fn supported(cx: &ApiCx<'_, '_>, of_type: &str) -> Option<(String, String)> {
    let parsed = site::mime::parse_mime_type(of_type)?;
    let codecs = parsed.param("codecs").unwrap_or_default();
    let decoders = crate::media_element::decoders(cx);
    let can_be = media::mime::can_be_pushed(&parsed.essence, codecs, decoders);
    can_be.then(|| (parsed.essence.clone(), codecs.to_owned()))
}

/// `MediaSource.isTypeSupported()`.
pub(crate) fn is_type_supported<'gc>(cx: &ApiCx<'_, 'gc>, of_type: &str) -> Result<bool, ApiError> {
    Ok(supported(cx, of_type).is_some())
}

pub(crate) fn source_buffers<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.media_source_buffers(this))
}

pub(crate) fn active_source_buffers<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.active_source_buffers(this))
}

pub(crate) fn ready_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(match cx.media_source_ready_state(this) {
        MediaSourceReadyState::Closed => "closed",
        MediaSourceReadyState::Open => "open",
        MediaSourceReadyState::Ended => "ended",
    }))
}

pub(crate) fn duration<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(cx.media_source_duration(this))
}

pub(crate) fn set_duration<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    duration: f64,
) -> Result<(), ApiError> {
    if duration.is_nan() || duration < 0.0 {
        return Err(ApiError::type_error(format!(
            "The duration provided ({duration}) is less than the minimum bound (0), or not a \
             number."
        )));
    }
    check_open_and_idle(cx, this)?;
    if !cx.set_media_source_duration(this, duration) {
        return Err(invalid_state(
            "Setting duration below highest presentation timestamp of any buffered coded frames \
             is disallowed. Instead, first do asynchronous remove(newDuration, oldDuration) on \
             all sourceBuffers, where newDuration < oldDuration.",
        ));
    }
    Ok(())
}

fn check_open<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, EventTargetImpl>) -> Result<(), ApiError> {
    if cx.media_source_ready_state(this) != MediaSourceReadyState::Open {
        return Err(invalid_state(NOT_OPEN));
    }
    Ok(())
}

fn check_open_and_idle<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    check_open(cx, this)?;
    if cx.media_source_is_updating(this) {
        return Err(invalid_state(
            "The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.",
        ));
    }
    Ok(())
}

pub(crate) fn add_source_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    of_type: &str,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    if of_type.is_empty() {
        return Err(ApiError::type_error("The type provided is empty"));
    }
    let Some((essence, codecs)) = supported(cx, of_type) else {
        return Err(error(
            ExceptionName::NotSupported,
            format!("The type provided ('{of_type}') is unsupported."),
        ));
    };
    check_open(cx, this)?;
    cx.add_source_buffer(this, &essence, &codecs)
        .ok_or_else(|| {
            error(
                ExceptionName::QuotaExceeded,
                "This MediaSource has reached the limit of SourceBuffer objects it can handle. No \
                 additional SourceBuffer objects may be added.",
            )
        })
}

pub(crate) fn remove_source_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    buffer: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    if !cx.is_source_buffer(buffer) {
        return Err(ApiError::type_error(
            "parameter 1 is not of type 'SourceBuffer'.",
        ));
    }
    if !cx.remove_source_buffer(this, buffer) {
        return Err(error(
            ExceptionName::NotFound,
            "The SourceBuffer provided is not contained in this MediaSource.",
        ));
    }
    Ok(())
}

pub(crate) fn end_of_stream<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    why: Option<&str>,
) -> Result<(), ApiError> {
    let why = match why {
        None => None,
        Some("network") => Some(EndOfStreamError::Network),
        Some("decode") => Some(EndOfStreamError::Decode),
        Some(other) => {
            return Err(ApiError::type_error(format!(
                "The provided value '{other}' is not a valid enum value of type EndOfStreamError."
            )));
        }
    };
    check_open_and_idle(cx, this)?;
    cx.end_media_source(this, why);
    Ok(())
}

/// Though one of its buffers is `updating`: the standard doesn't ask any more.
pub(crate) fn set_live_seekable_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    start: f64,
    end: f64,
) -> Result<(), ApiError> {
    check_open(cx, this)?;
    if start < 0.0 || start > end {
        return Err(ApiError::type_error(format!(
            "The start value provided ({start}) is outside the range [0, {end}]."
        )));
    }
    cx.set_live_seekable_range(this, Some((start, end)));
    Ok(())
}

pub(crate) fn clear_live_seekable_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    check_open(cx, this)?;
    cx.set_live_seekable_range(this, None);
    Ok(())
}

// --- SourceBufferList -------------------------------------------------------------------

pub(crate) fn list_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<u32, ApiError> {
    Ok(u32::try_from(cx.source_buffers_len(this)).unwrap_or(u32::MAX))
}

pub(crate) fn list_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    index: u32,
) -> Result<Option<Gc<'gc, EventTargetImpl>>, ApiError> {
    let index = usize::try_from(index).ok();
    Ok(index.and_then(|index| cx.source_buffer_at(this, index)))
}

// --- SourceBuffer -----------------------------------------------------------------------

fn check_not_removed<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    cx.source_of_buffer(this).ok_or_else(|| {
        invalid_state("This SourceBuffer has been removed from the parent media source.")
    })
}

fn check_idle<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let source = check_not_removed(cx, this)?;
    if cx.source_buffer_is_updating(this) {
        return Err(invalid_state(
            "This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.",
        ));
    }
    Ok(source)
}

pub(crate) fn mode<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(match cx.source_buffer_mode(this) {
        AppendMode::Segments => "segments",
        AppendMode::Sequence => "sequence",
    }))
}

/// Anything else does nothing, as WebIDL has it of an enum's attribute.
pub(crate) fn set_mode<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    mode: &str,
) -> Result<(), ApiError> {
    let mode = match mode {
        "segments" => AppendMode::Segments,
        "sequence" => AppendMode::Sequence,
        _ => return Ok(()),
    };
    check_idle(cx, this)?;
    if !cx.set_source_buffer_mode(this, mode) {
        return Err(invalid_state(
            "The mode may not be set while the SourceBuffer's append state is \
             'PARSING_MEDIA_SEGMENT'.",
        ));
    }
    Ok(())
}

pub(crate) fn updating<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<bool, ApiError> {
    Ok(cx.source_buffer_is_updating(this))
}

pub(crate) fn buffered<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, TimeRanges>, ApiError> {
    check_not_removed(cx, this)?;
    Ok(cx.source_buffer_buffered(this))
}

pub(crate) fn timestamp_offset<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(cx.source_buffer_timestamp_offset(this))
}

pub(crate) fn set_timestamp_offset<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    offset: f64,
) -> Result<(), ApiError> {
    check_idle(cx, this)?;
    if !cx.set_source_buffer_timestamp_offset(this, offset) {
        return Err(invalid_state(
            "The timestamp offset may not be set while the SourceBuffer's append state is \
             'PARSING_MEDIA_SEGMENT'.",
        ));
    }
    Ok(())
}

pub(crate) fn append_window_start<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(cx.source_buffer_append_window(this).0)
}

pub(crate) fn set_append_window_start<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    start: f64,
) -> Result<(), ApiError> {
    check_idle(cx, this)?;
    let (_, end) = cx.source_buffer_append_window(this);
    if start < 0.0 || start >= end {
        return Err(ApiError::type_error(format!(
            "The value provided ({start}) is outside the range [0, {end})."
        )));
    }
    cx.set_source_buffer_append_window(this, start, end);
    Ok(())
}

pub(crate) fn append_window_end<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(cx.source_buffer_append_window(this).1)
}

pub(crate) fn set_append_window_end<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    end: f64,
) -> Result<(), ApiError> {
    check_idle(cx, this)?;
    let (start, _) = cx.source_buffer_append_window(this);
    if end.is_nan() || end <= start {
        return Err(ApiError::type_error(format!(
            "The value provided ({end}) is less than or equal to the minimum bound ({start}), or \
             not a number."
        )));
    }
    cx.set_source_buffer_append_window(this, start, end);
    Ok(())
}

pub(crate) fn append_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    data: Vec<u8>,
) -> Result<(), ApiError> {
    check_idle(cx, this)?;
    if cx.source_buffer_element_failed(this) {
        return Err(invalid_state(
            "The HTMLMediaElement.error attribute is not null.",
        ));
    }
    if !cx.prepare_append(this, data.len()) {
        return Err(error(
            ExceptionName::QuotaExceeded,
            "The SourceBuffer is full, and cannot free space to append additional buffers.",
        ));
    }
    cx.append_to_source_buffer(this, data);
    Ok(())
}

pub(crate) fn change_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    of_type: &str,
) -> Result<(), ApiError> {
    if of_type.is_empty() {
        return Err(ApiError::type_error("The type provided is empty"));
    }
    check_idle(cx, this)?;
    let Some((essence, codecs)) = supported(cx, of_type) else {
        return Err(error(
            ExceptionName::NotSupported,
            format!("Changing to the type provided ('{of_type}') is not supported."),
        ));
    };
    cx.change_source_buffer_type(this, &essence, &codecs);
    Ok(())
}

pub(crate) fn abort<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    let source = check_not_removed(cx, this)?;
    if cx.media_source_ready_state(source) != MediaSourceReadyState::Open {
        return Err(invalid_state(
            "The parent media source's readyState is not 'open'.",
        ));
    }
    if cx.source_buffer_is_removing(this) {
        return Err(invalid_state(
            "Aborting asynchronous remove() operation is disallowed.",
        ));
    }
    cx.abort_source_buffer(this);
    Ok(())
}

pub(crate) fn remove<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    start: f64,
    end: f64,
) -> Result<(), ApiError> {
    let source = check_idle(cx, this)?;
    let duration = cx.media_source_duration(source);
    if duration.is_nan() || start < 0.0 || start > duration {
        let duration = if duration.is_nan() { 0.0 } else { duration };
        return Err(ApiError::type_error(format!(
            "The start provided ({start}) is outside the range (0, {duration})."
        )));
    }
    if end.is_nan() || end <= start {
        return Err(ApiError::type_error(format!(
            "The end value provided ({end}) must be greater than the start value provided \
             ({start})."
        )));
    }
    cx.remove_from_source_buffer(this, start, end);
    Ok(())
}

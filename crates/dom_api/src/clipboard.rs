//! WebIDL `DataTransfer` (plain-text subset) and `ClipboardEvent`
//! (Blink's `DataTransfer` and `ClipboardEvent`).

use dom::{DataTransfer, DataTransferMode, DomString, Event, EventFlags, names};
use elise::Gc;

use crate::interfaces::ClipboardEventInit;
use crate::typed::OpFront;
use crate::{ApiCx, ApiError};

/// `new DataTransfer()`: constructs a script-owned `DataTransfer` in
/// read/write mode (`effectAllowed === "none"` per HTML §6.11.3).
pub(crate) fn construct_data_transfer<'gc>(
    cx: &ApiCx<'_, 'gc>,
) -> Result<Gc<'gc, DataTransfer>, ApiError> {
    Ok(cx.create_data_transfer(DataTransferMode::ReadWrite, "none"))
}

/// `DataTransfer.prototype.dropEffect` getter.
pub(crate) fn drop_effect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DataTransfer>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(&cx.data_transfer_drop_effect(this)))
}

/// `DataTransfer.prototype.dropEffect` setter.
pub(crate) fn set_drop_effect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DataTransfer>,
    value: &str,
) -> Result<(), ApiError> {
    cx.data_transfer_set_drop_effect(this, value);
    Ok(())
}

/// `DataTransfer.prototype.effectAllowed` getter.
pub(crate) fn effect_allowed<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DataTransfer>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(&cx.data_transfer_effect_allowed(this)))
}

/// `DataTransfer.prototype.effectAllowed` setter.
pub(crate) fn set_effect_allowed<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DataTransfer>,
    value: &str,
) -> Result<(), ApiError> {
    cx.data_transfer_set_effect_allowed(this, value);
    Ok(())
}

/// `DataTransfer.prototype.types` getter (`FrozenArray<DOMString>`).
pub(crate) fn types<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DataTransfer>,
) -> Result<Vec<DomString>, ApiError> {
    Ok(cx
        .data_transfer_types(this)
        .into_iter()
        .map(|s| DomString::new(&s))
        .collect())
}

/// `DataTransfer.prototype.getData(format)`.
pub(crate) fn get_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DataTransfer>,
    format: &str,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(&cx.data_transfer_get_data(this, format)))
}

/// `DataTransfer.prototype.setData(format, data)`.
pub(crate) fn set_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DataTransfer>,
    format: &str,
    data: &str,
) -> Result<(), ApiError> {
    cx.data_transfer_set_data(this, format, data);
    Ok(())
}

/// `DataTransfer.prototype.clearData(format?)`.
pub(crate) fn clear_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DataTransfer>,
    format: Option<&str>,
) -> Result<(), ApiError> {
    cx.data_transfer_clear_data(this, format);
    Ok(())
}

/// `new ClipboardEvent(type, eventInitDict?)`.
pub(crate) fn construct_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &ClipboardEventInit<O::Node>,
) -> Result<Gc<'gc, Event>, ApiError> {
    let clipboard_data = init
        .clipboardData
        .as_ref()
        .map(|handle| op.object::<DataTransfer>(cx, &handle.0));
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
    cx.set_clipboard_event_data(event, clipboard_data);
    Ok(event)
}

/// `ClipboardEvent.prototype.clipboardData` getter.
pub(crate) fn event_clipboard_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<Option<Gc<'gc, DataTransfer>>, ApiError> {
    Ok(cx.clipboard_event_data(this))
}

//! `Notification` (https://notifications.spec.whatwg.org/, Blink's
//! `modules/notifications/notification.cc`): machopo shows none, and answers
//! as Chrome does where the user refused them. `permission` is `denied`
//! (what `navigator.permissions` says too), `requestPermission()` finds so
//! without a prompt, and one made has all it was made with, and gets an
//! `error` instead of being shown.

use dom::{EventTargetImpl, GlobalRoot, NotificationValues};
use elise::{Gc, Persistent};

use crate::interfaces::NotificationOptions;
use crate::typed::{
    Callback, DictFront, DictMember, DomStr, Front, FrontTypes, MemberName, OpFront, PresentString,
    RetType, ScriptHost, no_prepared,
};
use crate::{ApiCx, ApiError, TypeDesc};

/// WebIDL's `NotificationPermission` here.
const PERMISSION: &str = "denied";

/// Blink's `kNotificationMaxActions`.
const MAX_ACTIONS: u32 = 2;

/// Blink's limits of a `vibrate` (`VibrationController`'s
/// `SanitizeVibrationPattern`): how many entries, and how long each may be,
/// in milliseconds.
const VIBRATION_ENTRIES: usize = 99;
const VIBRATION_TIME: u32 = 10_000;

/// A `NotificationDirection` member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Direction(&'static str);

impl Direction {
    pub const AUTO: Self = Self("auto");
}

impl DictMember for Direction {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>> {
        let Some(value) = front.dict_string(dict, member)? else {
            return Some(None);
        };
        let known = ["auto", "ltr", "rtl"]
            .into_iter()
            .find(|known| *known == value);
        if known.is_none() {
            front.throw(ApiError::type_error(format!(
                "Failed to construct 'Notification': Failed to read the 'dir' property from 'NotificationOptions': The provided value '{value}' is not a valid enum value of type NotificationDirection."
            )));
        }
        known.map(|known| Some(Self(known)))
    }
}

/// A `boolean?` member whose default is null (`silent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NullableBool(pub Option<bool>);

impl DictMember for NullableBool {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>> {
        Some(front.dict_nullable_bool(dict, member)?.map(Self))
    }
}

/// An `EpochTimeStamp` member (`unsigned long long`), none if it is missing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EpochTimeStamp(f64);

impl DictMember for Option<EpochTimeStamp> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>> {
        Some(front.dict_number(dict, member)?.map(|number| {
            Some(EpochTimeStamp(crate::typed::webidl_integer(
                number, 64, false,
            )))
        }))
    }
}

/// A `VibratePattern` member (`(unsigned long or sequence<unsigned long>)`),
/// none if it is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VibratePattern(Vec<u32>);

impl DictMember for Option<VibratePattern> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>> {
        Some(front.dict_numbers(dict, member)?.map(|numbers| {
            Some(VibratePattern(vibration(
                numbers.into_iter().map(crate::typed::to_u32),
            )))
        }))
    }
}

/// The Vibration API's "validate and normalize": no more entries and no
/// longer than may be, and no pause at the end, which nobody would feel.
fn vibration(pattern: impl Iterator<Item = u32>) -> Vec<u32> {
    let mut pattern: Vec<u32> = pattern
        .take(VIBRATION_ENTRIES)
        .map(|time| time.min(VIBRATION_TIME))
        .collect();
    if pattern.len().is_multiple_of(2) {
        pattern.pop();
    }
    pattern
}

/// `new Notification(title, options)`: one that is never shown, `error`
/// fired at it in a task.
pub(crate) fn construct<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    title: &str,
    options: &NotificationOptions,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    // One made in a removed iframe's realm belongs to nothing.
    let context = op
        .current_context(cx)
        .filter(|&context| crate::permissions::is_active(cx, context))
        .ok_or_else(|| {
            ApiError::type_error("Failed to construct 'Notification': Illegal invocation.")
        })?;
    if options
        .actions
        .as_ref()
        .is_some_and(|actions| !actions.is_empty())
    {
        return Err(ApiError::type_error(
            "Failed to construct 'Notification': Actions are only supported for persistent notifications shown using ServiceWorkerRegistration.showNotification().",
        ));
    }
    if options.vibrate.is_some() && options.silent.0 == Some(true) {
        return Err(ApiError::type_error(
            "Failed to construct 'Notification': Silent notifications must not specify vibration patterns.",
        ));
    }
    if options.renotify && options.tag.is_empty() {
        return Err(ApiError::type_error(
            "Failed to construct 'Notification': Notifications which set the renotify flag must specify a non-empty tag.",
        ));
    }
    let base = cx.context_base_url(context);
    // The specification's "parse a URL ... if it is not failure", its own
    // encoding always UTF-8; an empty one is none, as Chrome has it, not the
    // document's own.
    let url = |url: &Option<PresentString>| {
        url.as_ref()
            .filter(|PresentString(url)| !url.is_empty())
            .and_then(|PresentString(url)| {
                url::Url::options().base_url(base.as_ref()).parse(url).ok()
            })
            .map(String::from)
            .unwrap_or_default()
            .into()
    };
    let notification = cx.create_notification(
        context,
        NotificationValues {
            title: title.into(),
            dir: options.dir.0,
            lang: options.lang.as_str().into(),
            body: options.body.as_str().into(),
            tag: options.tag.as_str().into(),
            image: url(&options.image),
            icon: url(&options.icon),
            badge: url(&options.badge),
            vibrate: options
                .vibrate
                .as_ref()
                .map(|pattern| pattern.0.clone())
                .unwrap_or_default(),
            timestamp: match options.timestamp {
                Some(EpochTimeStamp(time)) => time,
                None => crate::file_reader::now_blink_time() as f64,
            },
            renotify: options.renotify,
            silent: options.silent.0,
            require_interaction: options.requireInteraction,
            data: options.data.as_ref().map(|data| data.0.clone()),
        },
    );
    cx.queue_notification_error(context, notification);
    Ok(notification)
}

/// `Notification.permission`.
pub(crate) fn permission<'gc>(_: &ApiCx<'_, 'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(PERMISSION))
}

/// `Notification.maxActions`.
pub(crate) fn max_actions(_: &ApiCx<'_, '_>) -> Result<u32, ApiError> {
    Ok(MAX_ACTIONS)
}

/// `Notification.requestPermission(callback)`: the promise's number, and the
/// answer in a task, to the callback first (the specification's steps in
/// parallel, which end in one).
pub(crate) fn request_permission<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    callback: Option<Callback<O::Callback>>,
) -> Result<u64, ApiError> {
    let context = crate::request::current_context(op, cx, "NotificationPermissionRequest")?;
    let promise = cx.new_promise_number();
    let edge = cx.request_notification_permission(context, promise);
    if let Some(callback) = callback {
        op.store_callback(cx, edge, callback);
    }
    Ok(promise)
}

/// The answer to the `requestPermission()` call in `global` whose promise is
/// numbered `promise`, its task come.
pub(crate) fn run_permission_task<H: ScriptHost>(host: &mut H, global: &GlobalRoot, promise: u64) {
    let request = host.read(|cx| {
        cx.take_notification_permission_request(cx.global_context(global.get(cx.gc)), promise)
            .map(|request| Persistent::new(cx.gc, request))
    });
    if let Some(request) = request {
        host.call_notification_permission_callback(&request, PERMISSION);
        host.resolve_promise_with_read(promise, dom::BlobRead::Text(PERMISSION.into()));
    }
}

/// `Promise<NotificationPermission>`, settled later.
pub struct PromiseOfNotificationPermission;

impl RetType for PromiseOfNotificationPermission {
    const DESC: TypeDesc = TypeDesc::Promise("DOMString");
    type Ret<'gc> = u64;
    no_prepared!();
    type Pending<F: FrontTypes> = u64;

    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, promise: u64) -> u64 {
        promise
    }

    fn finish<F: Front>(front: &mut F, promise: u64) {
        front.finish_pending_promise(promise, false);
    }
}

/// `boolean?` as a result.
pub struct NullableBoolean;

impl RetType for NullableBoolean {
    const DESC: TypeDesc = TypeDesc::Bool;
    type Ret<'gc> = Option<bool>;
    no_prepared!();
    type Pending<F: FrontTypes> = ();

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: Option<bool>) {
        match value {
            Some(value) => op.ret_bool(value),
            None => op.ret_null(),
        }
    }

    fn finish<F: Front>(_: &mut F, (): ()) {}
}

/// `data` (`any`): what it was made with, deserialized once.
pub struct NotificationDataValue;

impl RetType for NotificationDataValue {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Gc<'gc, EventTargetImpl>;
    no_prepared!();
    type Pending<F: FrontTypes> = Persistent<EventTargetImpl>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        notification: Self::Ret<'gc>,
    ) -> Persistent<EventTargetImpl> {
        Persistent::new(cx.gc, notification)
    }

    fn finish<F: Front>(front: &mut F, notification: Persistent<EventTargetImpl>) {
        front.finish_notification_data(notification);
    }
}

macro_rules! strings {
    ($($(#[$meta:meta])* $name:ident;)*) => {$(
        $(#[$meta])*
        pub(crate) fn $name<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: Gc<'gc, EventTargetImpl>,
        ) -> Result<DomStr<'gc>, ApiError> {
            Ok(DomStr::Owned(cx.notification_values(this).$name.clone()))
        }
    )*};
}

strings! {
    title;
    lang;
    body;
    tag;
    image;
    icon;
    badge;
}

pub(crate) fn dir<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.notification_values(this).dir))
}

pub(crate) fn vibrate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Vec<f64>, ApiError> {
    Ok(cx
        .notification_values(this)
        .vibrate
        .iter()
        .copied()
        .map(f64::from)
        .collect())
}

pub(crate) fn timestamp<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(cx.notification_values(this).timestamp)
}

pub(crate) fn renotify<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<bool, ApiError> {
    Ok(cx.notification_values(this).renotify)
}

pub(crate) fn silent<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Option<bool>, ApiError> {
    Ok(cx.notification_values(this).silent)
}

pub(crate) fn require_interaction<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<bool, ApiError> {
    Ok(cx.notification_values(this).require_interaction)
}

pub(crate) fn data<'gc>(
    _: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(this)
}

/// `actions`: none, as one with any can't be made.
pub(crate) fn actions<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, EventTargetImpl>,
) -> Result<Vec<dom::DomString>, ApiError> {
    Ok(Vec::new())
}

/// `close()`: nothing, as it isn't shown.
pub(crate) fn close<'gc>(_: &ApiCx<'_, 'gc>, _: Gc<'gc, EventTargetImpl>) -> Result<(), ApiError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vibration_is_normalized() {
        let normalized = |pattern: &[u32]| vibration(pattern.iter().copied());
        assert!(normalized(&[]).is_empty());
        assert_eq!(normalized(&[7]), [7]);
        assert_eq!(normalized(&[1, 2]), [1]);
        assert_eq!(normalized(&[1, 2, 3]), [1, 2, 3]);
        assert_eq!(normalized(&[10_000, 0, 10_001]), [10_000, 0, 10_000]);
        assert_eq!(normalized(&[1; 98]).len(), 97);
        assert_eq!(normalized(&[1; 99]).len(), 99);
        assert_eq!(normalized(&[1; 100]).len(), 99);
        assert_eq!(normalized(&[1; 101]).len(), 99);
    }
}

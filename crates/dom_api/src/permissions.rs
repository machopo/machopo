//! `Permissions` and `PermissionStatus` (https://w3c.github.io/permissions/,
//! Blink's `modules/permissions`): a navigator's `permissions`, a window's
//! or a worker's, and what its `query()` gives.
//!
//! It takes the names Chrome takes, and says `denied` of every one machopo
//! has nothing behind: a page then does without, as when its user refused.
//! The others are the browser's to tell (`site::PermissionName`), as Chrome's
//! are: a window's document asks it, and hears of their changes. A worker
//! doesn't: it has no frame for the browser to go by.

use dom::{EventTargetImpl, ExecutionContext, Navigator, NodeRoot, ObjectRef, Permissions};
use dom::{TargetRoot, names};
use elise::{Gc, Persistent};
use site::{PermissionName, PermissionState, PermissionsPolicyFeature};

use crate::frames::{PendingPermissionQuery, PermissionQueryKind};
use crate::interfaces::{
    CameraDevicePermissionDescriptor, ClipboardPermissionDescriptor,
    FullscreenPermissionDescriptor, MidiPermissionDescriptor, PermissionDescriptor,
    PushPermissionDescriptor,
};
use crate::typed::{
    ArgType, Dictionary, DomStr, Front, FrontTypes, OpFront, PresentString, RetType, Root,
    ScriptHost, no_prepared,
};
use crate::{ApiCx, ApiError, DomException, ExceptionName, FrameId, LocalFrameToken, TypeDesc};

/// What Blink's messages of `query()`'s errors begin with.
macro_rules! query_error {
    ($message:literal) => {
        concat!("Failed to execute 'query' on 'Permissions': ", $message)
    };
}

/// The names (WebIDL's `PermissionName`) with nothing behind them here:
/// always `denied`.
const REFUSED: &[&str] = &[
    "geolocation",
    "notifications",
    "push",
    "midi",
    "camera",
    "microphone",
    "background-fetch",
    "background-sync",
    "persistent-storage",
    "accelerometer",
    "gyroscope",
    "magnetometer",
    "display-capture",
    "payment-handler",
    "idle-detection",
    "periodic-background-sync",
    "window-management",
    "local-fonts",
    "captured-surface-control",
    "keyboard-lock",
    "pointer-lock",
    "fullscreen",
    "web-app-installation",
    "local-network-access",
    "local-network",
    "loopback-network",
];

/// The names whose feature is behind a flag in Chrome, each with what its
/// `TypeError` says without it.
const BEHIND_FLAGS: &[(&str, &str)] = &[
    (
        "geolocation-approximate",
        query_error!("Permission API support for approximate geolocation is not enabled."),
    ),
    (
        "ambient-light-sensor",
        query_error!("GenericSensorExtraClasses flag is not enabled."),
    ),
    ("nfc", query_error!("Web NFC is not enabled.")),
    (
        "system-wake-lock",
        query_error!("System Wake Lock is not enabled."),
    ),
    (
        "speaker-selection",
        query_error!("The Speaker Selection API is not enabled."),
    ),
];

/// `query()`'s argument, WebIDL's `object`: the name of the permission its
/// descriptor describes, that name's own members checked.
pub struct QueriedPermission;

/// `QueriedPermission` in the operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueriedName {
    name: &'static str,
    /// It asks for more than the feature ever does, whatever is granted.
    beyond: bool,
}

impl ArgType for QueriedPermission {
    const DESC: TypeDesc = TypeDesc::Dictionary("PermissionDescriptor");
    /// None: a document that isn't fully active asked, whose descriptor
    /// isn't read.
    type Taken<T: FrontTypes> = Option<QueriedName>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = QueriedName;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<QueriedName>> {
        front.prepare_window();
        let active = front.read(|cx, op| {
            op.current_context(cx)
                .is_some_and(|context| is_active(cx, context))
        });
        if !active {
            return Some(None);
        }
        if front.is_null_or_undefined(index) || !front.is_dictionary_like(index) {
            front.throw(ApiError::type_error(query_error!(
                "parameter 1 is not of type 'object'."
            )));
            return None;
        }
        match read_descriptor(front, index)? {
            Ok(queried) => Some(Some(queried)),
            Err(error) => {
                front.throw(error);
                None
            }
        }
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<QueriedName>,
        _: usize,
    ) -> Result<QueriedName, ApiError> {
        taken.ok_or_else(|| {
            ApiError::Dom(DomException {
                name: ExceptionName::InvalidState,
                message: query_error!("The document is not active").to_owned(),
            })
        })
    }
}

impl<'gc> Root<'gc> for QueriedName {
    type Rooted = Self;

    fn root(self, _: &ApiCx<'_, 'gc>) -> Self {
        self
    }
}

/// Whether `context`'s document is fully active; a worker's always is.
pub(crate) fn is_active<'gc>(cx: &ApiCx<'_, 'gc>, context: Gc<'gc, ExecutionContext>) -> bool {
    cx.context_window(context)
        .is_none_or(|window| crate::history::is_fully_active(cx, cx.window_document(window)))
}

/// A `PermissionDescriptor`'s required `name`, one of WebIDL's
/// `PermissionName`. `None` if reading it threw.
fn read_name<F: Front>(front: &mut F, index: usize) -> Option<Result<&'static str, ApiError>> {
    let Some(PresentString(name)) = PermissionDescriptor::read(front, index)?.name else {
        return Some(Err(ApiError::type_error(query_error!(
            "Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined."
        ))));
    };
    let known = PermissionName::ALL
        .iter()
        .map(|known| known.as_str())
        .chain(REFUSED.iter().copied())
        .chain(BEHIND_FLAGS.iter().map(|&(known, _)| known))
        .find(|known| *known == name);
    Some(known.ok_or_else(|| {
        ApiError::type_error(format!(
            query_error!(
                "Failed to read the 'name' property from 'PermissionDescriptor': The provided value '{}' is not a valid enum value of type PermissionName."
            ),
            name
        ))
    }))
}

/// Blink's `ParsePermissionDescriptor`: the name first, then its own
/// descriptor, whose getters run. `None` if reading one threw.
fn read_descriptor<F: Front>(front: &mut F, index: usize) -> Option<Result<QueriedName, ApiError>> {
    let known = match read_name(front, index)? {
        Ok(known) => known,
        Err(error) => return Some(Err(error)),
    };
    if let Some((_, message)) = BEHIND_FLAGS.iter().find(|&&(flagged, _)| flagged == known) {
        return Some(Err(ApiError::type_error(*message)));
    }
    if !matches!(
        known,
        "push" | "fullscreen" | "midi" | "camera" | "clipboard-read" | "clipboard-write"
    ) {
        return Some(Ok(QueriedName {
            name: known,
            beyond: false,
        }));
    }
    // Its own descriptor inherits the name, read again before the rest. One
    // that isn't a name any more is refused; another's changes nothing.
    if let Err(error) = read_name(front, index)? {
        return Some(Err(error));
    }
    let mut beyond = false;
    match known {
        "push" if !PushPermissionDescriptor::read(front, index)?.userVisibleOnly => {
            return Some(Err(ApiError::Dom(DomException {
                name: ExceptionName::NotSupported,
                message: query_error!(
                    "Push Permission without userVisibleOnly:true isn't supported yet."
                )
                .to_owned(),
            })));
        }
        "fullscreen"
            if !FullscreenPermissionDescriptor::read(front, index)?.allowWithoutGesture =>
        {
            return Some(Err(ApiError::type_error(query_error!(
                "Fullscreen Permission only supports allowWithoutGesture:true."
            ))));
        }
        // What these say changes nothing: they are refused either way.
        "midi" => {
            MidiPermissionDescriptor::read(front, index)?;
        }
        "camera" => {
            CameraDevicePermissionDescriptor::read(front, index)?;
        }
        "clipboard-read" | "clipboard-write" => {
            let descriptor = ClipboardPermissionDescriptor::read(front, index)?;
            // A write always needs the user to have just done something, and
            // the text is all that is written. (Chrome asks its user about
            // such a write, as about a read.)
            beyond = known == "clipboard-write"
                && (descriptor.allowWithoutGesture || descriptor.allowWithoutSanitization);
        }
        _ => {}
    }
    Some(Ok(QueriedName {
        name: known,
        beyond,
    }))
}

/// `Promise<PermissionStatus>`: its answer known at once, or the browser's.
pub struct PromiseOfPermissionStatus;

/// What `query()` gives.
pub enum QueryAnswer {
    Status(Persistent<EventTargetImpl>),
    /// The promise's number.
    Asked(u64),
}

impl RetType for PromiseOfPermissionStatus {
    const DESC: TypeDesc = TypeDesc::Promise("PermissionStatus");
    type Ret<'gc> = QueryAnswer;
    no_prepared!();
    type Pending<F: FrontTypes> = QueryAnswer;

    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, answer: QueryAnswer) -> QueryAnswer {
        answer
    }

    fn finish<F: Front>(front: &mut F, answer: QueryAnswer) {
        match answer {
            QueryAnswer::Status(status) => front.finish_resolved(
                dom::ObjectRoot::EventTarget(status),
                const { crate::declare::interface_index("PermissionStatus") },
            ),
            QueryAnswer::Asked(promise) => front.finish_pending_promise(promise, false),
        }
    }
}

/// `navigator.permissions`, the same each time.
pub(crate) fn navigator_permissions<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, Permissions>, ApiError> {
    Ok(cx.navigator_permissions(this))
}

/// What a permission is where it is asked of.
enum Known {
    /// This, whatever happens.
    Always(PermissionState),
    /// The browser's to tell a window's document; this where no browser is.
    Browsers {
        document: NodeRoot,
        name: PermissionName,
        without: PermissionState,
    },
}

fn known<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    QueriedName { name, beyond }: QueriedName,
) -> Known {
    let secure = cx.context_is_secure_context(context);
    let document = cx
        .context_window(context)
        .map(|window| cx.window_document(window));
    let (name, without) = match PermissionName::parse(name) {
        // Without a document to have access, or a secure context, the
        // state script finds is the one before anything was asked.
        Some(PermissionName::StorageAccess) => {
            let top = document
                .and_then(|document| cx.frame_of_document(document))
                .is_some_and(|frame| cx.frame_parent(frame).is_none());
            if !secure || document.is_none() {
                return Known::Always(PermissionState::Prompt);
            }
            let without = if top {
                PermissionState::Granted
            } else {
                PermissionState::Prompt
            };
            (PermissionName::StorageAccess, without)
        }
        Some(PermissionName::ScreenWakeLock) if secure => {
            let allowed = document.is_none_or(|document| {
                cx.document_allows_feature(document, PermissionsPolicyFeature::ScreenWakeLock)
            });
            if !allowed {
                return Known::Always(PermissionState::Denied);
            }
            (PermissionName::ScreenWakeLock, PermissionState::Granted)
        }
        Some(name @ (PermissionName::ClipboardRead | PermissionName::ClipboardWrite))
            if secure && !beyond =>
        {
            let (feature, without) = if name == PermissionName::ClipboardRead {
                (
                    PermissionsPolicyFeature::ClipboardRead,
                    PermissionState::Prompt,
                )
            } else {
                (
                    PermissionsPolicyFeature::ClipboardWrite,
                    PermissionState::Granted,
                )
            };
            if document.is_some_and(|document| !cx.document_allows_feature(document, feature)) {
                return Known::Always(PermissionState::Denied);
            }
            (name, without)
        }
        _ => return Known::Always(PermissionState::Denied),
    };
    match document {
        Some(document) => Known::Browsers {
            document: cx.root(document),
            name,
            without,
        },
        None => Known::Always(without),
    }
}

/// `query(permissionDesc)`: a promise of a new `PermissionStatus`.
pub(crate) fn query<H: ScriptHost>(
    host: &mut H,
    this: Persistent<Permissions>,
    asked: QueriedName,
) -> Result<QueryAnswer, ApiError> {
    let (known, promise) = host.mutate(|cx| {
        let context = cx.permissions_context(this.get(cx.gc));
        (known(cx, context, asked), cx.new_promise_number())
    });
    let (state, follows) = match known {
        Known::Always(state) => (state, None),
        Known::Browsers {
            document,
            name,
            without,
        } => {
            let asked = host.with_frames(|frames, dom| {
                frames.query_permission(dom, &document, name, promise, PermissionQueryKind::Query)
            });
            if asked {
                return Ok(QueryAnswer::Asked(promise));
            }
            // No browser, no changes.
            (without, None)
        }
    };
    Ok(QueryAnswer::Status(host.mutate(|cx| {
        let context = cx.permissions_context(this.get(cx.gc));
        Persistent::new(
            cx.gc,
            cx.create_permission_status(context, asked.name, state, follows),
        )
    })))
}

/// `PermissionStatus.name`: the one it was asked by.
pub(crate) fn status_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.permission_status_name(this)))
}

/// `PermissionStatus.state`.
pub(crate) fn status_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.permission_status_state(this).as_str()))
}

/// The browser's answer to `frame`'s `query_permission`, in local root
/// `root`: a promise of `query()`'s resolved, or a wake lock's request
/// going on. Nothing for one whose document went meanwhile.
pub fn handle_browser_permission_status<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    request_id: u64,
    frame: LocalFrameToken,
    state: PermissionState,
) {
    let Some(PendingPermissionQuery {
        document,
        name,
        promise,
        kind,
        ..
    }) = host.with_frames(|frames, dom| {
        frames.take_pending_permission_query(dom, root, frame, request_id)
    })
    else {
        return;
    };
    match kind {
        PermissionQueryKind::Query => {
            let status = host.mutate(|cx| {
                let window = cx.window_of(document.get(cx.gc))?;
                let status = cx.create_permission_status(
                    cx.window_context(window),
                    name.as_str(),
                    state,
                    Some(name),
                );
                Some(cx.root_object(ObjectRef::EventTarget(status)))
            });
            if let Some(status) = status {
                host.resolve_promise_with(promise, &status);
            }
        }
        PermissionQueryKind::WakeLock => {
            let window = host.read(|cx| {
                cx.window_of(document.get(cx.gc))
                    .map(|window| Persistent::new(cx.gc, window))
            });
            if let Some(window) = window {
                crate::wake_lock::permission_answered(host, &window, promise, state);
            }
        }
    }
}

/// The browser says its permission `name` is `state` for `document`'s
/// frame now: its `PermissionStatus`es that said another hear `change`, in
/// the order they were made.
pub fn handle_browser_permission_changed<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    name: PermissionName,
    state: PermissionState,
) {
    let changed: Vec<Persistent<EventTargetImpl>> = host.mutate(|cx| {
        let Some(window) = cx.window_of(document.get(cx.gc)) else {
            return Vec::new();
        };
        let context = cx.window_context(window);
        // One the document's policy refuses stays refused; none of its
        // statuses follows the browser then.
        cx.change_permission(context, name, state)
            .into_iter()
            .map(|status| Persistent::new(cx.gc, status))
            .collect()
    });
    for status in changed {
        crate::event_target::fire_event(
            host,
            &TargetRoot::EventTarget(status),
            names::event::CHANGE,
            false,
            false,
        );
    }
}

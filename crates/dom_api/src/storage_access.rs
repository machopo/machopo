//! Storage Access API (`Document.prototype.hasStorageAccess()` and
//! `Document.prototype.requestStorageAccess()`, W3C Storage Access API,
//! Blink's `Document::hasStorageAccess` / `Document::requestStorageAccess`).

use dom::{NodeRef, NodeRoot};
use site::Site;

use crate::exception::{DomException, ExceptionName};
use crate::frames::StorageAccessRequestKind;
use crate::typed::{PendingBool, PendingUndefined, ScriptHost};
use crate::{ApiCx, ApiError, FrameId, LocalFrameToken, SandboxFlags};

fn invalid_state_error(message: &str) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::InvalidState,
        message: message.to_owned(),
    })
}

fn not_allowed_error(message: &str) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::NotAllowed,
        message: message.to_owned(),
    })
}

/// Standalone fallback (when no browser `FrameClient` is attached): checks
/// whether every local ancestor up to the top frame shares `origin`'s site.
fn standalone_is_first_party<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    origin: &url::Origin,
) -> bool {
    let target_site = Site::of(origin);
    if target_site.is_opaque() {
        return false;
    }
    let Some(mut frame) = cx.frame_of_document(doc) else {
        return false;
    };
    while let Some(parent) = cx.frame_parent(frame) {
        if cx.frame_is_remote(parent) {
            return false;
        }
        let Some(parent_doc) = cx.frame_document(parent) else {
            return false;
        };
        let Some(parent_origin) = cx.document_origin(parent_doc) else {
            return false;
        };
        if Site::of(&parent_origin) != target_site {
            return false;
        }
        frame = parent;
    }
    true
}

/// Standalone fallback: checks whether `origin` is same-site with the local
/// top-level document's origin.
fn standalone_is_same_site_with_top<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    origin: &url::Origin,
) -> bool {
    let target_site = Site::of(origin);
    if target_site.is_opaque() {
        return false;
    }
    let Some(mut frame) = cx.frame_of_document(doc) else {
        return false;
    };
    while let Some(parent) = cx.frame_parent(frame) {
        if cx.frame_is_remote(parent) {
            return false;
        }
        frame = parent;
    }
    let Some(top_doc) = cx.frame_document(frame) else {
        return false;
    };
    cx.document_origin(top_doc)
        .is_some_and(|top_origin| Site::of(&top_origin) == target_site)
}

/// `Document.prototype.hasStorageAccess()` (W3C Storage Access API §4.1).
pub(crate) fn has_storage_access<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
) -> Result<PendingBool, ApiError> {
    enum Precheck {
        NotFullyActive,
        ResolvedFalse,
        Query {
            doc: NodeRoot,
            promise: u64,
            standalone_first_party: bool,
        },
    }

    let precheck = host.mutate(|cx| {
        let doc = this.get(cx.gc);
        if !crate::history::is_fully_active(cx, doc) {
            return Precheck::NotFullyActive;
        }
        let secure = cx
            .window_of(doc)
            .is_some_and(|w| cx.context_is_secure_context(cx.window_context(w)));
        let Some(origin) = cx.document_origin(doc).filter(|o| o.is_tuple()) else {
            return Precheck::ResolvedFalse;
        };
        if !secure {
            return Precheck::ResolvedFalse;
        }
        let standalone_first_party = standalone_is_first_party(cx, doc, &origin);
        let promise = cx.new_promise_number();
        Precheck::Query {
            doc: this.clone(),
            promise,
            standalone_first_party,
        }
    });

    match precheck {
        Precheck::NotFullyActive => Err(invalid_state_error("Document is not fully active.")),
        Precheck::ResolvedFalse => Ok(PendingBool::Resolved(false)),
        Precheck::Query {
            doc,
            promise,
            standalone_first_party,
        } => {
            let handled =
                host.with_frames(|frames, dom| frames.has_storage_access(dom, &doc, promise));
            if handled {
                Ok(PendingBool::Pending(promise))
            } else {
                Ok(PendingBool::Resolved(standalone_first_party))
            }
        }
    }
}

/// `Document.prototype.requestStorageAccess()` (W3C Storage Access API §4.2).
pub(crate) fn request_storage_access<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
) -> Result<PendingUndefined, ApiError> {
    enum Precheck {
        NotFullyActive,
        NotAllowed(&'static str),
        Request {
            doc: NodeRoot,
            promise: u64,
            has_user_activation: bool,
            standalone_same_site: bool,
        },
    }

    let precheck = host.mutate(|cx| {
        let doc = this.get(cx.gc);
        if !crate::history::is_fully_active(cx, doc) {
            return Precheck::NotFullyActive;
        }
        let secure = cx
            .window_of(doc)
            .is_some_and(|w| cx.context_is_secure_context(cx.window_context(w)));
        if !secure {
            return Precheck::NotAllowed(
                "requestStorageAccess not allowed in an insecure context.",
            );
        }
        let Some(origin) = cx.document_origin(doc).filter(|o| o.is_tuple()) else {
            return Precheck::NotAllowed("requestStorageAccess not allowed for an opaque origin.");
        };
        let is_top_level = cx
            .frame_of_document(doc)
            .is_some_and(|frame| cx.frame_parent(frame).is_none());
        if !is_top_level
            && crate::frame::document_sandbox(cx, doc)
                .contains(SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION)
        {
            return Precheck::NotAllowed(
                "requestStorageAccess not allowed in a sandboxed iframe without allow-storage-access-by-user-activation.",
            );
        }
        let has_user_activation = cx
            .window_of(doc)
            .is_some_and(|w| cx.has_transient_activation(w));
        let standalone_same_site = is_top_level || standalone_is_same_site_with_top(cx, doc, &origin);
        let promise = cx.new_promise_number();
        Precheck::Request {
            doc: this.clone(),
            promise,
            has_user_activation,
            standalone_same_site,
        }
    });

    match precheck {
        Precheck::NotFullyActive => Err(invalid_state_error("Document is not fully active.")),
        Precheck::NotAllowed(msg) => Err(not_allowed_error(msg)),
        Precheck::Request {
            doc,
            promise,
            has_user_activation,
            standalone_same_site,
        } => {
            let handled = host.with_frames(|frames, dom| {
                frames.request_storage_access(dom, &doc, promise, has_user_activation)
            });
            if handled {
                Ok(PendingUndefined::Pending(promise))
            } else if standalone_same_site {
                Ok(PendingUndefined::Resolved)
            } else {
                Err(not_allowed_error("Storage access denied."))
            }
        }
    }
}

/// Applies `RendererMsg::StorageAccessResult` from the browser on `frame`
/// inside local root `root`.
pub fn handle_browser_storage_access_result<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    request_id: u64,
    frame: LocalFrameToken,
    granted: bool,
    consume_activation: bool,
) {
    let Some(pending) = host.with_frames(|frames, dom| {
        frames.take_pending_storage_access(dom, root, frame, request_id)
    }) else {
        return;
    };
    if consume_activation {
        host.mutate(|cx| {
            let doc = pending.document.get(cx.gc);
            if crate::history::is_fully_active(cx, doc) {
                crate::frame::consume_activation(cx, doc);
            }
        });
    }
    match pending.kind {
        StorageAccessRequestKind::Has => {
            host.resolve_promise_bool(pending.promise, granted);
        }
        StorageAccessRequestKind::Request => {
            if granted {
                host.settle_promises(&[pending.promise], None);
            } else {
                host.settle_promises(
                    &[pending.promise],
                    Some(not_allowed_error("Storage access denied.")),
                );
            }
        }
    }
}

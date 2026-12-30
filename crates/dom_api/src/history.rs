//! A window's `History` (https://html.spec.whatwg.org/#the-history-interface;
//! Blink's `History`), the navigations within a document, and their events,
//! the session
//! history is the browser's (the host gives where it is,
//! `dom::SessionHistory`); `pushState` and `replaceState` change the
//! document's URL and its history's state at once and tell the host; a
//! navigation to a fragment of the document does as HTML's "navigate to a
//! fragment" (its URL, its target element, a `null` state, `popstate` as
//! the call ends, `hashchange` in a task), any other the host does
//! (`FrameNavigation`, `Cx::request_navigation`).

use dom::{
    DomString, Event, EventFlags, FrameNavigation, History, NodeRef, NodeRoot, QualifiedName,
    TargetRoot, Window, names,
};
use elise::{Gc, Persistent};
use url::Url;

use crate::declare::TypeDesc;
use crate::interfaces::{HashChangeEventInit, PopStateEventInit};
use crate::typed::{ArgType, DomStr, Front, FrontTypes, OpFront, RetType, ScriptHost};
use crate::{ApiCx, ApiError, DomException, ExceptionName, dispatch};

const _: () =
    assert!(dom::MAX_SESSION_HISTORY_ENTRIES as usize == protocol::MAX_SESSION_HISTORY_ENTRIES);

/// Whether `document` is fully active: its window's, in its browsing
/// context still.
pub(crate) fn is_fully_active<'gc>(cx: &ApiCx<'_, 'gc>, document: NodeRef<'gc>) -> bool {
    cx.window_of(document).is_some() && !cx.is_discarded(document)
}

/// `document`'s URL, parsed: none without one (or with one that doesn't
/// parse).
pub(crate) fn document_url<'gc>(cx: &ApiCx<'_, 'gc>, document: NodeRef<'gc>) -> Option<Url> {
    cx.parsed_document_url(document)
}

fn without_fragment(url: &Url) -> Url {
    let mut url = url.clone();
    url.set_fragment(None);
    url
}

/// Whether `initiator` may navigate `document`'s frame to `url` (Blink's
/// `LocalFrame::CanNavigate`, as HTML's navigate checks a `javascript:`
/// URL): a `javascript:` URL's script runs in `document`, so only its own
/// origin may ask for one. A realm with no document (a worker's) may not.
pub(crate) fn may_navigate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    url: &Url,
    initiator: dom::NavigationInitiator<'gc>,
) -> bool {
    let initiator = initiator_document(cx, initiator);
    if url.scheme() == "javascript"
        && !initiator
            .is_some_and(|initiator| crate::frame::same_origin_domain(cx, initiator, document))
    {
        return false;
    }
    // A sandboxed initiator's frame navigates its own and those below it,
    // and the top-level one as its flags say.
    initiator
        .is_none_or(|initiator| crate::frame::sandbox_allows_navigation(cx, initiator, document))
}

/// The document `initiator` is or whose realm it is, if any (a worker's
/// has none).
fn initiator_document<'gc>(
    cx: &ApiCx<'_, 'gc>,
    initiator: dom::NavigationInitiator<'gc>,
) -> Option<NodeRef<'gc>> {
    match initiator {
        dom::NavigationInitiator::Document(initiator) => Some(initiator),
        // The DOM gives a realm's document by its number.
        dom::NavigationInitiator::Context(context) => cx
            .context_document_id(context)
            .and_then(|id| cx.node_by_id(id)),
    }
}

/// Whether `initiator`'s policies let it navigate `document`'s frame (or
/// a new one, for no `document`) to `url`, a `javascript:` URL, as the
/// navigation starts (Blink's `FrameLoader::AllowRequestForThisFrame`'s
/// `AllowInlineJavascriptUrl`): the URL percent-decoded, its violation
/// at the frame's owner if it is in `initiator`. The document navigated
/// asks its own as it runs it (`run_javascript_urls`).
pub(crate) fn initiator_allows_javascript_url<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    initiator: NodeRef<'gc>,
    document: Option<NodeRef<'gc>>,
    url: &Url,
) -> bool {
    if !cx.has_content_security_policies(initiator) {
        return true;
    }
    let owner = document.and_then(|document| cx.frame_owner(document));
    // At the script that started it, if one did.
    cx.csp_allows_javascript_url(initiator, &percent_decode(url.as_str()), owner, true)
}

/// HTML's navigate of `document`'s frame to `url` (absolute already), its
/// entry replacing the current one if `replace` (or if `url` is the
/// document's URL, or the document is the initial `about:blank`, as HTML's
/// navigate makes it). To a fragment of the
/// document: navigated now (its URL, its history's state `null`;
/// `hashchange` queued if the fragment changed; `popstate` as the call ends,
/// then the scroll there: `update_navigations`); else the host navigates, as
/// `initiator` asked.
/// Nothing if `initiator` may not (`may_navigate`): a link's does nothing,
/// as Blink finds no frame for it (`location` has thrown before).
pub(crate) fn navigate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    url: Url,
    replace: bool,
    initiator: dom::NavigationInitiator<'gc>,
) {
    navigate_with_referrer(
        cx,
        document,
        url,
        replace,
        initiator,
        dom::ReferrerPolicy::Default,
        false,
        false,
    );
}

/// [`navigate`] carrying an explicit element-level referrer policy and
/// `noreferrer` flag (for hyperlink activation), and whether a `GET` form
/// submitted it (`form_submission`: the host's to ask of `form-action`).
#[expect(
    clippy::too_many_arguments,
    reason = "HTML's navigate's inputs, a form's among them"
)]
pub(crate) fn navigate_with_referrer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    url: Url,
    replace: bool,
    initiator: dom::NavigationInitiator<'gc>,
    referrer_policy: dom::ReferrerPolicy,
    noreferrer: bool,
    form_submission: bool,
) {
    // HTML's: a document unloading navigates nowhere (its unload counter;
    // Blink's `FrameNavigationDisabler` as its frame detaches).
    if !may_navigate(cx, document, &url, initiator) || cx.unloading(document) {
        return;
    }
    let current = document_url(cx, document);
    let replace = replace || current.as_ref() == Some(&url) || cx.is_initial_about_blank(document);
    if let Some(current) = current
        && url.fragment().is_some()
        && without_fragment(&url) == without_fragment(&current)
    {
        cx.set_document_url(document, url.as_str());
        if let Some(window) = cx.window_of(document) {
            cx.set_window_history_state(window, None);
            if current.fragment() != url.fragment() {
                cx.queue_hash_change(window, current.as_str().into(), url.as_str().into());
            }
        }
        if !replace && let Some(page) = cx.document_page(document) {
            cx.push_page_session_history_entry(page);
        }
        cx.request_navigation(
            document,
            FrameNavigation::SameDocument {
                url: url.into(),
                replace,
                state: None,
                pop_state: true,
            },
        );
        return;
    }
    // A `javascript:` URL runs in a task of the document's (Blink's
    // `Document::ProcessJavaScriptUrl`), not the host's navigation, if
    // the initiator's policies let it; any other cancels those not run yet
    // (Blink's `Document::Abort`).
    if url.scheme() == "javascript" {
        if initiator_document(cx, initiator).is_none_or(|initiator| {
            initiator_allows_javascript_url(cx, initiator, Some(document), &url)
        }) {
            cx.queue_javascript_url(document, url.as_str());
        }
        return;
    }
    cx.cancel_javascript_urls(document);
    cx.request_navigation_with_referrer(
        document,
        initiator,
        FrameNavigation::To {
            url: url.into(),
            replace,
            form_submission,
        },
        referrer_policy,
        noreferrer,
    );
}

/// `document`'s `javascript:` URLs run, in order, each the rest of the URL
/// percent-decoded run as a classic script of the document, its base URL
/// the document's (HTML's "evaluate a javascript: URL"; Blink's
/// `Document::ExecuteJavaScriptUrls`), till one takes its frame away, or
/// none where scripting is disabled; one the document's own policies
/// refuse doesn't run (Blink's `CheckAndGetJavascriptUrl`). Its
/// load waited for none of them (what would unblock it checks it itself),
/// so none is checked here. A result that is a string doesn't replace it.
pub(crate) fn run_javascript_urls<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    for url in host.mutate(|cx| cx.take_javascript_urls(document.get(cx.gc))) {
        // Not where scripting is disabled (HTML's "evaluate a javascript:
        // URL": a document sandboxed without `allow-scripts` runs none).
        let Some((document_url, base_url)) = host.read(|cx| {
            let document = document.get(cx.gc);
            let disabled = crate::frame::scripting_disabled(cx, document);
            if disabled {
                crate::frame::note_blocked_script(cx, document);
            }
            (!disabled).then(|| {
                (
                    cx.document_url(document)
                        .map(|url| url.to_string())
                        .unwrap_or_default(),
                    cx.document_base_url(document).map(String::from),
                )
            })
        }) else {
            break;
        };
        if !host.mutate(|cx| {
            let document = document.get(cx.gc);
            !cx.has_content_security_policies(document)
                || cx.csp_allows_javascript_url(document, &percent_decode(&url), None, false)
        }) {
            continue;
        }
        let source = percent_decode(url.strip_prefix("javascript:").unwrap_or_default());
        host.run_classic_script(
            document,
            &crate::ClassicScript {
                source: &source,
                url: &document_url,
                base_url: base_url.as_deref(),
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
    }
}

/// HTML's "scroll to the fragment" of `document` at `url`: its target
/// element set (`update_target_element`), and what comes into view, the
/// element, or with none the document (its top) for an empty fragment or
/// `top` (ASCII case-insensitively); none for another.
pub fn fragment_target<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    url: &Url,
) -> Option<dom::NodeId> {
    update_target_element(cx, document, url);
    let top = url
        .fragment()
        .is_some_and(|fragment| fragment.is_empty() || fragment.eq_ignore_ascii_case("top"));
    match cx.target_element(document) {
        Some(element) => Some(cx.node_id(element)),
        None if top => Some(cx.node_id(document)),
        None => None,
    }
}

/// HTML's "scroll to the fragment" of `document` at `url`, but the scroll:
/// its target element set, what hides that opened (the events of which may
/// move it, or take it away), and what is to be scrolled to given, if anything
/// (`fragment_target`).
pub(crate) fn reveal_fragment_target<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    url: &Url,
) -> Option<dom::NodeId> {
    let (target, element) = host.mutate(|cx| {
        let document = document.get(cx.gc);
        let target = fragment_target(cx, document, url)?;
        let element = cx.target_element(document).map(|element| cx.root(element));
        Some((target, element))
    })?;
    if let Some(element) = element {
        crate::reveal::reveal_ancestors(host, &element);
    }
    Some(target)
}

/// `document`, navigated to a fragment of its own at `url`, scrolled there
/// once laid out: what the script reads next is where it is, as in Chrome,
/// which scrolls as it commits it (`FrameLoader::
/// ProcessScrollForSameDocumentNavigation`).
pub(crate) fn scroll_to_fragment<H: ScriptHost>(host: &mut H, document: &NodeRoot, url: &Url) {
    let Some(target) = reveal_fragment_target(host, document, url) else {
        return;
    };
    host.mutate(|cx| {
        let document = document.get(cx.gc);
        let id = cx.node_id(document);
        cx.lend_layout(document, |layout| layout.scroll_to_fragment(id, target));
    });
}

/// `document`, just parsed, scrolled to its URL's fragment once laid out
/// (Blink's `FrameLoader::FinishedParsing`); if its history entry's scroll
/// position is restored instead, or script does that itself, its target
/// element is only set. Nothing for one no frame shows.
pub(crate) fn scroll_to_loaded_fragment<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let Some((url, scrolls)) = host.mutate(|cx| {
        let document = document.get(cx.gc);
        if cx.window_of(document).is_none() || cx.is_discarded(document) {
            return None;
        }
        let url = cx.parsed_document_url(document)?;
        let id = cx.node_id(document);
        let scrolls = cx.lend_layout(document, |layout| layout.should_scroll_to_fragment(id));
        Some((url, scrolls == Some(true)))
    }) else {
        return;
    };
    if scrolls {
        scroll_to_fragment(host, document, &url);
    } else {
        host.mutate(|cx| update_target_element(cx, document.get(cx.gc), &url));
    }
}

/// `document`'s target element for `url`'s fragment (HTML's; `:target`),
/// as scrolling to the fragment sets it: the element it indicates, or none
/// (no fragment, the top, nothing of that name).
pub fn update_target_element<'gc>(cx: &dom::Cx<'_, 'gc>, document: NodeRef<'gc>, url: &Url) {
    let target = url
        .fragment()
        .and_then(|fragment| indicated_element(cx, document, fragment));
    cx.set_target_element(document, target);
}

/// The element `fragment` indicates in `document` (HTML's "find a
/// potential indicated element"): the first with that `id` in tree order,
/// else the first `<a>` with that `name`; the fragment as it is, then
/// percent-decoded.
pub fn indicated_element<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    fragment: &str,
) -> Option<NodeRef<'gc>> {
    if fragment.is_empty() {
        return None;
    }
    let decoded = percent_decode(fragment);
    [fragment, decoded.as_str()].into_iter().find_map(|name| {
        cx.element_by_id(document, name).or_else(|| {
            let mut node = cx.first_child(document);
            while let Some(at) = node {
                if cx.qualified_name(at) == Some(QualifiedName::html(names::local::A))
                    && cx
                        .get_attribute(at, "name")
                        .is_some_and(|value| value.to_str() == name)
                {
                    return Some(at);
                }
                node = cx.following_within(at, document);
            }
            None
        })
    })
}

/// `%XX` sequences decoded, then read as UTF-8 (lossily).
fn percent_decode(text: &str) -> String {
    let mut rest = text.as_bytes();
    let mut out = Vec::with_capacity(rest.len());
    while let Some((&first, after)) = rest.split_first() {
        let decoded = (first == b'%')
            .then(|| after.split_first_chunk::<2>())
            .flatten()
            .and_then(|(hex, after)| {
                let hex = std::str::from_utf8(hex).ok()?;
                Some((u8::from_str_radix(hex, 16).ok()?, after))
            });
        match decoded {
            Some((byte, after)) => {
                out.push(byte);
                rest = after;
            }
            None => {
                out.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// --- `History`

/// The history's document if it is fully active; a `SecurityError`
/// otherwise, as most of its members throw.
fn fully_active_document<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, History>,
) -> Result<NodeRef<'gc>, ApiError> {
    let document = cx.window_document(cx.history_window(this));
    if is_fully_active(cx, document) {
        Ok(document)
    } else {
        Err(ApiError::Dom(DomException {
            name: ExceptionName::Security,
            message: "the history's document isn't fully active".into(),
        }))
    }
}

/// `window.history`: the same object each time.
pub(crate) fn window_history<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, History>, ApiError> {
    Ok(cx.window_history(this))
}

/// `length`: the session history's, as the host gave it.
pub(crate) fn length<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, History>) -> Result<u32, ApiError> {
    let document = fully_active_document(cx, this)?;
    Ok(cx.document_session_history(document).length)
}

/// `scrollRestoration`.
pub(crate) fn scroll_restoration<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, History>,
) -> Result<DomStr<'gc>, ApiError> {
    fully_active_document(cx, this)?;
    let manual = cx.history_manual_scroll_restoration(this);
    Ok(DomStr::fresh(if manual { "manual" } else { "auto" }))
}

/// Setting `scrollRestoration` (an enumeration: another value ignored):
/// the current entry's mode, which the host keeps.
pub(crate) fn set_scroll_restoration<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, History>,
    value: &str,
) -> Result<(), ApiError> {
    let document = fully_active_document(cx, this)?;
    let manual = match value {
        "manual" => true,
        "auto" => false,
        _ => return Ok(()),
    };
    cx.set_history_manual_scroll_restoration(this, manual);
    let document_id = cx.node_id(document);
    cx.lend_layout(document, |layout| {
        layout.set_manual_scroll_restoration(document_id, manual);
    });
    cx.request_navigation(document, FrameNavigation::ScrollRestoration { manual });
    Ok(())
}

/// `history.state` as a result (`Front::finish_history_state`): the
/// current state's deserialization, made at the first ask and the same
/// object after.
pub struct HistoryState;

impl RetType for HistoryState {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Gc<'gc, History>;
    crate::typed::no_prepared!();
    type Pending<F: crate::typed::FrontTypes> = elise::Persistent<History>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        history: Gc<'gc, History>,
    ) -> elise::Persistent<History> {
        elise::Persistent::new(cx.gc, history)
    }

    #[inline(always)]
    fn finish<F: crate::typed::Front>(front: &mut F, history: elise::Persistent<History>) {
        front.finish_history_state(history);
    }
}

/// `state`.
pub(crate) fn state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, History>,
) -> Result<Gc<'gc, History>, ApiError> {
    fully_active_document(cx, this)?;
    Ok(this)
}

/// `go(delta)`: 0 reloads; else the session history traverses, if the
/// entry `delta` away is in it as the host gave it.
pub(crate) fn go<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, History>,
    delta: i32,
) -> Result<(), ApiError> {
    let document = fully_active_document(cx, this)?;
    if delta == 0 {
        cx.request_navigation(document, FrameNavigation::Reload);
        return Ok(());
    }
    let session = cx.document_session_history(document);
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a u32 and an i32 add up within an i64"
    )]
    let target = i64::from(session.index) + i64::from(delta);
    if (0..i64::from(session.length)).contains(&target) {
        cx.request_navigation(document, FrameNavigation::GoToOffset(delta));
    }
    Ok(())
}

pub(crate) fn back<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, History>) -> Result<(), ApiError> {
    go(cx, this, -1)
}

pub(crate) fn forward<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, History>) -> Result<(), ApiError> {
    go(cx, this, 1)
}

/// A state argument, serialized for storage before the operation (HTML's
/// `StructuredSerializeForStorage`, `Front::serialized_state_arg`): a
/// `DataCloneError` for what doesn't serialize.
pub struct SerializedState;

impl ArgType for SerializedState {
    const DESC: TypeDesc = TypeDesc::Any;
    type Taken<T: FrontTypes> = dom::StoredSerializedValue;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a dom::StoredSerializedValue;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<dom::StoredSerializedValue> {
        front.serialized_state_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a dom::StoredSerializedValue,
        _: usize,
    ) -> Result<&'a dom::StoredSerializedValue, ApiError> {
        Ok(taken)
    }
}

/// `pushState(data, unused, url)`.
pub(crate) fn push_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, History>,
    data: &dom::StoredSerializedValue,
    _unused: &str,
    url: Option<&str>,
) -> Result<(), ApiError> {
    push_or_replace(cx, this, data, url, false)
}

/// `replaceState(data, unused, url)`.
pub(crate) fn replace_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, History>,
    data: &dom::StoredSerializedValue,
    _unused: &str,
    url: Option<&str>,
) -> Result<(), ApiError> {
    push_or_replace(cx, this, data, url, true)
}

/// HTML's shared history push/replace state steps (`data` serialized
/// already, as Blink's `History::pushState` does first), then its URL and
/// history update steps: the document's URL is `url` (resolved against
/// the document's), its history's state `data`, and the host told; the
/// initial `about:blank`'s entry replaced, not pushed. No scrolling, no
/// events.
fn push_or_replace<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, History>,
    data: &dom::StoredSerializedValue,
    url: Option<&str>,
    replace: bool,
) -> Result<(), ApiError> {
    let document = fully_active_document(cx, this)?;
    if data.bytes.len() > protocol::MAX_HISTORY_STATE_BYTES {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::DataClone,
            message: "history state serialized size exceeds the 16 MiB limit".into(),
        }));
    }
    if data.blobs.len() > protocol::MAX_HISTORY_STATE_BLOBS {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::DataClone,
            message: "history state references too many Blob/File entries".into(),
        }));
    }
    let current = document_url(cx, document)
        .unwrap_or_else(|| Url::parse("about:blank").expect("about:blank parses"));
    let security = |message: String| {
        ApiError::Dom(DomException {
            name: ExceptionName::Security,
            message,
        })
    };
    // `null` and the empty string both keep the document's URL; another
    // is parsed against its base URL.
    let base = cx
        .document_base_url(document)
        .unwrap_or_else(|| current.clone());
    let new_url = match url.filter(|url| !url.is_empty()) {
        None => current.clone(),
        Some(url) => match base.join(url) {
            Ok(parsed) if can_have_url_rewritten(&current, &parsed) => parsed,
            Ok(_) => {
                return Err(security(format!(
                    "a history state object with URL '{url}' cannot be created in a document with URL '{current}'"
                )));
            }
            Err(_) => return Err(security(format!("'{url}' is not a valid URL"))),
        },
    };
    match cx.record_history_state_update(this) {
        dom::HistoryRateLimitDecision::Allow => {}
        dom::HistoryRateLimitDecision::BlockAndWarn => {
            cx.add_console_note_at_script(dom::ConsoleNote {
                document: Some(cx.node_id(document)),
                source: dom::ConsoleSource::Other,
                level: dom::ConsoleLevel::Warning,
                text: "Throttling history state changes to prevent the browser from hanging."
                    .to_owned(),
                url: current.as_str().to_owned(),
                line: None,
            });
            return Ok(());
        }
        dom::HistoryRateLimitDecision::BlockSilent => return Ok(()),
    }
    cx.set_document_url(document, new_url.as_str());
    cx.set_history_state(this, Some(data.clone()));
    let replace = replace || cx.is_initial_about_blank(document);
    if !replace && let Some(page) = cx.document_page(document) {
        cx.push_page_session_history_entry(page);
    }
    cx.request_navigation(
        document,
        FrameNavigation::SameDocument {
            url: new_url.into(),
            replace,
            state: Some(data.clone()),
            pop_state: false,
        },
    );
    Ok(())
}

/// HTML's "can have its URL rewritten": a document at `document` may take
/// `target` as its URL without loading it (Blink's
/// `CanChangeToUrlForHistoryApi`).
pub fn can_have_url_rewritten(document: &Url, target: &Url) -> bool {
    if document.scheme() != target.scheme()
        || document.username() != target.username()
        || document.password() != target.password()
        || document.host() != target.host()
        || document.port() != target.port()
    {
        return false;
    }
    if matches!(target.scheme(), "http" | "https") {
        return true;
    }
    if target.scheme() == "file" {
        return document.path() == target.path();
    }
    document.path() == target.path() && document.query() == target.query()
}

// --- Events

/// `new PopStateEvent(type, init)`.
pub(crate) fn construct_pop_state_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &PopStateEventInit<O::Any>,
) -> Result<Gc<'gc, Event>, ApiError> {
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
    cx.set_pop_state_event_data(event, init.hasUAVisualTransition);
    if let Some(state) = init.state {
        let (edge, _) = cx.pop_state_event_data(event).expect("just made one");
        op.store_any(cx, edge, state);
    }
    Ok(event)
}

pub(crate) fn pop_state_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<&'gc elise::JsEdge, ApiError> {
    Ok(cx
        .pop_state_event_data(this)
        .expect("the front end's checks: a PopStateEvent")
        .0)
}

pub(crate) fn has_ua_visual_transition<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<bool, ApiError> {
    Ok(cx
        .pop_state_event_data(this)
        .expect("the front end's checks: a PopStateEvent")
        .1)
}

/// `new HashChangeEvent(type, init)`.
pub(crate) fn construct_hash_change_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &HashChangeEventInit,
) -> Result<Gc<'gc, Event>, ApiError> {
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
    cx.set_hash_change_event_data(
        event,
        DomString::new(&init.oldURL),
        DomString::new(&init.newURL),
    );
    Ok(event)
}

pub(crate) fn hash_change_old_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<DomStr<'gc>, ApiError> {
    let (old, _) = cx
        .hash_change_event_data(this)
        .expect("the front end's checks: a HashChangeEvent");
    Ok(DomStr::Owned(old.clone()))
}

pub(crate) fn hash_change_new_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<DomStr<'gc>, ApiError> {
    let (_, new) = cx
        .hash_change_event_data(this)
        .expect("the front end's checks: a HashChangeEvent");
    Ok(DomStr::Owned(new.clone()))
}

/// `popstate` at `window` now (trusted, not bubbling, not cancelable), its
/// state the history's (the same object as `history.state`).
pub fn fire_pop_state<H: ScriptHost>(host: &mut H, window: &Persistent<Window>) {
    let (event, history) = host.mutate(|cx| {
        let window = window.get(cx.gc);
        let event = cx.create_event(
            names::event::POPSTATE,
            EventFlags {
                trusted: true,
                ..EventFlags::default()
            },
            Some(cx.window_context(window)),
        );
        cx.set_pop_state_event_data(event, false);
        let history = cx.window_history(window);
        (
            Persistent::new(cx.gc, event),
            Persistent::new(cx.gc, history),
        )
    });
    host.copy_history_state(&event, &history);
    dispatch(host, &TargetRoot::Window(window.clone()), &event);
}

/// A queued `hashchange`'s task: fired at `document`'s window (trusted, not
/// bubbling, not cancelable).
pub(crate) fn run_hash_change<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    old_url: DomString,
    new_url: DomString,
) {
    let Some((window, event)) = host.mutate(|cx| {
        let window = cx.window_of(document.get(cx.gc))?;
        let event = cx.create_event(
            names::event::HASHCHANGE,
            EventFlags {
                trusted: true,
                ..EventFlags::default()
            },
            Some(cx.window_context(window)),
        );
        cx.set_hash_change_event_data(event, old_url, new_url);
        Some((
            Persistent::new(cx.gc, window),
            Persistent::new(cx.gc, event),
        ))
    }) else {
        return;
    };
    dispatch(host, &TargetRoot::Window(window), &event);
}

// --- The host's

/// What a navigation script asked for comes to, once the call is over: a
/// fragment's `popstate` fires, then the host is told (`ScriptHost::
/// navigate`), then a fragment is scrolled to.
pub(crate) fn update_navigations<H: ScriptHost>(host: &mut H) {
    // Those of frames of other processes: the host's to send on.
    for request in host.mutate(|cx| cx.take_remote_navigation_requests()) {
        let initiator = host.read(|cx| cx.node_by_id(request.initiator).map(|node| cx.root(node)));
        if let Some(initiator) = initiator {
            host.navigate_remote(
                request.target,
                &initiator,
                &request.url,
                request.replace,
                request.referrer_policy,
            );
        }
    }
    for request in host.mutate(|cx| cx.take_remote_window_requests()) {
        let initiator = host.read(|cx| cx.node_by_id(request.initiator).map(|node| cx.root(node)));
        if let Some(initiator) = initiator {
            host.ask_remote_window(request.target, &initiator, request.ask);
        }
    }
    for request in host.mutate(|cx| cx.take_navigation_requests()) {
        let Some((document, initiator, window)) = host.read(|cx| {
            let document = cx.node_by_id(request.document)?;
            let initiator = cx.node_by_id(request.initiator)?;
            let window = cx
                .window_of(document)
                .map(|window| Persistent::new(cx.gc, window));
            Some((cx.root(document), cx.root(initiator), window))
        }) else {
            continue;
        };
        if let (
            FrameNavigation::SameDocument {
                pop_state: true, ..
            },
            Some(window),
        ) = (&request.navigation, &window)
        {
            fire_pop_state(host, window);
        }
        let same_document = matches!(request.navigation, FrameNavigation::SameDocument { .. });
        let fragment_url = match &request.navigation {
            FrameNavigation::SameDocument {
                url,
                pop_state: true,
                ..
            } => Url::parse(url).ok(),
            _ => None,
        };
        let leaves = match &request.navigation {
            FrameNavigation::To { url, .. } | FrameNavigation::Post { url, .. } => {
                crate::document_loader::loads_a_document(url)
            }
            FrameNavigation::Reload => true,
            _ => false,
        };
        if matches!(request.navigation, FrameNavigation::Close) {
            flush_forwarded_window_messages(host, &document);
        }
        let sent = host.with_frames(|frames, dom| {
            frames.navigate_with_referrer(
                dom,
                &document,
                &initiator,
                request.navigation,
                request.referrer_policy,
                request.noreferrer,
                request.scroll_offset,
            )
        });
        // On its way to another document, the one it leaves is aborted
        // before the script that asked goes on (Blink's
        // `FrameLoader::WillStartNavigation`).
        if sent && leaves {
            crate::document_loader::abort_for_navigation(host, &document);
        }
        if let Some(url) = fragment_url {
            scroll_to_fragment(host, &document, &url);
        }
        // Within its document: what changed (its URL, a fragment scrolled
        // to) is drawn at the next frame.
        if same_document {
            host.read(|cx| {
                cx.lend_layout(document.get(cx.gc), |layout| layout.schedule_frame());
            });
        }
    }
}

/// Forwards any queued cross-process `window.postMessage`s from `document` and
/// its same-process descendant documents before `FrameNavigation::Close` sends
/// `RequestClose`, so `window.opener.postMessage(...); window.close()` delivers
/// `RouteMessageEvent` ahead of tab teardown without running script.
fn flush_forwarded_window_messages<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let pending: Vec<crate::typed::RemoteWindowMessage> = host.mutate(|cx| {
        let mut out = Vec::new();
        for doc in crate::frame::documents_in_tree_order(cx, document.get(cx.gc)) {
            let Some(window) = cx.window_of(doc) else {
                continue;
            };
            let context = cx.window_context(window);
            for msg in cx.take_forwarded_window_messages(context) {
                let source = msg
                    .source
                    .filter(|&src| !cx.is_discarded(cx.window_document(src)))
                    .map(|src| Persistent::new(cx.gc, src));
                out.push(crate::typed::RemoteWindowMessage {
                    source,
                    target: Persistent::new(cx.gc, msg.target),
                    origin: msg.origin.to_string(),
                    target_origin: msg.target_origin,
                    payload: msg.payload,
                });
            }
        }
        out
    });
    for message in pending {
        host.forward_window_message(message);
    }
}

/// The host's traversal to another entry of `document` (HTML's "update
/// document for history step application"; Blink's
/// `CommitSameDocumentNavigation` of a history navigation): its URL is
/// `url`, its history's state `state`, mode `manual`, and persisted viewport
/// scroll offset `scroll_offset`, its target element the fragment's;
/// `committed` is called, then `popstate` fires (Blink tells the browser of
/// the commit, `DidFinishSameDocumentNavigation`, before it dispatches
/// `popstate`: what its handlers ask of the browser comes after); scroll
/// position is restored immediately after `popstate` (reading the latest
/// `scrollRestoration` mode) before the queued `hashchange` task runs. Whether
/// the document has a window.
pub fn traverse_within_document<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    url: &str,
    state: Option<dom::StoredSerializedValue>,
    manual: bool,
    scroll_offset: Option<gfx::PointF>,
    committed: &mut dyn FnMut(),
) -> bool {
    let Ok(new_url) = Url::parse(url) else {
        return false;
    };
    let window = host.mutate(|cx| {
        let document = document.get(cx.gc);
        let window = cx.window_of(document)?;
        let old_url = document_url(cx, document);
        cx.set_document_url(document, new_url.as_str());
        let history = cx.window_history(window);
        cx.set_history_state(history, state);
        cx.set_history_manual_scroll_restoration(history, manual);
        update_target_element(cx, document, &new_url);
        if let Some(old_url) = old_url
            && old_url.fragment() != new_url.fragment()
        {
            cx.queue_hash_change(window, old_url.as_str().into(), new_url.as_str().into());
        }
        Some(Persistent::new(cx.gc, window))
    });
    let Some(window) = window else {
        return false;
    };
    committed();
    fire_pop_state(host, &window);
    // Restore the persisted scroll offset (or fragment if none was saved)
    // synchronously after `popstate` and before the queued `hashchange` task,
    // respecting any `history.scrollRestoration` change made inside `popstate`.
    let fragment_url = host.mutate(|cx| {
        let document = document.get(cx.gc);
        let current_manual = cx
            .window_of(document)
            .is_some_and(|w| cx.window_manual_scroll_restoration(w));
        if current_manual {
            return None;
        }
        if let Some(offset) = scroll_offset {
            let id = cx.node_id(document);
            cx.with_layout(document, |layout| {
                layout.restore_scroll_offset(id, offset);
            });
            return None;
        }
        new_url.fragment()?;
        document_url(cx, document)
    });
    let target = fragment_url.and_then(|url| reveal_fragment_target(host, document, &url));
    host.mutate(|cx| {
        let document = document.get(cx.gc);
        if let Some(target) = target {
            let id = cx.node_id(document);
            cx.with_layout(document, |layout| {
                layout.scroll_to_fragment_now(id, target);
            });
        }
        cx.lend_layout(document, |layout| layout.schedule_frame());
    });
    true
}

/// A new document's entry's history state (`state`) and scroll
/// restoration mode (`manual`), as the host gives them at its commit
/// (HTML's "restore the history object state").
pub fn restore_history<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    state: Option<dom::StoredSerializedValue>,
    manual: bool,
) {
    host.mutate(|cx| {
        let Some(window) = cx.window_of(document.get(cx.gc)) else {
            return;
        };
        if state.is_none() && !manual {
            cx.set_window_history_state(window, None);
            return;
        }
        let history = cx.window_history(window);
        cx.set_history_state(history, state);
        cx.set_history_manual_scroll_restoration(history, manual);
    });
}

#[cfg(test)]
mod tests {
    use super::percent_decode;

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("%C3%A9%20x"), "é x");
        assert_eq!(percent_decode("%74op"), "top");
        // What isn't `%` and two hex digits stays as it is.
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }
}

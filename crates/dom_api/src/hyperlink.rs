//! HTML's `HTMLHyperlinkElementUtils`
//! (https://html.spec.whatwg.org/#htmlhyperlinkelementutils), the URL
//! members `<a>` and `<area>` share (Blink's `HTMLAnchorElement` and its
//! `DOMURLUtils`), their own members, and `<base>`'s. The element's URL is its `href` parsed against its node
//! document's base URL at each read (HTML's "set the url"): none without
//! an `href`, or when it doesn't parse. The getters read it with URL
//! Standard's (`url::quirks`); each setter changes a copy and writes it
//! back as the `href` ("update href"), or does nothing without a URL.

use dom::{DomString, Event, FrameNavigation, NodeRef, NodeRoot, QualifiedName, modifiers, names};
use elise::Persistent;
use url::{Url, quirks};

use crate::typed::{DomStr, ScriptHost};
use crate::{ApiCx, ApiError};

/// HTML's "set the url".
fn url<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Option<Url> {
    let href = cx.attribute_value_by_id(this, names::local::HREF)?;
    let href = href.borrow().to_str().into_owned();
    cx.resolve_url(cx.document_of(this), &href)
}

/// A part of the URL; the empty string without one.
fn get<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>, part: fn(&Url) -> &str) -> DomStr<'gc> {
    DomStr::Owned(
        url(cx, this).map_or_else(|| DomString::new(""), |url| DomString::new(part(&url))),
    )
}

/// Changes the URL with `change` and writes it back as the `href` ("update
/// href"), unless there is no URL or `change` says not to (`false`).
fn set<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    change: impl FnOnce(&mut Url) -> bool,
) -> Result<(), ApiError> {
    let Some(mut url) = url(cx, this) else {
        return Ok(());
    };
    if change(&mut url) {
        crate::reflect::set_string::<{ names::local::HREF }>(cx, this, url.as_str())?;
    }
    Ok(())
}

/// `href`: the URL, or the attribute as written if it doesn't parse; the
/// empty string without one. The elements' stringifier too.
pub(crate) fn href<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(match url(cx, this) {
        Some(url) => DomStr::fresh(String::from(url)),
        None => crate::element::reflected(cx, this, names::local::HREF),
    })
}

/// `origin`: the URL's origin, serialized (`null` for an opaque one); the
/// empty string without a URL.
pub(crate) fn origin<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(url(cx, this).map_or_else(
        || DomString::new(""),
        |url| DomString::new(&quirks::origin(&url)),
    )))
}

/// `protocol`: the scheme and `:`; `:` without a URL.
pub(crate) fn protocol<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(url(cx, this).map_or_else(
        || DomString::new(":"),
        |url| DomString::new(quirks::protocol(&url)),
    )))
}

/// Setting `protocol`: URL Standard's scheme state with an override, which
/// doesn't switch between special and other schemes (WPT's URL setter
/// tests are the spec's; Chrome switches).
pub(crate) fn set_protocol<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| {
        let _ = quirks::set_protocol(url, value);
        true
    })
}

pub(crate) fn username<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(get(cx, this, quirks::username))
}

/// Setting `username` (and `password`): nothing for a URL that can't have
/// one (no host, or `file:`).
pub(crate) fn set_username<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| quirks::set_username(url, value).is_ok())
}

pub(crate) fn password<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(get(cx, this, quirks::password))
}

pub(crate) fn set_password<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| quirks::set_password(url, value).is_ok())
}

pub(crate) fn host<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(get(cx, this, quirks::host))
}

/// Setting `host`, `hostname`, `port` and `pathname`: nothing for a URL
/// with an opaque path (`mailto:`).
pub(crate) fn set_host<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| {
        !url.cannot_be_a_base() && {
            let _ = quirks::set_host(url, value);
            true
        }
    })
}

pub(crate) fn hostname<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(get(cx, this, quirks::hostname))
}

pub(crate) fn set_hostname<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| {
        !url.cannot_be_a_base() && {
            let _ = quirks::set_hostname(url, value);
            true
        }
    })
}

pub(crate) fn port<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(get(cx, this, quirks::port))
}

/// Setting `port`: the empty string removes it.
pub(crate) fn set_port<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| {
        !url.cannot_be_a_base() && quirks::set_port(url, value).is_ok()
    })
}

pub(crate) fn pathname<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(get(cx, this, quirks::pathname))
}

pub(crate) fn set_pathname<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| {
        !url.cannot_be_a_base() && {
            quirks::set_pathname(url, value);
            true
        }
    })
}

pub(crate) fn search<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(get(cx, this, quirks::search))
}

/// Setting `search` (and `hash`): its leading `?` (`#`) dropped; the empty
/// string removes it.
pub(crate) fn set_search<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| {
        quirks::set_search(url, value);
        true
    })
}

pub(crate) fn hash<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(get(cx, this, quirks::hash))
}

pub(crate) fn set_hash<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    set(cx, this, |url| {
        quirks::set_hash(url, value);
        true
    })
}

/// `<a>`'s `text`: its descendant text content, as `textContent`.
pub(crate) fn text<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(
        cx.text_content(this).unwrap_or_else(|| DomString::new("")),
    ))
}

/// Setting `text` is "string replace all": as `textContent`.
pub(crate) fn set_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    cx.set_text_content(this, value);
    Ok(())
}

/// `<base>`'s `href`: its `href` (the empty string without one) parsed
/// against the document's fallback base URL (not its base URL, which it
/// may make), or as written if that fails.
pub(crate) fn base_href<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let value = cx
        .attribute_value_by_id(this, names::local::HREF)
        .map(|value| value.borrow().to_str().into_owned())
        .unwrap_or_default();
    let resolved = cx
        .fallback_base_url(cx.document_of(this))
        .and_then(|fallback| fallback.join(&value).ok());
    Ok(DomStr::fresh(resolved.map_or(value, String::from)))
}

// --- Following hyperlinks

/// Whether `node` is a hyperlink with an activation behavior: an `<a>` or
/// an `<area>` with an `href`, or SVG's `<a>` with one (`link_href`).
pub(crate) fn is_hyperlink<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    link_href(cx, node).is_some()
}

/// A hyperlink's `href`: an HTML `<a>`'s or `<area>`'s, or an SVG `<a>`'s,
/// or SVG 1.1's `xlink:href` without one (Blink's `SVGAElement`, which
/// follows its link as `HTMLAnchorElement` does).
fn link_href<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<dom::StrRef<'gc>> {
    let name = cx.qualified_name(node)?;
    if name == QualifiedName::html(names::local::A)
        || name == QualifiedName::html(names::local::AREA)
    {
        return cx.attribute_value_by_id(node, names::local::HREF);
    }
    if name != QualifiedName::svg(names::local::A) {
        return None;
    }
    cx.attribute_value_by_id(node, names::local::HREF)
        .or_else(|| cx.attribute_value_ns(node, Some(XLINK_NAMESPACE), "href"))
}

/// The XLink namespace, of SVG 1.1's `xlink:href`.
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// What a `target` names, from `document`'s frame: a frame of this
/// process, by its document, or one of another process, by its window.
pub(crate) enum Chosen<'gc> {
    Document(NodeRef<'gc>),
    Remote(elise::Gc<'gc, dom::RemoteWindow>),
}

/// `chosen_document`, with the frames of other processes this one mirrors
/// (Blink's `FrameTree::FindFrameForNavigation` walks local and remote
/// frames alike): `_parent` and `_top` of a frame whose parent or top is in
/// another process; and a name no frame of this process has, by the name
/// the browser told of each (its iframe's, or its `window.name`), in tree
/// order from the top. A frame of this process is found before one of
/// another with the same name, wherever each is in the tree. Last, the
/// top-level windows of other pages that are of other processes
/// (`related_remote`, `ScriptHost::related_remote_windows`).
pub(crate) fn chosen<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    target: &str,
    related: &[NodeRef<'gc>],
    related_remote: &[elise::Gc<'gc, dom::RemoteWindow>],
) -> Option<Chosen<'gc>> {
    let window = cx.window_of(document);
    if target.eq_ignore_ascii_case("_parent")
        && cx.frame_owner(document).is_none()
        && let Some(parent) = window.and_then(|window| cx.window_remote_parent(window))
    {
        return Some(Chosen::Remote(parent));
    }
    let top = window.map(|window| crate::frame::top_of(cx, window.into()));
    if target.eq_ignore_ascii_case("_top")
        && let Some(dom::DomWindow::Remote(top)) = top
    {
        return Some(Chosen::Remote(top));
    }
    if let Some(document) = chosen_document(cx, document, target, related) {
        return Some(Chosen::Document(document));
    }
    if target.is_empty() || target.starts_with('_') && is_target_keyword(target) {
        return None;
    }
    let mut stack = vec![top?];
    while let Some(at) = stack.pop() {
        let mut children = match at {
            dom::DomWindow::Local(window) => crate::frame::child_windows(cx, window),
            dom::DomWindow::Remote(remote) => {
                if cx.remote_window_name(remote) == target {
                    return Some(Chosen::Remote(remote));
                }
                cx.remote_window_children(remote)
            }
        };
        children.reverse();
        stack.extend(children);
    }
    // The top-level windows of the other pages whose documents are in
    // other processes, by the name the browser told of each.
    related_remote
        .iter()
        .copied()
        .find(|&remote| {
            !crate::frame::remote_closed(cx, remote) && cx.remote_window_name(remote) == target
        })
        .map(Chosen::Remote)
}

/// Whether `target` is one of HTML's navigable target keywords.
fn is_target_keyword(target: &str) -> bool {
    ["_self", "_parent", "_top", "_blank"]
        .iter()
        .any(|keyword| target.eq_ignore_ascii_case(keyword))
}

/// The frame of `remote`, a window of another process a `target` named,
/// navigates to `url` as `document`'s frame asked, unless it may not (a
/// `javascript:` URL, or `document`'s sandbox: nothing then, as a link to
/// a frame of this process it may not navigate does nothing).
pub(crate) fn navigate_chosen_remote<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    remote: elise::Gc<'gc, dom::RemoteWindow>,
    url: Url,
    replace: bool,
) {
    navigate_chosen_remote_with_referrer(
        cx,
        document,
        remote,
        url,
        replace,
        dom::ReferrerPolicy::Default,
    );
}

pub(crate) fn navigate_chosen_remote_with_referrer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    remote: elise::Gc<'gc, dom::RemoteWindow>,
    url: Url,
    replace: bool,
    referrer_policy: dom::ReferrerPolicy,
) {
    if url.scheme() != "javascript"
        && !cx.remote_window_detached(remote)
        && crate::frame::sandbox_allows_remote_navigation(cx, document, remote)
    {
        cx.request_remote_navigation_with_referrer(
            remote,
            document,
            url.into(),
            replace,
            referrer_policy,
        );
    }
}

/// The frame a hyperlink's `target` names, from `document`'s (HTML's
/// rules for choosing a navigable), its page's or one of `related`'s
/// (the top-level documents of the pages related to it,
/// `ScriptHost::related_top_documents`): none for one that opens a new
/// window (`_blank`, or a name no frame has). `window.open`'s too.
pub(crate) fn chosen_document<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    target: &str,
    related: &[NodeRef<'gc>],
) -> Option<NodeRef<'gc>> {
    let parent =
        |document: NodeRef<'gc>| cx.frame_owner(document).map(|owner| cx.document_of(owner));
    let top = |mut document: NodeRef<'gc>| {
        while let Some(up) = parent(document) {
            document = up;
        }
        document
    };
    if target.is_empty() || target.eq_ignore_ascii_case("_self") {
        return Some(document);
    }
    if target.eq_ignore_ascii_case("_parent") {
        return Some(parent(document).unwrap_or(document));
    }
    if target.eq_ignore_ascii_case("_top") {
        return Some(top(document));
    }
    if target.eq_ignore_ascii_case("_blank") {
        return None;
    }
    // A name: this frame, its descendants, then the page's others in tree
    // order, then the related pages' (Blink's
    // `FrameTree::FindFrameForNavigation`): a child frame by its iframe's
    // `name` or `window.name`, a top-level one by its `window.name`. A closing
    // browsing context (after `window.close()`) is skipped immediately.
    let closing = |at: NodeRef<'gc>| {
        cx.window_of(at)
            .is_some_and(|window| cx.window_closing(window))
    };
    let named = |at: NodeRef<'gc>| match cx.frame_owner(at) {
        Some(owner) => {
            cx.window_of(at)
                .is_some_and(|window| !cx.is_discarded(at) && cx.window_name(window) == target)
                || cx
                    .attribute_value_by_id(owner, names::local::NAME)
                    .is_some_and(|name| name.borrow().to_str() == target)
        }
        None => {
            !closing(at)
                && cx
                    .window_of(at)
                    .is_some_and(|window| !cx.is_discarded(at) && cx.window_name(window) == target)
        }
    };
    let in_tree = |root: NodeRef<'gc>| {
        if closing(root) {
            return None;
        }
        let mut found = None;
        let mut stack = vec![root];
        while let Some(at) = stack.pop() {
            if named(at) {
                found = Some(at);
                break;
            }
            let mut children = cx.child_content_documents(at);
            children.reverse();
            stack.extend(children);
        }
        found
    };
    in_tree(document)
        .or_else(|| in_tree(top(document)))
        .or_else(|| related.iter().find_map(|&other| in_tree(other)))
}

/// HTML's "follow the hyperlink" of `element` (an `<a>` or `<area>`),
/// clicked by `event` (Blink's `HTMLAnchorElement::HandleClick`): its URL
/// against its document's base URL, in the frame its `target` (or its
/// document's `<base>`'s) chooses across this page and related pages; a new
/// tab via `FrameNavigation::NewTab` when the user's keys asked for one
/// (middle button, platform new-tab key, or Shift), or a new window via
/// `frame::open_new_window` (`CreateNewWindow`, respecting `rel=opener` /
/// `noopener` / `noreferrer` and `_blank`'s implicit `noopener`) when the
/// target names no existing frame. Not for a document not fully active, nor
/// for a disconnected `<area>` (HTML's "cannot navigate"; Blink's
/// `HTMLAnchorElementBase::HandleClick` stops a disconnected `<area>`
/// alone); navigated before the document is completely loaded, without
/// the user, it replaces the entry.
pub(crate) fn follow_hyperlink<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    event: &Persistent<Event>,
) {
    let document = host.read(|cx| cx.root(cx.document_of(element.get(cx.gc))));
    let related = host.related_top_documents(&document);
    let related_remote = host.related_remote_windows(&document);
    let new_window = host.mutate(|cx| {
        let element = element.get(cx.gc);
        let document = document.get(cx.gc);
        let anchor = cx.qualified_name(element) == Some(QualifiedName::html(names::local::A));
        if !(anchor || cx.is_connected(element)) || !crate::history::is_fully_active(cx, document) {
            return None;
        }
        let url = link_href(cx, element).and_then(|href| {
            let href = href.borrow().to_str().into_owned();
            cx.resolve_url(document, &href)
        })?;
        let target = cx
            .get_attribute(element, "target")
            .or_else(|| base_target(cx, document))
            .map(|target| target.to_str().trim().to_owned())
            .unwrap_or_default();
        let event = event.get(cx.gc);
        let trusted = cx.event_flags(event).trusted;
        let mouse = cx
            .mouse_event_data(event)
            .map(|data| cx.mouse_event_info(data));
        let new_tab_key = if cfg!(target_os = "macos") {
            modifiers::META
        } else {
            modifiers::CTRL
        };
        let by_keys = mouse.filter(|_| trusted).and_then(|mouse| {
            let shift = mouse.modifiers & modifiers::SHIFT != 0;
            if mouse.button == 1 || mouse.modifiers & new_tab_key != 0 {
                Some(!shift)
            } else {
                shift.then_some(false)
            }
        });
        let related: Vec<_> = related.iter().map(|top| top.get(cx.gc)).collect();
        let related_remote: Vec<_> = related_remote.iter().map(|top| top.get(cx.gc)).collect();
        let noreferrer = link_noreferrer(cx, element);
        let referrer_policy = if noreferrer {
            dom::ReferrerPolicy::NoReferrer
        } else {
            crate::image::element_referrer_policy(cx, element)
        };
        let chosen = chosen(cx, document, &target, &related, &related_remote);
        match (by_keys, chosen) {
            (Some(background), _) => {
                cx.request_navigation_with_referrer(
                    document,
                    dom::NavigationInitiator::Document(document),
                    FrameNavigation::NewTab {
                        url: url.into(),
                        background,
                        new_window: false,
                    },
                    referrer_policy,
                    noreferrer,
                );
                None
            }
            (None, Some(Chosen::Document(chosen))) => {
                let replace = !trusted && !cx.is_completely_loaded(chosen);
                let by = dom::NavigationInitiator::Document(document);
                crate::history::navigate_with_referrer(
                    cx,
                    chosen,
                    url,
                    replace,
                    by,
                    referrer_policy,
                    noreferrer,
                    false,
                );
                None
            }
            (None, Some(Chosen::Remote(remote))) => {
                navigate_chosen_remote_with_referrer(
                    cx,
                    document,
                    remote,
                    url,
                    false,
                    referrer_policy,
                );
                None
            }
            (None, None) => {
                let blank = target.eq_ignore_ascii_case("_blank");
                let noopener = link_noopener(cx, element, blank);
                let name = if blank { String::new() } else { target };
                let user_gesture = cx
                    .window_of(document)
                    .is_some_and(|window| cx.has_transient_activation(window));
                // The link's document asks (Blink's `FrameLoadRequest` of
                // its window): its base URL as it does.
                let base_url = cx.document_base_url(document);
                Some((
                    url,
                    name,
                    user_gesture,
                    noopener,
                    noreferrer,
                    referrer_policy,
                    base_url,
                ))
            }
        }
    });
    if let Some((url, name, user_gesture, noopener, noreferrer, referrer_policy, base_url)) =
        new_window
    {
        let _ = crate::frame::open_new_window(
            host,
            &document,
            Some(url),
            &name,
            user_gesture,
            noopener,
            noreferrer,
            referrer_policy,
            base_url,
            None,
            false,
        );
    }
}

/// Whether `element`'s `rel` attribute currently contains `noreferrer`
/// (ASCII case-insensitive token check; reflects dynamic `rel` mutations).
pub(crate) fn link_noreferrer<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    cx.get_attribute(element, "rel").is_some_and(|rel| {
        rel.to_str()
            .split_ascii_whitespace()
            .any(|token| token.eq_ignore_ascii_case("noreferrer"))
    })
}

/// HTML's "get an element's noopener for window open": `noopener` or
/// `noreferrer` in `rel`, or `_blank` without `opener` in `rel`.
pub(crate) fn link_noopener<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>, blank: bool) -> bool {
    let (mut noopener, mut opener) = (false, false);
    if let Some(rel) = cx.get_attribute(element, "rel") {
        for token in rel.to_str().split_ascii_whitespace() {
            if token.eq_ignore_ascii_case("noopener") || token.eq_ignore_ascii_case("noreferrer") {
                noopener = true;
            } else if token.eq_ignore_ascii_case("opener") {
                opener = true;
            }
        }
    }
    noopener || (blank && !opener)
}

/// The `target` of `document`'s first `<base>` with one (HTML's
/// "document's base target").
pub(crate) fn base_target<'gc>(cx: &ApiCx<'_, 'gc>, document: NodeRef<'gc>) -> Option<DomString> {
    let mut node = cx.first_child(document);
    while let Some(at) = node {
        if cx.is_base(at)
            && let Some(target) = cx.get_attribute(at, "target")
        {
            return Some(target);
        }
        node = cx.following_within(at, document);
    }
    None
}

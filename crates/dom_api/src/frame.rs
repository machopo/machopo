//! An `<iframe>`'s child browsing context, as its steps make it (HTML's
//! post-connection, removing and attribute change steps of an iframe;
//! Blink's `HTMLFrameOwnerElement` and `HTMLIFrameElement`): connected in a
//! document shown in a browsing context, it gets one of its own (the
//! engine's realm, a window of an initial `about:blank`); its `srcdoc` or
//! `src` then navigates it (the host loads the document), an initial
//! `about:blank` firing its `load` at once; disconnected, it loses it, its
//! document discarded. The DOM records what happened to the iframes, and
//! the script elements to prepare, in order (`Cx::take_element_changes`);
//! the engine runs these steps for them once each call is over
//! (`update_elements`), as Blink does as the operation ends
//! (`DidNotifySubtreeInsertionsToDocument`).

use dom::{ElementChange, FrameOwnerChange, NodeRoot, QualName, QuirksMode, names};

pub use protocol::renderer::FrameReplicationState;
pub use protocol::viz::SurfaceId;
pub use protocol::{DevToolsFrameToken, FrameToken, LocalFrameToken, PortId, RemoteFrameToken};

use crate::{FrameHost, ScriptHost};
use elise::Persistent;

/// A frame's number, the DOM's, which gives it as the frame is made: the
/// engine and its host keep what is theirs of a frame by it, and the
/// window its realm has changes as it navigates while the number stays.
/// Outside the renderer a frame is known by its token instead
/// ([`LocalFrameToken`]), which is on the DOM's frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameId(pub u64);

/// A new child frame's token: 128 random bits from the operating system,
/// as the browser's main frame token is (Chromium's frame tokens are
/// `base::UnguessableToken`s), so that a page can't guess another frame's.
pub fn new_frame_token() -> LocalFrameToken {
    let mut bytes = [0u8; 16];
    // Chromium can't go on without them either (BoringSSL aborts).
    getrandom::fill(&mut bytes).expect("the operating system gives random numbers");
    LocalFrameToken(bytes)
}

/// A new port id: 128 random bits, as a frame token's.
pub fn new_port_id() -> PortId {
    PortId(new_frame_token().0)
}

/// What a child browsing context navigates to (HTML's "process the iframe
/// attributes").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildNavigation {
    /// `src`, resolved against its iframe's document's URL; one that
    /// doesn't resolve is `about:blank`.
    Src(String),
    /// `srcdoc`'s markup, for an `about:srcdoc` document.
    Srcdoc(String),
    /// A new `about:blank` (an empty or missing `src`, after the first).
    AboutBlank,
}

/// A frame's navigation to another document its host sent the browser
/// (`FrameClient::navigate`, `navigate_child`), booked on the frame as it
/// was sent, till the browser commits it or drops it
/// (`ScriptEngine::take_navigation`): the host's number for it, whether its
/// iframe's referrer policy is `no-referrer` (what its navigation timing
/// reads of its response's `Timing-Allow-Origin`; never the top-level
/// frame's), and, for one to `about:blank`, the document that asked, which
/// its document has its origin from (HTML's initiator origin; Chromium's
/// `origin_to_commit`, taken as the navigation starts: an opaque one is
/// that document's alone, which a value through the browser and back
/// wouldn't be). A frame has one at a time: one asked for after another
/// takes its place.
#[derive(Debug, Clone)]
pub struct NavigationRequest {
    pub begin_id: u64,
    pub no_referrer: bool,
    pub origin_source: Option<dom::NodeRoot>,
}

impl NavigationRequest {
    /// The navigation numbered `begin_id` to `url` (none: a reload), of the
    /// frame whose iframe is `owner` (none: the top-level frame's), as
    /// script in `initiator` asked, with request-level `request_policy`.
    pub fn new<'gc>(
        cx: &dom::Cx<'_, 'gc>,
        begin_id: u64,
        owner: Option<dom::NodeRef<'gc>>,
        initiator: dom::NodeRef<'gc>,
        url: Option<&str>,
        request_policy: dom::ReferrerPolicy,
    ) -> Self {
        let effective = request_policy
            .or_fallback(cx.document_referrer_policy(initiator))
            .effective();
        let no_referrer = owner.is_some() && effective == dom::ReferrerPolicy::NoReferrer;
        let blank = url.is_some_and(|url| {
            url::Url::parse(url).is_ok_and(|url| url.scheme() == "about" && url.path() == "blank")
        });
        Self {
            begin_id,
            no_referrer,
            origin_source: blank.then(|| cx.root(initiator)),
        }
    }
}

/// How long an iframe's `load` is put off after a navigation within its
/// frame's document that another origin asked for (Blink's 100 ms
/// `DispatchLoad`, crbug.com/1248444).
const OWNER_LOAD_DELAY_MS: f64 = 100.0;

/// An iframe's navigation that goes nowhere its host sends the browser
/// (`child_navigation_here`): the engine's to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigationHere {
    /// To a fragment of the document its frame shows: its URL that,
    /// scrolled there (`navigate_child_to_fragment`; HTML's navigate to a
    /// fragment, but for `hashchange` and a history entry).
    Fragment(url::Url),
    /// To a `javascript:` URL: an empty document commits, its script not
    /// run (as its load failed when its host fetched it), in a task of its
    /// host's (`FrameClient::commit_here`).
    JavaScript(url::Url),
}

/// What an iframe's navigation of its frame, which shows `document`, is,
/// if it goes nowhere its host sends the browser: none for one that does
/// (one to another document, `srcdoc`, `about:blank`).
pub fn child_navigation_here<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
    navigation: &ChildNavigation,
) -> Option<NavigationHere> {
    let ChildNavigation::Src(src) = navigation else {
        return None;
    };
    let url = url::Url::parse(src).ok()?;
    if url.scheme() == "javascript" {
        return Some(NavigationHere::JavaScript(url));
    }
    url.fragment()?;
    let current = cx
        .parsed_document_url(document)
        .unwrap_or_else(|| url::Url::parse("about:blank").expect("about:blank"));
    let without = |url: &url::Url| {
        let mut url = url.clone();
        url.set_fragment(None);
        url
    };
    (without(&current) == without(&url)).then_some(NavigationHere::Fragment(url))
}

/// `owner`'s frame navigated to `url`, a fragment of the document it
/// shows (`NavigationHere::Fragment`): the document's URL that, scrolled
/// to the fragment once laid out (the iframe's attribute that changed asks
/// for the frame that shows it). If its document
/// is completely loaded and of another origin than `owner`'s (whose
/// script asked), `owner` fires `load` a while after (the last of such
/// navigations in a row's), as it would for another document, so that
/// script can't tell which the URL was (Blink's
/// `DocumentLoader::CommitSameDocumentNavigation`).
pub fn navigate_child_to_fragment<H: ScriptHost>(host: &mut H, owner: &NodeRoot, url: &url::Url) {
    host.mutate(|cx| {
        let owner = owner.get(cx.gc);
        let Some(document) = cx.content_document(owner) else {
            return;
        };
        cx.set_document_url(document, url.as_str());
        let id = cx.node_id(document);
        if let Some(target) = crate::history::fragment_target(cx, document, url) {
            cx.lend_layout(document, |layout| layout.scroll_to_fragment(id, target));
        }
        if cx.is_completely_loaded(document)
            && !same_origin_domain(cx, document, cx.document_of(owner))
        {
            let number = cx.next_owner_load(document);
            cx.add_native_timer(
                owner,
                dom::NativeAction::OwnerLoad,
                number,
                OWNER_LOAD_DELAY_MS,
                None,
            );
        }
    });
}

/// `owner`'s `load` put off as `number` is due (`navigate_child_to_fragment`):
/// fired, unless another was put off since, or its frame went.
pub(crate) fn owner_load_due<H: ScriptHost>(host: &mut H, owner: &NodeRoot, number: u64) {
    let latest = host.read(|cx| {
        cx.content_document(owner.get(cx.gc))
            .is_some_and(|document| cx.owner_load(document) == number)
    });
    if latest {
        crate::lifecycle::fire_iframe_load(host, owner);
    }
}

/// What the engine asks of its host for its frames, after the call that
/// made it so (`ScriptEngine::take_frame_requests`), in order. Frames made
/// and gone are told as they come and go (`FrameClient`, `FrameLayout`),
/// and are the engine's to ask of (`ScriptEngine::child_frames`,
/// `take_frames_changed`).
#[derive(Debug, Clone)]
pub enum FrameRequest {
    /// Script in `frame`'s realm made `url` a blob URL for `data`
    /// (`URL.createObjectURL`): the host keeps it, until it is revoked or
    /// the realm goes (the frame's next document, or the frame). The
    /// browser takes it through `loader`, the realm's document's.
    RegisterBlobUrl {
        frame: FrameId,
        loader: u64,
        url: String,
        data: dom::BlobData,
    },
    /// `url` stands for nothing now (`URL.revokeObjectURL`), requested through
    /// the calling document's `loader`.
    RevokeBlobUrl { loader: u64, url: String },
}

/// The steps for what happened to the iframes, and the script elements
/// to prepare, since the last time (`Cx::take_element_changes`), in order:
/// a script runs after the iframes before it in tree order got their
/// browsing contexts.
pub fn update_elements<H: FrameHost>(host: &mut H) {
    // What realms compile strings by, before a script of the steps below
    // runs.
    update_code_generation(host);
    // The policies `<meta>`s gave documents, before the navigations and
    // workers the steps below start, which inherit them from the browser.
    for added in host.mutate(|cx| cx.take_added_content_security_policies()) {
        host.with_frames(|frames, dom| frames.content_security_policies_added(dom, &added));
    }
    // The blob URLs registered and revoked, before the loads the iframes'
    // and scripts' steps may start of them.
    for request in host.mutate(|cx| cx.take_blob_url_requests()) {
        match request {
            dom::BlobUrlRequest::Register {
                document,
                url,
                data,
            } => match document {
                Some(document) => {
                    let document =
                        host.read(|cx| cx.node_by_id(document).map(|document| cx.root(document)));
                    if let Some(document) = document {
                        host.register_blob_url(Some(&document), &url, &data);
                    }
                }
                // A worker's global's.
                None => host.register_blob_url(None, &url, &data),
            },
            dom::BlobUrlRequest::Revoke { document, url } => match document {
                Some(document) => {
                    let document =
                        host.read(|cx| cx.node_by_id(document).map(|document| cx.root(document)));
                    if let Some(document) = document {
                        host.revoke_blob_url(Some(&document), &url);
                    }
                }
                // A worker's global's.
                None => host.revoke_blob_url(None, &url),
            },
        }
    }
    update_element_changes(host);
    // The navigations script asked for: the host's (a fragment's
    // `popstate` first).
    crate::history::update_navigations(host);
    // And the policies the new frames' documents inherited.
    update_code_generation(host);
}

/// The realms of the documents whose policies began or ceased to refuse
/// strings compiled as script told so (Blink tells the realm as the policy
/// comes, `ContentSecurityPolicy::ApplyPolicySideEffectsToDelegate`; the
/// DOM's operation can't reach the engine): before script runs again.
fn update_code_generation<H: FrameHost>(host: &mut H) {
    for document in host.mutate(|cx| cx.take_code_generation_changes()) {
        let document = host.read(|cx| cx.node_by_id(document).map(|document| cx.root(document)));
        if let Some(document) = document {
            host.code_generation_changed(&document);
        }
    }
}

fn update_element_changes<H: FrameHost>(host: &mut H) {
    for change in host.mutate(|cx| cx.take_element_changes()) {
        let change = match change {
            ElementChange::Frame(change) => change,
            ElementChange::Script(script) => {
                crate::script::update_script(host, script);
                continue;
            }
            ElementChange::Autofocus(element) => {
                crate::focus::autofocus_inserted(host, element);
                continue;
            }
            ElementChange::PopoverAttributeChanged(element) => {
                crate::popover::hide_popover_on_attribute_change(host, element);
                continue;
            }
            ElementChange::FullscreenElementRemoved {
                document,
                element,
                was_top,
            } => {
                crate::fullscreen::handle_fullscreen_element_removed(
                    host, document, element, was_top,
                );
                continue;
            }
            ElementChange::MetaReferrer(meta) => {
                // HTML §4.2.5.1 ("referrer"): re-check connectedness, document
                // tree membership, `name="referrer"`, and current `content` at
                // post-insertion time (earlier scripts in the same insertion
                // may have mutated or disconnected the `<meta>`).
                let updated = host.mutate(|cx| {
                    let meta = cx.node_by_id(meta)?;
                    if !cx.is_connected(meta) || cx.containing_shadow_root(meta).is_some() {
                        return None;
                    }
                    let is_referrer = cx
                        .attribute_value_by_id(meta, names::local::NAME)
                        .is_some_and(|name| {
                            name.borrow().to_str().eq_ignore_ascii_case("referrer")
                        });
                    if !is_referrer {
                        return None;
                    }
                    let content = cx.attribute_value_by_id(meta, names::CONTENT)?;
                    let policy = protocol::network::ReferrerPolicy::parse_meta_token(
                        &content.borrow().to_str(),
                    )?;
                    let doc = cx.document_of(meta);
                    cx.set_document_referrer_policy(doc, policy);
                    Some((cx.root(doc), policy))
                });
                if let Some((doc, policy)) = updated {
                    host.with_frames(|frames, dom| {
                        frames.referrer_policy_changed(dom, &doc, policy);
                    });
                }
                continue;
            }
            ElementChange::ModulePreload(link) => {
                let link = host.read(|cx| {
                    let link = cx.node_by_id(link)?;
                    // Still one, still connected (the steps before it may have
                    // changed it).
                    (cx.is_connected(link) && cx.is_module_preload(link)).then(|| cx.root(link))
                });
                if let Some(link) = link {
                    host.preload_module(&link);
                }
                continue;
            }
        };
        match change {
            FrameOwnerChange::Inserted(owner) => {
                if let Some(owner) = create_child_frame(host, owner) {
                    process_iframe_attributes(host, &owner, true);
                }
            }
            FrameOwnerChange::Removed(owner) => remove_child_frame(host, owner),
            // HTML's attribute change steps: `src` counts only without a
            // `srcdoc`. Recompute and send `DidChangeFramePolicy` first when
            // the parsed container policy changed (e.g. `allow="geolocation"`
            // targeting `'src'`) so the browser sees the updated policy before
            // `BeginNavigation`.
            FrameOwnerChange::SrcChanged(owner) | FrameOwnerChange::SrcdocChanged(owner) => {
                sync_iframe_frame_policy(host, owner);
                let owner = host.read(|cx| {
                    let owner = cx.node_by_id(owner)?;
                    let has_frame =
                        cx.content_document(owner).is_some() || cx.is_remote_frame(owner);
                    let srcdoc = cx
                        .attribute_value_by_id(owner, names::local::SRCDOC)
                        .is_some();
                    (has_frame && (matches!(change, FrameOwnerChange::SrcdocChanged(_)) || !srcdoc))
                        .then(|| cx.root(owner))
                });
                if let Some(owner) = owner {
                    process_iframe_attributes(host, &owner, false);
                }
            }
            // Its frame's host told when sandbox or parsed container policy
            // changes, for the frame's next navigation.
            FrameOwnerChange::SandboxChanged(owner) | FrameOwnerChange::AllowChanged(owner) => {
                sync_iframe_frame_policy(host, owner);
            }
        }
    }
}

fn sync_iframe_frame_policy<H: FrameHost>(host: &mut H, owner_id: dom::NodeId) {
    let current = host.read(|cx| {
        let owner = cx.node_by_id(owner_id)?;
        let has_frame = cx.content_document(owner).is_some() || cx.is_remote_frame(owner);
        has_frame.then(|| {
            (
                cx.root(owner),
                iframe_sandbox(cx, owner),
                crate::permissions_policy::iframe_wire_container_policy(cx, owner),
            )
        })
    });
    if let Some((owner, sandbox, container_policy)) = current {
        host.with_frames(|frames, dom| {
            let unchanged =
                frames
                    .sent_frame_policy(owner_id)
                    .is_some_and(|(prev_sandbox, prev_policy)| {
                        *prev_sandbox == sandbox && *prev_policy == container_policy
                    });
            if unchanged {
                return;
            }
            frames.record_sent_frame_policy(owner_id, sandbox, container_policy.clone());
            frames.frame_policy_changed(dom, &owner, sandbox, container_policy);
        });
    }
}

/// HTML's "destroy a child navigable" for `owner`, removed: its document
/// and those of the frames in it unload, script allowed (Blink's
/// `LocalFrame::DetachImpl`: no frame made, no navigation, meanwhile:
/// `Cx::unloading`), then they are discarded with their frames; then its
/// document, whose `load` may have waited for it, may be loaded
/// (`check_completed`; Blink's `FrameLoader::Detach` checks the parent as
/// the child goes). The unload's handlers may have changed anything: its
/// content document is looked for again.
fn remove_child_frame<H: FrameHost>(host: &mut H, owner: dom::NodeId) {
    host.with_frames(|frames, _| {
        frames.forget_sent_frame_policy(owner);
    });
    let found = host.read(|cx| {
        let owner = cx.node_by_id(owner)?;
        if let Some(frame) = cx.content_frame(owner)
            && let Some(document) = cx.frame_document(frame)
        {
            Some(Ok((cx.root(document), cx.frame_id(frame))))
        } else if cx.is_remote_frame(owner) {
            Some(Err(cx.root(owner)))
        } else {
            None
        }
    });
    let (document, frame) = match found {
        Some(Ok(found)) => found,
        Some(Err(owner)) => {
            // Its frame out of the tree: what the host keeps by its
            // number goes with it, told whose child it was.
            let gone = host.mutate(|cx| {
                let owner = owner.get(cx.gc);
                let frame = cx.frame_of_window(cx.remote_window(owner)?.into())?;
                let of = FrameId(cx.frame_id(cx.frame_parent(frame)?));
                let token = cx
                    .frame_token(frame)
                    .map(|token| crate::FrameToken::Remote(crate::RemoteFrameToken(token)));
                // With the proxies below it.
                let gone: Vec<FrameId> = cx.detach_frame(frame).into_iter().map(FrameId).collect();
                Some((cx.root(cx.document_of(owner)), of, gone, token))
            });
            if let Some((parent, of, gone, token)) = gone {
                host.with_frames(|frames, dom| {
                    frames.discard_remote_child(dom, of, &gone, token);
                });
                check_parent_completed(host, &parent);
            }
            return;
        }
        None => return,
    };
    crate::frame_ops::unload_child(host, &document);
    // Its frame out of the tree, with those below it: what the host keeps
    // by their numbers goes by this list. The frame that unloaded, found
    // by its number: its iframe, put back in by an `unload` handler, has
    // another by now, which stays.
    let gone = host.mutate(|cx| {
        let owner = cx.node_by_id(owner)?;
        let frame = cx.frame(frame)?;
        // Whose child it was: no longer the tree's to tell once it is out.
        let of = FrameId(cx.frame_id(cx.frame_parent(frame)?));
        // What the browser knows it by: read while it is in the tree.
        let token = cx
            .frame_token(frame)
            .map(|token| crate::FrameToken::Local(crate::LocalFrameToken(token)));
        let gone: Vec<FrameId> = cx.detach_frame(frame).into_iter().map(FrameId).collect();
        Some((cx.root(cx.document_of(owner)), of, token, gone))
    });
    let Some((parent, of, token, gone)) = gone else {
        return;
    };
    crate::frame_ops::discard_child(host, of, token, &gone);
    check_parent_completed(host, &parent);
}

/// `check_completed` of `parent`, whose child frame's load ended or which
/// it went from, its style brought up to date through its frame's layout,
/// lent only if nothing else delays it.
pub(crate) fn check_parent_completed<H: ScriptHost>(host: &mut H, parent: &NodeRoot) {
    host.mutate(|cx| {
        let parent = parent.get(cx.gc);
        if cx.load_progress(parent) != dom::LoadProgress::Parsed {
            return;
        }
        let checked = cx.lend_layout(parent, |layout| {
            crate::lifecycle::check_completed(cx, Some(layout), parent)
        });
        if checked.is_none() {
            crate::lifecycle::check_completed(cx, None, parent);
        }
    });
}

/// HTML's "create a new child navigable" for `owner`, if it is still
/// connected and its document is shown in a browsing context (has a
/// window, not discarded, not unloading): its initial `about:blank` (`<html>`, `<head>`, `<body>`, in
/// quirks mode) in a realm the engine makes. The iframe, if it got one.
fn create_child_frame<H: FrameHost>(host: &mut H, owner: dom::NodeId) -> Option<NodeRoot> {
    let owner = host.read(|cx| {
        let owner = cx
            .node_by_id(owner)
            .filter(|owner| cx.is_connected(*owner))?;
        let document = cx.document_of(owner);
        cx.window_of(document)?;
        // Not while it unloads (Blink's `SubframeLoadingDisabler`): it is
        // to go, and its frames with it.
        (!cx.is_discarded(document) && !cx.unloading(document)).then(|| cx.root(owner))
    })?;
    let document = crate::frame_ops::create_child(host, &owner)?;
    host.mutate(|cx| {
        let document = document.get(cx.gc);
        fill_initial_about_blank(cx, document);
        // Its frame was made with its realm, which leaves showing the
        // document to here.
        if let Some(frame) = cx.content_frame(owner.get(cx.gc)) {
            cx.set_frame_document(frame, document);
        }
    });
    Some(owner)
}

/// HTML's "process the iframe attributes": `srcdoc` if it has one, else
/// `src` (`about:blank` when empty, missing or about:blank). Inserted
/// (`initial`) with `about:blank`, the iframe doesn't navigate: its `load`
/// fires at once, while the insertion's call runs (Blink does the same).
fn process_iframe_attributes<H: ScriptHost>(host: &mut H, owner: &NodeRoot, initial: bool) {
    let (src, srcdoc) = host.read(|cx| {
        let owner = owner.get(cx.gc);
        let value = |local| {
            cx.attribute_value_by_id(owner, local)
                .map(|value| value.borrow().to_string())
        };
        (value(names::local::SRC), value(names::local::SRCDOC))
    });
    let navigation = match (srcdoc, src) {
        (Some(srcdoc), _) => ChildNavigation::Srcdoc(srcdoc),
        (None, Some(src)) if !src.is_empty() && !matches_about_blank(&src) => {
            let url = host.read(|cx| cx.resolve_url(cx.document_of(owner.get(cx.gc)), src.trim()));
            match url.ok_or(()) {
                Ok(url) => ChildNavigation::Src(url.to_string()),
                Err(_) => ChildNavigation::AboutBlank,
            }
        }
        (None, _) if initial => {
            crate::lifecycle::fire_iframe_load(host, owner);
            return;
        }
        (None, _) => ChildNavigation::AboutBlank,
    };
    // Within the document it shows: made here.
    if let Some(fragment) = crate::navigate_child(host, owner, navigation) {
        navigate_child_to_fragment(host, owner, &fragment);
    }
}

/// URL's "matches about:blank" for `src` as written: absolute, so no base
/// URL is needed (a relative one never resolves to it from a document of
/// another scheme).
fn matches_about_blank(src: &str) -> bool {
    url::Url::parse(src.trim()).is_ok_and(|url| url_matches_about_blank(&url))
}

/// URL's "matches about:blank": `about:blank`, with any query or
/// fragment.
fn url_matches_about_blank(url: &url::Url) -> bool {
    url.scheme() == "about"
        && url.path() == "blank"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host().is_none()
}

/// `contentDocument`: the iframe's content document, if it has a
/// browsing context.
pub(crate) fn content_document<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: dom::NodeRef<'gc>,
) -> Result<Option<dom::NodeRef<'gc>>, crate::ApiError> {
    // HTML's: none unless same origin-domain with the current realm's
    // document (the iframe's document's: its own realm's getter is the one
    // called).
    Ok(cx
        .content_document(this)
        .filter(|&document| same_origin_domain(cx, document, cx.document_of(this))))
}

/// The window of `iframe`'s browsing context: its content document's, or
/// the remote one of a document in another process.
pub(crate) fn iframe_window<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    iframe: dom::NodeRef<'gc>,
) -> Option<dom::DomWindow<'gc>> {
    match cx.content_document(iframe) {
        Some(document) => cx.window_of(document).map(Into::into),
        None => cx.remote_window(iframe).map(Into::into),
    }
}

/// `contentWindow`: its browsing context's window.
pub(crate) fn content_window<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: dom::NodeRef<'gc>,
) -> Result<Option<dom::DomWindow<'gc>>, crate::ApiError> {
    Ok(iframe_window(cx, this))
}

/// The window of the browsing context `window`'s is the child of: its
/// iframe's document's, or for a local root under a parent in another
/// process, that parent's remote window.
fn parent_window<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::Window>,
) -> Option<dom::DomWindow<'gc>> {
    match cx.frame_owner(cx.window_document(window)) {
        Some(owner) => cx.window_of(cx.document_of(owner)).map(Into::into),
        None => cx.window_remote_parent(window).map(Into::into),
    }
}

/// The window of the browsing context `window`'s is the child of, wherever
/// either is.
fn parent_of<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: dom::DomWindow<'gc>,
) -> Option<dom::DomWindow<'gc>> {
    match window {
        dom::DomWindow::Local(window) => parent_window(cx, window),
        dom::DomWindow::Remote(window) => cx.remote_window_parent(window),
    }
}

/// The top-level browsing context's window, up the parents from `window`.
pub(crate) fn top_of<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    mut window: dom::DomWindow<'gc>,
) -> dom::DomWindow<'gc> {
    while let Some(parent) = parent_of(cx, window) {
        window = parent;
    }
    window
}

/// Whether `window`'s document was discarded: it has no browsing context.
fn is_discarded<'gc>(cx: &dom::Cx<'_, 'gc>, window: elise::Gc<'gc, dom::Window>) -> bool {
    cx.is_discarded(cx.window_document(window))
}

/// `parent`: the parent browsing context's window; a top-level one's is
/// itself; none without a browsing context.
pub(crate) fn parent<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
) -> Result<Option<dom::DomWindow<'gc>>, crate::ApiError> {
    if is_discarded(cx, this) {
        return Ok(None);
    }
    Ok(Some(parent_window(cx, this).unwrap_or(this.into())))
}

/// `top`: the top-level browsing context's window, up the parents; none
/// without a browsing context.
pub(crate) fn top<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
) -> Result<Option<dom::DomWindow<'gc>>, crate::ApiError> {
    if is_discarded(cx, this) {
        return Ok(None);
    }
    Ok(Some(top_of(cx, this.into())))
}

/// `frameElement`: the iframe whose browsing context's window it is; none
/// for a top-level one.
pub(crate) fn frame_element<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
) -> Result<Option<dom::NodeRef<'gc>>, crate::ApiError> {
    // HTML's: none unless its document is same origin-domain with the
    // current realm's document (the window's).
    let document = cx.window_document(this);
    Ok(cx
        .frame_owner(document)
        .filter(|&owner| same_origin_domain(cx, cx.document_of(owner), document)))
}

/// `window.open`'s `url` (an optional string, empty by default), with
/// the entry realm's document's base URL as the call starts: HTML's
/// window open steps' source document is the entry global object's
/// (Blink's `EnteredDOMWindow`), whose base URL its new window's initial
/// `about:blank` takes.
pub struct WindowOpenUrl;

/// `WindowOpenUrl` in the call: the URL as given, and the entry realm's
/// base URL and URL character encoding (none outside a window's realm, or
/// base URL none for a document of no URL).
pub struct OpenUrl {
    pub(crate) url: String,
    pub(crate) entry_base_url: Option<url::Url>,
    pub(crate) entry_encoding: Option<&'static dom::Encoding>,
}

impl crate::typed::ArgType for WindowOpenUrl {
    const DESC: crate::declare::TypeDesc = crate::declare::TypeDesc::String;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: crate::typed::FrontTypes> = Option<T::Str>;
    type Param<'a, 'gc, T: crate::typed::FrontTypes + 'a> = OpenUrl;

    fn take<F: crate::typed::Front>(front: &mut F, index: usize) -> Option<Option<F::Str>> {
        // Missing too: the entry realm is the call's, whatever its URL.
        front.prepare_entry_window();
        if front.is_undefined(index) {
            return Some(None);
        }
        front.string_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: crate::typed::OpFront + 'a>(
        op: &mut O,
        cx: &crate::ApiCx<'_, 'gc>,
        taken: &'a Option<O::Str>,
        _: usize,
    ) -> Result<OpenUrl, crate::ApiError> {
        let entry = op.current_context(cx);
        Ok(OpenUrl {
            url: taken
                .as_ref()
                .map_or_else(String::new, |taken| op.str_param(taken).to_owned()),
            entry_base_url: entry.and_then(|entry| cx.context_base_url(entry)),
            entry_encoding: entry.map(|entry| cx.context_encoding(entry)),
        })
    }
}

/// `WindowOpenUrl` for after the call's operation: it is its own copy.
impl<'gc> crate::typed::Root<'gc> for OpenUrl {
    type Rooted = OpenUrl;

    fn root(self, _: &crate::ApiCx<'_, 'gc>) -> OpenUrl {
        self
    }
}

/// What `window.open` asks to be opened (`frame_ops::open_window`).
#[derive(Debug, Clone, Copy)]
pub struct WindowOpen<'a> {
    /// What it navigates to once made, resolved (empty: none, it stays
    /// at its initial `about:blank`); its name.
    pub url: &'a str,
    pub name: &'a str,
    /// The opener's window has transient activation (which is consumed
    /// if it opens).
    pub user_gesture: bool,
    /// It has no opener (`noopener`, `noreferrer`).
    pub noopener: bool,
    /// It suppresses the navigation referrer (`noreferrer`).
    pub noreferrer: bool,
    /// Element-level referrer policy override (`<a referrerpolicy>` /
    /// `<area referrerpolicy>`), or `Default` to inherit the opener's policy.
    pub referrer_policy: protocol::network::ReferrerPolicy,
    /// Serialized `(content_type, body)` when an HTTP(S) `<form method="post">`
    /// opens a new window.
    pub post_data: Option<(&'a str, &'a dom::BodyData)>,
    /// A form, `GET` or `POST`, opens it.
    pub form_submission: bool,
}

/// What was made of a new window (`frame_ops::open_window`).
pub enum OpenedWindow {
    /// None opened (the popup blocker).
    Blocked,
    /// It opened elsewhere, with no opener.
    Ignored,
    /// It opened here: its initial `about:blank`, empty, in its realm.
    Opened(dom::NodeRoot),
}

/// `window.open(url, target, features)` (HTML's window open steps; Blink's
/// `LocalDOMWindow::open`): `url` resolved against `this`'s document's
/// base URL (not one: `SyntaxError`; empty: `about:blank`, no
/// navigation; a new window's initial `about:blank` takes the entry
/// realm's base URL, `open_new_window`), `target` a window's name (`_blank` if missing or empty)
/// chosen as a link's is (`chosen_document`); `features`' `noopener`
/// and `noreferrer` (which implies it) are what it looks at. A window
/// chosen navigates to `url`; else a new one opens (none from a document
/// sandboxed without `allow-popups`), its host deciding (the popup
/// blocker, without transient activation), and navigates to it; one
/// that opens consumes the activation. Its window, or null: noopener,
/// blocked, or of a document not fully active.
pub(crate) fn open<H: ScriptHost>(
    host: &mut H,
    this: Persistent<dom::Window>,
    url: OpenUrl,
    target: Option<String>,
    features: String,
) -> Result<Option<crate::typed::DomWindowRoot>, crate::ApiError> {
    let OpenUrl {
        url,
        entry_base_url,
        entry_encoding,
    } = url;
    let features = tokenize_features(&features);
    let noreferrer = boolean_feature(&features, "noreferrer");
    let noopener = noreferrer || boolean_feature(&features, "noopener");
    let target = target.filter(|target| !target.is_empty());
    let target = target.as_deref().unwrap_or("_blank");
    let document = host.read(|cx| cx.root(cx.window_document(this.get(cx.gc))));
    let related = host.related_top_documents(&document);
    let related_remote = host.related_remote_windows(&document);
    // The window it is chosen from, and what it navigates to.
    let chosen = host.read(|cx| {
        let window = this.get(cx.gc);
        let document = document.get(cx.gc);
        if !crate::history::is_fully_active(cx, document) {
            return Ok::<_, crate::ApiError>(None);
        }
        let url = if url.is_empty() {
            None
        } else {
            let parsed = match (&entry_base_url, entry_encoding) {
                (Some(base), Some(encoding)) => {
                    dom::parse_url_with_encoding(Some(base), &url, encoding).ok()
                }
                (None, Some(encoding)) => cx.with_document_base_url(document, |base| {
                    dom::parse_url_with_encoding(base, &url, encoding).ok()
                }),
                _ => cx.resolve_url(document, &url),
            };
            Some(parsed.ok_or_else(|| {
                crate::ApiError::Dom(crate::DomException {
                    name: crate::ExceptionName::Syntax,
                    message: format!("Unable to open a window with invalid URL '{url}'."),
                })
            })?)
        };
        let related: Vec<_> = related.iter().map(|top| top.get(cx.gc)).collect();
        let related_remote: Vec<_> = related_remote.iter().map(|top| top.get(cx.gc)).collect();
        let chosen = crate::hyperlink::chosen(cx, document, target, &related, &related_remote);
        let user_gesture = cx.has_transient_activation(window);
        Ok(Some((
            chosen.map(|chosen| match chosen {
                crate::hyperlink::Chosen::Document(chosen) => Ok(cx.root(chosen)),
                crate::hyperlink::Chosen::Remote(remote) => Err(Persistent::new(cx.gc, remote)),
            }),
            url,
            user_gesture,
        )))
    })?;
    let Some((chosen, url, user_gesture)) = chosen else {
        return Ok(None);
    };
    if let Some(chosen) = chosen {
        // A window that is there navigates (HTML's: unless the URL is
        // `about:blank` and it's new, which it isn't). Special keywords
        // (`_self`, `_parent`, `_top`) ignore `noopener` when returning the
        // existing window; named matches still return null with `noopener`.
        let special = target.is_empty()
            || target.eq_ignore_ascii_case("_self")
            || target.eq_ignore_ascii_case("_parent")
            || target.eq_ignore_ascii_case("_top");
        return Ok(host.mutate(|cx| match &chosen {
            Ok(chosen) => {
                let chosen = chosen.get(cx.gc);
                if let Some(url) = url {
                    let by = dom::NavigationInitiator::Document(document.get(cx.gc));
                    crate::history::navigate(cx, chosen, url, false, by);
                }
                cx.window_of(chosen)
                    .filter(|_| !noopener || special)
                    .map(|window| {
                        crate::typed::DomWindowRoot::Local(elise::Persistent::new(cx.gc, window))
                    })
            }
            // A frame of another process: the browser navigates it.
            Err(remote) => {
                if let Some(url) = url {
                    crate::hyperlink::navigate_chosen_remote(
                        cx,
                        document.get(cx.gc),
                        remote.get(cx.gc),
                        url,
                        false,
                    );
                }
                (!noopener || special).then(|| crate::typed::DomWindowRoot::Remote(remote.clone()))
            }
        }));
    }
    let name = if target.eq_ignore_ascii_case("_blank") {
        ""
    } else {
        target
    };
    Ok(open_new_window(
        host,
        &document,
        url,
        name,
        user_gesture,
        noopener,
        noreferrer,
        if noreferrer {
            dom::ReferrerPolicy::NoReferrer
        } else {
            dom::ReferrerPolicy::Default
        },
        entry_base_url,
        None,
        false,
    )
    .map(crate::typed::DomWindowRoot::Local))
}

/// HTML's window open steps' new top-level traversable for `opener` (a
/// document) to navigate to `url` (none: it stays at its initial
/// `about:blank`, as it does for one that matches `about:blank`), named
/// `name`: none from a document sandboxed without
/// `allow-popups` (the console told); else its host decides (the popup
/// blocker, without `user_gesture`: the opener's window's transient
/// activation), and one that opens consumes the activation, its initial
/// `about:blank` filled, navigating to `url`. Its initial `about:blank`
/// takes `creator_base_url` (the base URL of the document that asked, as
/// it asked) as its about base URL when `url` is none or one of
/// `about:blank` or `about:srcdoc`, as Blink's `FrameLoadRequest` hands
/// it its requestor's (HTML: whatever `url` is). Its window, if it opened
/// here (not noopener).
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors HTML window open steps inputs"
)]
pub(crate) fn open_new_window<H: ScriptHost>(
    host: &mut H,
    opener: &NodeRoot,
    url: Option<url::Url>,
    name: &str,
    user_gesture: bool,
    noopener: bool,
    noreferrer: bool,
    referrer_policy: dom::ReferrerPolicy,
    creator_base_url: Option<url::Url>,
    post_data: Option<dom::FormPostData>,
    form_submission: bool,
) -> Option<Persistent<dom::Window>> {
    let creator_base_url = creator_base_url.filter(|_| {
        url.as_ref().is_none_or(|url| {
            url_matches_about_blank(url) || (url.scheme() == "about" && url.path() == "srcdoc")
        })
    });
    let target = url.as_ref().map_or("about:blank", url::Url::as_str);
    if !host.mutate(|cx| may_open_window(cx, opener.get(cx.gc), target)) {
        return None;
    }
    let effective_policy = if noreferrer {
        dom::ReferrerPolicy::NoReferrer
    } else {
        referrer_policy
    };
    let opened = crate::frame_ops::open_window(
        host,
        opener,
        &WindowOpen {
            url: url.as_ref().map_or("", url::Url::as_str),
            name,
            user_gesture,
            noopener,
            noreferrer,
            referrer_policy: effective_policy,
            post_data: post_data
                .as_ref()
                .map(|data| (data.content_type.as_str(), &data.body)),
            form_submission,
        },
    );
    let new_document = match opened {
        OpenedWindow::Blocked => return None,
        OpenedWindow::Ignored => None,
        OpenedWindow::Opened(new_document) => Some(new_document),
    };
    host.mutate(|cx| {
        consume_activation(cx, opener.get(cx.gc));
        let opener_doc = opener.get(cx.gc);
        let new_document = new_document?.get(cx.gc);
        fill_initial_about_blank(cx, new_document);
        cx.set_document_referrer_policy(new_document, cx.document_referrer_policy(opener_doc));
        // Its initial `about:blank` has its opener's policy container, its
        // Content Security Policies too (HTML's "create a new top-level
        // traversable": its creator's).
        cx.set_document_content_security_policies(
            new_document,
            cx.document_content_security_policies(opener_doc),
        );
        cx.set_document_prohibits_mixed_security_contexts(
            new_document,
            cx.document_prohibits_mixed_security_contexts(opener_doc),
        );
        cx.set_document_insecure_requests_policy(
            new_document,
            cx.document_insecure_requests_policy(opener_doc),
        );
        if let Some(base) = creator_base_url {
            cx.set_about_base_url(new_document, base);
        }
        // HTML's: a new one to a URL that matches `about:blank` stays at
        // its initial `about:blank`, no `load` fired (Blink commits it in
        // place); one to a `javascript:` URL its opener's policies refuse
        // too.
        if let Some(url) = url.filter(|url| {
            !url_matches_about_blank(url)
                && (url.scheme() != "javascript"
                    || crate::history::initiator_allows_javascript_url(cx, opener_doc, None, url))
        }) {
            let navigation = match post_data {
                Some(post) => dom::FrameNavigation::Post {
                    url: url.into(),
                    replace: false,
                    content_type: post.content_type,
                    body: post.body,
                },
                None => dom::FrameNavigation::To {
                    url: url.into(),
                    replace: false,
                    form_submission,
                },
            };
            cx.request_navigation_with_referrer(
                new_document,
                dom::NavigationInitiator::Document(opener.get(cx.gc)),
                navigation,
                effective_policy,
                noreferrer,
            );
        }
        cx.window_of(new_document)
            .map(|window| elise::Persistent::new(cx.gc, window))
    })
}

/// HTML's initial `about:blank`'s content: `<html>`, `<head>`, `<body>`,
/// in quirks mode.
pub fn fill_initial_about_blank<'gc>(cx: &dom::Cx<'_, 'gc>, document: dom::NodeRef<'gc>) {
    cx.set_quirks_mode(document, QuirksMode::Quirks);
    let html = cx.create_element(document, QualName::html("html"));
    let head = cx.create_element(document, QualName::html("head"));
    let body = cx.create_element(document, QualName::html("body"));
    cx.append_child(document, html)
        .expect("an element goes in a new document");
    cx.append_child(html, head)
        .expect("an element goes in a new element");
    cx.append_child(html, body)
        .expect("an element goes in a new element");
}

/// HTML's "tokenize the features argument": each name (ASCII lowercase)
/// and its value, in order, the last of a name counting.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "`at` is a position in `chars`, moved by one only past a character it has: at most its length (a Vec's, <= isize::MAX)"
)]
fn tokenize_features(features: &str) -> Vec<(String, String)> {
    let separator = |c: char| c.is_ascii_whitespace() || c == '=' || c == ',';
    let chars: Vec<char> = features.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    let collect = |at: &mut usize, keep: &dyn Fn(char) -> bool| {
        let mut taken = String::new();
        while let Some(&c) = chars.get(*at).filter(|&&c| keep(c)) {
            taken.push(c.to_ascii_lowercase());
            *at += 1;
        }
        taken
    };
    while at < chars.len() {
        collect(&mut at, &separator);
        let name = collect(&mut at, &|c| !separator(c));
        // To the `=`, unless a `,` or the next name comes first.
        while let Some(&c) = chars.get(at).filter(|&&c| c != '=') {
            if c == ',' || !separator(c) {
                break;
            }
            at += 1;
        }
        let mut value = String::new();
        if chars.get(at).is_some_and(|&c| separator(c)) {
            while chars.get(at).is_some_and(|&c| separator(c) && c != ',') {
                at += 1;
            }
            value = collect(&mut at, &|c| !separator(c));
        }
        if !name.is_empty() {
            tokens.push((name, value));
        }
    }
    tokens
}

/// HTML's "parse a boolean feature" of feature `name`, false if it isn't
/// there: empty, `yes`, `true`, or a nonzero integer (its leading one).
fn boolean_feature(features: &[(String, String)], name: &str) -> bool {
    let Some((_, value)) = features.iter().rev().find(|(feature, _)| feature == name) else {
        return false;
    };
    if value.is_empty() || value == "yes" || value == "true" {
        return true;
    }
    // HTML's rules for parsing integers: its leading sign and digits.
    let digits = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = digits
        .strip_prefix('-')
        .or_else(|| digits.strip_prefix('+'))
        .unwrap_or(digits);
    let leading = digits.chars().take_while(char::is_ascii_digit);
    let mut any = false;
    let mut nonzero = false;
    for digit in leading {
        any = true;
        nonzero |= digit != '0';
    }
    any && nonzero
}

/// `name`: its browsing context's name; empty without one (HTML's: a
/// window whose browsing context has gone).
pub(crate) fn name<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
) -> Result<crate::DomStr<'gc>, crate::ApiError> {
    if is_discarded(cx, this) {
        return Ok(crate::DomStr::fresh(String::new()));
    }
    Ok(crate::DomStr::fresh(cx.window_name(this)))
}

/// Setting `name`: its browsing context's name, which the host tells its
/// browser once the operation is over; nothing without one.
pub(crate) fn set_name<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
    value: &str,
) -> Result<(), crate::ApiError> {
    if is_discarded(cx, this) || cx.window_name(this) == value {
        return Ok(());
    }
    cx.set_window_name(this, value.to_owned());
    cx.request_navigation(
        cx.window_document(this),
        dom::FrameNavigation::Name(value.to_owned()),
    );
    Ok(())
}

/// `close()`: HTML's `Window.prototype.close()` (Blink's
/// `LocalDOMWindow::close`). A child browsing context (local or under a remote
/// parent) is never script-closable; the calling document's sandbox must allow
/// navigating `this`; a top-level one is script-closable if script created it
/// (`window.open`) or its page's session history has at most one entry.
pub(crate) fn close<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
    caller: crate::focus::Caller<'gc>,
) -> Result<(), crate::ApiError> {
    if is_discarded(cx, this) || cx.window_closing(this) {
        return Ok(());
    }
    let document = cx.window_document(this);
    if cx.frame_owner(document).is_some() || cx.window_remote_parent(this).is_some() {
        return Ok(());
    }
    let initiator = caller
        .0
        .map_or(document, |window| cx.window_document(window));
    if !sandbox_allows_navigation(cx, initiator, document) {
        return Ok(());
    }
    if !cx.window_opened_by_script(this) && cx.document_session_history(document).length > 1 {
        cx.warn_console(
            Some(cx.node_id(initiator)),
            "Scripts may close only the windows that were opened by them.".to_owned(),
        );
        return Ok(());
    }
    cx.set_window_closing(this, true);
    cx.request_navigation(document, dom::FrameNavigation::Close);
    Ok(())
}

/// `closed`: whether the browsing context has been discarded or is closing
/// (`window.close()` called).
pub(crate) fn closed<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
) -> Result<bool, crate::ApiError> {
    Ok(is_discarded(cx, this) || cx.window_closing(this))
}

/// `opener`: the window of the browsing context that opened this one's
/// (`window.open`), unless it has gone (its page closed, its iframe
/// removed: Blink's opener is cleared as its frame detaches) or this
/// one's has.
pub(crate) fn opener<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
) -> Result<Option<dom::DomWindow<'gc>>, crate::ApiError> {
    if is_discarded(cx, this) {
        return Ok(None);
    }
    Ok(cx
        .window_opener(this)
        .filter(|&opener| !is_gone(cx, opener)))
}

/// Whether `window`'s browsing context is gone: a discarded document's
/// window, or a remote one whose frame is.
fn is_gone<'gc>(cx: &dom::Cx<'_, 'gc>, window: dom::DomWindow<'gc>) -> bool {
    match window {
        dom::DomWindow::Local(window) => is_discarded(cx, window),
        dom::DomWindow::Remote(window) => cx.remote_window_detached(window),
    }
}

/// A remote window's `opener`, as the browser told of it: none once its
/// frame is gone, or its opener's is.
pub fn remote_opener<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::RemoteWindow>,
) -> Option<dom::DomWindow<'gc>> {
    if cx.remote_window_detached(window) {
        return None;
    }
    cx.remote_window_opener(window)
        .filter(|&opener| !is_gone(cx, opener))
}

/// `blur()`: HTML's does nothing.
pub(crate) fn blur<'gc>(
    _: &crate::ApiCx<'_, 'gc>,
    _: elise::Gc<'gc, dom::Window>,
) -> Result<(), crate::ApiError> {
    Ok(())
}

/// `window`'s document-tree child browsing contexts: its document's
/// iframes that have one, each with its window (its content document's, or
/// the remote one), in tree order (not in shadow trees).
fn child_frames<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::Window>,
) -> Vec<(dom::NodeRef<'gc>, dom::DomWindow<'gc>)> {
    let mut frames = Vec::new();
    let mut stack: Vec<_> = cx
        .first_child(cx.window_document(window))
        .into_iter()
        .collect();
    while let Some(node) = stack.pop() {
        if cx.is_iframe(node)
            && let Some(child) = iframe_window(cx, node)
        {
            frames.push((node, child));
        }
        stack.extend(cx.next_sibling(node));
        stack.extend(cx.first_child(node));
    }
    frames
}

/// The windows of `window`'s document-tree child browsing contexts, in
/// tree order: those of documents in another process too.
pub fn child_windows<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::Window>,
) -> Vec<dom::DomWindow<'gc>> {
    child_frames(cx, window)
        .into_iter()
        .map(|(_, child)| child)
        .collect()
}

/// The names of `window`'s child windows (HTML's document-tree child
/// navigable target name property set: their iframes' `name`s, each once,
/// in tree order, none empty), with the first window of each: what
/// another origin reaches them by.
pub fn named_child_windows<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::Window>,
) -> Vec<(String, dom::DomWindow<'gc>)> {
    let mut named: Vec<(String, dom::DomWindow<'gc>)> = Vec::new();
    for (owner, child) in child_frames(cx, window) {
        let Some(name) = cx.attribute_value_by_id(owner, names::local::NAME) else {
            continue;
        };
        let name = name.borrow().to_str().into_owned();
        if !name.is_empty() && !named.iter().any(|(other, _)| *other == name) {
            named.push((name, child));
        }
    }
    named
}

/// A remote window's child windows, in the browser's order: none once its
/// frame is gone.
pub fn remote_child_windows<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::RemoteWindow>,
) -> Vec<dom::DomWindow<'gc>> {
    cx.remote_window_children(window)
}

/// The names of a remote window's child windows, each once, in the
/// browser's order, none empty, with the first window of each: a child's
/// name is its browsing context's, as the browser tells it (the parent's
/// document, whose iframes' `name`s HTML reads, is in another process;
/// Blink's `FrameTree::ScopedChild` reads the frame's name too).
pub fn remote_named_child_windows<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::RemoteWindow>,
) -> Vec<(String, dom::DomWindow<'gc>)> {
    let mut named: Vec<(String, dom::DomWindow<'gc>)> = Vec::new();
    for child in cx.remote_window_children(window) {
        let name = match child {
            dom::DomWindow::Local(child) => cx.window_name(child),
            dom::DomWindow::Remote(child) => cx.remote_window_name(child),
        };
        if !name.is_empty() && !named.iter().any(|(other, _)| *other == name) {
            named.push((name, child));
        }
    }
    named
}

/// A remote window's `parent`: the parent browsing context's window; a
/// top-level one's is itself; none once its frame is gone.
pub fn remote_parent<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::RemoteWindow>,
) -> Option<dom::DomWindow<'gc>> {
    if cx.remote_window_detached(window) {
        return None;
    }
    Some(cx.remote_window_parent(window).unwrap_or(window.into()))
}

/// A remote window's `top`: the top-level browsing context's window, up
/// the parents; none once its frame is gone.
pub fn remote_top<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::RemoteWindow>,
) -> Option<dom::DomWindow<'gc>> {
    if cx.remote_window_detached(window) {
        return None;
    }
    Some(top_of(cx, window.into()))
}

/// A remote window's `closed`: its frame is gone, or script here closed
/// it and the browser hasn't taken it away yet.
pub fn remote_closed<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::RemoteWindow>,
) -> bool {
    cx.remote_window_detached(window) || cx.remote_window_closing(window)
}

/// The document of the incumbent realm, whose script calls a member of a
/// window of another process: none for a realm that isn't a window's.
fn incumbent_document<'gc, O: crate::typed::OpFront>(
    op: &mut O,
    cx: &crate::ApiCx<'_, 'gc>,
) -> Option<dom::NodeRef<'gc>> {
    op.incumbent_context(cx)
        .and_then(|context| cx.context_document_id(context))
        .and_then(|document| cx.node_by_id(document))
}

/// A remote window's `close()` (Blink's `DOMWindow::Close`, which decides
/// here and has the browser do it): nothing for a child browsing context,
/// one gone or closing, or one the caller's sandbox doesn't let it
/// navigate. One script didn't open, whose page's session history has more
/// than one entry, isn't script-closable: the caller's console is told.
/// Else it is `closed` from now on, and the browser closes its tab.
pub(crate) fn remote_close<'gc, O: crate::typed::OpFront>(
    op: &mut O,
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::RemoteWindow>,
) -> Result<(), crate::ApiError> {
    if remote_closed(cx, this) || cx.remote_window_parent(this).is_some() {
        return Ok(());
    }
    let Some(initiator) = incumbent_document(op, cx) else {
        return Ok(());
    };
    if !sandbox_allows_remote_navigation(cx, initiator, this) {
        return Ok(());
    }
    let (opened_by_script, history_length) = cx.remote_window_page_state(this);
    if !opened_by_script && history_length > 1 {
        cx.warn_console(
            Some(cx.node_id(initiator)),
            "Scripts may close only the windows that were opened by them.".to_owned(),
        );
        return Ok(());
    }
    cx.set_remote_window_closing(this);
    cx.request_of_remote_window(this, initiator, dom::RemoteWindowAsk::Close);
    Ok(())
}

/// A remote window's `focus()` (Blink's `DOMWindow::focus`). Its frame
/// becomes the focused frame of its tree, if that is the caller's tree (a
/// child frame's window, or `parent` and `top`): the browser, the one to
/// know every renderer's part of the tree, tells each of them (Blink's
/// `RemoteFrame::Focus`, `RemoteFrameHost::DidFocusFrame`), this process
/// too, which changes nothing of its own till then. A main frame's tab
/// comes to the front besides, if the caller is what opened it.
pub(crate) fn remote_focus<'gc, O: crate::typed::OpFront>(
    op: &mut O,
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::RemoteWindow>,
) -> Result<(), crate::ApiError> {
    if remote_closed(cx, this) {
        return Ok(());
    }
    let Some(initiator) = incumbent_document(op, cx) else {
        return Ok(());
    };
    cx.request_of_remote_window(this, initiator, dom::RemoteWindowAsk::FocusFrame);
    let by_opener = cx.remote_window_parent(this).is_none()
        && cx.window_of(initiator).is_some_and(|window| {
            cx.remote_window_opener(this)
                .is_some_and(|opener| opener.ptr_eq(window.into()))
        });
    if by_opener {
        cx.request_of_remote_window(this, initiator, dom::RemoteWindowAsk::Focus);
    }
    Ok(())
}

/// A remote window's `close()` (`close`) or `focus()`, called through
/// `front`, whose `this` wraps the remote window: what the table's
/// expansion of the member is, with that receiver.
pub fn call_remote_window_ask<F: crate::typed::Front>(front: &mut F, close: bool) {
    use crate::typed::OpFront as _;
    // The incumbent realm's window: whose script asks.
    front.prepare_incumbent_window();
    let result = front.mutate(|cx, op| {
        let this = op
            .this_as::<dom::RemoteWindow>(cx)
            .expect("the caller's check: `this` wraps a remote window");
        if close {
            remote_close(op, cx, this)
        } else {
            remote_focus(op, cx, this)
        }
    });
    match result {
        Ok(()) => front.finish(),
        Err(error) => front.throw(error),
    }
}

/// `length`: how many child browsing contexts its document has.
pub(crate) fn length<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
) -> Result<u32, crate::ApiError> {
    Ok(u32::try_from(child_windows(cx, this).len()).unwrap_or(u32::MAX))
}

/// `window[index]`: the window of its document's `index`th child browsing
/// context, if it has that many.
pub(crate) fn child_window<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    this: elise::Gc<'gc, dom::Window>,
    index: u32,
) -> Result<Option<dom::DomWindow<'gc>>, crate::ApiError> {
    Ok(child_windows(cx, this).get(index as usize).copied())
}

/// HTML's activation notification steps, for user input that fires an
/// activation-triggering event in `document` (before it is dispatched):
/// its window activated, the windows of the frames above it whatever their
/// origin, and those of the frames below it of its origin, however deep
/// (Blink's `FrameTreeNode::NotifyUserActivation`).
pub(crate) fn notify_activation<'gc>(cx: &dom::Cx<'_, 'gc>, document: dom::NodeRef<'gc>) {
    let mut at = Some(document);
    while let Some(above) = at {
        if let Some(window) = cx.window_of(above) {
            cx.notify_activation(window);
        }
        at = cx.frame_owner(above).map(|owner| cx.document_of(owner));
    }
    let mut below = cx.child_content_documents(document);
    while let Some(child) = below.pop() {
        below.extend(cx.child_content_documents(child));
        if same_origin(cx, child, document)
            && let Some(window) = cx.window_of(child)
        {
            cx.notify_activation(window);
        }
    }
}

/// HTML's "consume user activation" of `document`'s window: if it has
/// transient activation, every window of its page (its top-level
/// document's frame tree) loses its transient activation, keeping its
/// sticky one.
pub(crate) fn consume_activation<'gc>(cx: &dom::Cx<'_, 'gc>, document: dom::NodeRef<'gc>) {
    if !cx
        .window_of(document)
        .is_some_and(|window| cx.has_transient_activation(window))
    {
        return;
    }
    for document in documents_in_tree_order(cx, cx.top_document(document)) {
        if let Some(window) = cx.window_of(document) {
            cx.consume_activation(window);
        }
    }
}

thread_local! {
    /// How many times, on this thread, `documents_in_tree_order` walked a
    /// frame tree's documents. Counted in debug builds only.
    static FRAME_TREE_WALKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many times, on this thread, the documents of a frame tree were
/// walked for their iframes (`documents_in_tree_order`): what tells a
/// rendering update walks them once, and the host's loop not at all.
/// `None` in release builds. For tests.
pub fn frame_tree_walks_for_testing() -> Option<u64> {
    cfg!(debug_assertions).then(|| FRAME_TREE_WALKS.get())
}

/// The documents of `top`'s frame tree, `top` first, each followed by
/// those of its iframes in shadow-including tree order (HTML's order of
/// the documents the rendering update goes through: one after its
/// container document; Chrome walks its frame tree). Each document's tree
/// is walked for its iframes: what a rendering update does once
/// (`ScriptEngine::begin_rendering_update`).
pub fn documents_in_tree_order<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    top: dom::NodeRef<'gc>,
) -> Vec<dom::NodeRef<'gc>> {
    if cfg!(debug_assertions) {
        FRAME_TREE_WALKS.set(FRAME_TREE_WALKS.get().wrapping_add(1));
    }
    let mut documents = Vec::new();
    let mut stack = vec![top];
    while let Some(document) = stack.pop() {
        documents.push(document);
        stack.extend(cx.child_content_documents(document).into_iter().rev());
    }
    documents
}

/// `owner`'s `sandbox` flags (an iframe's, HTML's "parse a sandboxing
/// directive" of its attribute, as Chromium's `ParseWebSandboxPolicy`):
/// none without the attribute.
pub fn iframe_sandbox<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    owner: dom::NodeRef<'gc>,
) -> protocol::sandbox::SandboxFlags {
    cx.attribute_value_by_id(owner, names::local::SANDBOX)
        .map_or(protocol::sandbox::SandboxFlags::NONE, |value| {
            protocol::sandbox::parse(&value.borrow().to_string()).flags
        })
}

/// HTML's "scripting is disabled" for `document`: it is shown in no
/// browsing context (no window, or discarded), or is sandboxed without
/// `allow-scripts` (Blink's `CanExecuteScripts`, of the sandboxed scripts
/// flag).
pub fn scripting_disabled<'gc>(cx: &dom::Cx<'_, 'gc>, document: dom::NodeRef<'gc>) -> bool {
    cx.window_of(document).is_none()
        || cx.is_discarded(document)
        || document_sandbox(cx, document).contains(protocol::sandbox::SandboxFlags::SCRIPTS)
}

/// The console's message of a script `document` is sandboxed out of
/// running (Blink's `CanExecuteScripts` as it is about to run one): of no
/// line, at its URL.
pub fn note_blocked_script<'gc>(cx: &dom::Cx<'_, 'gc>, document: dom::NodeRef<'gc>) {
    if !document_sandbox(cx, document).contains(protocol::sandbox::SandboxFlags::SCRIPTS) {
        return;
    }
    let url = cx
        .document_url(document)
        .map(|url| url.to_string())
        .unwrap_or_default();
    cx.add_console_note(dom::ConsoleNote {
        document: Some(cx.node_id(document)),
        source: dom::ConsoleSource::Security,
        level: dom::ConsoleLevel::Error,
        text: format!(
            "Blocked script execution in '{url}' because the document's frame is sandboxed and the 'allow-scripts' permission is not set."
        ),
        url,
        line: None,
    });
}

/// Whether `document` may open a new window, as its sandbox has it (Blink's
/// `CreateNewWindow`): not sandboxed without `allow-popups`, which the
/// console is told of, at the script asking, `url` the one to open.
pub fn may_open_window<'gc>(cx: &dom::Cx<'_, 'gc>, document: dom::NodeRef<'gc>, url: &str) -> bool {
    if !document_sandbox(cx, document).contains(protocol::sandbox::SandboxFlags::POPUPS) {
        return true;
    }
    cx.add_console_note_at_script(dom::ConsoleNote {
        document: Some(cx.node_id(document)),
        source: dom::ConsoleSource::Security,
        level: dom::ConsoleLevel::Error,
        text: format!(
            "Blocked opening '{url}' in a new window because the request was made in a sandboxed frame whose 'allow-popups' permission is not set."
        ),
        url: cx
            .document_url(document)
            .map(|url| url.to_string())
            .unwrap_or_default(),
        line: None,
    });
    false
}

/// Whether `source`'s frame may navigate `target`'s, as `source`'s sandbox
/// has it (Blink's `LocalFrame::CanNavigate`, HTML's "allowed to
/// navigate"): its own, any below it, an auxiliary top-level window whose
/// one permitted sandboxed navigator is `source`, and `source`'s own
/// top-level browsing context with `allow-top-navigation` (or
/// `-by-user-activation` and the user's activation); not another, its
/// ancestors, siblings, or another tab's top-level window. What it may not
/// the console is told of, at the script asking.
pub(crate) fn sandbox_allows_navigation<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    source: dom::NodeRef<'gc>,
    target: dom::NodeRef<'gc>,
) -> bool {
    use protocol::sandbox::SandboxFlags;
    let flags = document_sandbox(cx, source);
    if elise::Gc::ptr_eq(source, target) || !flags.contains(SandboxFlags::NAVIGATION) {
        return true;
    }
    let source_window = cx.window_of(source);
    let target_window = cx.window_of(target);
    // Below it: `source`'s own frame on the way up from `target`'s (including
    // through any remote parent in between).
    let mut below = false;
    if let (Some(source_window), Some(target_window)) = (source_window, target_window) {
        let mut at = dom::DomWindow::Local(target_window);
        // A frame tree is fewer than u16::MAX deep.
        for _ in 0..u16::MAX {
            let Some(parent) = parent_of(cx, at) else {
                break;
            };
            if parent.ptr_eq(source_window.into()) {
                below = true;
                break;
            }
            at = parent;
        }
    } else {
        let mut at = target;
        // A frame tree is fewer than u16::MAX deep.
        for _ in 0..u16::MAX {
            let Some(owner) = cx.frame_owner(at) else {
                break;
            };
            at = cx.document_of(owner);
            if elise::Gc::ptr_eq(at, source) {
                below = true;
                break;
            }
        }
    }
    if below {
        return true;
    }
    // HTML's "one permitted sandboxed navigator": the sandboxed browsing
    // context that created `target` as an auxiliary top-level browsing context.
    if let (Some(source_window), Some(target_window)) = (source_window, target_window)
        && cx
            .window_permitted_sandboxed_navigator(target_window)
            .is_some_and(|navigator| navigator.ptr_eq(source_window.into()))
    {
        return true;
    }
    // Only `source`'s own top-level browsing context counts as `top` for
    // `allow-top-navigation` / `allow-top-navigation-by-user-activation`
    // (never a local root under a remote parent or another tab's top-level).
    let top = match (source_window, target_window) {
        (Some(source_window), Some(target_window)) => {
            top_of(cx, source_window.into()).ptr_eq(target_window.into())
        }
        _ => false,
    };
    let target_origin = cx
        .document_origin(target)
        .map_or_else(|| "null".to_owned(), |origin| origin.ascii_serialization());
    refuse_sandboxed_navigation(cx, source, flags, top, Some(target_origin))
}

/// Whether `source`'s frame may navigate the frame of `target`, a window
/// of another process, as `source`'s sandbox has it: as
/// `sandbox_allows_navigation`, by where the frame is in the tree this
/// process mirrors (Blink's `Frame::CanNavigate` with a `RemoteFrame`).
pub(crate) fn sandbox_allows_remote_navigation<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    source: dom::NodeRef<'gc>,
    target: elise::Gc<'gc, dom::RemoteWindow>,
) -> bool {
    use protocol::sandbox::SandboxFlags;
    let flags = document_sandbox(cx, source);
    if !flags.contains(SandboxFlags::NAVIGATION) {
        return true;
    }
    // Below it: its own window on the way up from the target's.
    let source_window = cx.window_of(source);
    let mut at = dom::DomWindow::Remote(target);
    // A frame tree is fewer than u16::MAX deep.
    for _ in 0..u16::MAX {
        let Some(parent) = parent_of(cx, at) else {
            break;
        };
        if source_window.is_some_and(|window| parent.ptr_eq(window.into())) {
            return true;
        }
        at = parent;
    }
    // HTML's "one permitted sandboxed navigator".
    if source_window.is_some_and(|window| {
        cx.remote_window_permitted_sandboxed_navigator(target)
            .is_some_and(|navigator| navigator.ptr_eq(window.into()))
    }) {
        return true;
    }
    let top = source_window.is_some_and(|window| top_of(cx, window.into()).ptr_eq(target.into()));
    refuse_sandboxed_navigation(cx, source, flags, top, None)
}

/// Whether a navigation by `source`'s sandboxed frame (`flags`) of a frame
/// that is neither its own nor below it goes: only the top-level one's
/// (`top`), with `allow-top-navigation` (or `-by-user-activation` and the
/// user's activation). What doesn't the console is told of, with the
/// origin of a local target frame (cross-process remote targets do not
/// replicate their origin to this process).
fn refuse_sandboxed_navigation<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    source: dom::NodeRef<'gc>,
    flags: protocol::sandbox::SandboxFlags,
    top: bool,
    target_origin: Option<String>,
) -> bool {
    use protocol::sandbox::SandboxFlags;
    let reason = if !top {
        "The frame attempting navigation is sandboxed, and is therefore disallowed from navigating its ancestors."
    } else if flags.contains(SandboxFlags::TOP_NAVIGATION)
        && flags.contains(SandboxFlags::TOP_NAVIGATION_BY_USER_ACTIVATION)
    {
        "The frame attempting navigation of the top-level window is sandboxed, but the flag of 'allow-top-navigation' or 'allow-top-navigation-by-user-activation' is not set."
    } else if flags.contains(SandboxFlags::TOP_NAVIGATION)
        && !cx
            .window_of(source)
            .is_some_and(|window| cx.has_transient_activation(window))
    {
        "The frame attempting navigation of the top-level window is sandboxed with the 'allow-top-navigation-by-user-activation' flag, but has no user activation (aka gesture). See https://www.chromestatus.com/feature/5629582019395584."
    } else {
        return true;
    };
    let source_url = cx
        .document_url(source)
        .map(|url| url.to_string())
        .unwrap_or_default();
    let text = match target_origin {
        Some(origin) => format!(
            "Unsafe attempt to initiate navigation for frame with origin '{origin}' from frame with URL '{source_url}'. {reason}\n"
        ),
        None => format!(
            "Unsafe attempt to initiate navigation for remote frame from frame with URL '{source_url}'. {reason}\n"
        ),
    };
    cx.add_console_note_at_script(dom::ConsoleNote {
        document: Some(cx.node_id(source)),
        source: dom::ConsoleSource::JavaScript,
        level: dom::ConsoleLevel::Error,
        text,
        url: source_url,
        line: None,
    });
    false
}

/// A new document `document` is at `url` (none for one with no URL),
/// sandboxed by `flags`, and its origin is decided, once, from them and
/// `source` (`Cx::commit_document_origin`): a new opaque one with the
/// origin flag; else `source`'s, the document it has its origin from (an
/// `about:` or `javascript:` document's creator, a document script makes
/// with no window its maker); else its URL's. Every document a host or
/// script makes comes through here.
pub fn commit_document<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
    url: Option<&str>,
    flags: protocol::sandbox::SandboxFlags,
    source: Option<dom::NodeRef<'gc>>,
) {
    use protocol::sandbox::SandboxFlags;
    set_document_sandbox(cx, document, flags);
    cx.commit_document_origin(document, url, flags.contains(SandboxFlags::ORIGIN), source);
}

/// `document` is sandboxed by `flags`: the DOM keeps them (what its
/// windows and child frames are sandboxed by), scripting disabled for it
/// with the scripts flag. Its origin is not theirs to change: one
/// sandboxed into an origin of its own is made so (`commit_document`).
pub fn set_document_sandbox<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
    flags: protocol::sandbox::SandboxFlags,
) {
    use protocol::sandbox::SandboxFlags;
    cx.set_sandbox(
        document,
        flags.bits(),
        flags.contains(SandboxFlags::SCRIPTS),
    );
}

/// `document`'s realm has the cross-origin isolated capability, or not, as
/// its host committed it (`CommitNavigation`'s `cross_origin_isolated`).
pub fn set_document_cross_origin_isolated<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
    cross_origin_isolated: bool,
) {
    if let Some(window) = cx.window_of(document) {
        cx.set_context_cross_origin_isolated(cx.window_context(window), cross_origin_isolated);
    }
}

/// Whether `document`'s realm has the cross-origin isolated capability.
pub fn document_cross_origin_isolated<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
) -> bool {
    cx.window_of(document)
        .is_some_and(|window| cx.context_cross_origin_isolated(cx.window_context(window)))
}

/// Sets whether `document`'s realm is a secure context
/// (`CommitNavigation`'s `is_secure_context`).
pub fn set_document_is_secure_context<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
    is_secure_context: bool,
) {
    if let Some(window) = cx.window_of(document) {
        cx.set_context_is_secure_context(cx.window_context(window), is_secure_context);
    }
}

/// Whether `document`'s realm is a secure context.
pub fn document_is_secure_context<'gc>(cx: &dom::Cx<'_, 'gc>, document: dom::NodeRef<'gc>) -> bool {
    cx.window_of(document)
        .is_some_and(|window| cx.context_is_secure_context(cx.window_context(window)))
}

/// Whether `url` parses as a potentially trustworthy URL (W3C Secure
/// Contexts); used as the default for standalone `create_window` helpers that
/// do not receive a browser-computed flag.
pub fn is_url_potentially_trustworthy(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|parsed| site::is_potentially_trustworthy_url(&parsed))
}

/// What `document` is sandboxed by, as its host committed it (the DOM's
/// bits, read as flags).
pub fn document_sandbox<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
) -> protocol::sandbox::SandboxFlags {
    protocol::sandbox::SandboxFlags::from_bits(cx.sandbox_flags(document))
}

/// `document`'s origin, as its URL's (`dom`'s `document_origin`): none
/// without one.
pub fn origin<'gc>(cx: &dom::Cx<'_, 'gc>, document: dom::NodeRef<'gc>) -> Option<url::Origin> {
    cx.document_origin(document)
}

/// Whether `a` and `b` are of the same origin: one origin (the object
/// they share), or the same tuple (an opaque one is no other's).
pub fn same_origin<'gc>(cx: &dom::Cx<'_, 'gc>, a: dom::NodeRef<'gc>, b: dom::NodeRef<'gc>) -> bool {
    cx.same_origin(a, b)
}

/// Whether `a` and `b` are same origin-domain (HTML's "same origin-domain";
/// Blink's `SecurityOrigin::IsSameOriginDomainWith`): one origin (a shared
/// opaque one too); else neither opaque, and by `document.domain` if both
/// set it, by the tuple if neither did.
pub fn same_origin_domain<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    a: dom::NodeRef<'gc>,
    b: dom::NodeRef<'gc>,
) -> bool {
    cx.same_origin_domain(a, b)
}

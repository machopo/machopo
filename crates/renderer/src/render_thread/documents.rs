//! The DOM's side of the renderer: a navigation commits a document of
//! the DOM (`FrameDocument`) in a realm of the DOM's engine
//! (`dom_api::ScriptEngine`), parsed by the parser that pauses for
//! scripts (`html::parser::Parser`), its parser-blocking and deferred
//! classic scripts run in order (an external one fetched first, none while
//! a stylesheet blocks scripts), the DOM's other external scripts fetched
//! as the engine sends them (`RendererLoadSink::start_script_fetch`),
//! shown by its own frame view (`FrameView`: style, layout and paint of
//! the DOM), told to DevTools' `Page` agent as the main frame; its
//! iframes' child frames load and show their documents alike
//! (`render_frame`'s `RenderFrames`, a table of the frames).

use std::rc::Rc;
use std::sync::Arc;

use base::memory::{self, Part};
use compositor::{DocumentId, SharedImages};
use dom::{Dom, NodeRoot};
use dom_api::FrameLayout as _;
use dom_api::document_loader::ParseOutcome;
use dom_api::{
    AdvanceFocusResult, ChildNavigation, EngineKeyResult, FrameId, KeyInput, MouseAction,
    MouseInput, ScriptEngine, WheelInput,
};
use gfx::PointF;
use protocol::content_security_policy::WireCspViolation;
use protocol::control_channel::BrowserSender;
use protocol::input::{InputEvent, Modifiers, MouseButton};
use protocol::network::{
    CredentialsMode, LoadResult, RequestDestination, RequestMode, ResourceRequest, ResponseTainting,
};
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{
    CursorType, MenuItem, MenuItemKind, PopupMenu, PopupMenuResult, RendererHostMsg,
};
use protocol::request::{RequestFailure, Responder};
use protocol::{DevToolsFrameToken, LocalFrameToken};
use url::Url;

use super::document_body::{BodyRead, DocumentBody, NavigationBody};
use super::network_agent::RequestFrame;
use super::page_agent::{FrameInfo, FrameResources};
use super::{ActiveRoot, RenderThread, ShownPopup, SwapPromise};
use crate::document;
use crate::frame_view::{Frame, FrameView};
use crate::initiator::Initiator;
use crate::resource_timing::{AskedResource, LoadEnd, response_of};
use crate::svg_image::SvgImage;
use crate::task_queue::{InternalTask, TaskQueues};

/// A committed document of the DOM: its navigation (its URL is the
/// DOM's, `document_url`), its parser until the input is all parsed, its parser-blocking script and
/// deferred scripts. A child frame's parent and iframe are the engine's
/// (`RenderThread::child_parent`).
pub(super) struct FrameDocument {
    /// The browsing context it is the document of.
    frame: FrameId,
    navigation_id: u64,
    /// Its MIME type and markup as they came, for DevTools (the markup
    /// once its body has all come: the engine's loading of it has it until
    /// then, `document_source`).
    mime_type: String,
    source: Rc<str>,
    /// Its body, until it has all come and its load has ended: what of it
    /// comes is handed to the engine's loading of the document, whose
    /// parser waits for the rest.
    body: Option<DocumentBody>,
    /// Its window's time origin, on the renderer's clock.
    time_origin: f64,
    /// The document; its view is the engine's (`engine_frame`).
    document: NodeRoot,
    /// The DOM's tree version the rendering was last asked for at, and its
    /// intersection observations' (an observer made, a target observed:
    /// the next rendering update computes them).
    pub(super) rendered_version: u64,
    rendered_intersections: u64,
    /// The DOM's resize observations' version the rendering was last asked
    /// for at (a target observed: the next rendering update gathers it).
    rendered_resizes: u64,
    /// How many times its canvases drew when the rendering was last asked
    /// for, or last updated.
    rendered_canvas_draws: u64,
    /// `DidFinishLoad` went: its load ended (the DOM's,
    /// `LoadProgress::Loaded`), told once (`tell_load`).
    load_told: bool,
    /// `DidFinishLoad` said the root element had `reftest-wait`:
    /// `ReftestWaitEnded` goes with the frame that shows it gone.
    waiting_for_reftest: bool,
    /// What the document's text was decoded as: its sheets' default.
    encoding: &'static encoding_rs::Encoding,
    /// When its network goes quiet, for DevTools (Blink's
    /// `IdlenessDetector`, one a frame), from `DOMContentLoaded` on.
    idleness: crate::idleness_detector::IdlenessDetector,
    /// The subresources it loaded, for DevTools' `Page.getResourceTree`
    /// (shared with what the `Page` agent was told: copied as it changes
    /// after).
    resources: Rc<FrameResources>,
    /// A child frame's initial `about:blank`, which no navigation brought.
    initial: bool,
}

impl FrameDocument {
    /// `frame`'s new document, loading: nothing asked for, run or rendered
    /// yet.
    fn new(
        frame: FrameId,
        mime_type: &str,
        source: Rc<str>,
        document: NodeRoot,
        encoding: &'static encoding_rs::Encoding,
    ) -> Self {
        Self {
            frame,
            navigation_id: 0,
            mime_type: mime_type.to_owned(),
            source,
            body: None,
            time_origin: 0.0,
            document,
            rendered_version: 0,
            rendered_intersections: 0,
            rendered_resizes: 0,
            rendered_canvas_draws: 0,
            load_told: false,
            waiting_for_reftest: false,
            encoding,
            idleness: crate::idleness_detector::IdlenessDetector::default(),
            resources: Rc::default(),
            initial: false,
        }
    }

    pub(super) fn navigation_id(&self) -> u64 {
        self.navigation_id
    }

    /// `frame`'s document `document`, of no parser: the frames' table's
    /// tests'.
    #[cfg(test)]
    pub(super) fn for_test(frame: FrameId, document: NodeRoot) -> Self {
        Self::new(
            frame,
            "text/html",
            Rc::from(""),
            document,
            encoding_rs::UTF_8,
        )
    }

    /// The DOM's document it is of.
    #[cfg(test)]
    pub(super) fn node(&self) -> &NodeRoot {
        &self.document
    }
}

use protocol::renderer::RENDERER_COMMIT;

/// A child frame's document as the browser sent it: its URL (an error
/// page's own), its type and its body.
pub(super) struct ChildDocument<'a> {
    pub(super) url: Url,
    pub(super) mime_type: &'a str,
    pub(super) charset: Option<&'a str>,
    pub(super) body: NavigationBody,
}

/// What a child frame's document the browser loaded commits with: its
/// time origin (when its navigation started) and navigation timing, its
/// response's `Content-Language`, its loader (the navigation, for
/// DevTools), and what the browser hears it committed
/// (`DidCommitNavigation`: its token, the navigation and its URL).
pub(super) struct ChildCommit<'a> {
    /// What answers the browser's commit: the frame's
    /// `DidCommitNavigation`; let go of unanswered (the commit was
    /// dropped), the browser hears the request failed.
    pub(super) answer: Responder<BrowserSender>,
    pub(super) time_origin: f64,
    pub(super) timing: crate::navigation_timing::NavigationTiming,
    pub(super) content_language: Option<&'a str>,
    pub(super) navigation_id: u64,
    pub(super) token: LocalFrameToken,
    pub(super) url: String,
    /// The document it has its origin from, if not its URL or its parent.
    pub(super) origin_source: Option<NodeRoot>,
    /// Its item's state, and where its entry is in the session history.
    pub(super) history: protocol::renderer::HistoryEntryParams,
    /// History state with immediately adopted browser blob grants extracted
    /// when `CommitNavigation` was received.
    pub(super) history_state: Option<dom::StoredSerializedValue>,
    /// Navigation load type (Standard / Reload / BackForward) for history
    /// scroll restoration.
    pub(super) navigation_type: protocol::renderer::FrameLoadType,
    /// The loader the browser gave it.
    pub(super) loader: u64,
    /// What it is sandboxed by, as the browser worked it out.
    pub(super) sandbox: protocol::sandbox::SandboxFlags,
    /// Its realm has the cross-origin isolated capability, as the browser
    /// worked it out.
    pub(super) cross_origin_isolated: bool,
    /// Its realm is a secure context, as the browser worked it out across the
    /// full ancestor chain.
    pub(super) is_secure_context: bool,
    /// Whether this document prohibits mixed security contexts.
    pub(super) prohibits_mixed_security_contexts: bool,
    /// Effective `block-all-mixed-content` / `upgrade-insecure-requests` policy.
    pub(super) insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    /// Its agent cluster is origin-keyed, as the browser decided for its
    /// browsing instance.
    pub(super) origin_agent_cluster: bool,
    /// Committed `Document.referrer` string (empty when omitted).
    pub(super) referrer: &'a str,
    /// Initial `PolicyContainer` referrer policy of the committed document.
    pub(super) referrer_policy: protocol::network::ReferrerPolicy,
    /// Browser-authoritative Permissions Policy of the committed document.
    pub(super) permissions_policy: &'a protocol::permissions_policy::WirePermissionsPolicy,
    /// Content Security Policies of the committed document.
    pub(super) content_security_policies: &'a Arc<[site::csp::Policy]>,
    /// The user acted on the page before, for this one too, as the browser
    /// worked it out.
    pub(super) user_activated: bool,
}

enum DocumentPermissionsPolicy<'a> {
    Wire(&'a protocol::permissions_policy::WirePermissionsPolicy),
    Preserved(site::PermissionsPolicy),
}

/// A committed document's content type (its MIME type's essence: the
/// type and subtype, lowercased), the encoding its bytes were decoded as
/// (`contentType`, `characterSet`), and its response's `Content-Language`
/// (its content language: `:lang()`'s, with no `lang` around).
#[expect(
    clippy::too_many_arguments,
    reason = "applies all committed document metadata fields in one DOM mutation"
)]
fn set_document_metadata(
    dom: &mut Dom,
    document: &NodeRoot,
    mime_type: &str,
    encoding: &'static encoding_rs::Encoding,
    content_language: Option<&str>,
    referrer: &str,
    referrer_policy: protocol::network::ReferrerPolicy,
    permissions_policy: DocumentPermissionsPolicy<'_>,
    content_security_policies: Arc<[site::csp::Policy]>,
    prohibits_mixed_security_contexts: bool,
    insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
) {
    let essence = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    dom.mutate(|cx| {
        let document = document.get(cx.gc);
        if !essence.is_empty() {
            cx.set_document_content_type(document, &essence);
        }
        cx.set_document_encoding(document, encoding);
        cx.set_content_language(document, content_language);
        cx.set_document_referrer(document, referrer);
        cx.set_document_referrer_policy(document, referrer_policy);
        let policy = match permissions_policy {
            DocumentPermissionsPolicy::Wire(wire) => {
                let origin = cx
                    .document_origin(document)
                    .unwrap_or_else(url::Origin::new_opaque);
                wire.to_site(origin)
            }
            DocumentPermissionsPolicy::Preserved(policy) => policy,
        };
        cx.set_document_permissions_policy(document, policy);
        // What its policies had that isn't a policy's, as each context
        // that gets them says (the browser's copy keeps no errors).
        cx.note_csp_parse_errors(document, &content_security_policies);
        cx.set_document_content_security_policies(document, content_security_policies);
        cx.set_document_prohibits_mixed_security_contexts(
            document,
            prohibits_mixed_security_contexts,
        );
        cx.set_document_insecure_requests_policy(document, insecure_requests_policy);
    });
}

/// Whether the user acted on the page before `document` in its frame, for this
/// one too, as its commit says.
fn set_user_activated(dom: &mut Dom, document: &NodeRoot, activated: bool) {
    dom.mutate(|cx| {
        if let Some(frame) = cx.frame_of_document(document.get(cx.gc)) {
            cx.set_frame_user_activated(frame, activated);
        }
    });
}

/// The main frame, DevTools' `token`, and its document of navigation
/// `navigation_id` as DevTools tells them; none before DevTools gave the
/// frame its token.
#[expect(
    clippy::too_many_arguments,
    reason = "assembles a FrameInfo snapshot from navigation metadata fields"
)]
fn main_frame_info(
    token: Option<DevToolsFrameToken>,
    navigation_id: u64,
    url: &Url,
    mime_type: &str,
    source: &Rc<str>,
    resources: &Rc<FrameResources>,
    cross_origin_isolated: bool,
    is_secure_context: bool,
    sandboxed_origin: bool,
) -> Option<FrameInfo> {
    let token = token?;
    // As Blink's `SecurityOrigin::ToRawString`: an opaque one's scheme
    // and host are empty.
    let origin = if sandboxed_origin {
        "://".to_owned()
    } else {
        match url.origin() {
            origin @ url::Origin::Tuple(..) => origin.ascii_serialization(),
            url::Origin::Opaque(_) => "://".to_owned(),
        }
    };
    Some(FrameInfo {
        id: token.to_string(),
        parent_id: None,
        loader_id: navigation_id.to_string(),
        document: navigation_id,
        name: None,
        initial: false,
        navigating: false,
        url: url.to_string(),
        origin,
        mime_type: mime_type.to_owned(),
        secure_context: super::devtools::secure_context(url.as_str(), is_secure_context, None),
        cross_origin_isolated,
        source: source.clone(),
        resources: resources.clone(),
    })
}

/// The frame's lifecycle brought up to date and its paint handed to its
/// widget's layers, DevTools' overlay over them (Blink's
/// `WebFrameWidgetImpl::UpdateLifecycle` and `LayerTreeHost::DoUpdateLayers`):
/// what the event loop's rendering update and script paused's draw alike,
/// before they commit.
/// `frames`: the frames as they are now, for DevTools' `CSS` to list the
/// sheets of (none: the `DOM` agent's, as last told: while script is
/// paused, when the engine's frames can't be asked).
pub(super) fn update_lifecycle_and_layers(
    dom: &mut Dom,
    frame: &mut Frame,
    overlay_agent: &super::overlay_agent::OverlayAgent,
    css_agent: &super::css_agent::CssAgent,
    frames: Option<&[super::dom_agent::DomFrame]>,
    sync_remote_visuals: bool,
) {
    let lifecycle = trace_event::trace_event!("WebFrameWidgetImpl::UpdateLifecycle");
    // What the canvases shown recorded, onto their bitmaps.
    trace_event::in_scope(trace_event::trace_event!("canvas::flush_shown"), || {
        frame.flush_shown_canvases(dom)
    });
    frame.widget.rendered_tree_version = dom.read(|cx| cx.tree_version());
    let output = frame.update_all_lifecycle_phases(dom, sync_remote_visuals);
    drop(lifecycle);
    // The pseudo-elements that came and went, for DevTools' `DOM`; the
    // node its Computed pane follows, if its style changed, and the sheets,
    // if they did.
    css_agent.dom_agent().lifecycle_updated(dom, frame);
    css_agent.styles_updated(dom, frame);
    css_agent.sheets_updated(dom, frame, frames);
    let update_layers = trace_event::trace_event!("LayerTreeHost::DoUpdateLayers");
    let unchanged = frame
        .widget
        .painted
        .as_ref()
        .is_some_and(|last| Arc::ptr_eq(last, &output));
    // DevTools' overlay, over the page's layers, drawn again only as it
    // changes.
    frame.widget.overlay_version = overlay_agent.version();
    let overlay = dom.read(|cx| overlay_agent.layer(cx, frame));
    let overlay_changed = overlay.is_some();
    if let Some(layer) = overlay {
        frame.widget.overlay_layer = layer;
    }
    let Frame { view, widget, .. } = frame;
    let canvas_background = output.canvas_background;
    if !unchanged || overlay_changed {
        let mut layers = output.layers.clone();
        layers.extend(widget.overlay_layer.clone().map(compositor::Layer::from));
        widget
            .layer_tree_host
            .set_layers(layers, output.property_trees.clone());
        widget.painted = Some(output);
    }
    let host = &mut widget.layer_tree_host;
    let images = Arc::clone(host.shared_images());
    for (layer, texture) in view.show_canvas_layers(dom, &images) {
        host.set_texture(layer, texture);
    }
    host.set_scroll_offsets(view.compositor_scroll_offsets());
    host.set_background_color(if view.is_main_frame() {
        gfx::Color::WHITE
    } else {
        gfx::Color::TRANSPARENT
    });
    host.set_gutter_color(gutter_color_for(view.is_main_frame(), canvas_background));
    // The compositor's position, from the document's start: the offset and
    // the scroll origin (cc's scroll position).
    let (offset, origin) = (view.viewport_scroll_offset(), view.viewport_scroll_origin());
    host.set_root_scroll_offset(gfx::PointF::new(offset.x + origin.x, offset.y + origin.y));
    host.set_root_scroll_origin(origin);
    host.set_document_id(view.document_id());
    host.set_viewport_scroll_node(view.viewport_scroll_node());
    host.set_viewport_is_rtl(view.viewport_is_rtl());
    host.set_viewport_scrollbars(view.viewport_scrollbars());
    host.set_animated_next_frames(view.animated_next_frames());
    for cmd in view.take_compositor_smooth_scrolls() {
        host.queue_smooth_scroll(cmd);
    }
    drop(update_layers);
}

/// Converts a local root's physical `viewport_intersection` and `throttled`
/// status from [`VisualProperties`] into its CSS-pixel visible slice.
fn parent_viewport_intersection_css(
    props: &protocol::renderer::VisualProperties,
) -> Option<gfx::RectF> {
    if props.throttled {
        Some(gfx::RectF::default())
    } else {
        props.viewport_intersection.map(|phys| {
            let dsf = props.device_scale_factor.max(f32::EPSILON);
            gfx::RectF::new(
                phys.x / dsf,
                phys.y / dsf,
                phys.width / dsf,
                phys.height / dsf,
            )
        })
    }
}

/// Computes the gutter fill color for a local root's
/// `CompositorFrameMetadata::gutter_color`: main frames composite their canvas
/// background over opaque white, whereas out-of-process subframes preserve
/// their raw canvas background (or transparent when unset) so Viz never
/// double-blends inside the subframe or obscures transparent embeds.
pub(super) fn gutter_color_for(
    is_main_frame: bool,
    canvas_background: Option<gfx::Color>,
) -> gfx::Color {
    if !is_main_frame {
        return canvas_background.unwrap_or(gfx::Color::TRANSPARENT);
    }
    match canvas_background {
        None => gfx::Color::WHITE,
        Some(c) if c.a == 255 => c,
        Some(c) => {
            let a = u32::from(c.a);
            let inv_a = 255_u32.saturating_sub(a);
            let blend = |ch: u8| {
                let num = u32::from(ch)
                    .saturating_mul(a)
                    .saturating_add(255_u32.saturating_mul(inv_a))
                    .saturating_add(127);
                u8::try_from(num / 255).unwrap_or(255)
            };
            gfx::Color::rgb(blend(c.r), blend(c.g), blend(c.b))
        }
    }
}

pub(super) fn engine_frame(
    engine: &mut Option<Box<dyn ScriptEngine>>,
    root: Option<FrameId>,
) -> Option<(&mut Dom, &mut Frame)> {
    let root = root?;
    let (dom, layout) = engine.as_mut()?.local_root(root)?.into_dom_and_layout();
    Some((dom, layout?.as_any_mut().downcast_mut::<Frame>()?))
}

impl ActiveRoot<'_> {
    /// `commit_navigation` for the DOM: a new realm and document at
    /// `url` (its time origin the navigation's start, `time_origin` on the
    /// renderer's clock), the decoded body pushed to its parser, then
    /// parsed and its scripts run.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_document_navigation(
        &mut self,
        navigation_id: u64,
        url: String,
        reported_url: String,
        origin_source: Option<NodeRoot>,
        mime_type: &str,
        charset: Option<&str>,
        content_language: Option<&str>,
        body: NavigationBody,
        history: &protocol::renderer::HistoryEntryParams,
        history_state: Option<dom::StoredSerializedValue>,
        time_origin: f64,
        timing: &crate::navigation_timing::NavigationTiming,
        loader: u64,
        navigation_type: protocol::renderer::FrameLoadType,
        sandbox: protocol::sandbox::SandboxFlags,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        prohibits_mixed_security_contexts: bool,
        insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
        origin_agent_cluster: bool,
        script_engine: ScriptEngineKind,
        frame_name: Option<&str>,
        referrer: &str,
        referrer_policy: protocol::network::ReferrerPolicy,
        permissions_policy: &protocol::permissions_policy::WirePermissionsPolicy,
        content_security_policies: &Arc<[site::csp::Policy]>,
        user_activated: bool,
        answer: Responder<BrowserSender>,
    ) {
        let _span = trace_event::info_event!("commit_navigation", %url);
        let bypass_cache =
            navigation_type == protocol::renderer::FrameLoadType::ReloadBypassingCache;
        let document_id = crate::frame_view::next_document_id();
        let wasm = self.thread.script_engine.wasm_engine.is_some()
            && script_engine == ScriptEngineKind::Wasm;
        let had_document = self.root.render_frames.top_document().is_some();
        if had_document {
            // Flush the outgoing document's (and local subframes') viewport
            // scroll offsets to the browser before `DidCommitNavigation`
            // advances the active session history entry.
            self.sync_scroll_state(true);
        }
        let previous = self.top_document_url();
        let top = self
            .root
            .root_frame
            .expect("CreateLocalRoot and ensure_engine before CommitNavigation");
        // Drop any caret blink scheduled for the outgoing document so it does
        // not keep firing after the new document commits without a caret.
        self.root.next_caret_blink = None;
        let initial_focus_target = if had_document {
            let was_local = self
                .engine
                .as_mut()
                .and_then(|engine| engine.local_root(top))
                .is_some_and(|mut lr| lr.is_locally_focused());
            if was_local {
                protocol::renderer::FocusedFrameTarget::Local(self.root.token)
            } else {
                protocol::renderer::FocusedFrameTarget::Elsewhere
            }
        } else {
            self.root.initial_focused_frame
        };
        self.root.initial_focused_frame = initial_focus_target;
        let page = self.page.page_id.expect("page");
        let engine = self.engine.as_mut().expect("engine ensured before commit");
        // The system's focus may have come before the first document (and
        // its engine): the window starts with it.
        engine.set_page_focused(page, self.page.page_focused);
        // And the page's visibility (a background tab opens hidden).
        engine.set_page_visible(page, !self.page.page_hidden);
        let more = body.pipe.is_some();
        let (body, start) = DocumentBody::new(body);
        let source: Rc<str> = Rc::from("");
        let document_url =
            Url::parse(&url).unwrap_or_else(|_| Url::parse("about:blank").expect("about:blank"));
        let origin = self
            .thread
            .clock
            .instant_at(time_origin)
            .unwrap_or(self.thread.clock.start());
        // The realm before it goes, and the blob URLs it made.
        self.thread.blob_urls.revoke_frame(top);
        // DevTools hears of the frame's new document before its realm (as
        // Chrome tells `Page.frameNavigated` before
        // `Runtime.executionContextCreated`): the old document's frames go
        // with it.
        if !self.root.devtools_sessions.is_empty()
            && let Some(main) = main_frame_info(
                self.root.render_frames.top_devtools_token(),
                navigation_id,
                &document_url,
                mime_type,
                &source,
                &Rc::default(),
                cross_origin_isolated,
                is_secure_context,
                sandbox.contains(protocol::sandbox::SandboxFlags::ORIGIN),
            )
        {
            self.root.page_agent.update(vec![main]);
        }
        // The document it shows unloaded first, its `unload` timed.
        let unloaded = engine.unload_document(top);
        // Only this local root's in-flight `fetch()`es go with its documents.
        self.cancel_sent_fetches_for_root();
        let engine = self.engine.as_mut().expect("engine ensured before commit");
        let clock = self.thread.clock;
        let unloaded = unloaded.map(|(start, end)| (clock.at(start), clock.at(end)));
        let timing = crate::navigation_timing::with_unload(
            timing.clone(),
            unloaded,
            previous.as_ref(),
            &document_url,
        );
        // Sandboxed, of the origin the commit says it has from another
        // document if it does, and with its realm's capability as the
        // browser worked it out, before it is parsed (`<noscript>`) or any
        // of its script runs.
        let document = engine
            .create_sandboxed_window(
                top,
                document_url.as_str(),
                origin,
                sandbox,
                cross_origin_isolated,
                is_secure_context,
                origin_agent_cluster,
                origin_source.as_ref(),
            )
            .expect("the top-level frame is the engine's");
        if let Some(mut lr) = engine.local_root(top) {
            lr.init_focused_frame(initial_focus_target);
        }
        // Carry the browser's `FrameTreeNode` name across a process swap (when
        // this local root has not shown a document yet). Same-process
        // navigations preserve `window.name` in the engine directly so a
        // script write after `location = ...` is not overwritten by an older
        // `CommitNavigation`.
        if !had_document
            && let Some(name) = frame_name.or_else(|| {
                (!self.root.replication.name.is_empty())
                    .then_some(self.root.replication.name.as_str())
            })
        {
            engine.set_frame_name(top, name);
        }
        // Its loading: its body decoded as its start says, and parsed.
        let loading = dom_api::DocumentLoader::new(
            engine.dom_mut(),
            &document,
            false,
            mime_type,
            charset,
            &start,
            more,
            None,
        );
        let loading = if wasm {
            loading.with_wasm_scripts()
        } else {
            loading
        };
        let document_encoding = loading.encoding();
        engine.set_document_loader(top, loading);
        let document_node = engine.dom_mut().read(|cx| cx.node_id(document.get(cx.gc)));
        self.root.dom_agent.document_committed(document_node);
        engine.set_navigation_timing(
            top,
            crate::navigation_timing::document_timing(
                &timing,
                time_origin,
                self.thread.clock.now(),
            ),
        );
        set_document_metadata(
            engine.dom_mut(),
            &document,
            mime_type,
            document_encoding,
            content_language,
            referrer,
            referrer_policy,
            DocumentPermissionsPolicy::Wire(permissions_policy),
            Arc::clone(content_security_policies),
            prohibits_mixed_security_contexts,
            insecure_requests_policy,
        );
        set_user_activated(engine.dom_mut(), &document, user_activated);
        // Where its entry is in the session history, and its state.
        engine.set_session_history(
            page,
            self.page.own_history_entries.place(
                history.index,
                history.length,
                history.entries_heard,
            ),
        );
        engine.restore_history(top, history_state, history.manual_scroll_restoration);
        let node = engine.dom_mut().read(|cx| cx.node_id(document.get(cx.gc)));
        // Its subresources, its scripts' as it parses too, go through the
        // browser's loader for it.
        engine.dom_mut().mutate(|cx| {
            cx.set_document_loader(
                document.get(cx.gc),
                dom::DocumentLoader {
                    loader,
                    navigation: Some(navigation_id),
                },
            );
            if bypass_cache {
                cx.set_reloaded_past_cache(document.get(cx.gc));
            }
        });
        let mut view = FrameView::new(
            document.clone(),
            node,
            document_id,
            self.thread.system_colors,
        );
        view.configure_history_scroll_restoration(
            navigation_type,
            history.manual_scroll_restoration,
            history.scroll_offset,
        );
        view.set_style_pool(Arc::clone(&self.thread.style_pool));
        view.set_web_fonts(self.thread.web_fonts.clone());
        view.set_smooth_scroll_gestures(!self.thread.automation && !self.thread.web_tests);
        view.set_is_main_frame(self.root.is_main_frame);
        let _ = view.set_visible(
            !self.root.hidden && !self.root.visual_properties.throttled,
            std::time::Instant::now(),
        );
        let mut lr = engine.local_root(top).expect("local root");
        match lr
            .dom_and_layout()
            .1
            .and_then(|layout| layout.as_any_mut().downcast_mut::<Frame>())
        {
            Some(frame) => frame.show(view, node),
            None => {
                let widget = self
                    .root
                    .widget
                    .take()
                    .expect("the local root's widget, before any frame");
                let frame = Frame::new(
                    view,
                    node,
                    Rc::clone(&self.thread.shared),
                    widget,
                    self.root.token,
                );
                lr.set_layout(Box::new(frame));
            }
        }
        // What `isInputPending()` reads: update the drawn document in place on
        // the monitor bound when this local root was created.
        self.root.pending_input_drawn.set(Some((document_id, node)));
        self.set_viewport();
        // Shown till a frame of this one is drawn, the compositor's layers
        // are the document's before: told at once, so input it would handle
        // with them comes here, for this one.
        self.widget().layer_tree_host.document_committed();
        self.root.frames_changed = true;
        self.root.render_frames.commit_top(
            top,
            FrameDocument {
                navigation_id,
                body: Some(body),
                time_origin,
                ..FrameDocument::new(top, mime_type, source, document, document_encoding)
            },
        );
        self.request_main_frame();
        if let Some(engine) = self.engine.as_mut() {
            self.thread.flush_pending_csp_reports(engine.dom_mut());
        }
        if let Some(frame) = self.root.render_frames.top_local_token() {
            let url = protocol::BoundedUrl::try_new(reported_url)
                .unwrap_or_else(|_| protocol::blocked_url());
            answer.respond(|_| RendererHostMsg::DidCommitNavigation {
                frame,
                navigation_id,
                url,
            });
        }
        self.set_cursor(CursorType::Pointer);
        if self.root.is_main_frame {
            self.start_new_content_rendering_timeout();
        }
        self.start_body(top, start);
    }

    /// Attaches a `Frame` layout and `FrameDocument` to the initial
    /// `about:blank` document already created synchronously in the engine by
    /// `window.open()` (`RenderThread::adopt_opened_roots`).
    pub(super) fn show_initial_document(&mut self) {
        let (Some(top), Some(engine)) = (self.root.root_frame, self.engine.as_mut()) else {
            return;
        };
        let Some(document) = engine.local_root(top).and_then(|mut lr| lr.document()) else {
            return;
        };
        let node = engine.dom_mut().read(|cx| cx.node_id(document.get(cx.gc)));
        let document_id = crate::frame_view::next_document_id();
        let mut view = FrameView::new(
            document.clone(),
            node,
            document_id,
            self.thread.system_colors,
        );
        view.set_style_pool(Arc::clone(&self.thread.style_pool));
        view.set_web_fonts(self.thread.web_fonts.clone());
        view.set_smooth_scroll_gestures(!self.thread.automation && !self.thread.web_tests);
        view.set_is_main_frame(self.root.is_main_frame);
        let _ = view.set_visible(
            !self.root.hidden && !self.root.visual_properties.throttled,
            std::time::Instant::now(),
        );
        let Some(mut lr) = engine.local_root(top) else {
            return;
        };
        match lr
            .dom_and_layout()
            .1
            .and_then(|layout| layout.as_any_mut().downcast_mut::<Frame>())
        {
            Some(frame) => frame.show(view, node),
            None => {
                let widget = self
                    .root
                    .widget
                    .take()
                    .expect("the local root's widget, before any frame");
                let frame = Frame::new(
                    view,
                    node,
                    Rc::clone(&self.thread.shared),
                    widget,
                    self.root.token,
                );
                lr.set_layout(Box::new(frame));
            }
        }
        self.root.pending_input_drawn.set(Some((document_id, node)));
        self.root.dom_agent.document_committed(node);
        self.set_viewport();
        self.root.frames_changed = true;
        let mut initial =
            FrameDocument::new(top, "text/html", Rc::from(""), document, encoding_rs::UTF_8);
        initial.initial = true;
        initial.load_told = true;
        self.root.render_frames.commit_top(top, initial);
        self.request_main_frame();
    }

    /// What this local root scrolled into view since last told, for the
    /// frame that embeds it in another renderer to go on with (Blink's
    /// `ScrollRectToVisibleInParentFrame`): where it is in this viewport
    /// now. The main frame's has no frame around it.
    pub(super) fn tell_scroll_to_embedder(&mut self) {
        let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        let Some((rect, params)) = frame.view.take_scroll_to_embedder() else {
            return;
        };
        if !self.root.is_main_frame {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::ScrollRectToVisibleInParent {
                    rect: protocol::Unverified::new(rect),
                    params,
                });
        }
    }

    /// `RendererMsg::ScrollRectToVisible`: a child frame in another
    /// renderer scrolled something into view, at `rect` of its viewport:
    /// that part of its iframe is scrolled into view here, laid out first,
    /// through the frames around it, and on to this local root's embedder.
    pub(super) fn scroll_remote_frames_rect_to_visible(
        &mut self,
        remote: protocol::RemoteFrameToken,
        rect: gfx::RectF,
        params: gfx::ScrollIntoViewParams,
    ) {
        if ![rect.x, rect.y, rect.width, rect.height]
            .iter()
            .all(|v| v.is_finite())
        {
            return;
        }
        let Some(owner) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.remote_frame_info(remote)?.owner)
        else {
            return;
        };
        let Some((dom, frame)) = engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        dom.mutate(|cx| {
            frame.update_lifecycle_to_pre_paint(cx);
            let document_of = |node: gfx::NodeId| {
                cx.node_by_id(node)
                    .map(|node| cx.node_id(cx.document_of(node)))
            };
            frame
                .view
                .scroll_rect_into_view(owner, Some(rect), &document_of, params);
        });
        self.request_next_frame_if_dom_changed();
    }

    /// Tells the browser the page's activation was consumed in this local
    /// root (script opened a window, a picker), once for each time: the
    /// windows of the page's other renderers lose their transient
    /// activation too. Read from this local root's top window, which is
    /// activated with any frame below it and consumed with all of them.
    pub(super) fn tell_activation_consumed(&mut self) {
        let Some(consumed) = self.root_activation_consumed() else {
            return;
        };
        if consumed && !self.root.consumption_told {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::UpdateUserActivationState {
                    frame: self.root.token,
                    update: protocol::renderer::UserActivationUpdate::Consume,
                });
        }
        self.root.consumption_told = consumed;
    }

    fn root_activation_consumed(&mut self) -> Option<bool> {
        let document = self
            .root
            .render_frames
            .top_document()
            .map(|top| top.document.clone())?;
        let engine = self.engine.as_mut()?;
        engine.dom_mut().read(|cx| {
            cx.window_of(document.get(cx.gc))
                .map(|window| cx.activation_consumed(window))
        })
    }

    /// `RendererMsg::UpdateUserActivationState`: what user input did in a
    /// frame of another renderer's. `Notify`: `frame`'s window alone is
    /// activated (the browser names each frame the steps reach). `Consume`:
    /// every window under this local root loses its transient activation.
    /// Neither is told back to the browser.
    pub(super) fn update_user_activation(
        &mut self,
        frame: Option<protocol::LocalFrameToken>,
        update: protocol::renderer::UserActivationUpdate,
    ) {
        use protocol::renderer::UserActivationUpdate;
        let documents: Vec<NodeRoot> = match update {
            UserActivationUpdate::Notify => frame
                .and_then(|token| self.frame_of_token(token))
                .and_then(|frame| self.engine_document(frame))
                .into_iter()
                .collect(),
            UserActivationUpdate::Consume => {
                let frames = self
                    .engine
                    .as_mut()
                    .zip(self.root.root_frame)
                    .and_then(|(engine, root)| engine.local_root(root))
                    .map(|mut lr| lr.frames_in_tree_order())
                    .unwrap_or_default();
                frames
                    .into_iter()
                    .filter_map(|frame| self.engine_document(frame))
                    .collect()
            }
        };
        if let Some(engine) = self.engine.as_mut() {
            engine.dom_mut().mutate(|cx| {
                for document in &documents {
                    let Some(window) = cx.window_of(document.get(cx.gc)) else {
                        continue;
                    };
                    match update {
                        UserActivationUpdate::Notify => cx.notify_activation(window),
                        UserActivationUpdate::Consume => cx.consume_activation(window),
                    }
                }
            });
        }
        if let Some(consumed) = self.root_activation_consumed() {
            self.root.consumption_told = consumed;
        }
    }

    /// Cancels every in-flight `fetch()` belonging to this local root's
    /// documents, leaving other local roots' fetches untouched.
    pub(super) fn cancel_sent_fetches_for_root(&mut self) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let dom = engine.dom_mut();
        let mut sent: Vec<u64> = dom
            .sent_fetches()
            .into_iter()
            .map(|(request_id, _)| request_id)
            .filter(|&request_id| {
                self.thread.request_urls.owner(request_id) == Some(self.root.token)
            })
            .collect();
        sent.sort_unstable();
        for request_id in sent {
            dom.take_sent_fetch(request_id);
            self.thread
                .keepalive_fetches
                .borrow_mut()
                .remove(&request_id);
            cancel_request(
                &self.root.to_browser,
                &self.root.network_agent,
                &self.thread.request_urls,
                request_id,
                true,
            );
        }
    }

    /// What the renderer keeps of `frame`'s document (the top-level one's
    /// or a child's), if the engine has the frame (`has_frame_document`).
    fn doc_mut(&mut self, frame: FrameId) -> Option<&mut FrameDocument> {
        if !self.has_frame_document(frame) {
            return None;
        }
        self.root.render_frames.document_mut(frame)
    }

    /// The loader `frame`'s document's subresources go through: the one
    /// the browser gave it, or for a document it didn't commit (a child
    /// frame's first `about:blank`, a `javascript:` URL's) the one of the
    /// frame it is in. 0, which the browser knows as none, if it has none.
    fn loader_of(&mut self, frame: FrameId) -> u64 {
        let mut at = Some(frame);
        while let Some(frame) = at {
            if let Some(loader) = self
                .document_of_frame(frame)
                .and_then(|id| self.loader_in_dom(id))
            {
                return loader;
            }
            at = self.child_parent(frame).map(|(parent, _)| parent);
        }
        0
    }

    /// What the renderer had of the frames the engine let go since it
    /// last looked (`ScriptEngine::take_frames_changed`), after a task:
    /// gone (their documents' roots and bodies with them), the `fetch()`es
    /// of documents discarded with them cancelled, DevTools' frames
    /// compared again. The engine's frames are the one list: what reads
    /// the renderer's of a frame asks the engine whether it has it first
    /// (`doc`), so this only lets go of what nothing reads (Chrome's
    /// `RenderFrameImpl` goes in the engine's call; the renderer's state
    /// isn't the engine's to reach).
    pub(super) fn forget_gone_frames(&mut self) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        if !engine
            .local_root(root)
            .is_some_and(|mut lr| lr.take_frames_changed())
        {
            return;
        }
        self.root.frames_changed = true;
        let known: Vec<FrameId> = self.root.render_frames.children().collect();
        let gone: Vec<FrameId> = known
            .into_iter()
            .filter(|frame| self.child_parent(*frame).is_none())
            .collect();
        self.root.render_frames.remove(&gone);
        if !self.root.uncommitted_swapped_locals.is_empty() {
            let pending = std::mem::take(&mut self.root.uncommitted_swapped_locals);
            for token in pending {
                if self.child_of_token(token).is_some() {
                    self.root.uncommitted_swapped_locals.insert(token);
                }
            }
        }
        // Their iframes, which changed the DOM, asked for the frame that
        // shows them made or gone.
        self.cancel_fetches_of_gone_documents();
    }

    /// Replaces a local child frame in place with a `RemoteFrame` proxy
    /// (`RendererMsg::SwapLocalToRemote`), cleaning up its renderer-side
    /// `RenderFrames` entries, blob URLs, and gone-document fetches.
    pub(super) fn swap_local_to_remote(
        &mut self,
        frame: LocalFrameToken,
        remote: protocol::RemoteFrameToken,
        replication: protocol::renderer::FrameReplicationState,
    ) {
        let Some(old_frame) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.swap_local_to_remote(frame, remote, replication))
        else {
            return;
        };
        self.root.uncommitted_swapped_locals.remove(&frame);
        self.thread.blob_urls.revoke_frame(old_frame);
        self.root.render_frames.remove(&[old_frame]);
        self.forget_gone_frames();
        // The old local child frame no longer delays its parent's `load`.
        self.finish_loads();
        self.root.frames_changed = true;
        self.synchronize_child_visual_properties();
        self.request_main_frame();
    }

    /// Replaces a `RemoteFrame` proxy attached to an `<iframe>` in place with
    /// a fresh local child frame (`RendererMsg::SwapRemoteToLocal`).
    pub(super) fn swap_remote_to_local(
        &mut self,
        remote: protocol::RemoteFrameToken,
        new_local: LocalFrameToken,
        devtools_frame_token: DevToolsFrameToken,
        sandbox: protocol::sandbox::SandboxFlags,
    ) {
        let Some(_) = self.engine.as_mut().and_then(|engine| {
            engine.swap_remote_to_local(remote, new_local, devtools_frame_token, sandbox)
        }) else {
            return;
        };
        self.root.uncommitted_swapped_locals.insert(new_local);
        self.forget_remote_frame(remote);
        self.root.frames_changed = true;
        self.request_main_frame();
    }

    /// Removes tracked remote-frame visual sync and debounce state for `remote`
    /// from this local root's [`FrameView`]. Returns whether any state was
    /// removed.
    pub(super) fn forget_remote_frame(&mut self, remote: protocol::RemoteFrameToken) -> bool {
        engine_frame(self.engine, self.root.root_frame)
            .is_some_and(|(_, frame)| frame.view.forget_remote_frame(remote))
    }

    /// Whether the renderer has what it keeps of `frame`'s document, as
    /// the engine has the frame: the top-level frame's from its commit; a
    /// child frame's from its commit, or its initial `about:blank`'s
    /// (Blink's has its loader too: what script inserts into it loads, its
    /// subresources are its own; it is complete already), made now if not
    /// yet. None for a frame the engine no longer has.
    fn has_frame_document(&mut self, frame: FrameId) -> bool {
        if self.root.render_frames.top() == Some(frame) {
            return self.root.render_frames.contains(frame);
        }
        let Some((_, owner)) = self.child_parent(frame) else {
            return false;
        };
        if self.root.render_frames.contains(frame) {
            return true;
        }
        let Some((dom, view)) = engine_frame(self.engine, self.root.root_frame) else {
            return false;
        };
        let document = dom.read(|cx| {
            cx.content_document(owner.get(cx.gc))
                .map(|document| cx.root(document))
        });
        let Some(document) = document else {
            return false;
        };
        // Shown already as its iframe was inserted (the engine has the
        // frame's layout from the first document on, and a paused page's
        // DevTools puts it back before script runs).
        debug_assert!(
            view.view.child_mut(frame).is_some(),
            "child frame {frame:?} not shown as it was made"
        );
        let mut initial = FrameDocument::new(
            frame,
            "text/html",
            Rc::from(""),
            document,
            encoding_rs::UTF_8,
        );
        initial.initial = true;
        self.root.render_frames.set_child_document(frame, initial);
        true
    }

    /// The frames the engine has, in the order it made them (the top-level
    /// one first), with what the renderer keeps of each: asked after every
    /// task, so the engine's list, not a walk of the documents' trees.
    pub(super) fn frames_with_documents(&mut self) -> Vec<FrameId> {
        let mut frames = self
            .engine
            .as_mut()
            .zip(self.root.root_frame)
            .and_then(|(engine, root)| engine.local_root(root))
            .map(|mut lr| lr.frames())
            .unwrap_or_default();
        frames.retain(|frame| self.has_frame_document(*frame));
        frames
    }

    /// `frame`'s document's URL, the DOM's (what its `location` reads; the
    /// renderer keeps no copy of it): `about:blank` for one with none.
    pub(super) fn document_url(&mut self, frame: FrameId) -> Option<Url> {
        let document = self.doc(frame)?.document.clone();
        let engine = self.engine.as_mut()?;
        let url = engine.dom_mut().read(|cx| {
            cx.document_url(document.get(cx.gc))
                .map(|url| url.to_string())
        });
        Some(
            url.and_then(|url| Url::parse(&url).ok())
                .unwrap_or_else(|| Url::parse("about:blank").expect("about:blank")),
        )
    }

    /// What `frame`'s document is sandboxed by: none without one.
    fn document_sandbox(&mut self, frame: FrameId) -> protocol::sandbox::SandboxFlags {
        let Some(document) = self.doc(frame).map(|doc| doc.document.clone()) else {
            return protocol::sandbox::SandboxFlags::NONE;
        };
        let Some(engine) = self.engine.as_mut() else {
            return protocol::sandbox::SandboxFlags::NONE;
        };
        engine
            .dom_mut()
            .read(|cx| dom_api::document_sandbox(cx, document.get(cx.gc)))
    }

    /// Whether `owner`'s current content document is origin-keyed (inherited
    /// by a renderer-committed `javascript:` URL document replacing it,
    /// including before `ensure_child_document` has run for an initial
    /// `about:blank`).
    fn child_origin_agent_cluster(&mut self, owner: &NodeRoot) -> bool {
        let Some(engine) = self.engine.as_mut() else {
            return true;
        };
        engine.dom_mut().read(|cx| {
            cx.content_document(owner.get(cx.gc))
                .is_none_or(|doc| cx.document_origin_agent_cluster(doc))
        })
    }

    /// Whether `owner`'s current content document is a secure context
    /// (inherited by a renderer-committed `javascript:` URL document replacing
    /// it, including before `ensure_child_document` has run for an initial
    /// `about:blank`).
    fn child_is_secure_context(&mut self, owner: &NodeRoot) -> bool {
        let Some(engine) = self.engine.as_mut() else {
            return false;
        };
        engine.dom_mut().read(|cx| {
            cx.content_document(owner.get(cx.gc))
                .is_some_and(|doc| dom_api::document_is_secure_context(cx, doc))
        })
    }

    /// The top-level frame's document's URL (`document_url`).
    fn top_document_url(&mut self) -> Option<Url> {
        let top = self.root.render_frames.top()?;
        self.document_url(top)
    }

    /// Child frame `frame`'s token, the engine's (its frames are the one
    /// list of them).
    pub(super) fn child_token(&mut self, frame: FrameId) -> Option<LocalFrameToken> {
        if self.root.root_frame == Some(frame) {
            return None;
        }
        self.engine.as_mut()?.frame_token(frame)
    }

    /// The frame whose token is `token`, the top-level one or a child, if
    /// it is there.
    pub(super) fn frame_of_token(&mut self, token: LocalFrameToken) -> Option<FrameId> {
        if self.root.render_frames.top_local_token() == Some(token) {
            self.root.render_frames.top()
        } else {
            self.child_of_token(token)
        }
    }

    /// The browser's message for `token`'s console
    /// (`LocalFrame::AddMessageToConsole`): in the page's log, of the
    /// frame's document; dropped if the frame isn't there.
    pub(super) fn add_message_to_console(
        &mut self,
        token: LocalFrameToken,
        source: protocol::renderer::ConsoleMessageSource,
        level: protocol::renderer::ConsoleMessageLevel,
        text: String,
    ) {
        let Some(url) = self
            .frame_of_token(token)
            .and_then(|frame| self.document_url(frame))
        else {
            return;
        };
        self.root
            .log_agent
            .add(super::log_agent::LogEntry::of_browser(
                source.devtools_name(),
                level.devtools_name(),
                text,
                url.to_string(),
            ));
    }

    /// What the browser found of the policies of the document of frame
    /// `token` at a navigation it checked (a child frame's `frame-src`, a
    /// form's `form-action`): told as that document's, nothing for a frame
    /// gone.
    pub(super) fn report_csp_violations(
        &mut self,
        token: LocalFrameToken,
        violations: &[WireCspViolation],
    ) {
        let Some(document) = self
            .frame_of_token(token)
            .and_then(|frame| self.doc(frame))
            .map(|doc| doc.document.clone())
        else {
            return;
        };
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let violations = violations
            .iter()
            .filter_map(WireCspViolation::to_site)
            .collect();
        engine.dom_mut().mutate(|cx| {
            cx.report_csp_violations(dom::CspContext::document(document.get(cx.gc)), violations);
        });
    }

    /// Delivers a browser-originated W3C report to `token`'s current document's
    /// `ExecutionContext` (buffering it and queuing matching
    /// `ReportingObserver`s). Returns `false` if the frame or its document
    /// window is no longer present.
    pub(super) fn deliver_report(
        &mut self,
        token: LocalFrameToken,
        report: &protocol::reporting::WireDeliveredReport,
    ) -> bool {
        let Some(frame) = self.frame_of_token(token) else {
            return false;
        };
        let Some(document) = self.engine_document(frame) else {
            return false;
        };
        let Some(engine) = self.engine.as_mut() else {
            return false;
        };
        engine.dom_mut().mutate(|cx| {
            let Some(window) = cx.window_of(document.get(cx.gc)) else {
                return false;
            };
            let context = cx.window_context(window);
            dom_api::reporting::deliver_report_to_context(cx, context, report);
            true
        })
    }

    /// The child frame whose token is `token`, if the engine has it.
    pub(super) fn child_of_token(&mut self, token: LocalFrameToken) -> Option<FrameId> {
        let frame = self.engine.as_mut()?.frame_of_token(token)?;
        (self.root.root_frame != Some(frame)).then_some(frame)
    }

    /// Child frame `frame`'s parent and iframe, the engine's: none for the
    /// top-level frame, or a frame gone (as its iframe went).
    pub(super) fn child_parent(&mut self, frame: FrameId) -> Option<(FrameId, NodeRoot)> {
        self.engine.as_mut()?.frame_parent(frame)
    }

    /// The frames below `frame`, each with its parent and iframe, as the
    /// engine has them: parents before their children.
    pub(super) fn child_frames_below(
        &mut self,
        frame: FrameId,
    ) -> Vec<(FrameId, FrameId, NodeRoot)> {
        let Some(engine) = self.engine.as_mut() else {
            return Vec::new();
        };
        let mut below = Vec::new();
        let mut parents = std::collections::VecDeque::from([frame]);
        while let Some(parent) = parents.pop_front() {
            for child in engine.child_frames(parent) {
                if let Some((_, owner)) = engine.frame_parent(child) {
                    below.push((child, parent, owner));
                    parents.push_back(child);
                }
            }
        }
        below
    }

    /// The loader the DOM has for the document `document`
    /// (`Cx::document_loader`).
    /// How the document `frame` shows has its subresources use the HTTP
    /// cache (`Cx::subresource_cache_mode`); as usual for a frame that shows
    /// none of the browser's.
    fn subresource_cache_mode(&mut self, frame: FrameId) -> dom::SubresourceCacheMode {
        let Some(document) = self.document_of_frame(frame) else {
            return dom::SubresourceCacheMode::Default;
        };
        let Some(engine) = self.engine.as_mut() else {
            return dom::SubresourceCacheMode::Default;
        };
        engine.dom_mut().read(|cx| {
            cx.node_by_id(document)
                .map(|document| cx.subresource_cache_mode(document))
                .unwrap_or_default()
        })
    }

    fn loader_in_dom(&mut self, document: dom::NodeId) -> Option<u64> {
        let engine = self.engine.as_mut()?;
        engine.dom_mut().read(|cx| {
            cx.document_loader(cx.node_by_id(document)?)
                .map(|loader| loader.loader)
        })
    }

    /// The DOM's number for the document the browser last committed in
    /// `frame`; none for a frame that shows none of the browser's (its
    /// first `about:blank`).
    fn document_of_frame(&mut self, frame: FrameId) -> Option<dom::NodeId> {
        let document = self.doc(frame)?.document.clone();
        let engine = self.engine.as_mut()?;
        Some(engine.dom_mut().read(|cx| cx.node_id(document.get(cx.gc))))
    }

    fn doc(&mut self, frame: FrameId) -> Option<&FrameDocument> {
        if !self.has_frame_document(frame) {
            return None;
        }
        self.root.render_frames.document(frame)
    }

    /// `frame`'s document's markup as it came: so far while its body comes
    /// (the engine's loading of it has it, a copy each time DevTools'
    /// `Page` agent is told of the frames), whole once it has.
    fn document_source(&mut self, frame: FrameId) -> Rc<str> {
        let loading = self.doc(frame).is_some_and(|next| next.body.is_some());
        if loading
            && let Some(loader) = self
                .engine
                .as_mut()
                .and_then(|engine| engine.document_loader(frame))
        {
            return Rc::from(loader.text());
        }
        self.doc(frame)
            .map_or_else(|| Rc::from(""), |next| next.source.clone())
    }

    /// `frame`'s document as the engine has it now (its iframe's content
    /// document; the top-level frame's, its commit's), without what the
    /// renderer keeps of it.
    pub(super) fn engine_document(&mut self, frame: FrameId) -> Option<NodeRoot> {
        if self.root.render_frames.top() == Some(frame) {
            return self
                .root
                .render_frames
                .top_document()
                .map(|next| next.document.clone());
        }
        let (_, owner) = self.child_parent(frame)?;
        let engine = self.engine.as_mut()?;
        engine.dom_mut().read(|cx| {
            cx.content_document(owner.get(cx.gc))
                .map(|document| cx.root(document))
        })
    }

    /// The token the browser knows `frame` by: the main frame's, the
    /// browser's; a child frame's, the engine's.
    pub(super) fn frame_token(&mut self, frame: FrameId) -> Option<LocalFrameToken> {
        if self.root.render_frames.top() == Some(frame) {
            self.root.render_frames.top_local_token()
        } else {
            self.child_token(frame)
        }
    }

    /// `RendererMsg::CommitSameDocumentNavigation` for the DOM: the
    /// browser's traversal to another entry of the top-level frame's
    /// document (`ScriptEngine::traverse_within_document`: its URL, state
    /// and mode; `popstate` now, `hashchange` in a task), which scrolls
    /// to the fragment unless the mode is manual. If the frame shows
    /// another document by now, the browser loads the entry. `answer`
    /// answers the browser's request: it committed, or it didn't.
    #[expect(
        clippy::too_many_arguments,
        reason = "the traversal's parts, with what answers it"
    )]
    pub(super) fn commit_same_document_traversal(
        &mut self,
        token: LocalFrameToken,
        navigation_id: u64,
        document: u64,
        url: &str,
        history: protocol::renderer::HistoryEntryParams,
        history_state: Option<dom::StoredSerializedValue>,
        answer: Responder<BrowserSender>,
    ) {
        let frame = self.frame_of_token(token).filter(|frame| {
            self.doc(*frame)
                .is_some_and(|next| next.navigation_id == document)
        });
        let token = frame.and_then(|frame| self.frame_token(frame));
        let (Some(frame), Ok(new_url), Some(page)) = (frame, Url::parse(url), self.page.page_id)
        else {
            answer.respond(|_| RendererHostMsg::SameDocumentNavigationFailed { navigation_id });
            return;
        };
        let doc_node = self
            .doc(frame)
            .map(|doc| doc.document.clone())
            .and_then(|doc| {
                self.engine
                    .as_mut()
                    .map(|engine| engine.dom_mut().read(|cx| cx.node_id(doc.get(cx.gc))))
            });
        // Flush the outgoing entry's latest viewport scroll offset before
        // `DidCommitSameDocumentNavigation` advances the browser's active entry.
        if let Some(doc_node) = doc_node {
            self.sync_frame_scroll_state(doc_node, true);
        }
        let Some(engine) = self.engine.as_mut() else {
            answer.respond(|_| RendererHostMsg::SameDocumentNavigationFailed { navigation_id });
            return;
        };
        // As the browser says: the new entries of the renderer's own it
        // hears of before the traversal is in come before it, and it says
        // where things are once it is (`SetHistoryOffsetAndLength`).
        engine.set_session_history(
            page,
            dom::SessionHistory {
                index: history.index,
                length: history.length,
            },
        );
        // The browser hears it committed before `popstate` fires, as
        // Blink tells it: a navigation a handler asks for comes after.
        let mut answer = Some(answer);
        let mut committed = || {
            if let (Some(token), Some(answer)) = (token, answer.take()) {
                answer.respond(|_| RendererHostMsg::DidCommitSameDocumentNavigation {
                    frame: token,
                    url: protocol::bounded_same_document_url(new_url.as_str()),
                    replace: false,
                    state: None,
                    blobs: protocol::BoundedHistoryBlobs::new(),
                    resolved_blobs_token: None,
                    navigation_id: Some(navigation_id),
                });
            }
        };
        let target_scroll_offset = history.scroll_offset;
        if !engine.traverse_within_document(
            frame,
            url,
            history_state,
            history.manual_scroll_restoration,
            target_scroll_offset,
            &mut committed,
        ) {
            if let Some(answer) = answer {
                answer.respond(|_| RendererHostMsg::SameDocumentNavigationFailed { navigation_id });
            }
            return;
        }
        if target_scroll_offset.is_none()
            && let Some(doc_node) = doc_node
            && let Some((_, frame_layout)) = engine_frame(self.engine, self.root.root_frame)
        {
            frame_layout.view.reset_last_reported_scroll(doc_node);
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// The browser's commit of child frame `token`'s navigation
    /// `navigation_id` (`CommitNavigation`), the renderer's `begin_id` if
    /// it asked for it: nothing for a frame gone, one that asked for
    /// another since (or committed an `about:` document), or one that
    /// shows a later navigation's document (an older commit whose body
    /// stopped short as the later one replaced it). Whether it committed.
    pub(super) fn commit_child_navigation(
        &mut self,
        token: LocalFrameToken,
        begin_id: Option<u64>,
        document: ChildDocument<'_>,
        navigation: ChildCommit<'_>,
    ) -> bool {
        let Some(frame) = self.child_of_token(token) else {
            return false;
        };
        if let Some(begin_id) = begin_id
            && self
                .engine
                .as_mut()
                .and_then(|engine| engine.navigation(frame))
                .is_none_or(|asked| asked.begin_id != begin_id)
        {
            tracing::debug!(url = %document.url, "dropping a stale commit of a child frame");
            return false;
        }
        if self
            .root
            .render_frames
            .document(frame)
            .is_some_and(|next| next.navigation_id > navigation.navigation_id)
        {
            tracing::debug!(url = %document.url, "dropping a commit older than the child frame's document");
            return false;
        }
        // One the browser started takes the renderer's place too.
        let asked = self
            .engine
            .as_mut()
            .and_then(|engine| engine.take_navigation(frame, begin_id));
        let navigation = ChildCommit {
            origin_source: asked.and_then(|asked| asked.origin_source),
            ..navigation
        };
        self.commit_child(
            frame,
            document.url,
            document.mime_type,
            document.charset,
            document.body,
            Some(navigation),
        );
        true
    }

    /// The browser dropped navigation `id` of frame `token`
    /// (`NavigationDropped`, including HTTP 204/205 no-content responses),
    /// or it failed: it no longer loads, and if it is a child frame its
    /// parent's `load` no longer waits for it (without firing
    /// `iframe.onload`), unless it asked for another since. The page stays
    /// as it is.
    pub(super) fn navigation_dropped(&mut self, token: LocalFrameToken, id: u64) {
        let Some(frame) = self.frame_of_token(token) else {
            return;
        };
        if self
            .engine
            .as_mut()
            .and_then(|engine| engine.take_navigation(frame, Some(id)))
            .is_none()
        {
            return;
        }
        let parent = self.child_parent(frame).map(|(parent, _)| parent);
        if let Some(parent) = parent {
            self.finish_load(parent);
        }
    }

    /// The document that an `<iframe>` of `token`'s asked for as navigation
    /// `id` has come, as `told`: its document's `performance` tells of it,
    /// unless the `<iframe>` has asked for another since, or fired `load`
    /// (`LocalFrame::AddResourceTimingFromChild`).
    pub(super) fn add_resource_timing_from_child(
        &mut self,
        token: LocalFrameToken,
        id: u64,
        told: &protocol::renderer::FrameLoadTiming,
    ) {
        let Some(frame) = self.frame_of_token(token) else {
            return;
        };
        let Some(document) = self.engine_document(frame) else {
            return;
        };
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        engine.dom_mut().mutate(|cx| {
            let document = document.get(cx.gc);
            if let Some(load) = cx.take_frame_load_of(document, id) {
                let ended =
                    crate::resource_timing::ended_frame_load(cx.node_id(document), load, told);
                dom_api::add_ended_load(cx, ended);
            }
        });
    }

    /// The frame of this local root's whose navigation `id` is on its way
    /// (sent, not committed or dropped): what a failure of the request
    /// `id` is of, if a navigation.
    pub(super) fn navigating_frame(&mut self, id: u64) -> Option<LocalFrameToken> {
        let engine = self.engine.as_mut()?;
        let mut frames = Vec::from_iter(self.root.root_frame);
        while let Some(frame) = frames.pop() {
            if engine
                .navigation(frame)
                .is_some_and(|navigation| navigation.begin_id == id)
            {
                return engine.frame_token(frame);
            }
            frames.extend(engine.child_frames(frame));
        }
        None
    }

    /// Child frame `token`'s navigation to a `javascript:` URL, which the
    /// engine booked and told of (`FrameClient::commit_here`), in a task of
    /// its own: an empty document commits, as one fetched would once its
    /// response came (Chrome's goes through a navigation request too).
    /// Nothing if a navigation took its place since, or the frame went.
    pub(super) fn run_child_commit(&mut self, token: LocalFrameToken) {
        if self.root.uncommitted_swapped_locals.contains(&token) {
            return;
        }
        let Some(frame) = self.child_of_token(token) else {
            return;
        };
        let Some(url) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.take_commit_here(frame))
        else {
            return;
        };
        let _task = trace_event::trace_event!("ThreadControllerImpl::RunTask");
        let reported = url.to_string();
        let body = NavigationBody {
            start: bytes::Bytes::new(),
            pipe: None,
            loaded: None,
            url: url.to_string(),
        };
        self.commit_child(frame, url, "text/html", None, body, None);
        // The browser hears of it as of a commit it didn't send (Chromium's
        // renderer's synchronous commit, which the browser hears of
        // after): its URL is the frame's.
        if let Some(token) = self.child_token(frame) {
            // Preserve the `javascript:` scheme when `reported` exceeds
            // `MAX_URL_BYTES` so the browser's `RENDERER_COMMIT` javascript
            // scheme check succeeds instead of falling back to `about:blank#blocked`.
            let url = bounded_javascript_commit_url(reported);
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::DidCommitNavigation {
                    frame: token,
                    navigation_id: RENDERER_COMMIT,
                    url,
                });
        }
        self.send_harness_results();
    }

    /// A child frame's new document, as `commit_navigation` commits
    /// the top-level one's: its realm and document made (its iframe's
    /// content document), its view in its parent's, the body pushed to its
    /// parser, then parsed and its scripts run; `navigation`, the
    /// browser's that loaded it (none for an `about:` document the
    /// renderer commits itself, whose time origin is now), told as it
    /// commits. Nothing for a frame that went.
    fn commit_child(
        &mut self,
        frame: FrameId,
        url: Url,
        mime_type: &str,
        charset: Option<&str>,
        body: NavigationBody,
        navigation: Option<ChildCommit<'_>>,
    ) {
        let _span = trace_event::info_event!("commit_child", %url, %mime_type);
        if navigation.is_some()
            && let Some(token) = self.child_token(frame)
        {
            self.root.uncommitted_swapped_locals.remove(&token);
        }
        // Flush the outgoing child frame's (and its nested subframes') scroll
        // offsets before replacing the view and sending `DidCommitNavigation`.
        if navigation.is_some()
            && let Some(old_doc) = self.doc(frame).map(|doc| doc.document.clone())
            && let Some(engine) = self.engine.as_mut()
        {
            let old_doc_node = engine.dom_mut().read(|cx| cx.node_id(old_doc.get(cx.gc)));
            self.sync_frame_scroll_state(old_doc_node, true);
        }
        let Some((parent, owner)) = self.child_parent(frame) else {
            return;
        };
        // The browser's loader for it; one the renderer commits itself (a
        // `javascript:` URL's) goes through the frame's document's before.
        let loader = match &navigation {
            Some(navigation) => navigation.loader,
            None => self.loader_of(frame),
        };
        // Its realm's capability, as the browser worked it out; a
        // `javascript:` URL's document, of an opaque origin, has none.
        let cross_origin_isolated = navigation
            .as_ref()
            .is_some_and(|navigation| navigation.cross_origin_isolated);
        // Its secure-context status: the browser's say, or inherited from the
        // previous document for a renderer-committed `javascript:` URL.
        let is_secure_context = match &navigation {
            Some(navigation) => navigation.is_secure_context,
            None => self.child_is_secure_context(&owner),
        };
        // Its agent cluster keying: the browser's say, or inherited from the
        // previous document for a renderer-committed `javascript:` URL.
        let origin_agent_cluster = match &navigation {
            Some(navigation) => navigation.origin_agent_cluster,
            None => self.child_origin_agent_cluster(&owner),
        };
        let document_id = crate::frame_view::next_document_id();
        let (now, time_origin, timing) = match &navigation {
            Some(navigation) => (
                self.thread
                    .clock
                    .instant_at(navigation.time_origin)
                    .unwrap_or(self.thread.clock.start()),
                navigation.time_origin,
                navigation.timing.clone(),
            ),
            None => {
                let now = std::time::Instant::now();
                let time_origin = self.thread.clock.at(now);
                let clock = self.thread.clock;
                let timing = crate::navigation_timing::network_timing(
                    None,
                    dom::NavigationType::Navigate,
                    time_origin,
                    |time: ipc::TimeTicks| {
                        clock.before_now(ipc::TimeTicks::now().saturating_since(time))
                    },
                    crate::navigation_timing::randomized_confidence(),
                );
                (now, time_origin, timing)
            }
        };
        let previous = self.document_url(frame);
        // A renderer-committed `javascript:` URL preserves the outgoing
        // document's referrer, referrer policy, permissions policy, and
        // Content Security Policies (HTML navigate-to-javascript: its
        // policy container is the one it replaces').
        let (
            child_referrer,
            child_referrer_policy,
            child_permissions_policy,
            child_content_security_policies,
            child_prohibits_mixed,
            child_insecure_requests_policy,
        ) = match &navigation {
            Some(navigation) => (
                navigation.referrer.to_owned(),
                navigation.referrer_policy,
                DocumentPermissionsPolicy::Wire(navigation.permissions_policy),
                Arc::clone(navigation.content_security_policies),
                navigation.prohibits_mixed_security_contexts,
                navigation.insecure_requests_policy,
            ),
            None => self
                .root
                .render_frames
                .document(frame)
                .map(|doc| doc.document.clone())
                .zip(self.engine.as_mut())
                .map(|(prev, engine)| {
                    engine.dom_mut().read(|cx| {
                        let doc = prev.get(cx.gc);
                        (
                            cx.document_referrer(doc).to_string(),
                            cx.document_referrer_policy(doc),
                            DocumentPermissionsPolicy::Preserved(
                                cx.document_permissions_policy(doc),
                            ),
                            cx.document_content_security_policies(doc),
                            cx.document_prohibits_mixed_security_contexts(doc),
                            cx.document_insecure_requests_policy(doc),
                        )
                    })
                })
                .unwrap_or_else(|| {
                    (
                        String::new(),
                        protocol::network::ReferrerPolicy::Default,
                        DocumentPermissionsPolicy::Preserved(
                            site::PermissionsPolicy::default_for_opaque(),
                        ),
                        Arc::default(),
                        false,
                        site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                    )
                }),
        };
        // What it is sandboxed by: the browser's say; a document the
        // renderer commits itself (a `javascript:` URL's), as the one it
        // replaces.
        let sandbox = match &navigation {
            Some(navigation) => navigation.sandbox,
            None => self.document_sandbox(frame),
        };
        // DevTools hears of the new document as the engine makes it, before
        // its realm (`PageAgent::child_document_created`).
        if !self.root.devtools_sessions.is_empty()
            && let Some(info) = self.committing_child_info(
                frame,
                &url,
                mime_type,
                navigation.as_ref(),
                sandbox,
                is_secure_context,
            )
        {
            self.root
                .page_agent
                .child_committing(info, navigation.is_none());
        }
        // The realm before it goes, and the blob URLs it made.
        self.thread.blob_urls.revoke_frame(frame);
        let clock = self.thread.clock;
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let more = body.pipe.is_some();
        let (body, start) = DocumentBody::new(body);
        // The document it shows unloaded first, its `unload` timed.
        let unloaded = engine
            .unload_document(frame)
            .map(|(start, end)| (clock.at(start), clock.at(end)));
        let timing =
            crate::navigation_timing::with_unload(timing, unloaded, previous.as_ref(), &url);
        // Sandboxed, of the origin the commit says it has from another
        // document if it does, and with its realm's capability as the
        // browser worked it out, before it is parsed (`<noscript>`) or any
        // of its script runs, in a window of its own if of an opaque
        // origin.
        let Some(document) = engine.create_sandboxed_window(
            frame,
            url.as_str(),
            now,
            sandbox,
            cross_origin_isolated,
            is_secure_context,
            origin_agent_cluster,
            navigation
                .as_ref()
                .and_then(|navigation| navigation.origin_source.as_ref()),
        ) else {
            return;
        };
        // Its loading: its body decoded as its start says, and parsed (an
        // iframe's `srcdoc` document never in quirks mode, and always arrives
        // as UTF-8 markup serialized from its owner's attribute).
        let srcdoc = url.as_str() == "about:srcdoc";
        let parent_encoding = (!srcdoc)
            .then(|| {
                engine.dom_mut().read(|cx| {
                    let doc = document.get(cx.gc);
                    let owner = cx.frame_owner(doc)?;
                    let parent = cx.document_of(owner);
                    let doc_origin = cx.document_origin(doc)?;
                    let parent_origin = cx.document_origin(parent)?;
                    (doc_origin == parent_origin).then(|| cx.document_encoding(parent))
                })
            })
            .flatten();
        let loading = dom_api::DocumentLoader::new(
            engine.dom_mut(),
            &document,
            srcdoc,
            mime_type,
            charset,
            &start,
            more,
            parent_encoding,
        );
        // A wasm renderer's documents are all wasm documents: the browser
        // gives it no other, and one it commits itself is its parent's kind.
        let loading = if self.thread.engine_is_wasm {
            loading.with_wasm_scripts()
        } else {
            loading
        };
        let document_encoding = loading.encoding();
        engine.set_document_loader(frame, loading);
        engine.set_navigation_timing(
            frame,
            crate::navigation_timing::document_timing(
                &timing,
                time_origin,
                self.thread.clock.now(),
            ),
        );
        // Its own response's, as a top-level document's is.
        let content_language = navigation
            .as_ref()
            .and_then(|navigation| navigation.content_language);
        set_document_metadata(
            engine.dom_mut(),
            &document,
            mime_type,
            document_encoding,
            content_language,
            &child_referrer,
            child_referrer_policy,
            child_permissions_policy,
            child_content_security_policies,
            child_prohibits_mixed,
            child_insecure_requests_policy,
        );
        // Where its entry is in the session history (every frame's), and
        // its item's state.
        if let Some(navigation) = &navigation {
            set_user_activated(engine.dom_mut(), &document, navigation.user_activated);
            let history = &navigation.history;
            if let Some(page) = self.page.page_id {
                engine.set_session_history(
                    page,
                    self.page.own_history_entries.place(
                        history.index,
                        history.length,
                        history.entries_heard,
                    ),
                );
            }
            engine.restore_history(
                frame,
                navigation.history_state.clone(),
                history.manual_scroll_restoration,
            );
        }
        let Some((dom, next)) = engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        let (node, owner_id) = dom.read(|cx| {
            (
                cx.node_id(document.get(cx.gc)),
                cx.node_id(owner.get(cx.gc)),
            )
        });
        if loader != 0 {
            dom.mutate(|cx| {
                cx.set_document_loader(
                    document.get(cx.gc),
                    dom::DocumentLoader {
                        loader,
                        navigation: navigation
                            .as_ref()
                            .map(|navigation| navigation.navigation_id),
                    },
                );
            });
        }
        let mut view = FrameView::new(
            document.clone(),
            node,
            document_id,
            self.thread.system_colors,
        );
        if let Some(navigation) = &navigation {
            view.configure_history_scroll_restoration(
                navigation.navigation_type,
                navigation.history.manual_scroll_restoration,
                navigation.history.scroll_offset,
            );
        }
        view.set_style_pool(Arc::clone(&self.thread.style_pool));
        view.set_web_fonts(self.thread.web_fonts.clone());
        view.set_smooth_scroll_gestures(!self.thread.automation && !self.thread.web_tests);
        let view = view.into_child(frame, owner_id);
        let top = self.root.render_frames.top();
        next.view
            .show_child((Some(parent) != top).then_some(parent), view);
        // Not in the compositor's layers till a frame of the next commit is
        // drawn: input it would handle with them comes here.
        if let Some(widget) = self.widget_opt() {
            widget.layer_tree_host.document_committed();
        }
        // The document before's `fetch()`es go with it (the DOM has it
        // discarded).
        self.cancel_fetches_of_gone_documents();
        let navigation_id = navigation
            .as_ref()
            .map_or(0, |navigation| navigation.navigation_id);
        // DevTools' `DOM` agent tells of the iframe's new document as the
        // frames are looked at after the task.
        self.root.frames_changed = true;
        self.root.render_frames.set_child_document(
            frame,
            FrameDocument {
                navigation_id,
                body: Some(body),
                time_origin,
                ..FrameDocument::new(frame, mime_type, Rc::from(""), document, document_encoding)
            },
        );
        // Its children before went with the document before, the engine's
        // as it made this one (`create_window`): what the renderer had of
        // them is let go of after the task (`forget_gone_frames`).
        self.request_main_frame();
        if let Some(engine) = self.engine.as_mut() {
            self.thread.flush_pending_csp_reports(engine.dom_mut());
        }
        // The browser hears of it before of the frames it makes: the
        // answer to its commit.
        if let Some(navigation) = navigation {
            let (frame, navigation_id, url) = (
                navigation.token,
                navigation.navigation_id,
                protocol::BoundedUrl::try_new(navigation.url)
                    .unwrap_or_else(|_| protocol::blocked_url()),
            );
            navigation
                .answer
                .respond(|_| RendererHostMsg::DidCommitNavigation {
                    frame,
                    navigation_id,
                    url,
                });
        }
        self.start_body(frame, start);
    }

    /// `frame`'s document's body starts with `start` (all of it, if the
    /// body has no pipe): it goes to the parser, then what the pipe has
    /// now (`read_body`).
    fn start_body(&mut self, frame: FrameId, start: bytes::Bytes) {
        let Some(body) = self.doc_mut(frame).and_then(|next| next.body.as_mut()) else {
            return;
        };
        let last = body.pipe_mut().is_none();
        body.take(&start);
        self.body_data(frame, &start, last);
        self.read_body(frame);
    }

    /// What `frame`'s document's body's pipe has now, at most
    /// `BYTES_PER_TASK` (the rest in a task of its own), each piece handed
    /// to its parser (Blink's `NavigationBodyLoader::ReadFromDataPipe`),
    /// the pipe watched once it has none; once the body has all come and
    /// its load has ended, `body_ended`. Then the parser goes on, unless it
    /// waits for a script (it parses what came after the script once the
    /// script has run).
    fn read_body(&mut self, frame: FrameId) {
        use super::document_body::BYTES_PER_TASK;
        let _part = memory::part(Part::Dom);
        let token = self.frame_token(frame);
        let local_root = self.root.token;
        // Its watcher's tasks are posted from the network service's thread.
        let scheduler = Arc::clone(&self.thread.scheduler);
        let mut read = 0usize;
        loop {
            let Some(next) = self.doc_mut(frame) else {
                return;
            };
            let navigation_id = next.navigation_id;
            let Some(body) = &mut next.body else {
                break;
            };
            let left = BYTES_PER_TASK.saturating_sub(read);
            if left == 0 {
                // Read on in a task of its own, as if the pipe had just
                // become readable.
                if let Some(token) = token {
                    (scheduler.body_waker(local_root, token, navigation_id))();
                }
                break;
            }
            match body.read(left) {
                BodyRead::Data(bytes) => {
                    read = read.saturating_add(bytes.len());
                    self.body_data(frame, &bytes, false);
                }
                BodyRead::Waiting => {
                    if let Some(token) = token
                        && let Some(pipe) = body.pipe_mut()
                    {
                        pipe.watch(scheduler.body_waker(local_root, token, navigation_id));
                    }
                    break;
                }
                BodyRead::Over => {
                    self.body_data(frame, &[], true);
                    break;
                }
                BodyRead::Ended => break,
            }
        }
        if self
            .doc(frame)
            .and_then(|next| next.body.as_ref())
            .is_some_and(DocumentBody::is_over)
        {
            self.body_ended(frame);
        }
        // A parser that let other work run parses what came in the task it
        // posted (Blink's parser, once scheduled, isn't pumped by what
        // comes).
        self.parse_document(frame, dom_api::document_loader::parse_unless_due);
    }

    /// A parser stopped for now (it let other work run, or waits for the
    /// rest of its body): the loads of its `<link>`s (its iframes'
    /// documents' too) start, so the sheets block its rendering before a
    /// frame comes.
    fn parser_stopped(&mut self) {
        self.start_loads();
    }

    /// `bytes` of `frame`'s document's body came (`last`: the end of it):
    /// they go to the engine's loading of the document, which decodes them
    /// to the end of its parser's input, and DevTools hears of the bytes of
    /// a document it loaded (`Network.dataReceived`, Blink's
    /// `probe::DidReceiveData`).
    fn body_data(&mut self, frame: FrameId, bytes: &[u8], last: bool) {
        if let Some(loader) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.document_loader(frame))
        {
            loader.body_data(bytes, last);
        }
        let length = bytes.len();
        let Some(next) = self.doc_mut(frame) else {
            return;
        };
        let navigation_id = next.navigation_id;
        let loaded = next
            .body
            .as_ref()
            .is_some_and(|body| body.loaded().is_some());
        if loaded && length > 0 {
            self.root
                .network_agent
                .navigation_data_received(navigation_id, length);
        }
    }

    /// The document `token`'s navigation `navigation_id` committed in it,
    /// while its body comes: its frame.
    fn frame_with_body(&mut self, token: LocalFrameToken, navigation_id: u64) -> Option<FrameId> {
        let frame = self.frame_of_token(token)?;
        self.doc(frame)
            .filter(|next| next.navigation_id == navigation_id && next.body.is_some())
            .map(|next| next.frame)
    }

    /// The pipe of the body of the document navigation `navigation_id`
    /// committed in `token` has more, or is over (its watcher's task):
    /// read. Nothing if that document has gone.
    pub(super) fn read_body_of(&mut self, token: LocalFrameToken, navigation_id: u64) {
        if let Some(frame) = self.frame_with_body(token, navigation_id) {
            self.read_body(frame);
        }
    }

    /// The load of the document navigation `navigation_id` committed in
    /// `token` ended as `status` (`NavigationLoadCompleted`): its body is
    /// over once its pipe is too.
    pub(super) fn document_load_completed(
        &mut self,
        token: LocalFrameToken,
        navigation_id: u64,
        status: protocol::network::CompletionStatus,
    ) {
        let Some(frame) = self.frame_with_body(token, navigation_id) else {
            return;
        };
        if let Some(body) = self.doc_mut(frame).and_then(|next| next.body.as_mut()) {
            body.completed(status);
        }
        self.read_body(frame);
    }

    /// `frame`'s document's body has all come and its load has ended
    /// (Blink's `DocumentLoader::BodyLoadingFinished`): its source is
    /// whole, its navigation timing has its response's end and body sizes,
    /// DevTools hears it finished (or failed: its parser is aborted once
    /// what came is parsed), and the log has a body that stopped short.
    fn body_ended(&mut self, frame: FrameId) {
        let source = self.document_source(frame);
        let Some(next) = self.doc_mut(frame) else {
            return;
        };
        let Some(body) = next.body.take() else {
            return;
        };
        let finished = body.finish();
        next.source = source;
        // Stopped short (an error, or its load was stopped), as its load's
        // end says: its parser is aborted once what came is parsed (HTML's
        // "abort a parser"), so it is complete with no `DOMContentLoaded`
        // or `load`.
        let aborted = finished
            .loaded
            .as_ref()
            .and_then(|loaded| loaded.end.as_ref())
            .is_some_and(|end| end.error.is_some());
        if let Some(loader) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.document_loader(frame))
        {
            loader.body_ended(aborted);
        }
        let Some(next) = self.doc_mut(frame) else {
            return;
        };
        let navigation_id = next.navigation_id;
        let time_origin = next.time_origin;
        let mime_type = next.mime_type.clone();
        let Some(loaded) = finished.loaded else {
            return;
        };
        if let Some(end) = &loaded.end
            && let Some(engine) = self.engine.as_mut()
        {
            let clock = self.thread.clock;
            let response_end =
                clock.before_now(ipc::TimeTicks::now().saturating_since(end.completion_time));
            // In machopo's trace too, a mark named as Chrome's
            // (`DocumentLoadTiming::SetResponseEnd`), at its time.
            tracing::trace!(
                target: "blink.user_timing",
                mark = "responseEnd",
                ago_ns = base::numerics::saturated_cast::<i64, _>(
                    (clock.now() - response_end) * 1e6
                )
            );
            let decoded = u64::try_from(finished.bytes.len()).unwrap_or(u64::MAX);
            engine.navigation_body_ended(
                frame,
                response_end - time_origin,
                end.encoded_body_length,
                decoded,
            );
        }
        self.root.network_agent.navigation_finished(
            navigation_id,
            &finished.bytes,
            &mime_type,
            &loaded,
        );
        // A body that stopped short (Blink's `FrameConsole::
        // DidFailLoading`; a load stopped isn't told).
        if let Some(error) = loaded.end.as_ref().and_then(|end| end.error.as_ref())
            && error.code != protocol::network::NetErrorCode::Aborted
        {
            self.root.log_agent.add(super::log_agent::LogEntry::network(
                format!("Failed to load resource: {}", error.error_text()),
                finished.url,
                navigation_id.to_string(),
            ));
        }
    }

    /// Parses `frame`'s document for a run of its budget (the engine's
    /// loading of it, `dom_api::document_loader::parse`: the parser's
    /// scripts run as it stops at them, each once it is ready), then what
    /// came of it: the frames its iframes made and the loads of its
    /// `<link>`s start (so its sheets block its rendering before a frame
    /// comes), and, as it stopped, it parses on in a task of its own, or is
    /// parsed (HTML's "the end", `document_parsed`).
    pub(super) fn advance_document(&mut self, frame: FrameId) {
        self.parse_document(frame, dom_api::document_loader::parse);
    }

    /// `entry` (a `dom_api::document_loader` one that parses) run for
    /// `frame`'s document with the renderer's budget (`parse_run`), the
    /// engine lent to it, then what came of it.
    fn parse_document(&mut self, frame: FrameId, entry: dom_api::document_loader::ParseEntry) {
        let _part = memory::part(Part::Dom);
        if self.doc(frame).is_none() {
            return;
        }
        let Some(lent) = self.engine.take() else {
            return;
        };
        let (outcome, engine) = self.parse_run(|run| entry(lent, frame, run));
        *self.engine = Some(engine);
        self.send_harness_results();
        match outcome {
            ParseOutcome::Stopped => {}
            // It parses on in a task it posted (`Cx::queue_parse_on`).
            ParseOutcome::WaitsForScript | ParseOutcome::WaitsForBody | ParseOutcome::Yielded => {
                self.parser_stopped()
            }
            // HTML's "the end" ran as far as it can in the call
            // (`dom_api::document_loader::parse`): it may be rendered now,
            // body or not.
            ParseOutcome::Parsed => self.request_main_frame(),
        }
    }

    /// The parser's scripts that wait for a sheet that blocks scripts, tried
    /// again after the tasks: script may have removed its `<link>`, or made
    /// it no stylesheet, so they run without waiting for its response.
    /// Whether a parser's scripts wait for a sheet that blocks scripts.
    pub(super) fn scripts_wait_for_sheets(&mut self) -> bool {
        !self.scripts_blocked_by_sheets(true).is_empty()
    }

    /// Every frame whose parser's script, or deferred scripts, wait, tried
    /// again: a sheet that blocked them may be gone with no response to
    /// say so (its `<link>` removed, its load cancelled).
    pub(super) fn retry_scripts_blocked_by_sheets(&mut self) {
        for (frame, parser_blocked) in self.scripts_blocked_by_sheets(false) {
            if parser_blocked {
                self.advance_document(frame);
            } else {
                self.run_deferred_scripts(frame);
            }
        }
    }

    /// The frames whose parser's script, or deferred scripts, wait (`loading`:
    /// while a sheet that blocks scripts loads, that may hold them back):
    /// whether it is the parser's.
    fn scripts_blocked_by_sheets(&mut self, loading: bool) -> Vec<(FrameId, bool)> {
        let documents: Vec<(FrameId, NodeRoot)> = self
            .frames_with_documents()
            .into_iter()
            .filter_map(|frame| self.doc(frame).map(|next| (frame, next.document.clone())))
            .collect();
        let Some(engine) = self.engine.as_mut() else {
            return Vec::new();
        };
        documents
            .into_iter()
            .filter_map(|(frame, document)| {
                let parser_blocked = engine
                    .document_loader(frame)
                    .is_some_and(|loader| loader.waits_for_script());
                let dom = engine.dom_mut();
                let deferring = dom.read(|cx| cx.load_progress(document.get(cx.gc)))
                    == dom::LoadProgress::Deferring;
                ((parser_blocked || deferring)
                    && (!loading || sheets_pending_for_scripts(dom, &document)))
                .then_some((frame, parser_blocked))
            })
            .collect()
    }

    /// The document's deferred scripts run in order, each once fetched and
    /// no stylesheet blocks scripts (their arrival runs this again), while
    /// it defers; once none is left, `DOMContentLoaded` and the rest of
    /// HTML's "the end" (`dom_api::document_loader::run_deferred_scripts`).
    fn run_deferred_scripts(&mut self, frame: FrameId) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        dom_api::document_loader::run_deferred_scripts(engine.as_mut(), frame);
        self.send_harness_results();
        // A wasm script may have drawn.
        if self.thread.engine_is_wasm {
            self.request_main_frame();
        }
    }

    /// The scripts the DOM queued that wait for no parser
    /// (`Dom::take_script_fetches`), fetched: each handed back
    /// (`Cx::script_fetched`) as its response comes (`resource`). The
    /// engine sent those its calls prepared already; the rest (the
    /// parser's) it sends now (`RendererLoadSink::start_script_fetch`).
    pub(super) fn start_script_fetches(&mut self) {
        if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            lr.send_script_fetches();
        }
    }

    /// `url`, a subresource of `frame`'s document, failed (or was of no
    /// use): noted in the DOM (`Cx::note_load_failed`), the browser hears of
    /// it with the document's load.
    fn note_failed(&mut self, frame: FrameId, url: String) {
        let Some(document) = self.doc(frame).map(|next| next.document.clone()) else {
            return;
        };
        if let Some(engine) = self.engine.as_mut() {
            engine
                .dom_mut()
                .mutate(|cx| cx.note_load_failed(document.get(cx.gc), url));
        }
    }

    /// `frame`'s document's origin, as its requests' initiator gives it
    /// (Blink's `SecurityOrigin::ToRawString`: an opaque one's is `null`):
    /// an `about:srcdoc` or `about:blank` document's is the one it
    /// inherited, not its URL's.
    fn document_origin(&mut self, frame: FrameId) -> Option<String> {
        let document = self.doc(frame)?.document.clone();
        let engine = self.engine.as_mut()?;
        let origin = engine
            .dom_mut()
            .read(|cx| dom_api::origin(cx, document.get(cx.gc)));
        Some(match origin {
            Some(origin @ url::Origin::Tuple(..)) => origin.ascii_serialization(),
            _ => "null".to_owned(),
        })
    }

    /// The frame whose document `document` is, if one is.
    fn frame_of_document(&mut self, document: dom::NodeId) -> Option<FrameId> {
        let frame = self.engine.as_mut()?.frame_of_document(document)?;
        self.has_frame_document(frame).then_some(frame)
    }

    /// `finish_load` of every frame the engine has, the children's before
    /// their parents' (whose `load` waits for theirs): the later made
    /// first, as a child frame is made after its parent.
    fn finish_loads(&mut self) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let Some(mut lr) = engine.local_root(root) else {
            return;
        };
        let mut frames = lr.frames();
        frames.reverse();
        for frame in frames {
            self.finish_load(frame);
        }
    }

    /// HTML's "the end" for `frame`'s document as far as it can go
    /// (`dom_api::document_loader::finish_load`): complete and its window's
    /// `load` task once nothing delays it.
    fn finish_load(&mut self, frame: FrameId) {
        let Some(document) = self.engine_document(frame) else {
            return;
        };
        if let Some(engine) = self.engine.as_mut() {
            dom_api::document_loader::finish_load(engine.as_mut(), &document);
        }
        self.start_font_fetches();
    }

    /// The tab's title, the DOM's document's (Blink's
    /// `Document::UpdateTitle` and `DispatchDidReceiveTitle`), after each
    /// task: told by the engine through the frame client if it differs
    /// from the last one told (`ScriptEngine::tell_title`: the first,
    /// empty or not, at once; the browser shows the URL for an empty one,
    /// as before any).
    pub(super) fn update_title(&mut self) {
        if !self.root.is_main_frame {
            return;
        }
        if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            lr.tell_title();
        }
    }

    /// The main frame and the DOM's document in it as DevTools tells
    /// them, once DevTools gave the frame its token.
    pub(super) fn frame_info(&mut self) -> Option<FrameInfo> {
        let url = self.top_document_url()?;
        let source = self.document_source(self.root.render_frames.top()?);
        let top_document = self
            .doc(self.root.render_frames.top()?)
            .map(|doc| doc.document.clone());
        let (cross_origin_isolated, is_secure_context, document_origin) = top_document
            .zip(self.engine.as_mut())
            .map_or((false, false, None), |(document, engine)| {
                engine.dom_mut().read(|cx| {
                    let document = document.get(cx.gc);
                    (
                        dom_api::document_cross_origin_isolated(cx, document),
                        dom_api::document_is_secure_context(cx, document),
                        dom_api::origin(cx, document),
                    )
                })
            });
        let next = self.root.render_frames.top_document()?;
        main_frame_info(
            self.root.render_frames.top_devtools_token(),
            next.navigation_id,
            &url,
            &next.mime_type,
            &source,
            &next.resources,
            cross_origin_isolated,
            is_secure_context,
            document_origin
                .as_ref()
                .is_some_and(|origin| !origin.is_tuple()),
        )
        .map(|mut info| {
            // The document's, which isn't its URL's for an `about:blank`
            // (its initiator's: a frame another site's script navigated
            // there is that site's, in that site's renderer).
            match document_origin {
                Some(origin @ url::Origin::Tuple(..)) => {
                    info.origin = origin.ascii_serialization();
                }
                Some(url::Origin::Opaque(_)) => info.origin = "://".to_owned(),
                None => {}
            }
            info
        })
    }

    /// `frame`'s document reached `name` at `at` (`Page.lifecycleEvent`),
    /// after DevTools has been told of the frames as they are now (its
    /// `init` and `frameNavigated` come first): the frame's id, if DevTools
    /// knows it.
    fn tell_lifecycle(
        &mut self,
        frame: FrameId,
        name: &'static str,
        at: ipc::TimeTicks,
    ) -> Option<String> {
        // A title the task set goes first, on the same channel: what hears
        // the lifecycle and asks for the title then has it (Blink sends
        // the title as it changes, before `load`).
        self.update_title();
        // Kept for the sessions to come too (`tell_frames` tells the
        // frames to those there are).
        let frames = self.document_frame_infos();
        if !self.root.devtools_sessions.is_empty() {
            self.root.page_agent.update(frames.clone());
        }
        let top = self.root.render_frames.top();
        let id = if Some(frame) == top {
            frames.first()?.id.clone()
        } else {
            self.frame_id(frame)
        };
        let info = frames.iter().find(|info| info.id == id)?;
        self.root
            .page_agent
            .lifecycle_event(&info.id, info.document, &info.loader_id, name, at);
        Some(id)
    }

    /// The DOM's frames as DevTools tells them, parents first: the
    /// top-level one (`frame_info`), then each child frame (Chrome's
    /// frame tree): its id WebDriver's, its document's number its key and
    /// loader id, its iframe's `name`; its initial `about:blank` until a
    /// document of its own commits.
    pub(super) fn document_frame_infos(&mut self) -> Vec<FrameInfo> {
        let Some(main) = self.frame_info() else {
            return Vec::new();
        };
        let Some(top) = self.root.render_frames.top() else {
            return Vec::new();
        };
        let mut children = self.child_frames_below(top);
        // In the order they were made, each after its parent below.
        children.sort_by_key(|(frame, _, _)| *frame);
        let mut frames = vec![(top, main)];
        let mut at = 0;
        while let Some((parent, parent_info)) = frames.get(at).cloned() {
            at = at.saturating_add(1);
            for (frame, of, owner) in &children {
                if *of != parent {
                    continue;
                }
                if let Some(info) = self.child_info(*frame, owner, &parent_info) {
                    frames.push((*frame, info));
                }
            }
        }
        frames.into_iter().map(|(_, info)| info).collect()
    }

    /// The frames as DevTools' `DOM` agent knows them: the top-level one
    /// first, then each child frame with its iframe; one whose iframe has
    /// no document now left out.
    pub(super) fn dom_frames(&mut self) -> Vec<super::dom_agent::DomFrame> {
        let Some(top) = self
            .root
            .render_frames
            .top_document()
            .map(|next| next.document.clone())
        else {
            return Vec::new();
        };
        let top_frame = self.root.render_frames.top();
        let children: Vec<(FrameId, NodeRoot)> = top_frame
            .map(|frame| self.child_frames_below(frame))
            .unwrap_or_default()
            .into_iter()
            .map(|(frame, _, owner)| (frame, owner))
            .collect();
        let ids: Vec<String> = children
            .iter()
            .map(|(frame, _)| self.frame_id(*frame))
            .collect();
        let main = self
            .root
            .render_frames
            .top_devtools_token()
            .map(|token| token.to_string())
            .unwrap_or_default();
        let Some(engine) = self.engine.as_mut() else {
            return Vec::new();
        };
        // The frames whose documents are in other processes, by their
        // iframes here.
        let remote: Vec<(dom::NodeId, String)> = top_frame
            .map(|frame| engine.remote_frames_of_local_root(frame))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|attached| {
                let info = engine.remote_frame_info(attached.token)?;
                Some((attached.owner, info.devtools_token.to_string()))
            })
            .collect();
        engine.dom_mut().read(|cx| {
            let mut frames = vec![super::dom_agent::DomFrame {
                id: main,
                document: cx.node_id(top.get(cx.gc)),
                owner: None,
            }];
            frames.extend(
                remote
                    .into_iter()
                    .map(|(owner, id)| super::dom_agent::DomFrame {
                        id,
                        document: owner,
                        owner: Some(owner),
                    }),
            );
            for ((_, owner), id) in children.iter().zip(ids) {
                let owner = owner.get(cx.gc);
                if let Some(document) = cx.content_document(owner) {
                    frames.push(super::dom_agent::DomFrame {
                        id,
                        document: cx.node_id(document),
                        owner: Some(cx.node_id(owner)),
                    });
                }
            }
            frames
        })
    }

    /// Child frame `frame` of `parent`'s, its iframe `owner`, as DevTools
    /// tells it; none if its iframe has no document now.
    fn child_info(
        &mut self,
        frame: FrameId,
        owner: &NodeRoot,
        parent: &FrameInfo,
    ) -> Option<FrameInfo> {
        let navigating = self
            .engine
            .as_mut()
            .is_some_and(|engine| engine.navigation(frame).is_some());
        let id = self.frame_id(frame);
        let source = self.document_source(frame);
        let committed = self.doc(frame).map(|next| {
            (
                next.mime_type.clone(),
                source,
                next.resources.clone(),
                next.initial,
            )
        });
        let engine = self.engine.as_mut()?;
        let (document, url, origin, name, loader, cross_origin_isolated, is_secure_context) =
            engine.dom_mut().read(|cx| {
                let owner = owner.get(cx.gc);
                let document = cx.content_document(owner)?;
                let loader = cx.document_loader(document);
                let url: String = cx
                    .document_url(document)
                    .map_or_else(|| "about:blank".to_owned(), |url| url.to_str().into_owned());
                // As Blink's `SecurityOrigin::ToRawString`: an opaque one's
                // scheme and host are empty.
                let origin = match dom_api::origin(cx, document) {
                    Some(origin @ url::Origin::Tuple(..)) => origin.ascii_serialization(),
                    _ => "://".to_owned(),
                };
                let name = cx
                    .attribute_value_by_id(owner, dom::names::local::NAME)
                    .map(|name| name.borrow().to_str().into_owned())
                    .unwrap_or_default();
                let cross_origin_isolated = dom_api::document_cross_origin_isolated(cx, document);
                let is_secure_context = dom_api::document_is_secure_context(cx, document);
                Some((
                    cx.node_id(document),
                    url,
                    origin,
                    name,
                    loader,
                    cross_origin_isolated,
                    is_secure_context,
                ))
            })?;
        let loader_id = crate::loader::devtools_loader_id(loader, document);
        let document = u64::from(document.get());
        let secure_context =
            super::devtools::secure_context(&url, is_secure_context, Some(parent.secure_context));
        let (mime_type, source, resources, initial) = committed
            .unwrap_or_else(|| ("text/html".to_owned(), Rc::from(""), Rc::default(), true));
        Some(FrameInfo {
            id,
            parent_id: Some(parent.id.clone()),
            // Its request's, if one brought it.
            loader_id,
            document,
            name: Some(name),
            initial,
            navigating,
            url,
            origin,
            mime_type,
            secure_context,
            cross_origin_isolated,
            source,
            resources,
        })
    }

    /// Child frame `frame`'s document committing at `url`, of `mime_type`,
    /// as DevTools tells it, before the engine makes it: its number to come
    /// (`PageAgent::child_document_created`), its loader the browser's
    /// `navigation`'s (none: the document's number, to come too), its
    /// origin the document's it inherits one from, if it does, as the
    /// commit gives it (`ScriptEngine::create_sandboxed_window`). None for a frame
    /// DevTools doesn't have now.
    fn committing_child_info(
        &mut self,
        frame: FrameId,
        url: &Url,
        mime_type: &str,
        navigation: Option<&ChildCommit<'_>>,
        sandbox: protocol::sandbox::SandboxFlags,
        is_secure_context: bool,
    ) -> Option<FrameInfo> {
        let frames = self.document_frame_infos();
        let id = self.frame_id(frame);
        let known = frames.iter().find(|info| info.id == id)?;
        let parent = frames
            .iter()
            .find(|info| Some(&info.id) == known.parent_id.as_ref())?;
        // As Blink's `SecurityOrigin::ToRawString`: an opaque one's scheme
        // and host are empty.
        let serialize = |origin: Option<url::Origin>| match origin {
            Some(origin @ url::Origin::Tuple(..)) => origin.ascii_serialization(),
            _ => "://".to_owned(),
        };
        let origin = if sandbox.contains(protocol::sandbox::SandboxFlags::ORIGIN) {
            "://".to_owned()
        } else {
            match navigation.and_then(|navigation| navigation.origin_source.as_ref()) {
                Some(source) => serialize(
                    self.engine
                        .as_mut()?
                        .dom_mut()
                        .read(|cx| cx.document_origin(source.get(cx.gc))),
                ),
                // An `about:` document's own is its parent's.
                None if matches!(url.scheme(), "about" | "javascript") => parent.origin.clone(),
                None => serialize(Some(url.origin())),
            }
        };
        Some(FrameInfo {
            id,
            parent_id: known.parent_id.clone(),
            loader_id: navigation
                .map(|navigation| navigation.navigation_id.to_string())
                .unwrap_or_default(),
            document: 0,
            name: known.name.clone(),
            initial: false,
            // Committing: its navigation was taken.
            navigating: false,
            url: url.to_string(),
            origin,
            mime_type: mime_type.to_owned(),
            secure_context: super::devtools::secure_context(
                url.as_str(),
                is_secure_context,
                Some(parent.secure_context),
            ),
            // Committing: its realm isn't made yet.
            cross_origin_isolated: false,
            source: Rc::from(""),
            resources: Rc::default(),
        })
    }

    /// The requests in flight that `document` made (its
    /// `ResourceFetcher`'s, as Blink's `IdlenessDetector` counts): its
    /// sheets, its scripts (the parser's and the others), the images it
    /// asked for first, its `fetch()`es, as the DOM records them. Not a
    /// child frame's `src` (its own document's request).
    fn requests_in_flight(&mut self, document: dom::NodeId) -> usize {
        let (fetches, images, queued, sheets) =
            self.engine.as_mut().map_or((0, 0, 0, 0), |engine| {
                let dom = engine.dom_mut();
                (
                    dom.sent_fetches_of(document),
                    dom.sent_images_of(document),
                    dom.sent_scripts_of(document),
                    dom.sent_sheets_of(document),
                )
            });
        // Each fewer than the requests the renderer has made.
        sheets
            .saturating_add(queued)
            .saturating_add(images)
            .saturating_add(fetches)
    }

    /// The DOM's frames' documents whose network has been quiet long
    /// enough (`check_network_idle`'s).
    pub(super) fn check_network_idle(&mut self) {
        // Each document's network watched for quiet from its
        // `DOMContentLoaded` on (the DOM's: the engine fired it in its call).
        let roots: Vec<(FrameId, NodeRoot)> = self
            .frames_with_documents()
            .into_iter()
            .filter_map(|frame| self.doc(frame).map(|next| (frame, next.document.clone())))
            .collect();
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let documents: Vec<(FrameId, dom::NodeId, bool)> = roots
            .into_iter()
            .map(|(frame, document)| {
                let (id, content_loaded) = engine.dom_mut().read(|cx| {
                    let document = document.get(cx.gc);
                    (cx.node_id(document), cx.content_loaded(document))
                });
                (frame, id, content_loaded)
            })
            .collect();

        let now = ipc::TimeTicks::now();
        let mut due = Vec::new();
        for (frame, document, content_loaded) in documents {
            let active = self.requests_in_flight(document);
            if let Some(next) = self.doc_mut(frame) {
                if content_loaded {
                    next.idleness.start();
                }
                due.extend(
                    next.idleness
                        .update(active, now)
                        .into_iter()
                        .map(|(name, at)| (frame, name, at)),
                );
            }
        }
        for (frame, name, at) in due {
            self.tell_lifecycle(frame, name, at);
        }
    }

    /// When a new DOM's document's network may next have been quiet long
    /// enough.
    pub(super) fn next_idleness_due(&self) -> Option<ipc::TimeTicks> {
        self.root
            .render_frames
            .documents()
            .filter_map(|next| next.idleness.next_due())
            .min()
    }

    /// Asks for the sheet of each `<link>` of the document's tree that has
    /// one to load and hasn't asked yet, if its sheets may have changed
    /// (a `<link>` came, or one's attributes changed), and of each shadow
    /// tree's whose sheets may have (which blocks nothing: Blink's
    /// render-blocking sheets are the document tree's): resolved against
    /// the document's URL; one that doesn't resolve asks for nothing. Called
    /// whenever the parser stops and after tasks that changed the DOM, so
    /// loads start before the document is complete and include what
    /// script added.
    fn start_loads(&mut self) {
        if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            lr.send_sheet_fetches();
        }
    }

    /// Whether the top-level frame's document isn't to be rendered yet
    /// (`Cx::render_blocked`: a sheet that blocks rendering is loading, or
    /// its parser hasn't made its body): no frame till then.
    pub(super) fn render_blocked(&mut self) -> bool {
        self.root
            .render_frames
            .top()
            .is_some_and(|top| self.frame_render_blocked(top))
    }

    /// `render_blocked`'s, for any frame's document: the DOM's, as it is
    /// now.
    fn frame_render_blocked(&mut self, frame: FrameId) -> bool {
        let Some(document) = self.engine_document(frame) else {
            return false;
        };
        self.engine.as_mut().is_some_and(|engine| {
            engine
                .dom_mut()
                .read(|cx| cx.render_blocked(document.get(cx.gc)))
        })
    }

    /// The main frame's document, which can't be drawn yet, shown empty in
    /// place of the page before (`RenderWidgetHostImpl::
    /// ClearDisplayedGraphics`): no layers but the background, as the
    /// document's, so input goes to it; the input waiting for a frame goes
    /// with it, a visual state and the load's end wait for it to be drawn.
    fn commit_empty_frame(&mut self) -> bool {
        let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) else {
            return false;
        };
        let Frame { view, widget, .. } = frame;
        let host = &mut widget.layer_tree_host;
        host.set_layers(
            Vec::<compositor::Layer>::new(),
            compositor::PropertyTrees::default(),
        );
        host.set_scroll_offsets(compositor::ScrollOffsets::default());
        host.set_background_color(if self.root.is_main_frame {
            gfx::Color::WHITE
        } else {
            gfx::Color::TRANSPARENT
        });
        host.set_gutter_color(gutter_color_for(self.root.is_main_frame, None));
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 0.0));
        host.set_root_scroll_origin(gfx::PointF::new(0.0, 0.0));
        host.set_document_id(view.document_id());
        host.set_viewport_scroll_node(None);
        host.set_viewport_is_rtl(false);
        host.set_viewport_scrollbars(None);
        host.set_animated_next_frames(Vec::new());
        host.set_embed_epoch(self.root.embed_epoch);
        let promises = std::mem::take(&mut widget.pending_input_acks);
        let _span = trace_event::trace_event!("RenderWidgetHostImpl::ClearDisplayedGraphics");
        widget.layer_tree_host.commit(promises);
        true
    }

    /// The document of the DOM's frame, as the compositor knows it.
    pub(super) fn frame_document_id(&mut self) -> Option<DocumentId> {
        engine_frame(self.engine, self.root.root_frame).map(|(_, frame)| frame.view.document_id())
    }

    /// A mouse or key input for the DOM's document
    /// (`ScriptEngine::handle_mouse`, `handle_key`: the hit test, hover and
    /// the events are `dom_api`'s), the frame asked for if it changed
    /// the DOM. A wheel is `handle_wheel`'s.
    /// What the DOM's document's selects asked of their popups, now
    /// that no script runs (Blink's `ExternalPopupMenu`): one to show goes
    /// to the browser with where the select is and its font size and
    /// color, in place of any other shown; one with no box, or that a press
    /// just closed, closes again at once. Then the one shown closes if its
    /// select can't keep it.
    pub(super) fn handle_popup_requests(&mut self) {
        // The selects' events may ask for more; a few rounds at most.
        for _ in 0..4 {
            let Some(engine) = self.engine.as_mut() else {
                return;
            };
            let requests = engine.dom_mut().mutate(|cx| cx.take_popup_requests());
            if requests.is_empty() {
                break;
            }
            for request in requests {
                let select = match request {
                    dom::PopupRequest::Show(select) | dom::PopupRequest::Hide(select) => select,
                };
                if !self.owns_popup_node(select) {
                    self.thread.deferred_popups.push(request);
                    continue;
                }
                match request {
                    dom::PopupRequest::Show(select) => self.show_popup(select),
                    dom::PopupRequest::Hide(select) => self.hide_popup(select),
                }
            }
        }
        self.check_popup_alive();
    }

    fn owns_popup_node(&mut self, select: dom::NodeId) -> bool {
        if self.root.popup.is_some_and(|popup| popup.select == select) {
            return true;
        }
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return false;
        };
        let Some(document) = engine
            .dom_mut()
            .read(|cx| cx.node_by_id(select).map(|n| cx.node_id(cx.document_of(n))))
        else {
            return false;
        };
        engine
            .frame_of_document(document)
            .is_some_and(|frame| engine.local_root_of(frame) == Some(root))
    }

    pub(super) fn hide_popup(&mut self, select: dom::NodeId) {
        if self
            .root
            .popup
            .take_if(|popup| popup.select == select)
            .is_some()
        {
            self.send_hide_popup();
        }
    }

    /// Tells the browser to close the dropdown shown, which the renderer
    /// closed itself.
    fn send_hide_popup(&mut self) {
        match self.root.to_browser.send(RendererHostMsg::HidePopupMenu) {
            // Not sent: the renderer goes, and the dropdown with it.
            Ok(()) | Err(_) => {}
        }
    }

    pub(super) fn check_popup_alive(&mut self) {
        let gone = self.root.popup.is_some_and(|ShownPopup { select, .. }| {
            self.engine.as_mut().is_none_or(|engine| {
                !engine.dom_mut().read(|cx| {
                    cx.node_by_id(select)
                        .is_some_and(|node| dom_api::can_keep_popup(&dom_api::ApiCx::new(cx), node))
                })
            })
        });
        if gone && let Some(popup) = self.root.popup.take() {
            self.send_hide_popup();
            self.close_popup(popup.select, PopupMenuResult::Canceled { by_press: false });
        }
    }

    /// Shows `select`'s popup, laid out first: its items, where it is.
    pub(super) fn show_popup(&mut self, select: dom::NodeId) {
        let canceled = PopupMenuResult::Canceled { by_press: false };
        if self.root.popup_closed_by_press == Some(select) {
            self.close_popup(select, canceled);
            return;
        }
        if let Some(other) = self.root.popup.take() {
            self.close_popup(other.select, canceled);
        }
        let menu = engine_frame(self.engine, self.root.root_frame).and_then(|(dom, frame)| {
            dom.mutate(|cx| frame.update_style_and_layout(cx));
            dom.read(|cx| {
                let node = cx.node_by_id(select)?;
                let bounds = frame.client_rects(select).first().copied()?;
                let style = frame.computed_style(cx, node)?;
                let (items, selected) = dom_api::popup_items(&dom_api::ApiCx::new(cx), node);
                let rtl = |style: &computed_style::ComputedStyle| {
                    style.rare_inherited.direction == computed_style::Direction::Rtl
                };
                Some(PopupMenu {
                    bounds,
                    font_size: style.font.size,
                    color: style.color.to_srgb(),
                    items: items
                        .into_iter()
                        .map(|item| MenuItem {
                            label: item.label,
                            kind: match item.kind {
                                dom_api::PopupItemKind::Option => MenuItemKind::Option,
                                dom_api::PopupItemKind::Group => MenuItemKind::Group,
                                dom_api::PopupItemKind::Separator => MenuItemKind::Separator,
                            },
                            enabled: item.enabled,
                            rtl: cx
                                .node_by_id(item.node)
                                .and_then(|item| frame.computed_style(cx, item))
                                .is_some_and(|style| rtl(&style)),
                        })
                        .collect(),
                    selected,
                    right_aligned: rtl(&style),
                })
            })
        });
        match menu {
            Some(menu) => {
                let id = self.thread.scheduler.next_request_id();
                let sent = self.root.to_browser.send(RendererHostMsg::ShowPopupMenu {
                    id,
                    menu: protocol::Unverified::new(menu),
                });
                self.root.popup = Some(ShownPopup { select, id });
                // Not sent: it is canceled in a task of its own, as the
                // browser's answer would come.
                if let Err(error) = sent {
                    self.thread
                        .scheduler
                        .post_not_sent(Some(self.root.token), id, error);
                }
            }
            None => self.close_popup(select, canceled),
        }
    }

    /// Tells `select` its popup closed with `result`.
    pub(super) fn close_popup(&mut self, select: dom::NodeId, result: PopupMenuResult) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let Some(mut lr) = engine.local_root(root) else {
            return;
        };
        let result = match result {
            PopupMenuResult::Accepted { index, by_keyboard } => {
                dom_api::PopupResult::Accepted { index, by_keyboard }
            }
            PopupMenuResult::Canceled { .. } => dom_api::PopupResult::Canceled,
        };
        lr.popup_menu_closed(select, result);
    }

    pub(super) fn handle_input(&mut self, event: &InputEvent) {
        // DevTools' inspect mode takes the mouse: what it is over is
        // highlighted, a click inspects it, and the page sees none of it
        // (Blink's `InspectorOverlayAgent::HandleInputEvent`).
        if self.root.overlay_agent.inspecting()
            && let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(lr) = engine.local_root(root)
        {
            let mut page = lr.into_devtools_page();
            match *event {
                InputEvent::MouseMove { x, y, .. } => {
                    self.root
                        .overlay_agent
                        .mouse_moved(PointF::new(x, y), &mut *page);
                    return;
                }
                InputEvent::MouseDown { x, y, .. } => {
                    self.root
                        .overlay_agent
                        .clicked(PointF::new(x, y), &mut *page);
                    return;
                }
                InputEvent::MouseUp { .. } => return,
                _ => {}
            }
        }
        let (point, action, buttons, modifiers) = match *event {
            InputEvent::MouseMove {
                x,
                y,
                buttons,
                modifiers,
            } => (PointF::new(x, y), MouseAction::Move, buttons, modifiers),
            InputEvent::MouseDown {
                x,
                y,
                button,
                buttons,
                modifiers,
                click_count,
            } => (
                PointF::new(x, y),
                MouseAction::Down {
                    button: dom_button(button),
                    click_count: base::numerics::saturated_cast(click_count),
                },
                buttons,
                modifiers,
            ),
            InputEvent::MouseUp {
                x,
                y,
                button,
                buttons,
                modifiers,
                click_count,
            } => (
                PointF::new(x, y),
                MouseAction::Up {
                    button: dom_button(button),
                    click_count: base::numerics::saturated_cast(click_count),
                },
                buttons,
                modifiers,
            ),
            InputEvent::MouseLeave => {
                self.handle_mouse_leave();
                return;
            }
            InputEvent::MouseWheel { .. }
            | InputEvent::BubbledScroll { .. }
            | InputEvent::Key(_)
            | InputEvent::BubbledKeyScroll { .. }
            | InputEvent::ImePreedit { .. }
            | InputEvent::ImeCommit { .. } => return,
        };
        // A press on the page closes the popup (the browser hands it on
        // from outside the list), before it is dispatched; the press
        // doesn't open it again.
        if matches!(
            action,
            MouseAction::Down {
                button: dom_api::MouseButton::Primary,
                ..
            }
        ) && let Some(ShownPopup { select, .. }) = self.root.popup.take()
        {
            self.send_hide_popup();
            self.close_popup(select, PopupMenuResult::Canceled { by_press: true });
            self.root.popup_closed_by_press = Some(select);
        }
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let Some(mut lr) = engine.local_root(root) else {
            return;
        };
        let cursor = lr.handle_mouse(&MouseInput {
            action,
            point,
            buttons,
            modifiers: dom_modifiers(modifiers),
        });
        let needs_autoscroll = lr.needs_drag_autoscroll();
        self.note_under_mouse();
        self.set_cursor(cursor_type(cursor));
        if needs_autoscroll {
            self.schedule_drag_autoscroll();
        } else {
            self.root.drag_autoscroll_scheduled = false;
        }
        self.request_next_frame_if_dom_changed();
        self.sync_text_input_state();
        self.send_harness_results();
    }

    /// Schedules the 50 ms drag-selection autoscroll timer if not already
    /// armed for this local root.
    fn schedule_drag_autoscroll(&mut self) {
        if self.root.drag_autoscroll_scheduled {
            return;
        }
        const DRAG_AUTOSCROLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "50ms drag-autoscroll delay added to Instant::now()"
        )]
        let due = std::time::Instant::now() + DRAG_AUTOSCROLL_INTERVAL;
        self.root.drag_autoscroll_scheduled = true;
        self.thread
            .scheduler
            .post_internal_at(InternalTask::DragAutoscroll(self.root.token), due);
    }

    /// Executes one 50 ms drag-selection autoscroll tick
    /// (`InternalTask::DragAutoscroll`), rescheduling only while the active
    /// drag still scrolls.
    pub(super) fn tick_drag_autoscroll(&mut self) {
        self.root.drag_autoscroll_scheduled = false;
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let Some(mut lr) = engine.local_root(root) else {
            return;
        };
        let moved = lr.tick_drag_autoscroll();
        let keep_going = moved && lr.needs_drag_autoscroll();
        if moved {
            self.request_main_frame();
            self.request_next_frame_if_dom_changed();
            self.sync_text_input_state();
            self.send_harness_results();
        }
        if keep_going {
            self.schedule_drag_autoscroll();
        }
    }

    /// Handles `InputEvent::MouseLeave`: clears `under_mouse_pre_paints` so
    /// subsequent layout/animation updates never resurrect `:hover` or emit
    /// stale cursors, then dispatches `mouseout`/`mouseleave` in the DOM.
    fn handle_mouse_leave(&mut self) {
        self.root.under_mouse_pre_paints = None;
        self.root.drag_autoscroll_scheduled = false;
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let Some(mut lr) = engine.local_root(root) else {
            return;
        };
        lr.mouse_leave();
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Performs an exact main-thread hit test (`RendererMsg::HitTestAt`) at
    /// `point` (viewport CSS px) and replies with `RendererHostMsg::HitTestResult`.
    pub(super) fn run_hit_test_at(&mut self, answer: Responder<BrowserSender>, point: PointF) {
        let result = self.hit_test_remote_at(point);
        answer.respond(|request_id| RendererHostMsg::HitTestResult { request_id, result });
    }

    fn hit_test_remote_at(&mut self, point: PointF) -> protocol::renderer::RemoteHitTestResult {
        use protocol::renderer::RemoteHitTestResult;

        if !(point.x.is_finite() && point.y.is_finite()) {
            return RemoteHitTestResult::Local;
        }
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return RemoteHitTestResult::Local;
        };
        let remotes: Vec<_> = engine
            .remote_frames_of_local_root(root)
            .into_iter()
            .filter(|rf| !rf.crashed && rf.surface_id.is_some())
            .collect();
        if remotes.is_empty() {
            return RemoteHitTestResult::Local;
        }
        let owners: gfx::NodeIdHashSet = remotes.iter().map(|rf| rf.owner).collect();
        let Some(mut lr) = engine.local_root(root) else {
            return RemoteHitTestResult::Local;
        };
        let (dom, layout) = lr.dom_and_layout();
        let Some(layout) = layout else {
            return RemoteHitTestResult::Local;
        };
        let hit = dom.read(|cx| {
            layout.update_style_and_layout(cx);
            let frame = layout
                .as_any_mut()
                .downcast_mut::<crate::frame_view::Frame>()?;
            let viewport = crate::frame_view::Frame::viewport_size(frame);
            if !((0.0..viewport.width).contains(&point.x)
                && (0.0..viewport.height).contains(&point.y))
            {
                return None;
            }
            frame.hit_test_remote_frame(point, &owners)
        });
        let Some((owner, child_point)) = hit else {
            return RemoteHitTestResult::Local;
        };
        remotes
            .into_iter()
            .find(|rf| rf.owner == owner)
            .map_or(RemoteHitTestResult::Local, |rf| {
                RemoteHitTestResult::Remote {
                    remote: rf.token,
                    point: protocol::Unverified::new(child_point),
                }
            })
    }

    /// What is under the pointer was just found, as the top-level view is
    /// pre-painted now.
    fn note_under_mouse(&mut self) {
        self.root.under_mouse_pre_paints = engine_frame(self.engine, self.root.root_frame)
            .map(|(_, frame)| (frame.view.document_id(), frame.view.pre_paints()));
    }

    /// What is under a pointer that stays, found again after a commit
    /// whose pre-paint (a layout, a scroll, a new style) may have moved it
    /// (Blink's `MouseEventManager::RecomputeMouseHoverState` once the
    /// hover state is dirty, and `EventHandler::ScheduleCursorUpdate`): the
    /// boundary events and the cursor, no `mousemove`. Not while a move
    /// waits (it finds it), nor before the pointer was over the page; one
    /// hit test, only when the pre-paint moved.
    pub(super) fn recompute_under_mouse(&mut self) {
        if self.root.pending_mouse_move.is_some() {
            return;
        }
        let Some(noted) = self.root.under_mouse_pre_paints else {
            return;
        };
        let now = engine_frame(self.engine, self.root.root_frame)
            .map(|(_, frame)| (frame.view.document_id(), frame.view.pre_paints()));
        if now.is_none_or(|now| now == noted) {
            return;
        }
        let _span = trace_event::trace_event!("MouseEventManager::RecomputeMouseHoverState");
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let Some(mut lr) = engine.local_root(root) else {
            return;
        };
        let cursor = lr.recompute_under_mouse();
        self.note_under_mouse();
        if let Some(cursor) = cursor {
            self.set_cursor(cursor_type(cursor));
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// `WidgetHost::SetCursor`, when it changes (Blink's
    /// `ChromeClientImpl::SetCursor`).
    pub(super) fn set_cursor(&mut self, cursor: CursorType) {
        if cursor != self.root.cursor {
            self.root.cursor = cursor;
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::SetCursor(cursor));
        }
    }

    /// A wheel (or bubbled scroll from a cross-process child) for the DOM's
    /// document: for `MouseWheel`, dispatches its DOM `wheel` event
    /// (`ScriptEngine::handle_wheel`, cancelable if the compositor waits for
    /// it), then, if `scroll` (the compositor left it to the main thread)
    /// and nothing canceled it, scrolls via `Frame::wheel_with_remaining`.
    /// For `BubbledScroll`, skips DOM `wheel` completely and scrolls directly
    /// so ancestor documents never fire duplicate `wheel` events.
    pub(super) fn handle_wheel(
        &mut self,
        event: &InputEvent,
        cancelable: bool,
        scroll: bool,
    ) -> Option<protocol::renderer::WheelScrollOutcome> {
        use protocol::renderer::WheelScrollOutcome;

        match *event {
            InputEvent::MouseWheel {
                x,
                y,
                delta,
                phase,
                buttons,
                modifiers,
            } => {
                let point = PointF::new(x, y);
                let step = compositor::wheel_scroll_delta(delta);
                let smooth = matches!(delta, protocol::input::ScrollDelta::Lines { .. })
                    && !self.thread.automation
                    && !self.thread.web_tests;
                let now = std::time::Instant::now();
                let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
                else {
                    return scroll.then(|| WheelScrollOutcome::from_remaining(step));
                };
                let Some(mut lr) = engine.local_root(root) else {
                    return scroll.then(|| WheelScrollOutcome::from_remaining(step));
                };
                let not_canceled = lr.handle_wheel(&WheelInput {
                    point,
                    delta: step,
                    buttons,
                    modifiers: dom_modifiers(modifiers),
                    cancelable,
                });
                let mut wheel_deadline = None;
                let mut wheel_flushed = false;
                let outcome = if !scroll {
                    None
                } else if !not_canceled {
                    if let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) {
                        let (flushed, deadline) = frame.view.on_main_wheel_phase(phase, &[], now);
                        wheel_flushed = flushed;
                        wheel_deadline = deadline;
                    }
                    Some(WheelScrollOutcome::Consumed)
                } else if let Some((dom, frame)) = engine_frame(self.engine, self.root.root_frame) {
                    let (moved, remaining, moved_targets) =
                        frame.wheel_with_remaining_and_behavior(dom, point, step, smooth, now);
                    let (flushed, deadline) =
                        frame.view.on_main_wheel_phase(phase, &moved_targets, now);
                    wheel_flushed = flushed;
                    wheel_deadline = deadline;
                    if moved {
                        self.request_main_frame();
                    }
                    Some(WheelScrollOutcome::from_remaining(remaining))
                } else {
                    Some(WheelScrollOutcome::from_remaining(step))
                };
                if wheel_flushed {
                    self.request_main_frame();
                }
                if let Some(due) = wheel_deadline {
                    let token = self.root.token;
                    self.thread
                        .scheduler
                        .post_internal_once_at(InternalTask::WheelScrollEnd(token), due);
                }
                self.request_next_frame_if_dom_changed();
                self.send_harness_results();
                outcome
            }
            InputEvent::BubbledScroll { x, y, delta } => {
                if !scroll {
                    return None;
                }
                let point = PointF::new(x, y);
                let now = std::time::Instant::now();
                let mut wheel_deadline = None;
                let outcome =
                    if let Some((dom, frame)) = engine_frame(self.engine, self.root.root_frame) {
                        let (moved, remaining, moved_targets) =
                            frame.wheel_with_remaining_and_behavior(dom, point, delta, false, now);
                        let (_, deadline) = frame.view.on_main_wheel_phase(
                            protocol::input::WheelPhase::None,
                            &moved_targets,
                            now,
                        );
                        wheel_deadline = deadline;
                        if moved {
                            self.request_main_frame();
                        }
                        WheelScrollOutcome::from_remaining(remaining)
                    } else {
                        WheelScrollOutcome::from_remaining(delta)
                    };
                if let Some(due) = wheel_deadline {
                    let token = self.root.token;
                    self.thread
                        .scheduler
                        .post_internal_once_at(InternalTask::WheelScrollEnd(token), due);
                }
                self.request_next_frame_if_dom_changed();
                self.send_harness_results();
                Some(outcome)
            }
            _ => None,
        }
    }

    /// Whether the DOM's window has an animation frame callback: a
    /// frame is wanted.
    pub(super) fn wants_animation_frame(&mut self) -> bool {
        let Some(root) = self.root.root_frame else {
            return false;
        };
        self.engine
            .as_mut()
            .and_then(|engine| engine.local_root(root))
            .is_some_and(|mut lr| lr.has_animation_frames())
    }

    /// Whether the DOM's documents have animations that run, or events
    /// of theirs to send (script played or canceled one since the last
    /// frame): a frame is wanted.
    pub(super) fn animations_want_frames(&mut self) -> bool {
        if self.root.animations_running {
            return true;
        }
        let Some(root) = self.root.root_frame else {
            return false;
        };
        self.engine
            .as_mut()
            .and_then(|engine| engine.local_root(root))
            .is_some_and(|mut lr| lr.animations_want_frames())
    }

    /// Whether any frame inside this local root has queued `fullscreenchange`
    /// or `fullscreenerror` events awaiting the next `BeginMainFrame`.
    pub(super) fn has_pending_fullscreen_events(&mut self) -> bool {
        let Some(root) = self.root.root_frame else {
            return false;
        };
        self.engine
            .as_mut()
            .is_some_and(|engine| engine.has_pending_fullscreen_events(root))
    }

    /// HTML §8.1.7.3 step 12 ("run the fullscreen steps"): drains queued
    /// `fullscreenchange` / `fullscreenerror` events for each frame in tree
    /// order before `run_animation_frames` (Blink's
    /// `PageAnimator::ServiceScriptedAnimations`).
    pub(super) fn run_fullscreen_steps(&mut self) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        if !engine.has_pending_fullscreen_events(root) {
            return;
        }
        let frames = engine
            .local_root(root)
            .map(|mut lr| lr.frames_in_tree_order())
            .unwrap_or_default();
        for frame in frames {
            engine.run_fullscreen_steps(frame);
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Applies `RendererMsg::EnterFullscreen` from the browser.
    pub(super) fn handle_enter_fullscreen(
        &mut self,
        generation: u64,
        frame: LocalFrameToken,
        target: protocol::renderer::FullscreenEnterTarget,
    ) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        engine.handle_enter_fullscreen(root, generation, frame, target);
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Applies `RendererMsg::FullscreenRejected` from the browser.
    pub(super) fn handle_fullscreen_rejected(&mut self, request_id: u64, frame: LocalFrameToken) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        engine.handle_fullscreen_rejected(root, request_id, frame);
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Applies `RendererMsg::StorageAccessResult` from the browser.
    pub(super) fn handle_storage_access_result(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        granted: bool,
        consume_activation: bool,
    ) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        engine.handle_storage_access_result(root, request_id, frame, granted, consume_activation);
        self.tell_activation_consumed();
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Applies `RendererMsg::PermissionStatus` from the browser.
    pub(super) fn handle_permission_status(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        state: site::PermissionState,
    ) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        engine.handle_permission_status(root, request_id, frame, state);
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Applies `RendererMsg::ClipboardTextWritten` from the browser.
    pub(super) fn handle_clipboard_text_written(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        written: bool,
    ) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        engine.handle_clipboard_text_written(root, request_id, frame, written);
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Applies `RendererMsg::ClipboardText` from the browser.
    pub(super) fn handle_clipboard_text(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        result: protocol::renderer::ClipboardReadResult,
    ) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        engine.handle_clipboard_text(root, request_id, frame, result);
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Applies `RendererMsg::PermissionChanged` from the browser.
    pub(super) fn handle_permission_changed(
        &mut self,
        frame: LocalFrameToken,
        name: site::PermissionName,
        state: site::PermissionState,
    ) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        engine.handle_permission_changed(frame, name, state);
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Applies `RendererMsg::ExitFullscreen` from the browser.
    pub(super) fn handle_exit_fullscreen(
        &mut self,
        request_id: Option<u64>,
        generation: u64,
        frame: LocalFrameToken,
        clear_all: bool,
    ) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        engine.handle_exit_fullscreen(root, request_id, generation, frame, clear_all);
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// HTML's "evaluate media queries and report changes" of each of the
    /// new DOM's documents in tree order (`ScriptEngine::
    /// report_media_query_changes`), before the animation frame callbacks.
    pub(super) fn report_media_query_changes(&mut self) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let frames = engine
            .local_root(root)
            .map(|mut lr| lr.frames_in_tree_order())
            .unwrap_or_default();
        for frame in frames {
            engine.report_media_query_changes(frame);
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// HTML's "update animations and send events" of each of the DOM's
    /// documents in tree order (`ScriptEngine::update_animations`), at this
    /// main frame's time, before the animation frame callbacks: what moved
    /// on is styled in this frame's rendering update; frames are wanted
    /// while they run.
    pub(super) fn update_animations(&mut self, frame_time: std::time::Instant) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let _span =
            trace_event::trace_event!("DocumentAnimations::UpdateAnimationTimingForAnimationFrame");
        let mut update = dom_api::AnimationsUpdate::default();
        let frames = engine
            .local_root(root)
            .map(|mut lr| lr.frames_in_tree_order())
            .unwrap_or_default();
        for frame in frames {
            let frame = engine.update_animations(frame, frame_time);
            update.changed |= frame.changed;
            update.running |= frame.running;
        }
        self.root.animations_running = update.running;
        if update.changed {
            self.request_main_frame();
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// The DOM's animations that the rendering about to be committed
    /// shows start at its time (`ScriptEngine::start_pending_animations`,
    /// Blink's `PendingAnimations::Update`); another frame moves them on.
    /// Only the frames it rendered: a frame made since (by script the
    /// promises settled here ran) had nothing styled, its keyframes not
    /// computed, and waits for the next.
    fn start_pending_animations(&mut self) {
        let _span = trace_event::trace_event!("PendingAnimations::Update");
        let mut shown = Vec::new();
        if let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) {
            frame.view.child_frames_shown(&mut shown);
        }
        let top = self.root.render_frames.top();
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let mut running = false;
        let frames = engine
            .local_root(root)
            .map(|mut lr| lr.frames_in_tree_order())
            .unwrap_or_default();
        for frame in frames {
            if Some(frame) == top || shown.contains(&frame) {
                running |= engine.start_pending_animations(frame);
            }
        }
        self.root.animations_running |= running;
    }

    /// HTML's "run the animation frame callbacks" of the DOM's window
    /// (`ScriptEngine::run_animation_frames`), at this main frame's time,
    /// before its rendering update: what they change is drawn in it.
    pub(super) fn run_animation_frames(&mut self, frame_time: std::time::Instant) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let Some(mut lr) = engine.local_root(root) else {
            return;
        };
        if !lr.has_animation_frames() {
            return;
        }
        let _span = trace_event::trace_event!("PageAnimator::serviceScriptedAnimations");
        lr.run_animation_frames(frame_time);
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// The rendering update's resize observer loop for each of the DOM's
    /// documents (`run_resize_observer_steps`'s, after the animation frame
    /// callbacks): each round lays the frame out up to pre-paint, then the
    /// window gathers what changed deeper than its depth so far and calls
    /// its observers back; another round while it did (Chrome's
    /// `LocalFrameView::UpdateLifecyclePhases` repeats the lifecycle while
    /// `RunResizeObserverSteps` delivers). One it skipped (no deeper than
    /// the depth) reports the loop error, and a later frame delivers it.
    /// Nothing while the document is render-blocked.
    pub(super) fn run_resize_observer_steps(&mut self) {
        if self.render_blocked() {
            return;
        }
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        // Each document's loop in tree order (HTML's: for each of the
        // rendering update's documents).
        let frames = engine
            .local_root(root)
            .map(|mut lr| lr.frames_in_tree_order())
            .unwrap_or_default();
        for frame in frames {
            self.run_resize_observer_loop(frame);
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// `run_resize_observer_steps`' loop for `frame`'s document.
    fn run_resize_observer_loop(&mut self, frame: FrameId) {
        if self.frame_render_blocked(frame) {
            return;
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        if !engine.has_resize_observations(frame) {
            return;
        }
        let _span = trace_event::trace_event!("LocalFrameView::NotifyResizeObservers");
        let mut depth = 0;
        let skipped = loop {
            if let Some((dom, view)) = engine_frame(self.engine, self.root.root_frame) {
                dom.mutate(|cx| view.update_lifecycle_to_pre_paint(cx));
            }
            let Some(engine) = self.engine.as_mut() else {
                return;
            };
            let round = engine.gather_and_broadcast_resizes(frame, depth);
            match round.broadcast {
                Some(deeper) => depth = deeper,
                None => break round.skipped,
            }
        };
        if skipped && let Some(engine) = self.engine.as_mut() {
            engine.report_resize_loop_error(frame);
            self.root.resize_loop_error = true;
        }
    }

    /// The page took or lost the system's focus (`RendererMsg::SetFocus`)
    /// on the DOM: the engine keeps it for each window and fires the
    /// focus events (the render thread keeps it too, for an engine not made
    /// yet); what `:focus` matches is drawn with the next frame.
    /// Returns whether `page_focused` changed.
    pub(super) fn set_page_focused(&mut self, focused: bool) -> bool {
        // Kept for the first document, which may come later.
        let changed = std::mem::replace(&mut self.page.page_focused, focused) != focused;
        let (Some(engine), Some(page)) = (self.engine.as_mut(), self.page.page_id) else {
            return changed;
        };
        engine.set_page_focused(page, focused);
        if !focused
            && let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame)
            && frame.view.clear_held_scroll_key()
        {
            self.request_main_frame();
        }
        // `:window-inactive` may match otherwise: style looks at the next
        // frame (it changes no DOM).
        if changed {
            self.request_main_frame();
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
        changed
    }

    /// Updates how the tab's focused frame relates to this local root
    /// (`RendererMsg::SetFocusedFrame`). Buffered in `initial_focused_frame`
    /// if the first document has not committed yet.
    pub(super) fn set_focused_frame(&mut self, target: protocol::renderer::FocusedFrameTarget) {
        self.root.initial_focused_frame = target;
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        if self.root.render_frames.top_document().is_none() {
            return;
        }
        if let Some(mut lr) = engine.local_root(root) {
            lr.set_focused_frame(target);
        }
        // Selection active/inactive colors and caret visibility depend on
        // `FocusedFrameState` even without DOM mutations.
        self.request_main_frame();
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Clears user text selections across all local frames in this local root
    /// (`RendererMsg::ClearSelection`).
    pub(super) fn clear_selection(&mut self) {
        self.root.drag_autoscroll_scheduled = false;
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        if self.root.render_frames.top_document().is_none() {
            return;
        }
        if let Some(mut lr) = engine.local_root(root) {
            lr.clear_selection();
        }
        self.request_main_frame();
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Handles `InputEvent::Key` or `InputEvent::BubbledKeyScroll` on this
    /// local root, returning `Some(KeyScrollBubble)` when a scrolling key was
    /// not consumed locally and may bubble up to a cross-process parent.
    pub(super) fn handle_key_or_bubbled_scroll(
        &mut self,
        event: &InputEvent,
    ) -> Option<protocol::renderer::KeyScrollBubble> {
        use protocol::renderer::KeyScrollBubble;

        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return match *event {
                InputEvent::BubbledKeyScroll { key, shift, .. } => {
                    Some(KeyScrollBubble { key, shift })
                }
                _ => None,
            };
        };
        let Some(mut lr) = engine.local_root(root) else {
            return match *event {
                InputEvent::BubbledKeyScroll { key, shift, .. } => {
                    Some(KeyScrollBubble { key, shift })
                }
                _ => None,
            };
        };
        let bubble = match event {
            InputEvent::Key(key) => {
                let result = lr.handle_key(&KeyInput {
                    down: key.down,
                    key: key.key.clone(),
                    code: key.code.clone(),
                    key_code: key.key_code.into(),
                    text: key.text.clone(),
                    location: key.location.into(),
                    repeat: key.repeat,
                    modifiers: dom_modifiers(key.modifiers),
                    clipboard_token: key.clipboard_token,
                    mac: key.mac_shortcuts,
                });
                match result {
                    EngineKeyResult::Done => None,
                    EngineKeyResult::TakeFocus { reverse } => {
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "legacy unhandled send result"
                        )]
                        let _ = self
                            .root
                            .to_browser
                            .send(RendererHostMsg::TakeFocus { reverse });
                        None
                    }
                    EngineKeyResult::AdvanceIntoRemote { remote, reverse } => {
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "legacy unhandled send result"
                        )]
                        let _ =
                            self.root
                                .to_browser
                                .send(RendererHostMsg::AdvanceFocusIntoRemote {
                                    request_id: None,
                                    remote,
                                    reverse,
                                });
                        None
                    }
                    EngineKeyResult::UnconsumedScroll { key, shift } => {
                        Some(KeyScrollBubble { key, shift })
                    }
                    EngineKeyResult::RequestClipboardPaste(token) => {
                        if let Err(error) = self
                            .root
                            .to_browser
                            .send(RendererHostMsg::RequestClipboardPaste { token })
                        {
                            tracing::debug!(?error, "RequestClipboardPaste wasn't sent");
                        }
                        None
                    }
                    EngineKeyResult::WriteClipboard { token, text } => {
                        let payload = protocol::renderer::ClipboardPayload::from_utf8_capped(&text);
                        if let Err(error) = self
                            .root
                            .to_browser
                            .send(RendererHostMsg::WriteClipboard { token, payload })
                        {
                            tracing::debug!(?error, "WriteClipboard wasn't sent");
                        }
                        None
                    }
                }
            }
            InputEvent::BubbledKeyScroll { source, key, shift } => {
                if lr.handle_bubbled_key_scroll(*source, *key, *shift) {
                    self.request_main_frame();
                    None
                } else {
                    Some(KeyScrollBubble {
                        key: *key,
                        shift: *shift,
                    })
                }
            }
            _ => None,
        };
        if let InputEvent::Key(key) = event
            && let Some(scroll_key) = compositor::ScrollKey::from_dom_key(&key.key)
            && let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame)
        {
            if !key.down {
                if frame.view.on_key_scroll_up(scroll_key) {
                    self.request_main_frame();
                }
            } else {
                let now = std::time::Instant::now();
                let due = if bubble.is_some() {
                    frame.view.refresh_held_scroll_key(scroll_key, now)
                } else {
                    frame.view.key_scroll_deadline()
                };
                if let Some(due) = due {
                    let token = self.root.token;
                    self.thread
                        .scheduler
                        .post_internal_once_at(InternalTask::KeyScrollEnd(token), due);
                }
            }
        } else if matches!(event, InputEvent::BubbledKeyScroll { .. })
            && bubble.is_none()
            && let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame)
            && let Some(due) = frame.view.key_scroll_deadline()
        {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::KeyScrollEnd(token), due);
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
        self.sync_text_input_state();
        bubble
    }

    /// Handles `InputEvent::ImePreedit` and `InputEvent::ImeCommit` on this
    /// local root, dispatching `CompositionEvent` / `InputEvent` updates and
    /// scheduling a rendering update if the DOM changed.
    pub(super) fn handle_ime(&mut self, event: &InputEvent) {
        if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            match event {
                InputEvent::ImePreedit { text, cursor } => {
                    lr.handle_ime_preedit(text.as_str(), *cursor);
                }
                InputEvent::ImeCommit { text } => {
                    lr.handle_ime_commit(text.as_str());
                }
                _ => return,
            }
        }
        self.handle_popup_requests();
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
        self.sync_text_input_state();
    }

    /// Recomputes this local root's focused text-input state (`editable`,
    /// `ime_enabled`, `caret_rect`) and notifies the browser via
    /// `RendererHostMsg::UpdateTextInputState` only when it changed.
    pub(super) fn sync_text_input_state(&mut self) {
        let state = match engine_frame(self.engine, self.root.root_frame) {
            Some((dom, frame)) => {
                let (editable, _) = dom.read(|cx| frame.view.text_input_flags(cx));
                if !editable {
                    protocol::renderer::TextInputState::default()
                } else {
                    let shared = Rc::clone(&frame.shared);
                    shared.with_both(|token, text| {
                        dom.read(|cx| frame.view.text_input_state(cx, token, text))
                    })
                }
            }
            None => protocol::renderer::TextInputState::default(),
        };
        if state != self.root.last_text_input_state {
            self.root.last_text_input_state = state;
            if let Err(error) = self
                .root
                .to_browser
                .send(RendererHostMsg::UpdateTextInputState(
                    protocol::Unverified::new(state),
                ))
            {
                tracing::debug!(?error, "UpdateTextInputState wasn't sent");
            }
        }
    }

    /// Handles `RendererMsg::DeliverClipboardPaste`: dispatches `paste` and
    /// any text-control insertion, updates rendering/popup/activation state,
    /// and always replies with `RendererHostMsg::ClipboardPasteAck { token }`.
    /// `answer` is the paste's request, numbered by its token: its ack
    /// answers it.
    pub(super) fn handle_clipboard_paste(
        &mut self,
        answer: Responder<BrowserSender>,
        text: Option<&str>,
    ) {
        if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            lr.handle_clipboard_paste(text);
        }
        self.handle_popup_requests();
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
        self.sync_text_input_state();
        self.tell_activation_consumed();
        answer.respond(|token| RendererHostMsg::ClipboardPasteAck {
            token: protocol::input::ClipboardToken(token),
        });
    }

    /// `RendererMsg::AdvanceFocus` on the DOM: sequential focus navigation
    /// entering from a parent/toolbar (`Parent`) or resuming past a remote
    /// child (`Child(remote)`). `answer` is answered with `DidAdvanceFocus`
    /// or `AdvanceFocusIntoRemote`, and the traversal goes on from there.
    pub(super) fn advance_focus_in_document(
        &mut self,
        answer: Responder<BrowserSender>,
        from: protocol::renderer::AdvanceFocusFrom,
        reverse: bool,
    ) {
        let outcome = if self.root.render_frames.top_document().is_some()
            && let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            lr.advance_focus(from, reverse)
        } else {
            AdvanceFocusResult::Exited
        };
        match outcome {
            AdvanceFocusResult::Landed => {
                answer.respond(|request_id| RendererHostMsg::DidAdvanceFocus {
                    request_id,
                    landed: true,
                });
                self.request_main_frame();
            }
            AdvanceFocusResult::RemoteFrame(remote) => {
                answer.respond(|request_id| RendererHostMsg::AdvanceFocusIntoRemote {
                    request_id: Some(request_id),
                    remote,
                    reverse,
                });
            }
            AdvanceFocusResult::Exited => {
                answer.respond(|request_id| RendererHostMsg::DidAdvanceFocus {
                    request_id,
                    landed: false,
                });
            }
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// HTML's "flush autofocus candidates" of the DOM's document at the
    /// start of the rendering update
    /// (`ScriptEngine::flush_autofocus_candidates`).
    pub(super) fn flush_autofocus_candidates(&mut self) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        if let Some(mut lr) = engine.local_root(root) {
            lr.flush_autofocus_candidates();
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// HTML's focus fixup of the DOM's document at the rendering update
    /// (`ScriptEngine::run_focus_fixup`).
    pub(super) fn run_focus_fixup(&mut self) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        if let Some(mut lr) = engine.local_root(root) {
            lr.run_focus_fixup();
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Asks for a main frame if the DOM's trees changed since the
    /// rendering was last asked for (`request_main_frame_if_dom_changed`).
    pub(super) fn request_next_frame_if_dom_changed(&mut self) {
        let (Some(engine), Some(next)) = (
            self.engine.as_mut(),
            self.root.render_frames.top_document_mut(),
        ) else {
            return;
        };
        let (version, intersections, resizes, canvas_draws) = engine.dom_mut().read(|cx| {
            (
                cx.tree_version(),
                cx.intersection_version(),
                cx.resize_version(),
                cx.canvas_draws_version(),
            )
        });
        // A canvas drew: the next frame shows it.
        let observed = intersections != next.rendered_intersections
            || resizes != next.rendered_resizes
            || canvas_draws != next.rendered_canvas_draws;
        next.rendered_intersections = intersections;
        next.rendered_resizes = resizes;
        next.rendered_canvas_draws = canvas_draws;
        // Script's scrolling, which changes no DOM, asks for one too.
        let scrolled = engine_frame(self.engine, self.root.root_frame)
            .is_some_and(|(_, frame)| frame.view.take_scrolled_by_script());
        let Some(next) = self.root.render_frames.top_document_mut() else {
            return;
        };
        if version != next.rendered_version {
            next.rendered_version = version;
            self.start_loads();
            self.request_main_frame();
        } else if observed || scrolled {
            self.request_main_frame();
        }
        if scrolled {
            self.schedule_scroll_state_sync();
        }
        self.tell_activation_consumed();
        self.tell_scroll_to_embedder();
    }

    /// The window's size and scale given the DOM's frame as soon as
    /// they are known (at the commit, at each change), as Blink's frame
    /// view has its size at once: what script's layout uses before the
    /// next frame. The browser window's rect on the screen with them.
    pub(super) fn set_viewport(&mut self) -> bool {
        let (viewport, dsf) = super::viewport(&self.root.visual_properties);
        let scrolling_disabled = self.root.visual_properties.scrolling_disabled;
        let view_rect = self.root.view_screen_rect;
        let window = self.root.window_screen_rect;
        let screen_info = self.root.screen_info;
        let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) else {
            return false;
        };
        let changed = frame.set_viewport(viewport, dsf);
        frame.set_scrolling_disabled(scrolling_disabled);
        frame.set_view_screen_rect(view_rect);
        frame.set_window_screen_rect(window);
        frame.set_screen_info(screen_info);
        let orientation_changed = frame.update_screen_orientation();
        let has_resize = frame.has_resize_events();
        // Its `<img>`s with `srcset` or in a `<picture>` select again.
        if changed && let (Some(engine), Some(top)) = (self.engine.as_mut(), self.root.root_frame) {
            engine.react_to_environment_changes(top);
        }
        if has_resize {
            self.request_main_frame();
        }
        orientation_changed
    }

    /// Dispatches `change` to materialized `screen.orientation` objects across
    /// every local frame in this root after `UpdateScreenRects` flips between
    /// landscape and portrait.
    pub(super) fn notify_screen_orientation_change(&mut self) {
        let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame) else {
            return;
        };
        let frames = engine
            .local_root(root)
            .map(|mut local_root| local_root.frames_in_tree_order())
            .unwrap_or_default();
        for frame in frames {
            engine.fire_screen_orientation_change(frame);
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// `update_rendering` for the DOM's document: its lifecycle, then
    /// the commit.
    /// Whether there was one to update.
    pub(super) fn update_document_rendering(&mut self) -> bool {
        // A sheet's response asks for the next frame.
        if self.render_blocked() {
            return std::mem::take(&mut self.root.empty_frame_wanted) && self.commit_empty_frame();
        }
        // Drawn: the page before goes now.
        self.root.new_content_due = None;
        self.root.empty_frame_wanted = false;
        // The frames as the engine has them now, if DevTools' `CSS` lists
        // their sheets: a frame's document committed since the last frame
        // is one of them already.
        let frames = self.root.css_agent.on().then(|| self.dom_frames());
        let remote_attachments = self
            .engine
            .as_mut()
            .zip(self.root.root_frame)
            .map(|(engine, root)| engine.remote_frames_of_local_root(root))
            .unwrap_or_default();
        let parent_intersection_css =
            parent_viewport_intersection_css(&self.root.visual_properties);
        let (Some((dom, frame)), Some(next)) = (
            engine_frame(self.engine, self.root.root_frame),
            self.root.render_frames.top_document_mut(),
        ) else {
            return false;
        };
        frame
            .view
            .set_parent_viewport_intersection(parent_intersection_css);
        frame.view.sync_remote_frames(&remote_attachments);
        let videos = self.thread.media_players.videos(self.root.token);
        frame.view.sync_videos(videos);
        (next.rendered_version, next.rendered_canvas_draws) =
            dom.read(|cx| (cx.tree_version(), cx.canvas_draws_version()));
        update_lifecycle_and_layers(
            dom,
            frame,
            &self.root.overlay_agent,
            &self.root.css_agent,
            frames.as_deref(),
            true,
        );
        // Send parent-allocated `SynchronizeChildVisualProperties` updates
        // produced between `PrePaint` and `Paint` before `commit()` so the
        // browser forwards `UpdateVisualProperties` to child renderers while
        // the parent's compositor prepares Frame #1.
        for update in frame.view.take_pending_child_visual_sync() {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::SynchronizeChildVisualProperties {
                    remote: update.remote,
                    size: update.size,
                    viewport_intersection: update.viewport_intersection,
                    visible: update.visible,
                    scrolling_disabled: update.scrolling_disabled,
                    local_surface_id: update.local_surface_id,
                });
        }
        // A caret that came or moved shows, then blinks from there.
        if frame.view.take_caret_moved() {
            self.root.next_caret_blink = self
                .thread
                .caret_blink_interval
                .filter(|_| frame.view.has_caret())
                .map(|interval| {
                    #[expect(
                        clippy::arithmetic_side_effects,
                        reason = "the system's blink interval (a second or so) after now"
                    )]
                    let due = std::time::Instant::now() + interval;
                    due
                });
            if let Some(due) = self.root.next_caret_blink {
                let token = self.root.token;
                self.thread
                    .scheduler
                    .post_internal_at(InternalTask::CaretBlink(token), due);
            }
        }
        if let Some(due) = frame.view.next_animated_image_due() {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::AnimatedImage(token), due);
        }
        if let Some(due) = frame.view.next_progress_bar_due() {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::ProgressBars(token), due);
        }
        let Frame { view, widget, .. } = frame;
        let mut promises = std::mem::take(&mut widget.pending_input_acks);
        promises.append(&mut widget.pending_visual_states);
        // `reftest-wait`'s end goes with the frame that shows it, which the
        // test harness reads back (`DidFinishLoad` doesn't wait for one).
        if next.waiting_for_reftest && {
            let document = view.document();
            !dom.read(|cx| document::root_has_class(cx, document.get(cx.gc), "reftest-wait"))
        } {
            next.waiting_for_reftest = false;
            let to_browser = self.root.to_browser.clone();
            let navigation_id = next.navigation_id;
            promises.push(SwapPromise::new(move |frame_token| {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = to_browser.send(RendererHostMsg::ReftestWaitEnded {
                    navigation_id,
                    frame_token,
                });
            }));
        }
        // The transitions and CSS animations this frame's style started,
        // which it shows at their start, start at its time.
        self.start_pending_animations();
        let embed_epoch = self.root.embed_epoch;
        self.widget().layer_tree_host.set_embed_epoch(embed_epoch);
        trace_event::in_scope(
            trace_event::trace_event!("ProxyMain::BeginMainFrame::commit"),
            || self.widget().layer_tree_host.commit(promises),
        );
        // The child frames laid out at another size: their documents'
        // environment changed (their `<img>`s select again), and the next
        // rendering update evaluates their media queries (Blink's
        // `MediaQueryAffectingValueChanged` schedules a frame).
        let resized = engine_frame(self.engine, self.root.root_frame)
            .map(|(_, frame)| frame.view.take_resized_frames())
            .unwrap_or_default();
        // Layout clamping a scroll offset moved it: its `scroll` event goes
        // in the next frame's scroll steps.
        if engine_frame(self.engine, self.root.root_frame)
            .is_some_and(|(_, frame)| frame.view.has_scroll_events() || frame.has_resize_events())
        {
            self.request_main_frame();
        }
        if let Some(engine) = self.engine.as_mut() {
            let any = !resized.is_empty();
            for frame in resized {
                engine.react_to_environment_changes(frame);
            }
            if any {
                self.request_main_frame();
            }
        }
        // The intersections this frame's pre-paint makes (Blink computes
        // them in `RunPostLifecycleSteps`), the entries queued now, the
        // task that delivers them run between tasks.
        self.update_intersections();
        self.sync_text_input_state();
        self.recompute_under_mouse();
        // What the layout scrolled into view (a fragment, an automated
        // check's element).
        self.tell_scroll_to_embedder();
        true
    }

    /// The observers' intersections as the last pre-paint placed things
    /// (`compute_intersections`), and when the first one held back by its
    /// observer's delay is due.
    pub(super) fn update_intersections(&mut self) {
        // The child frames' documents whose rendering is blocked, as the
        // engine has them.
        let top = self.root.render_frames.top();
        let frames = self
            .engine
            .as_mut()
            .zip(self.root.root_frame)
            .and_then(|(engine, root)| engine.local_root(root))
            .map(|mut lr| lr.frames_in_tree_order())
            .unwrap_or_default();
        let mut blocked: Vec<NodeRoot> = Vec::new();
        for frame in frames.into_iter().filter(|frame| Some(*frame) != top) {
            if let Some(document) = self.engine_document(frame)
                && let Some(engine) = self.engine.as_mut()
                && sheets_block_render(engine.dom_mut(), &document)
            {
                blocked.push(document);
            }
        }
        let documents = self
            .engine
            .as_mut()
            .zip(self.root.root_frame)
            .and_then(|(engine, root)| engine.local_root(root))
            .map(|mut lr| lr.documents_in_tree_order())
            .unwrap_or_default();
        // A frame of another renderer's has the top-level viewport: what
        // of this one shows in it is what the browser passed on from the
        // frame that embeds it; none of it till it has said (Blink's
        // `ViewportIntersectionState` starts empty), or a target of a
        // frame out of view would intersect at first. (Not "nothing
        // computed till then": a frame may never be told, and its
        // observers still hear their targets don't intersect.)
        // (A throttled frame is one told that none of it shows.)
        let implicit = if self.root.is_main_frame {
            paint::ImplicitRoot::Viewport
        } else {
            match self.root.visual_properties.viewport_intersection {
                None => paint::ImplicitRoot::Shown(None),
                Some(physical) => {
                    let dsf = self
                        .root
                        .visual_properties
                        .device_scale_factor
                        .max(f32::EPSILON);
                    let shown = gfx::RectF::new(
                        physical.x / dsf,
                        physical.y / dsf,
                        physical.width / dsf,
                        physical.height / dsf,
                    );
                    paint::ImplicitRoot::Shown((!shown.is_empty()).then_some(shown))
                }
            }
        };
        if let Some((dom, frame)) = engine_frame(self.engine, self.root.root_frame) {
            let _span =
                trace_event::trace_event!("LocalFrameView::UpdateViewportIntersectionsForSubtree");
            let due = compute_intersections(
                dom,
                frame,
                &documents,
                &blocked,
                implicit,
                &mut self.root.intersections_computed,
            );
            self.root.intersections_due = due.map(|wait| self.thread.clock.now() + wait);
            if let Some(due) = self.root.intersections_due {
                self.post_intersections(due);
            }
        }
    }

    /// A throttled frame (none of it shows in the page that embeds it)
    /// draws nothing, so no rendering update computes its observers'
    /// intersections: they are computed here, laid out and pre-painted
    /// first, with nothing painted and no animation frame run (Blink's
    /// throttling skips the paint, not `UpdateViewportIntersectionsForSubtree`):
    /// an observer hears its target doesn't intersect, and of a target
    /// observed meanwhile. Nothing for a frame with no observer.
    pub(super) fn update_throttled_intersections(&mut self) {
        if self.root.hidden || !self.root.visual_properties.throttled {
            return;
        }
        self.update_intersections_now();
    }

    /// The observers' intersections now, laid out and pre-painted first,
    /// outside a rendering update: as a throttled frame's are, and as the
    /// embedder says another part of this frame shows, so that what the
    /// page that embeds it does next (a message after it scrolled) finds
    /// the observers told, whenever the next frame comes. Nothing for a
    /// frame with no observer.
    pub(super) fn update_intersections_now(&mut self) {
        let Some((dom, frame)) = engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        if dom.read(|cx| cx.intersection_version()) == 0 {
            return;
        }
        dom.mutate(|cx| frame.update_lifecycle_to_pre_paint(cx));
        self.update_intersections();
    }

    /// Propagates visible intersection slices and throttling state for all
    /// attached remote child `<iframe>`s on non-lifecycle paths (such as
    /// receiving a parent `UpdateVisualProperties` intersection/throttled
    /// change while paused, or `SwapLocalToRemote`). Never advances parent-side
    /// `LocalSurfaceId` allocators (`local_surface_id: None`).
    pub(super) fn synchronize_child_visual_properties(&mut self) {
        let remotes = self
            .engine
            .as_mut()
            .zip(self.root.root_frame)
            .map(|(engine, root)| engine.remote_frames_of_local_root(root))
            .unwrap_or_default();
        let parent_intersection_css =
            parent_viewport_intersection_css(&self.root.visual_properties);
        let Some((dom, frame)) = engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        for update in
            frame
                .view
                .propagate_remote_frame_intersections(dom, &remotes, parent_intersection_css)
        {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::SynchronizeChildVisualProperties {
                    remote: update.remote,
                    size: update.size,
                    viewport_intersection: update.viewport_intersection,
                    visible: update.visible,
                    scrolling_disabled: update.scrolling_disabled,
                    local_surface_id: update.local_surface_id,
                });
        }
    }

    /// HTML's "run the resize steps": fires non-bubbling `resize` at each
    /// resized frame's `Window` followed by its materialized `VisualViewport`.
    pub(super) fn run_resize_steps(&mut self) {
        let Some(root) = self.root.root_frame else {
            return;
        };
        let Some((_, frame)) = engine_frame(self.engine, Some(root)) else {
            return;
        };
        let due = frame.take_resize_events(root);
        if due.is_empty() {
            return;
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        for target in due {
            engine.fire_resize_event(target);
        }
        self.request_next_frame_if_dom_changed();
        self.send_harness_results();
    }

    /// Whether any main-thread smooth scroll animation, pending compositor
    /// smooth-scroll command, or queued `scroll` / `scrollend` event needs a
    /// `BeginMainFrame`.
    pub(super) fn has_smooth_or_pending_scroll_events(&mut self) -> bool {
        engine_frame(self.engine, self.root.root_frame).is_some_and(|(_, frame)| {
            frame.view.has_active_smooth_scrolls()
                || frame.view.has_pending_compositor_smooth_scrolls()
                || frame.view.has_pending_scroll_events()
        })
    }

    /// Advances active main-thread smooth scroll curves (`BeginMainFrame` step
    /// right before `run_scroll_steps`).
    pub(super) fn tick_smooth_scrolls(&mut self) {
        let now = std::time::Instant::now();
        let needs_frame =
            engine_frame(self.engine, self.root.root_frame).is_some_and(|(_, frame)| {
                frame.view.tick_smooth_scrolls(now, true)
                    || frame.view.has_pending_compositor_smooth_scrolls()
            });
        if needs_frame {
            self.request_main_frame();
        }
    }

    /// Fires the main-thread phase-less wheel `scrollend` timeout if due.
    pub(super) fn on_main_wheel_deadline(&mut self, now: std::time::Instant) {
        let flushed = engine_frame(self.engine, self.root.root_frame)
            .is_some_and(|(_, frame)| frame.view.on_main_wheel_deadline(now));
        if flushed {
            self.request_main_frame();
            self.update_begin_main_frame();
        }
    }

    /// Fires the keyboard fallback `scrollend` timeout if due.
    pub(super) fn on_key_scroll_deadline(&mut self, now: std::time::Instant) {
        let flushed = engine_frame(self.engine, self.root.root_frame)
            .is_some_and(|(_, frame)| frame.view.on_key_scroll_deadline(now));
        if flushed {
            self.request_main_frame();
            self.update_begin_main_frame();
        }
    }

    /// `run_scroll_steps` for the DOM's documents (HTML's "run the
    /// scroll steps"): a `scroll` event at each target that moved since
    /// the last frame (the compositor's, a wheel the main thread took,
    /// script's), in the order it first moved; followed by `scrollend` at
    /// targets whose scroll has finished (flushing history scroll state).
    pub(super) fn run_scroll_steps(&mut self) {
        let mut due_scroll = Vec::new();
        if let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) {
            frame.view.take_scroll_events(&mut due_scroll);
        }
        if !due_scroll.is_empty() {
            self.schedule_scroll_state_sync();
            self.request_main_frame();
            if let Some(engine) = self.engine.as_mut() {
                for target in &due_scroll {
                    engine.fire_scroll_event(*target);
                }
            }
        }
        // Drain `scrollend` AFTER `scroll` handlers have run so a listener
        // that starts a new scroll cancels premature `scrollend`, while a
        // synchronous instant re-scroll defers `scrollend` until after its own
        // `scroll` event on the next frame.
        let mut due_scrollend = Vec::new();
        if let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) {
            frame.view.take_scrollend_events(&mut due_scrollend);
        }
        if !due_scrollend.is_empty() {
            if let Some(engine) = self.engine.as_mut() {
                for target in &due_scrollend {
                    engine.fire_scrollend_event(*target);
                }
            }
            self.sync_scroll_state(false);
        }
        if !due_scroll.is_empty() || !due_scrollend.is_empty() {
            self.request_next_frame_if_dom_changed();
            self.send_harness_results();
        }
    }

    /// `apply_compositor_scroll` for the DOM's document.
    pub(super) fn apply_document_compositor_scroll(
        &mut self,
        scroll: &compositor::CompositorScrollDelta,
    ) {
        let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) else {
            return;
        };
        let same_doc = frame.view.document_id() == scroll.document;
        let repaint = same_doc && frame.view.apply_compositor_scroll(scroll);
        if repaint || (same_doc && !scroll.scrollend_targets.is_empty()) {
            self.request_main_frame();
        }
        self.schedule_scroll_state_sync();
    }

    /// Schedules a throttled `UpdateState` sync (~500 ms) whenever this local
    /// root or any same-process child frame has a settled viewport scroll
    /// offset differing from what was last reported to the browser.
    fn schedule_scroll_state_sync(&mut self) {
        const SCROLL_STATE_SYNC_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
        let has_dirty = engine_frame(self.engine, self.root.root_frame)
            .is_some_and(|(_, frame)| frame.view.has_dirty_scroll_offset());
        if has_dirty
            && let Some(due) = std::time::Instant::now().checked_add(SCROLL_STATE_SYNC_DELAY)
        {
            let token = self.root.token;
            self.thread
                .scheduler
                .post_internal_once_at(InternalTask::SyncScrollState(token), due);
        }
    }

    /// Sends `RendererHostMsg::UpdateState` for every eligible dirty frame in
    /// this local root (`force = true` flushes even unchanged settled offsets,
    /// e.g. right before a navigation commits over a `pushState` entry).
    pub(super) fn sync_scroll_state(&mut self, force: bool) {
        let mut dirty = Vec::new();
        if let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) {
            frame.view.collect_dirty_scroll_offsets(&mut dirty, force);
        }
        self.send_scroll_state_updates(dirty);
    }

    /// Like [`Self::sync_scroll_state`], scoped to the frame subtree rooted at
    /// `document_node`.
    fn sync_frame_scroll_state(&mut self, document_node: dom::NodeId, force: bool) {
        let mut dirty = Vec::new();
        if let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) {
            frame
                .view
                .collect_frame_dirty_scroll_offsets(document_node, &mut dirty, force);
        }
        self.send_scroll_state_updates(dirty);
    }

    fn send_scroll_state_updates(&mut self, dirty: Vec<(dom::NodeId, PointF)>) {
        if dirty.is_empty() {
            return;
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let mut updates = Vec::with_capacity(dirty.len());
        for (doc_node, offset) in dirty {
            let Some(frame_id) = engine.frame_of_document(doc_node) else {
                continue;
            };
            let manual = engine.dom_mut().read(|cx| {
                cx.node_by_id(doc_node)
                    .and_then(|doc| cx.window_of(doc))
                    .is_some_and(|w| cx.window_manual_scroll_restoration(w))
            });
            updates.push((frame_id, manual, offset));
        }
        for (frame_id, manual, offset) in updates {
            let Some(token) = self.frame_token(frame_id) else {
                continue;
            };
            if let Err(err) = self.root.to_browser.send(RendererHostMsg::UpdateState {
                frame: token,
                manual_scroll_restoration: manual,
                scroll_offset: Some(protocol::Unverified::new(offset)),
            }) {
                tracing::debug!(?err, "UpdateState send failed");
            }
        }
    }

    /// `DidFinishLoad` once the local root's document has finished loading
    /// (`LoadProgress::Loaded`: `load` dispatched, every subresource in),
    /// after the task that ended it, whatever is drawn: as Chromium's
    /// `RenderFrameImpl::DidFinishLoad`, which no frame waits for, so a tab
    /// hidden before its next frame is drawn tells it all the same; who
    /// needs the pixels asks for a frame. With `reftest-wait` on the root
    /// element then, the frame that shows it gone tells `ReftestWaitEnded`
    /// (`update_document_rendering`).
    pub(super) fn tell_load(&mut self) {
        let (Some(engine), Some(next)) = (
            self.engine.as_mut(),
            self.root.render_frames.top_document_mut(),
        ) else {
            return;
        };
        if next.load_told {
            return;
        }
        let dom = engine.dom_mut();
        let load_ended =
            dom.read(|cx| cx.load_progress(next.document.get(cx.gc))) == dom::LoadProgress::Loaded;
        if !load_ended {
            return;
        }
        next.load_told = true;
        let reftest_wait = self.thread.web_tests
            && dom
                .read(|cx| document::root_has_class(cx, next.document.get(cx.gc), "reftest-wait"));
        next.waiting_for_reftest = reftest_wait;
        // The DOM's, which whoever found each noted.
        let failed_subresources = protocol::bounded_failed_subresources(
            dom.read(|cx| cx.take_failed_loads(next.document.get(cx.gc))),
        );
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.root.to_browser.send(RendererHostMsg::DidFinishLoad {
            navigation_id: next.navigation_id,
            failed_subresources,
            reftest_wait,
        });
    }

    /// `f` given the parser's run as the renderer has it (`ParserBudget`,
    /// its flags').
    fn parse_run<R>(&self, f: impl FnOnce(&dom_api::document_loader::ParseRun<'_>) -> R) -> R {
        run_with_parse_budget(self.thread.parser_budget, &self.thread.scheduler, f)
    }

    /// The images the DOM's list of available images waits for
    /// (`Dom::take_image_fetches`), fetched: those the engine's calls
    /// queued it sent already, in the image microtask.
    pub(super) fn start_image_fetches(&mut self) {
        if let (Some(engine), Some(root)) = (self.engine.as_mut(), self.root.root_frame)
            && let Some(mut lr) = engine.local_root(root)
        {
            lr.send_image_fetches();
        }
    }

    /// Pushes queued `WebFontStore` rule-sync and face-status deltas into the
    /// active script engine so `FontFace.status`, `loaded` promises, and
    /// coalesced `FontFaceSet` tasks advance promptly (including for orphaned
    /// script faces whose `WebFontUpdate` leaves layout untouched).
    pub(super) fn sync_font_loading_updates(&mut self) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let updates = self.thread.web_fonts.borrow_mut().take_api_updates();
        if !updates.is_empty() {
            engine.apply_font_loading_updates(updates);
        }
    }

    /// Invalidates affected frames in this local root after a `@font-face`
    /// state change and re-evaluates deferred `load` events when a blocking
    /// face settles or enters its `failure` period.
    pub(super) fn apply_web_font_update(&mut self, update: &crate::web_fonts::WebFontUpdate) {
        if !update.is_empty() {
            let mut invalidated = false;
            if let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) {
                for &doc_id in &update.affected_documents {
                    invalidated |= frame.view.web_fonts_changed(doc_id);
                }
            }
            if invalidated {
                self.request_main_frame();
            }
            if update.recheck_load {
                self.finish_loads();
            }
        }
        self.sync_font_loading_updates();
    }

    /// Cancels orphaned remote font fetches belonging to this local root.
    fn cancel_orphan_web_font_fetches(&mut self) {
        let cancels = self
            .thread
            .web_fonts
            .borrow_mut()
            .take_orphan_cancels_for(self.root.token);
        for request_id in cancels {
            cancel_request(
                &self.root.to_browser,
                &self.root.network_agent,
                &self.thread.request_urls,
                request_id,
                true,
            );
        }
    }

    /// Drops `@font-face` runtime state and cache references for documents that
    /// have disappeared or been discarded, cancelling any fetches owned by this
    /// local root that no longer have references.
    pub(super) fn release_gone_web_fonts(&mut self) {
        let doc_ids = self.thread.web_fonts.borrow().document_ids();
        if !doc_ids.is_empty() {
            let gone: Vec<dom::NodeId> = match self.engine.as_mut() {
                Some(engine) => engine.dom_mut().read(|cx| {
                    doc_ids
                        .into_iter()
                        .filter(|&doc_id| {
                            cx.node_by_id(doc_id).is_none_or(|doc| cx.is_discarded(doc))
                        })
                        .collect()
                }),
                None => doc_ids,
            };
            if !gone.is_empty() {
                let mut store = self.thread.web_fonts.borrow_mut();
                for doc_id in gone {
                    store.release_document(doc_id);
                }
            }
        }
        self.cancel_orphan_web_font_fetches();
    }

    /// Schedules queued `font-display` timers and dispatches queued remote
    /// `@font-face` fetches owned by this local root (using anonymous CORS and
    /// `RequestDestination::Font`).
    pub(super) fn start_font_fetches(&mut self) {
        if !self.thread.web_fonts.borrow().has_queued_work() {
            return;
        }
        // What the documents' policies refused of their faces' sources,
        // told to each (its console and its `securitypolicyviolation`).
        let violations = self.thread.web_fonts.borrow_mut().take_csp_violations();
        let mixed_notes = self
            .thread
            .web_fonts
            .borrow_mut()
            .take_mixed_content_notes();
        if let Some(engine) = self.engine.as_mut()
            && (!violations.is_empty() || !mixed_notes.is_empty())
        {
            engine.dom_mut().mutate(|cx| {
                for (document, violations) in violations {
                    if let Some(document) = cx.node_by_id(document) {
                        cx.report_csp_violations(dom::CspContext::document(document), violations);
                    }
                }
                for note in mixed_notes {
                    cx.add_console_note(note);
                }
            });
        }
        self.cancel_orphan_web_font_fetches();
        let binary_decodes = self.thread.web_fonts.borrow_mut().take_binary_decodes();
        for (decode_id, bytes) in binary_decodes {
            self.thread.font_decoder.send(decode_id, bytes);
        }
        let mut combined_update = crate::web_fonts::WebFontUpdate {
            recheck_load: self
                .thread
                .web_fonts
                .borrow_mut()
                .take_pending_recheck_load(),
            ..Default::default()
        };
        loop {
            let timers = self.thread.web_fonts.borrow_mut().take_queued_timers();
            for timer in timers {
                self.thread.scheduler.post_font_display_timeout(
                    timer.document,
                    timer.face_id,
                    timer.limit,
                    timer.at,
                );
            }
            let queued = {
                let root_frame = self.root.root_frame;
                let engine = self.engine.as_mut();
                // Claim documents hosted in this local root plus detached or
                // discarded documents so shared waiters in other roots fail
                // over instead of hanging in `Queued`.
                let mut claim_ids = Vec::new();
                if let Some(engine) = engine {
                    let candidates = self.thread.web_fonts.borrow().document_ids();
                    for doc_id in candidates {
                        let owned_or_gone = match engine.frame_of_document(doc_id) {
                            Some(frame) => engine.local_root_of(frame) == root_frame,
                            None => true,
                        };
                        if owned_or_gone {
                            claim_ids.push(doc_id);
                        }
                    }
                    self.thread
                        .web_fonts
                        .borrow_mut()
                        .take_queued_fetches_matching(|doc_id| {
                            claim_ids.contains(&doc_id)
                                || engine.frame_of_document(doc_id).is_none()
                        })
                } else {
                    self.thread
                        .web_fonts
                        .borrow_mut()
                        .take_queued_fetches_matching(|_| true)
                }
            };
            if queued.is_empty() {
                break;
            }
            let sink = self.load_sink();
            let frame_token = self
                .root
                .render_frames
                .top_devtools_token()
                .map(|token| token.to_string());
            for item in queued {
                let doc_meta = self.engine.as_mut().and_then(|engine| {
                    let frame = engine.frame_of_document(item.document)?;
                    let meta = engine.dom_mut().read(|cx| {
                        let node = cx.node_by_id(item.document)?;
                        if cx.is_discarded(node) {
                            return None;
                        }
                        let loader = cx.document_loader(node);
                        let document_url =
                            cx.document_url(node).map(|url| url.to_str().into_owned());
                        let request_origin = match cx.document_origin(node) {
                            Some(origin) if origin.is_tuple() => origin.ascii_serialization(),
                            _ => "null".to_owned(),
                        };
                        let cache_mode = cx.subresource_cache_mode(node);
                        let doc_referrer_policy = cx.document_referrer_policy(node);
                        Some((
                            frame,
                            loader,
                            document_url,
                            request_origin,
                            cache_mode,
                            doc_referrer_policy,
                        ))
                    })?;
                    Some(meta)
                });
                let Some((
                    frame,
                    mut loader,
                    document_url,
                    request_origin,
                    cache_mode,
                    doc_referrer_policy,
                )) = doc_meta
                else {
                    let update = self.thread.shared.with_text(|text| {
                        self.thread.web_fonts.borrow_mut().fail_queued_fetch(
                            &item.key,
                            std::time::Instant::now(),
                            |name| text.lookup_local_font(name),
                        )
                    });
                    combined_update.merge(update);
                    continue;
                };
                if loader.as_ref().is_none_or(|entry| entry.loader == 0) {
                    let fallback = self.loader_of(frame);
                    let frame_origin = self.document_origin(frame);
                    let compatible = request_origin == "null"
                        || frame_origin.as_deref() == Some(request_origin.as_str());
                    loader = (fallback != 0 && compatible).then_some(dom::DocumentLoader {
                        loader: fallback,
                        navigation: None,
                    });
                }
                let Some(loader_entry) = loader else {
                    let update = self.thread.shared.with_text(|text| {
                        self.thread.web_fonts.borrow_mut().fail_queued_fetch(
                            &item.key,
                            std::time::Instant::now(),
                            |name| text.lookup_local_font(name),
                        )
                    });
                    combined_update.merge(update);
                    continue;
                };
                let loader_id = loader_entry.loader;
                let parsed = Url::parse(&item.key.url).ok();
                let revoked_blob = parsed.as_ref().is_none_or(|url| {
                    url.scheme() == "blob" && self.thread.blob_urls.is_revoked(loader_id, url)
                });
                let bounded_font_url = protocol::BoundedUrl::try_new(&item.key.url).ok();
                if revoked_blob || bounded_font_url.is_none() {
                    let update = self.thread.shared.with_text(|text| {
                        self.thread.web_fonts.borrow_mut().fail_queued_fetch(
                            &item.key,
                            std::time::Instant::now(),
                            |name| text.lookup_local_font(name),
                        )
                    });
                    combined_update.merge(update);
                    continue;
                }
                let Some(bounded_font_url) = bounded_font_url else {
                    continue;
                };
                let request_id = self.thread.scheduler.next_request_id();
                if !self.thread.web_fonts.borrow_mut().mark_fetch_sent(
                    &item.key,
                    self.root.token,
                    request_id,
                ) {
                    continue;
                }
                let http_doc_url = document_url
                    .as_deref()
                    .and_then(protocol::network::sanitize_referrer_url);
                let referrer = match item.referrer.as_deref() {
                    Some(sheet_url) => {
                        if let Some(sanitized) = protocol::network::sanitize_referrer_url(sheet_url)
                        {
                            Some(sanitized)
                        } else if sheet_url.is_empty()
                            || sheet_url.eq_ignore_ascii_case("about:srcdoc")
                        {
                            http_doc_url
                        } else {
                            None
                        }
                    }
                    None => http_doc_url,
                };
                let referrer_policy =
                    if item.referrer_policy == protocol::network::ReferrerPolicy::Default {
                        doc_referrer_policy
                    } else {
                        item.referrer_policy
                    };
                let mut request = ResourceRequest::new(bounded_font_url, RequestDestination::Font);
                request.mode = RequestMode::Cors;
                request.credentials = protocol::network::CredentialsMode::SameOrigin;
                request.initiator = Some(request_origin);
                request.referrer = referrer.clone().map(protocol::Unverified::new);
                request.referrer_policy = referrer_policy;
                request.upgrade_if_insecure = item.upgrade_if_insecure;
                let origin = dom_api::FetchOrigin {
                    loader,
                    frame_token: frame_token.clone(),
                    document_url,
                    stack: None,
                    parser_line: None,
                    stylesheet: item.referrer.map(Arc::from),
                    importer: None,
                    cache_mode,
                    referrer: referrer.map(protocol::BoundedString::into_inner),
                    referrer_policy,
                    upgrade_if_insecure: item.upgrade_if_insecure,
                    resource_initiator: item.origin_clean.then_some(dom::ResourceInitiator::Css),
                    render_blocking: false,
                };
                sink.send(request_id, item.document, request, &origin);
            }
        }
        let timers = self.thread.web_fonts.borrow_mut().take_queued_timers();
        for timer in timers {
            self.thread.scheduler.post_font_display_timeout(
                timer.document,
                timer.face_id,
                timer.limit,
                timer.at,
            );
        }
        self.apply_web_font_update(&combined_update);
    }

    /// Raster panicked drawing `what` and left it out: a warning in the
    /// page's log, with the top-level document's URL, which the thread
    /// that drew doesn't know.
    pub(super) fn log_raster_failure(
        &mut self,
        what: super::log_agent::RasterFailed,
        failure: &raster::RasterFailure,
    ) {
        let url = self
            .top_document_url()
            .map(String::from)
            .unwrap_or_default();
        let url = url.as_str();
        self.root
            .log_agent
            .add(super::log_agent::LogEntry::raster_failed(
                what, failure, url,
            ));
    }

    /// The canvas drawing that failed, on the canvas raster thread or
    /// here, if one is to be told of: logged as a tile's is.
    pub(super) fn log_canvas_raster_failure(&mut self) {
        let failure = engine_frame(self.engine, self.root.root_frame)
            .and_then(|(_, frame)| frame.canvas_raster.cache().take_failure());
        if let Some(failure) = failure {
            self.log_raster_failure(super::log_agent::RasterFailed::Canvas, &failure);
        }
    }

    /// The contexts are lost of the canvases that the GPU process had and lost.
    pub(super) fn lose_canvases(&mut self) {
        if let Some((dom, frame)) = engine_frame(self.engine, self.root.root_frame) {
            frame.lose_canvases(dom);
        }
    }

    /// An image the DOM's list of available images fetched.
    pub(super) fn image_loaded(&mut self, key: &dom::ImageCacheKey, result: &LoadResult) -> bool {
        if self.engine.is_none() {
            return true;
        }
        let image = result.as_ref().ok().and_then(|response| {
            if response.head.mime_type == "image/svg+xml" {
                let (dom, frame) = engine_frame(self.engine, self.root.root_frame)?;
                let image = frame.shared.with_token(|token| {
                    SvgImage::new(dom, token, response.head.charset.as_deref(), &response.body)
                })?;
                let natural = image.natural();
                let image = frame.shared.with_svg_images(|images| images.add(image));
                return Some(dom::Image::Svg(image, natural));
            }
            let size = raster::image_size(&response.body)?;
            Some(dom::Image::Raster(
                gfx::ImageData::shared(response.body.clone()),
                size,
            ))
        });
        let Some(engine) = self.engine.as_mut() else {
            return true;
        };
        let origin_clean = !matches!(
            result,
            Ok(response) if response.head.tainting == ResponseTainting::Opaque
        );
        let decoded = image.is_some();
        engine
            .dom_mut()
            .mutate(|cx| cx.image_fetched_as(key, image, origin_clean, response_of(result)));
        if let Some((_, frame)) = engine_frame(self.engine, self.root.root_frame) {
            frame.view.images_changed();
        }
        self.request_main_frame();
        self.finish_loads();
        decoded
    }

    /// The DOM's document's testharness results, once its page
    /// reported them (web tests only).
    pub(super) fn send_harness_results(&mut self) {
        let (Some(engine), Some(top), Some(next)) = (
            self.engine.as_mut(),
            self.root.root_frame,
            self.root.render_frames.top_document(),
        ) else {
            return;
        };
        let navigation_id = next.navigation_id;
        if let Some(results) = engine
            .local_root(top)
            .and_then(|mut lr| lr.take_harness_results())
        {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .root
                .to_browser
                .send(RendererHostMsg::TestharnessResults {
                    navigation_id,
                    results,
                });
        }
    }

    /// The `fetch()` numbered `fetch` went nowhere (a revoked blob URL): a
    /// network error, in a task of its own (`MainThreadTask::FetchFailed`).
    pub(super) fn fetch_went_nowhere(&mut self, fetch: u64) {
        if let Some(engine) = self.engine.as_mut()
            && !engine.fetch_response(fetch, Err(()))
        {
            engine.fetch_keepalive_finished(fetch);
            engine.xhr_response_complete(fetch, false);
        }
        self.send_harness_results();
    }

    /// Handles `RendererMsg::ResourceResponseHead` for main-thread streaming
    /// `fetch()` and `XMLHttpRequest` loads. Never holds stream tables borrowed
    /// while calling into script.
    pub(super) fn did_receive_resource_head(
        &mut self,
        request_id: u64,
        head: Box<protocol::network::ResponseHead>,
        body_pipe: ipc::data_pipe::Consumer,
    ) {
        if let Some(player) = self.thread.media_players.of(request_id) {
            if let Err(head) = player.respond(head, body_pipe, self.shared_images()) {
                self.thread
                    .request_urls
                    .timings
                    .ended(request_id, &LoadEnd::stopped(Some(&head)));
                let result = Ok(super::media_player::without_body(head, 0));
                self.log_load(request_id, None, &result);
                self.root.network_agent.did_finish(request_id, &result);
                player.refuse();
            }
            return;
        }
        let Some(sent) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.dom_mut().sent_fetch(request_id))
        else {
            return;
        };
        if !sent.is_xhr {
            if let Some(engine) = self.engine.as_mut() {
                engine.dom_mut().take_sent_fetch(request_id);
            }
            if head.status >= 400 {
                self.root.log_agent.add(super::log_agent::LogEntry::network(
                    super::status_message(head.status, &head.status_text),
                    head.url.clone(),
                    self.root.network_agent.request_id(request_id),
                ));
            }
            let record_for_devtools = self.root.network_agent.enabled();
            // An opaque response's body never leaves the network service. Script
            // has nothing to read or let go of, so its load isn't stopped but
            // goes on to its end: the HTTP cache keeps the response, and
            // `performance` tells when it was all there.
            let has_no_body = matches!(head.status, 101 | 103 | 204 | 205 | 304)
                || head.tainting == ResponseTainting::Opaque;
            let fetched = if has_no_body {
                let fetched = crate::loader::fetched_response_from_head(
                    &head,
                    dom_api::FetchedResponseBody::Inline(std::sync::Arc::from(&[][..])),
                );
                self.thread
                    .inline_fetch_heads
                    .borrow_mut()
                    .insert(request_id, head);
                fetched
            } else {
                if sent.keepalive {
                    self.thread
                        .keepalive_fetches
                        .borrow_mut()
                        .insert(request_id, sent.fetch);
                }
                if record_for_devtools {
                    self.thread
                        .fetch_stream_agents
                        .borrow_mut()
                        .insert(request_id, self.root.network_agent.clone());
                }
                let fetched = crate::loader::fetched_response_from_head(
                    &head,
                    dom_api::FetchedResponseBody::Stream(request_id),
                );
                crate::fetch_stream::FetchStreamManager::register(
                    &self.thread.fetch_streams,
                    request_id,
                    head,
                    body_pipe,
                    record_for_devtools,
                );
                fetched
            };
            if let Some(engine) = self.engine.as_mut() {
                engine.fetch_response(sent.fetch, Ok(fetched));
            }
            self.send_harness_results();
            return;
        }
        let xhr_head = crate::loader::xhr_response_head(&head);
        let record_for_devtools = self.root.network_agent.enabled();
        self.thread.xhr_streams.borrow_mut().insert(
            request_id,
            ActiveXhrStream {
                fetch_id: sent.fetch,
                head,
                body_pipe: Some(body_pipe),
                completion: None,
                devtools_bytes: Vec::new(),
                record_for_devtools,
            },
        );
        if let Some(engine) = self.engine.as_mut() {
            engine.xhr_response_head(sent.fetch, xhr_head);
        }
        self.read_xhr_stream(request_id);
        self.send_harness_results();
    }

    /// Reads available chunks from the streaming `XMLHttpRequest` response pipe
    /// up to `BYTES_PER_TASK` per turn and re-arms its watcher when empty.
    pub(super) fn read_xhr_stream(&mut self, request_id: u64) {
        use ipc::data_pipe::Read;

        use super::document_body::BYTES_PER_TASK;
        let local_root = self.root.token;
        let scheduler = std::sync::Arc::clone(&self.thread.scheduler);
        let mut read = 0usize;
        loop {
            let step = {
                let mut streams = self.thread.xhr_streams.borrow_mut();
                let Some(stream) = streams.get_mut(&request_id) else {
                    break;
                };
                let left = BYTES_PER_TASK.saturating_sub(read);
                if left == 0 {
                    (scheduler.xhr_body_waker(local_root, request_id))();
                    break;
                }
                match stream.body_pipe.as_mut() {
                    Some(pipe) => match pipe.read(left) {
                        Read::Data(bytes) => {
                            if stream.record_for_devtools && !bytes.is_empty() {
                                stream.devtools_bytes.push(bytes.clone());
                            }
                            Some((stream.fetch_id, bytes))
                        }
                        Read::Empty => {
                            pipe.watch(scheduler.xhr_body_waker(local_root, request_id));
                            None
                        }
                        Read::Done => {
                            stream.body_pipe = None;
                            None
                        }
                    },
                    None => None,
                }
            };
            let Some((fetch_id, bytes)) = step else {
                break;
            };
            read = read.saturating_add(bytes.len());
            if let Some(engine) = self.engine.as_mut() {
                engine.xhr_response_chunk(fetch_id, &bytes);
            }
        }
        self.maybe_finish_xhr_stream(request_id);
        self.send_harness_results();
    }

    /// What sends requests for the documents of this local root when it isn't
    /// script that asks.
    fn load_sink(&self) -> RendererLoadSink {
        RendererLoadSink {
            local_root: self.root.token,
            to_browser: self.root.to_browser.clone(),
            scheduler: self.thread.scheduler.clone(),
            request_urls: self.thread.request_urls.clone(),
            blob_urls: self.thread.blob_urls.clone(),
            network_agent: self.root.network_agent.clone(),
            xhr_streams: self.thread.xhr_streams.clone(),
            media_players: self.thread.media_players.clone(),
        }
    }

    /// What makes the pictures of the page's videos, if it is shown.
    pub(super) fn shared_images(&mut self) -> Option<Arc<SharedImages>> {
        let widget = self.widget_opt()?;
        Some(Arc::clone(widget.layer_tree_host.shared_images()))
    }

    /// Asks for the part of its file that `player` needs now, if it still does.
    pub(super) fn ask_for_more_media(&mut self, player: &Rc<super::media_player::FilePlayer>) {
        let request_id = self.thread.scheduler.next_request_id();
        if let Some(request) = self.thread.media_players.ask_again(player, request_id) {
            let origin = &player.request.origin;
            self.load_sink()
                .send(request_id, player.playback.document, request, origin);
        }
    }

    /// The response of `player`'s request `request_id`, with `head` if that
    /// came, is over: how many bytes its body took on the wire, or why it
    /// failed.
    pub(super) fn did_receive_media_end(
        &mut self,
        player: &super::media_player::FilePlayer,
        request_id: u64,
        head: Option<Box<protocol::network::ResponseHead>>,
        end: Result<u64, protocol::network::NetError>,
    ) {
        self.thread.request_urls.answered(request_id);
        let complete = end.is_ok();
        let result = match end {
            Ok(encoded_body_length) => {
                head.map(|head| Ok(super::media_player::without_body(head, encoded_body_length)))
            }
            Err(error) => Some(Err(error)),
        };
        if let Some(result) = result {
            if !complete {
                self.log_load(request_id, Some(&player.url()), &result);
            }
            self.root.network_agent.did_finish(request_id, &result);
        }
        player.respond_end(complete);
    }

    /// Handles `RendererMsg::ResourceComplete` for a main-thread streaming
    /// `XMLHttpRequest`.
    pub(super) fn did_receive_resource_complete(
        &mut self,
        request_id: u64,
        status: protocol::network::CompletionStatus,
    ) {
        if let Some(player) = self.thread.media_players.of(request_id) {
            let head = player.take_head();
            let ended = head.as_deref().map_or(LoadEnd::stopped(None), |head| {
                LoadEnd::of_stream(head, &status)
            });
            self.thread.request_urls.timings.ended(request_id, &ended);
            let end = match status.error {
                Some(error) => Err(error),
                None => Ok(status.encoded_body_length),
            };
            self.did_receive_media_end(&player, request_id, head, end);
            return;
        }
        let unmatched = {
            let mut streams = self.thread.xhr_streams.borrow_mut();
            if let Some(stream) = streams.get_mut(&request_id) {
                if status.error.is_some() {
                    // Drop the pipe immediately on network/decode error so the
                    // error event does not wait behind an incomplete stream.
                    stream.body_pipe = None;
                }
                stream.completion = Some(status);
                None
            } else {
                Some(status)
            }
        };
        let Some(status) = unmatched else {
            self.maybe_finish_xhr_stream(request_id);
            self.send_harness_results();
            return;
        };
        if let Some(fetch_id) = self
            .thread
            .keepalive_fetches
            .borrow_mut()
            .remove(&request_id)
            && let Some(engine) = self.engine.as_mut()
        {
            engine.fetch_keepalive_finished(fetch_id);
        }
        if self.thread.fetch_streams.borrow().contains(request_id) {
            if let crate::fetch_stream::FetchCompleteOutcome::Ready(event) =
                crate::fetch_stream::FetchStreamManager::on_complete(
                    &self.thread.fetch_streams,
                    request_id,
                    status,
                )
            {
                add_ended_loads(self.thread, self.engine);
                if let Some(engine) = self.engine.as_mut() {
                    engine.fetch_stream_event(request_id, event);
                }
                self.send_harness_results();
            }
            return;
        }
        if let Some(head) = self
            .thread
            .inline_fetch_heads
            .borrow_mut()
            .remove(&request_id)
        {
            let end = LoadEnd::of_stream(&head, &status);
            self.thread.request_urls.timings.ended(request_id, &end);
            self.thread.request_urls.answered(request_id);
            let devtools_result: protocol::network::LoadResult = match status.error {
                Some(error) => Err(error),
                None => Ok(super::media_player::without_body(
                    head,
                    status.encoded_body_length,
                )),
            };
            self.root
                .network_agent
                .did_finish(request_id, &devtools_result);
            return;
        }
        self.thread
            .request_urls
            .timings
            .ended(request_id, &LoadEnd::stopped(None));
        add_ended_loads(self.thread, self.engine);
        let asked = self
            .thread
            .request_urls
            .answered(request_id)
            .and_then(|(_, url)| url);
        let sent = self
            .engine
            .as_mut()
            .and_then(|engine| engine.dom_mut().take_sent_fetch(request_id));
        let url = asked
            .or_else(|| sent.as_ref().map(|s| s.url.clone()))
            .unwrap_or_default();
        let error = status.error.unwrap_or_else(|| {
            protocol::network::NetError::new(protocol::network::NetErrorCode::Failed, url.clone())
        });
        let result: protocol::network::LoadResult = Err(error);
        self.root.network_agent.did_finish(request_id, &result);
        if let Some(sent) = sent {
            if !sent.is_xhr {
                self.log_load(request_id, Some(&url), &result);
            }
            if let Some(engine) = self.engine.as_mut() {
                if sent.is_xhr {
                    engine.xhr_response_complete(sent.fetch, false);
                } else {
                    engine.fetch_response(sent.fetch, Err(()));
                }
            }
        }
        self.send_harness_results();
    }

    fn maybe_finish_xhr_stream(&mut self, request_id: u64) {
        let finished = {
            let mut streams = self.thread.xhr_streams.borrow_mut();
            let ready = streams
                .get(&request_id)
                .is_some_and(|s| s.body_pipe.is_none() && s.completion.is_some());
            if ready {
                streams.remove(&request_id)
            } else {
                None
            }
        };
        let Some(stream) = finished else {
            return;
        };
        let status = stream.completion.expect("checked above");
        let end = LoadEnd::of_stream(&stream.head, &status);
        self.thread.request_urls.timings.ended(request_id, &end);
        self.thread.request_urls.answered(request_id);
        add_ended_loads(self.thread, self.engine);
        if let Some(engine) = self.engine.as_mut() {
            engine.dom_mut().take_sent_fetch(request_id);
        }
        let ok = status.error.is_none();
        let devtools_result: protocol::network::LoadResult = match status.error {
            Some(error) => Err(error),
            None => {
                let body = concat_bytes(stream.devtools_bytes);
                Ok(protocol::network::ResourceResponse {
                    head: *stream.head,
                    body: protocol::BigBuffer::from(body),
                    encoded_body_length: status.encoded_body_length,
                })
            }
        };
        self.root
            .network_agent
            .did_finish(request_id, &devtools_result);
        if let Some(engine) = self.engine.as_mut() {
            engine.xhr_response_complete(stream.fetch_id, ok);
        }
    }

    /// The `fetch()`es of this local root still on their way whose documents
    /// have gone, or were discarded: cancelled, leaving other local roots'
    /// fetches untouched.
    fn cancel_fetches_of_gone_documents(&mut self) {
        self.release_gone_web_fonts();
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let dom = engine.dom_mut();
        let fetches = dom.sent_fetches();
        if fetches.is_empty() {
            return;
        }
        let local_root = self.root.token;
        let request_urls = &self.thread.request_urls;
        let gone: Vec<u64> = dom.read(|cx| {
            fetches
                .iter()
                .filter(|(request_id, sent)| {
                    request_urls.owner(*request_id) == Some(local_root)
                        && cx
                            .node_by_id(sent.document)
                            .is_none_or(|document| cx.is_discarded(document))
                })
                .map(|(request_id, _)| *request_id)
                .collect()
        });
        for request_id in gone {
            dom.take_sent_fetch(request_id);
            self.thread.xhr_streams.borrow_mut().remove(&request_id);
            self.thread
                .keepalive_fetches
                .borrow_mut()
                .remove(&request_id);
            cancel_request(
                &self.root.to_browser,
                &self.root.network_agent,
                &self.thread.request_urls,
                request_id,
                true,
            );
        }
    }

    /// The DOM's images, sheets and scripts that no one waits for any more
    /// (`Cx::take_unwanted_loads`), those this local root sent cancelled,
    /// after the task (Blink's `ResourceLoader::ScheduleCancel`): the
    /// browser stops loading them. One whose local root is gone was
    /// cancelled with it. A document's `load` may finish without them, and
    /// the parser's scripts a sheet among them blocked may run.
    pub(super) fn cancel_unwanted_loads(&mut self) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let local_root = self.root.token;
        let request_urls = &self.thread.request_urls;
        let taken = engine.dom_mut().mutate(|cx| {
            cx.take_unwanted_loads(|request_id| {
                request_urls
                    .owner(request_id)
                    .is_none_or(|owner| owner == local_root)
            })
        });
        if taken.scripts_unblocked {
            // No response comes to run them (Blink's `Document::
            // DidLoadAllScriptBlockingResources` posts it, as the last
            // sheet blocking scripts goes).
            self.thread
                .scheduler
                .post_internal(InternalTask::RetryBlockedScripts(local_root));
        }
        let mut cancelled = false;
        for request_id in taken.requests {
            if request_urls.owner(request_id) == Some(local_root) {
                cancel_request(
                    &self.root.to_browser,
                    &self.root.network_agent,
                    request_urls,
                    request_id,
                    false,
                );
                cancelled = true;
            }
        }
        if cancelled {
            self.finish_loads();
        }
    }

    /// The response to a `fetch()` of the DOM's, or its network error:
    /// its promise settled, as a task of its own (this one).
    fn fetch_answered(&mut self, id: u64, result: &LoadResult) {
        let response = crate::loader::fetched_response(result);
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        if engine.fetch_response(id, response) {
            self.send_harness_results();
            self.request_next_frame_if_dom_changed();
        }
    }

    pub(super) fn resource(
        &mut self,
        request_id: u64,
        asked: Option<&str>,
        result: &LoadResult,
    ) -> bool {
        if let Some(sent) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.dom_mut().take_sent_fetch(request_id))
        {
            if sent.is_beacon {
                // No one reads a beacon's response: it came whole, as any
                // load taken whole does, and is dropped, giving back the
                // beacon's keepalive quota.
                if let Some(engine) = self.engine.as_mut() {
                    engine.fetch_keepalive_finished(sent.fetch);
                }
                return true;
            }
            self.fetch_answered(sent.fetch, result);
            return true;
        }
        let image = self
            .engine
            .as_mut()
            .and_then(|engine| engine.dom_mut().take_sent_image(request_id));
        if let Some(dom::SentImage { key, document }) = image {
            if !self.image_loaded(&key, result) {
                let frame = self
                    .frame_of_document(document)
                    .or_else(|| self.root.render_frames.top());
                if let Some(frame) = frame {
                    self.note_failed(frame, failed_url(result, Some(&key.url)));
                }
            }
            return true;
        }
        if self.thread.web_fonts.borrow().owns_request(request_id) {
            self.thread.web_fonts.borrow_mut().response_came(
                request_id,
                response_of(result),
                std::time::Instant::now(),
            );
            let valid_bytes = result.as_ref().ok().and_then(|response| {
                if (200..300).contains(&response.head.status)
                    && response.head.tainting != ResponseTainting::Opaque
                    && response.body.len() <= text::MAX_WEB_FONT_INPUT_BYTES
                {
                    Some(response.body.to_vec())
                } else {
                    None
                }
            });
            if let Some(bytes) = valid_bytes {
                if let Some(decode_id) = self.thread.web_fonts.borrow_mut().begin_decode(request_id)
                {
                    self.thread.font_decoder.send(decode_id, bytes);
                }
            } else {
                let update = self.thread.shared.with_text(|text| {
                    self.thread.web_fonts.borrow_mut().on_request_failed(
                        request_id,
                        std::time::Instant::now(),
                        |name| text.lookup_local_font(name),
                    )
                });
                self.apply_web_font_update(&update);
                self.start_font_fetches();
            }
            return true;
        }
        // A script the DOM queued, or a `<link>`'s sheet: handed to the
        // engine's side, which decodes it and goes on with what waited for
        // it (`dom_api::document_loader`), from the frame showing its
        // document and in that document's encoding.
        let failed = match result {
            Ok(_) => String::new(),
            Err(error) => asked.map_or_else(|| error.detail.clone(), str::to_owned),
        };
        let response = crate::loader::subresource(result, &failed);
        let sent = self.engine.as_mut().and_then(|engine| {
            let dom = engine.dom_mut();
            dom.sent_script(request_id)
                .map(|script| (script.document, false))
                .or_else(|| {
                    dom.sent_sheet(request_id)
                        .map(|sheet| (sheet.document, true))
                })
        });
        let Some((document, sheet)) = sent else {
            return false;
        };
        let at = self
            .frame_of_document(document)
            .and_then(|frame| self.doc(frame).map(|next| (frame, next.encoding)));
        let Some(lent) = self.engine.take() else {
            return true;
        };
        let keep_text = !self.root.devtools_sessions.is_empty();
        let engine = if sheet {
            let (_, kept, engine) = self.parse_run(|run| {
                dom_api::document_loader::sheet_fetched(
                    lent, request_id, &response, at, keep_text, run,
                )
            });
            // Its text as it came, for DevTools (Chrome's from its cache);
            // kept only while a session is attached.
            if let Some((contents, css)) = kept {
                self.root.css_agent.keep_text(&contents, &css);
            }
            engine
        } else {
            self.parse_run(|run| {
                dom_api::document_loader::script_fetched(lent, request_id, &response, at, run)
            })
            .1
        };
        *self.engine = Some(engine);
        self.send_harness_results();
        // A wasm script may have drawn.
        if self.thread.engine_is_wasm {
            self.request_main_frame();
        }
        true
    }
}

impl RenderThread {
    /// The DOM's task numbered `number`, as the scheduler took its token
    /// (`ScriptEngine::run_dom_task`; nothing if it is no more), then what
    /// it finished: documents it loaded, testharness results it gave.
    pub(super) fn run_dom_task(&mut self, number: u64) {
        let Some(lent) = self.engine.take() else {
            return;
        };
        let (ran, engine) =
            run_with_parse_budget(self.thread.parser_budget, &self.thread.scheduler, |run| {
                dom_api::document_loader::run_dom_task(lent, number, run)
            });
        self.engine = Some(engine);
        if ran {
            self.after_dom_tasks();
        }
    }

    fn after_dom_tasks(&mut self) {
        self.adopt_opened_roots();
        self.send_harness_results();
        self.for_each_root(|active| {
            active.finish_loads();
            active.request_next_frame_if_dom_changed();
        });
    }

    pub(super) fn run_due_guests(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        if engine.run_due_guests() {
            self.after_dom_tasks();
        }
    }

    pub(super) fn idle_callbacks(&mut self) -> (bool, bool) {
        let Some(engine) = &mut self.engine else {
            return (false, false);
        };
        if !engine.has_idle_callbacks() {
            return (false, false);
        }
        (true, engine.has_runnable_idle_callback())
    }

    pub(super) fn start_idle_period(&mut self) {
        if let Some(engine) = &mut self.engine {
            engine.start_idle_period();
        }
    }

    pub(super) fn run_document_idle_callback(&mut self, deadline: f64) {
        let clock = self.thread.clock;
        let Some(engine) = &mut self.engine else {
            return;
        };
        let deadline = clock
            .instant_at(deadline)
            .unwrap_or_else(std::time::Instant::now);
        if engine.run_idle_callback(deadline) {
            self.send_harness_results();
            self.for_each_root(|active| active.request_next_frame_if_dom_changed());
        }
    }

    pub(super) fn canvas_encoded(&mut self, id: u64, file: Option<Vec<u8>>) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        engine.dom_mut().mutate(|cx| cx.canvas_encoded(id, file));
    }

    pub(super) fn image_bitmap_ready(
        &mut self,
        id: u64,
        bitmap: Option<canvas::bitmap::ImageBitmapData>,
    ) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        engine
            .dom_mut()
            .mutate(|cx| cx.image_bitmap_ready(id, bitmap));
    }

    pub(super) fn crypto_ready(&mut self, id: u64, outcome: dom::CryptoOutcome) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        engine.dom_mut().mutate(|cx| cx.crypto_ready(id, outcome));
    }

    pub(super) fn run_platform_tasks(&mut self, priority: dom_api::PlatformTaskPriority) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        if engine.run_platform_tasks(priority) {
            engine.perform_microtask_checkpoint();
            self.send_harness_results();
        }
    }

    pub(super) fn send_harness_results(&mut self) {
        self.adopt_opened_roots();
        let Some(engine) = &mut self.engine else {
            return;
        };
        for root in &self.local_roots {
            let (Some(top), Some(next)) = (root.root_frame, root.render_frames.top_document())
            else {
                continue;
            };
            let Some(results) = engine
                .local_root(top)
                .and_then(|mut lr| lr.take_harness_results())
            else {
                continue;
            };
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = root.to_browser.send(RendererHostMsg::TestharnessResults {
                navigation_id: next.navigation_id,
                results,
            });
        }
    }

    pub(super) fn clear_request_stacks(&mut self) {
        if let Some(engine) = &mut self.engine {
            engine.dom_mut().clear_request_stacks();
        }
    }
}

fn run_with_parse_budget<R>(
    parser_budget: super::ParserBudget,
    scheduler: &Arc<crate::task_queue::MainThreadScheduler>,
    f: impl FnOnce(&dom_api::document_loader::ParseRun<'_>) -> R,
) -> R {
    let scheduler = scheduler.clone();
    let input_waits = move || scheduler.has_task(TaskQueues::INPUT);
    let budget = move |yields| parser_budget.of_run(yields);
    f(&dom_api::document_loader::ParseRun {
        budget: &budget,
        after_script: parser_budget.budget,
        slice: parser_budget.slice_bytes,
        input_waits: &input_waits,
    })
}

/// DevTools' view of the DOM's loads: each request told to the
/// `Network` agent as it goes, from its frame, with who asked for it, while
/// a session has `Network` on (nothing is looked at otherwise); the
/// subresources each document loaded, for `Page.getResourceTree`, kept
/// whether or not DevTools is there.
impl ActiveRoot<'_> {
    /// Sends `request`, of `frame`'s document, told to DevTools' `Network`
    /// agent first, if a session has it on, as asked for by whom
    /// `initiator` finds then. Its id.
    fn send_request_with_initiator(
        &mut self,
        frame: FrameId,
        mut request: ResourceRequest,
        initiator: impl FnOnce(&mut Self) -> Option<Initiator>,
    ) -> Option<u64> {
        let loader = self.loader_of(frame);
        if loader == 0 {
            return None;
        }
        let mode = self.subresource_cache_mode(frame);
        request.load_flags = crate::loader::subresource_load_flags(&request, mode);
        if self.root.network_agent.cache_disabled() {
            request.load_flags = crate::loader::cache_disabled_load_flags(request.load_flags);
        }
        let request_id = self.thread.scheduler.next_request_id();
        if self.root.network_agent.enabled() {
            let initiator = initiator(self);
            if let Some(at) = self.request_frame(frame) {
                self.root.network_agent.will_send(
                    request_id,
                    &request,
                    super::network_agent::NetworkResourceKind::Default,
                    at,
                    initiator.as_ref(),
                );
            }
        }
        self.send_request(request_id, loader, request);
        Some(request_id)
    }

    /// Sends `request` through `loader` (its document's).
    fn send_request(&mut self, request_id: u64, loader: u64, request: ResourceRequest) {
        self.thread
            .request_urls
            .sent(request_id, self.root.token, &request);
        let sent = self.root.to_browser.send(RendererHostMsg::FetchResource {
            request_id,
            worker: None,
            loader,
            request,
        });
        if let Err(error) = sent {
            self.thread
                .scheduler
                .post_not_sent(Some(self.root.token), request_id, error);
        }
    }

    /// Where a request goes from, as DevTools names it: `frame` and its
    /// document's loader and URL. None before DevTools named the top-level
    /// frame, or once the document has gone.
    fn request_frame(&mut self, frame: FrameId) -> Option<RequestFrame> {
        let top = self.root.render_frames.top();
        let frame_id = if Some(frame) == top {
            self.root.render_frames.top_devtools_token()?.to_string()
        } else {
            self.frame_id(frame)
        };
        let loader_id = self.loader_id(frame)?;
        let document_url = self.document_url(frame)?.to_string();
        Some(RequestFrame {
            frame_id,
            loader_id,
            document_url,
        })
    }

    /// What DevTools calls the loader of `frame`'s document: the top-level
    /// one's navigation; a child frame's, its request, or for one none
    /// brought its document's number (as `child_info` tells it).
    fn loader_id(&mut self, frame: FrameId) -> Option<String> {
        let document = self.doc(frame)?.document.clone();
        let engine = self.engine.as_mut()?;
        Some(engine.dom_mut().read(|cx| {
            let document = document.get(cx.gc);
            crate::loader::devtools_loader_id(cx.document_loader(document), cx.node_id(document))
        }))
    }

    /// Notes request `request_id`'s `result` in the subresources of the
    /// document whose it is (`url`, the request's, names one that failed):
    /// its sheets, scripts and images, not its `fetch()`es or its child
    /// frames' documents.
    pub(super) fn record_resource(
        &mut self,
        request_id: u64,
        url: Option<&str>,
        result: &LoadResult,
    ) {
        let image = self
            .engine
            .as_mut()
            .and_then(|engine| engine.dom_mut().sent_image(request_id));
        let found = if let Some(image) = image {
            self.frame_of_document(image.document)
                .map(|frame| (frame, "Image"))
        } else if let Some(script) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.dom_mut().sent_script(request_id))
        {
            self.frame_of_document(script.document)
                .map(|frame| (frame, "Script"))
        } else if let Some(sheet) = self
            .engine
            .as_mut()
            .and_then(|engine| engine.dom_mut().sent_sheet(request_id))
        {
            self.frame_of_document(sheet.document)
                .map(|frame| (frame, "Stylesheet"))
        } else {
            None
        };
        let Some((frame, kind)) = found else {
            return;
        };
        if let Some(next) = self.doc_mut(frame) {
            Rc::make_mut(&mut next.resources).add_result(kind, url, result);
        }
    }
}

impl ActiveRoot<'_> {
    /// A `<link>`'s sheet came: to the link (a failed one is a sheet with
    /// no rules, as Chrome's), its `url()`s against where it ended up;
    /// then the link's `load` or `error`, the next frame, and the
    /// document's `load` if it waited for this.
    /// The sheets DevTools' `CSS` wants the texts of and hasn't (loaded
    /// before it came), fetched again as their `<link>`s or `@import`s
    /// fetched them; their responses go to it (`css_refetched`).
    pub(super) fn start_css_refetches(&mut self) {
        for refetch in self.root.css_agent.take_refetches() {
            let super::css_agent::SheetRefetch {
                key,
                url: href,
                cors,
                document,
                charset,
            } = refetch;
            let Some(frame) = self.frame_of_document(document) else {
                self.root.css_agent.refetched(key, None, None);
                continue;
            };
            let Ok(url) = Url::parse(&href) else {
                self.root.css_agent.refetched(key, None, None);
                continue;
            };
            let Ok(mut request) = ResourceRequest::try_new(url.as_str(), RequestDestination::Style)
            else {
                self.root.css_agent.refetched(key, None, None);
                continue;
            };
            let Some(initiator) = self.document_origin(frame) else {
                self.root.css_agent.refetched(key, None, None);
                continue;
            };
            request.initiator = Some(initiator);
            if let Some(include) = cors {
                request.mode = RequestMode::Cors;
                request.credentials = if include {
                    CredentialsMode::Include
                } else {
                    CredentialsMode::SameOrigin
                };
            }
            let Some(request_id) = self.send_request_with_initiator(frame, request, |_| None)
            else {
                self.root.css_agent.refetched(key, None, None);
                continue;
            };
            self.root
                .css_refetches
                .insert(request_id, (key, frame, charset));
        }
    }

    /// A sheet DevTools' `CSS` fetched again came: decoded as it was (in
    /// `charset`, if that is known), handed to the agent.
    pub(super) fn css_refetched(
        &mut self,
        key: usize,
        frame: FrameId,
        charset: Option<&'static str>,
        result: &LoadResult,
    ) {
        let Some(next) = self.doc(frame) else {
            self.root.css_agent.refetched(key, None, None);
            return;
        };
        let document = next.document.clone();
        let encoding = charset
            .and_then(|charset| encoding_rs::Encoding::for_label(charset.as_bytes()))
            .unwrap_or(next.encoding);
        let quirks = self.engine.as_mut().is_some_and(|engine| {
            engine
                .dom_mut()
                .read(|cx| cx.quirks_mode(document.get(cx.gc)) == dom::QuirksMode::Quirks)
        });
        let text = dom_api::subresource::stylesheet_text(
            &crate::loader::subresource(result, ""),
            quirks,
            encoding,
            "",
        )
        .ok()
        .flatten()
        .map(|(text, _)| text);
        let base = result
            .as_ref()
            .ok()
            .and_then(|response| Url::parse(&response.head.url).ok())
            .map(|url| {
                let referrer = url.to_string();
                css::UrlContext::new(url, &referrer)
            });
        self.root.css_agent.refetched(key, text, base);
    }
}

/// What the DOM's engine tells of its child frames (`dom_api::FrameClient`).
pub(super) struct RendererFrameClient {
    pub(super) local_root: LocalFrameToken,
    pub(super) is_main_frame: bool,
    pub(super) to_browser: BrowserSender,
    /// DevTools' agents, told of a frame as it comes and goes (Blink's
    /// `probe::FrameAttachedToParent`): observers on this thread, which
    /// the hook may hold as the load sink holds the `Network` one, asked
    /// whether a session is on before they do anything.
    pub(super) page_agent: Rc<super::page_agent::PageAgent>,
    pub(super) dom_agent: Rc<super::dom_agent::DomAgent>,
    /// For who asked for an iframe's navigation, as DevTools' `Network`
    /// has it.
    pub(super) network_agent: Rc<super::network_agent::NetworkAgent>,
    /// The render thread's scheduler: a navigation sent may commit once
    /// the task that asked for it is over (`InternalTask::
    /// NavigationCancellationWindowEnded`).
    pub(super) scheduler: std::sync::Arc<crate::task_queue::MainThreadScheduler>,
    /// The session history's entries the renderer told the browser of
    /// (`OwnHistoryEntries`): one more as a navigation within a document
    /// that adds one is sent.
    pub(super) own_history_entries: super::OwnHistoryEntries,
    /// Shared factory for synchronous `window.open()` local roots created
    /// inside script calls.
    pub(super) opened_roots: Rc<super::OpenedRootFactory>,
    /// Last cross-process bounded `window.name` sent per local frame so
    /// repeated oversized assignments (which all map to `""`) do not spam
    /// redundant `DidChangeName` messages.
    pub(super) last_sent_name:
        std::collections::HashMap<LocalFrameToken, protocol::BoundedFrameName>,
    /// Child frames for which the browser currently holds a non-empty `srcdoc`
    /// payload, so non-`srcdoc` navigations skip redundant empty
    /// `DidChangeSrcDoc` messages unless clearing a prior `srcdoc`.
    pub(super) non_empty_srcdocs: std::collections::HashSet<protocol::FrameToken>,
}

/// The engine's child frames told to the browser as they are made and go,
/// before the call returns (content's `RenderFrameImpl::CreateChildFrame`
/// and `FrameDetached` send `CreateChildFrame` and `Detach` in Blink's
/// call): a frame the browser has is one script has, and one gone is gone
/// for the browser before anything after its removal is.
impl dom_api::FrameClient for RendererFrameClient {
    fn title_changed(&mut self, title: &str) {
        if !self.is_main_frame {
            return;
        }
        let capped = protocol::truncate_utf16_units(title, protocol::MAX_TITLE_UTF16_UNITS);
        let bounded = protocol::BoundedTitle::try_new(capped)
            .unwrap_or_else(|_| protocol::BoundedTitle::new());
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::UpdateTitle(bounded));
    }

    fn document_lifecycle(
        &mut self,
        frame: DevToolsFrameToken,
        top: bool,
        document: dom::NodeId,
        loader: Option<dom::DocumentLoader>,
        event: dom_api::DocumentLifecycle,
    ) {
        let at = ipc::TimeTicks::now();
        let id = frame.to_string();
        // DevTools' names for the document, as the frames are told
        // (`main_frame_info`, `child_info`): the main frame's its
        // navigation's, a child frame's its number and its loader's.
        let (key, loader_id) = if top {
            let Some(navigation) = loader.and_then(|loader| loader.navigation) else {
                return;
            };
            (navigation, navigation.to_string())
        } else {
            (
                u64::from(document.get()),
                crate::loader::devtools_loader_id(loader, document),
            )
        };
        match event {
            dom_api::DocumentLifecycle::DomContentLoaded => {
                if top {
                    self.page_agent.dom_content_loaded();
                    self.dom_agent.dom_content_loaded();
                }
                self.page_agent
                    .lifecycle_event(&id, key, &loader_id, "DOMContentLoaded", at);
            }
            dom_api::DocumentLifecycle::Load => {
                if top {
                    self.page_agent.load_fired();
                }
                self.page_agent
                    .lifecycle_event(&id, key, &loader_id, "load", at);
                self.page_agent.stopped_loading(&id);
            }
        }
    }

    fn frame_policy_changed(
        &mut self,
        frame: protocol::FrameToken,
        sandbox: protocol::sandbox::SandboxFlags,
        container_policy: protocol::permissions_policy::WireContainerPolicy,
    ) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::DidChangeFramePolicy {
            frame,
            sandbox,
            container_policy,
        });
    }

    fn did_update_referrer_policy(
        &mut self,
        frame: LocalFrameToken,
        policy: protocol::network::ReferrerPolicy,
    ) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::DidUpdateReferrerPolicy { frame, policy });
    }

    fn did_add_content_security_policies(
        &mut self,
        frame: LocalFrameToken,
        texts: &[String],
        and_deny_all: bool,
    ) {
        // The document has them either way; a browser that is gone has
        // no policy container to keep in step.
        match self
            .to_browser
            .send(RendererHostMsg::DidAddContentSecurityPolicies {
                frame,
                policies: protocol::content_security_policy::WireMetaContentSecurityPolicies::new(
                    texts,
                    and_deny_all,
                ),
            }) {
            Ok(()) | Err(_) => {}
        }
    }

    fn navigate_remote(
        &mut self,
        target: protocol::RemoteFrameToken,
        initiator: LocalFrameToken,
        url: &str,
        replace: bool,
        has_user_activation: bool,
        referrer_policy: protocol::network::ReferrerPolicy,
    ) {
        let Ok(url) = protocol::BoundedUrl::try_new(url) else {
            return;
        };
        let id = self.scheduler.next_request_id();
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Remote(target),
            initiator,
            id,
            kind: protocol::renderer::BeginNavigationKind::To {
                url,
                replace,
                post_data: None,
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: protocol::network::LoadFlags::default(),
            has_user_activation,
            referrer_policy,
        });
        // As a navigation of a frame of its own: the browser holds the
        // commit till the task that asked is over.
        self.end_cancellation_window_after_task(id);
    }

    fn navigate_remote_form(
        &mut self,
        target: protocol::RemoteFrameToken,
        initiator: LocalFrameToken,
        url: &str,
        replace: bool,
        has_user_activation: bool,
        referrer_policy: protocol::network::ReferrerPolicy,
        post: Option<(&str, &dom::BodyData)>,
    ) {
        let Ok(url) = protocol::BoundedUrl::try_new(url) else {
            return;
        };
        let post_data = match post {
            Some((content_type, body)) => {
                let Some(post_data) = crate::blob::to_post_data(content_type.to_owned(), body)
                else {
                    return;
                };
                Some(post_data)
            }
            None => None,
        };
        let id = self.scheduler.next_request_id();
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Remote(target),
            initiator,
            id,
            kind: protocol::renderer::BeginNavigationKind::To {
                url,
                replace,
                post_data,
                form_submission: true,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: protocol::network::LoadFlags::default(),
            has_user_activation,
            referrer_policy,
        });
        self.end_cancellation_window_after_task(id);
    }

    fn route_close_event(&mut self, target: protocol::RemoteFrameToken) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::RouteCloseEvent { target });
    }

    fn focus_page(&mut self, target: protocol::RemoteFrameToken) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::FocusPage { target });
    }

    fn focus_remote_window(&mut self, target: protocol::RemoteFrameToken) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::DidFocusRemoteFrame { target });
    }

    fn route_message_event(&mut self, message: dom_api::RoutedMessage) {
        // The ports it ships were exported through the bridge, which is
        // there before any engine is.
        let bridge = self.scheduler.port_bridge();
        let (wire, guards) = match bridge {
            Some(bridge) => bridge.to_wire(message.message),
            None => crate::port_bridge::to_protocol(message.message),
        };
        // No document is of an origin longer than a URL may be: a message
        // for one is for no window, as one for any origin but the target's
        // isn't (HTML drops it as it arrives); and a poster's own is
        // never one.
        let target_origin = message
            .target_origin
            .map(protocol::BoundedUrl::try_new)
            .transpose();
        let (Ok(source_origin), Ok(target_origin)) = (
            protocol::BoundedUrl::try_new(message.source_origin),
            target_origin,
        ) else {
            if let Some(bridge) = bridge {
                bridge.close_ports(&wire.ports);
            }
            return;
        };
        let (source, target) = (message.source, message.target);
        let sent = crate::port_bridge::send_or_degrade(wire, |message| {
            self.to_browser.send(RendererHostMsg::RouteMessageEvent {
                source,
                source_origin: protocol::Unverified::new(source_origin.clone()),
                target,
                target_origin: target_origin.clone(),
                message,
            })
        });
        if let Err(error) = sent {
            tracing::debug!(?error, "a window's message was not sent");
        }
        // Drop remote blob guards only after enqueueing the message in FIFO
        // order so any `BlobHostRequest::Drop` follows it to the browser.
        drop(guards);
    }

    fn frame_detached(&mut self, frame: protocol::FrameToken) {
        self.non_empty_srcdocs.remove(&frame);
        if let protocol::FrameToken::Local(local) = frame {
            self.last_sent_name.remove(&local);
        }
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::DidDetachFrame { frame });
        if let protocol::FrameToken::Local(local) = frame {
            self.page_agent.frame_detached(&local.to_string());
        }
    }

    fn frame_token_swapped(&mut self, old: protocol::FrameToken, new: protocol::FrameToken) {
        if self.non_empty_srcdocs.remove(&old) {
            self.non_empty_srcdocs.insert(new);
        }
        if let protocol::FrameToken::Local(local) = old {
            self.last_sent_name.remove(&local);
        }
    }

    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, dom: &dom::Dom) {
        let dom_api::ChildFrameMade {
            parent,
            parent_devtools,
            frame,
            name,
            created_by_script,
            stack,
            sandbox,
            container_policy,
        } = *made;
        let bounded_name = protocol::bounded_frame_name(name);
        self.last_sent_name.insert(frame, bounded_name.clone());
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::DidCreateChildFrame {
            parent,
            frame,
            name: bounded_name,
            created_by_script,
            sandbox,
            container_policy: container_policy.clone(),
        });
        // DevTools' queued events first (its iframe's `childNodeInserted`),
        // as Blink's `frameAttached` flushes the session's queue.
        if self.dom_agent.any_enabled() {
            self.dom_agent.take_changes(dom);
        }
        self.page_agent
            .frame_attached(frame.to_string(), parent_devtools.to_string(), stack);
    }

    fn child_document_created(&mut self, frame: DevToolsFrameToken, document: dom::NodeId) {
        self.page_agent
            .child_document_created(&frame.to_string(), u64::from(document.get()));
    }

    fn did_focus_frame(&mut self, frame: LocalFrameToken) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::DidFocusFrame { frame });
    }

    fn selection_focus_claimed(&mut self) {
        if let Err(error) = self.to_browser.send(RendererHostMsg::SelectionFocusClaimed) {
            tracing::debug!(?error, "SelectionFocusClaimed wasn't sent");
        }
    }

    fn focus_remote_frame(&mut self, target: protocol::RemoteFrameToken) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::FocusRemoteFrame { target });
    }

    fn did_notify_user_activation(&mut self, frame: LocalFrameToken) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::UpdateUserActivationState {
                frame,
                update: protocol::renderer::UserActivationUpdate::Notify,
            });
    }

    fn request_fullscreen(&mut self, request_id: u64, frame: LocalFrameToken) -> bool {
        if self
            .to_browser
            .send(RendererHostMsg::RequestFullscreen { request_id, frame })
            .is_err()
        {
            tracing::debug!("browser channel closed before RequestFullscreen");
            return false;
        }
        true
    }

    fn exit_fullscreen(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        exits_document: bool,
    ) -> bool {
        if self
            .to_browser
            .send(RendererHostMsg::ExitFullscreen {
                request_id,
                frame,
                exits_document,
            })
            .is_err()
        {
            tracing::debug!("browser channel closed before ExitFullscreen");
            return false;
        }
        true
    }

    fn did_exit_fullscreen_local(&mut self, frame: LocalFrameToken, generation: u64) {
        if self
            .to_browser
            .send(RendererHostMsg::DidExitFullscreenLocal { frame, generation })
            .is_err()
        {
            tracing::debug!("browser channel closed before DidExitFullscreenLocal");
        }
    }

    fn defers_fullscreen_events_to_begin_main_frame(&self) -> bool {
        true
    }

    fn has_storage_access(&mut self, request_id: u64, frame: LocalFrameToken) -> bool {
        if self
            .to_browser
            .send(RendererHostMsg::HasStorageAccess { request_id, frame })
            .is_err()
        {
            tracing::debug!("browser channel closed before HasStorageAccess");
            return false;
        }
        true
    }

    fn request_storage_access(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        has_user_activation: bool,
    ) -> bool {
        if self
            .to_browser
            .send(RendererHostMsg::RequestStorageAccess {
                request_id,
                frame,
                has_user_activation,
            })
            .is_err()
        {
            tracing::debug!("browser channel closed before RequestStorageAccess");
            return false;
        }
        true
    }

    fn query_permission(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        name: site::PermissionName,
    ) -> bool {
        if self
            .to_browser
            .send(RendererHostMsg::QueryPermission {
                request_id,
                frame,
                name,
            })
            .is_err()
        {
            tracing::debug!("browser channel closed before QueryPermission");
            return false;
        }
        true
    }

    fn write_clipboard_text(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        has_user_activation: bool,
        payload: protocol::renderer::ClipboardPayload,
    ) -> bool {
        if self
            .to_browser
            .send(RendererHostMsg::WriteClipboardText {
                request_id,
                frame,
                has_user_activation,
                payload,
            })
            .is_err()
        {
            tracing::debug!("WriteClipboardText not sent");
            return false;
        }
        true
    }

    fn read_clipboard_text(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        has_user_activation: bool,
        focused: Option<gfx::RectF>,
    ) -> bool {
        if self
            .to_browser
            .send(RendererHostMsg::ReadClipboardText {
                request_id,
                frame,
                has_user_activation,
                focused: focused.map(protocol::Unverified::new),
            })
            .is_err()
        {
            tracing::debug!("browser channel closed before ReadClipboardText");
            return false;
        }
        true
    }

    /// What goes to the browser of script's navigation, sent as it is
    /// asked (content's `RenderFrameImpl::BeginNavigation`, from Blink's
    /// setter): one to another document and a reload (`BeginNavigation`,
    /// numbered here), one within the document, a traversal, a new tab,
    /// the scroll restoration mode. A child frame's to a fragment of its
    /// document or to a `javascript:` URL goes nowhere (the engine's DOM
    /// does those itself: `history::navigate`).
    fn navigate(&mut self, asked: &dom_api::NavigationAsked<'_>, _dom: &dom::Dom) -> Option<u64> {
        use dom::FrameNavigation;
        use protocol::renderer::BeginNavigationKind;
        let kind = match asked.navigation {
            FrameNavigation::To {
                url,
                replace,
                form_submission,
            } => {
                let Ok(url) = protocol::BoundedUrl::try_new(url.clone()) else {
                    return None;
                };
                BeginNavigationKind::To {
                    url,
                    replace: *replace,
                    post_data: None,
                    form_submission: *form_submission,
                }
            }
            FrameNavigation::Post {
                url,
                replace,
                content_type,
                body,
            } => {
                let Ok(url) = protocol::BoundedUrl::try_new(url.clone()) else {
                    return None;
                };
                let post_data = crate::blob::to_post_data(content_type.clone(), body)?;
                BeginNavigationKind::To {
                    url,
                    replace: *replace,
                    post_data: Some(post_data),
                    form_submission: true,
                }
            }
            FrameNavigation::Reload => BeginNavigationKind::Reload,
            FrameNavigation::SameDocument {
                url,
                replace,
                state,
                ..
            } => {
                // Every frame's: a child frame's URL is the browser's too
                // (what its reload loads).
                if let Some(frame) = asked.frame {
                    // Flush the outgoing entry's scroll offset before pushing
                    // or replacing the same-document entry.
                    if let Some(offset) = asked.scroll_offset
                        && let Err(err) = self.to_browser.send(RendererHostMsg::UpdateState {
                            frame,
                            manual_scroll_restoration: asked.manual_scroll_restoration,
                            scroll_offset: Some(protocol::Unverified::new(offset)),
                        })
                    {
                        tracing::debug!(?err, "UpdateState send failed");
                    }
                    let (wire_state, wire_blobs, blob_guards) = match state.as_ref() {
                        Some(stored) => match (
                            protocol::BoundedHistoryState::try_new(stored.bytes.clone()),
                            crate::blob::to_serialized_blobs(&stored.blobs),
                        ) {
                            (Ok(bounded_state), Some((blobs, guards))) => {
                                match protocol::BoundedHistoryBlobs::try_new(blobs) {
                                    Ok(bounded_blobs) => {
                                        (Some(bounded_state), bounded_blobs, guards)
                                    }
                                    Err(_) => {
                                        (None, protocol::BoundedHistoryBlobs::new(), Vec::new())
                                    }
                                }
                            }
                            _ => (None, protocol::BoundedHistoryBlobs::new(), Vec::new()),
                        },
                        None => (None, protocol::BoundedHistoryBlobs::new(), Vec::new()),
                    };
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ =
                        self.to_browser
                            .send(RendererHostMsg::DidCommitSameDocumentNavigation {
                                frame,
                                url: protocol::bounded_same_document_url(url),
                                replace: *replace,
                                state: wire_state,
                                blobs: wire_blobs,
                                resolved_blobs_token: None,
                                navigation_id: None,
                            });
                    // Drop remote blob guards only after enqueueing the commit
                    // in FIFO order before any `BlobHostRequest::Drop`.
                    drop(blob_guards);
                    // A new entry the browser hears of.
                    if !*replace {
                        self.own_history_entries.sent_one();
                    }
                }
                return None;
            }
            FrameNavigation::DocumentOpened { url } => {
                if let Some(frame) = asked.frame {
                    // If the opener's URL exceeded `MAX_URL_BYTES` (e.g. a >2 MiB
                    // `pushState` path), downgrade HTTP(S) tuple origins to
                    // `origin + "/"` so the browser updates `node.url` to the
                    // same tuple origin and later `pushState` stays rewritable.
                    let bounded_url = url.as_deref().and_then(bounded_opened_document_url);
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self
                        .to_browser
                        .send(RendererHostMsg::DidOpenDocumentInputStream {
                            frame,
                            url: bounded_url,
                        });
                }
                return None;
            }
            // Whichever frame's link: the browser opens the tab, as the
            // frame whose link it is asked.
            FrameNavigation::NewTab {
                url,
                background,
                new_window,
            } => {
                let disposition = if *background {
                    protocol::renderer::WindowOpenDisposition::NewBackgroundTab
                } else {
                    protocol::renderer::WindowOpenDisposition::NewForegroundTab
                };
                let Some(initiator) = asked.initiator else {
                    tracing::warn!(url, "a new tab a frame the browser doesn't know asked for");
                    return None;
                };
                let Ok(url) = protocol::BoundedUrl::try_new(url.clone()) else {
                    return None;
                };
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = self.to_browser.send(RendererHostMsg::OpenUrl {
                    initiator,
                    url,
                    disposition,
                    new_window: *new_window,
                    has_user_activation: asked.has_user_activation,
                    referrer_policy: asked.referrer_policy,
                    noreferrer: asked.noreferrer,
                });
                return None;
            }
            // Of the frame whose `History` it is (Blink's
            // `NavigateBackForward` of the window's frame), which asks.
            FrameNavigation::GoToOffset(delta) => {
                if let Some(frame) = asked.frame {
                    if let Some(offset) = asked.scroll_offset
                        && let Err(err) = self.to_browser.send(RendererHostMsg::UpdateState {
                            frame,
                            manual_scroll_restoration: asked.manual_scroll_restoration,
                            scroll_offset: Some(protocol::Unverified::new(offset)),
                        })
                    {
                        tracing::debug!(?err, "UpdateState send failed");
                    }
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self.to_browser.send(RendererHostMsg::GoToEntryAtOffset {
                        frame,
                        offset: *delta,
                        has_user_activation: asked.has_user_activation,
                    });
                }
                return None;
            }
            FrameNavigation::ScrollRestoration { manual } => {
                if let Some(frame) = asked.frame
                    && let Err(err) = self.to_browser.send(RendererHostMsg::UpdateState {
                        frame,
                        manual_scroll_restoration: *manual,
                        scroll_offset: None,
                    })
                {
                    tracing::debug!(?err, "UpdateState send failed");
                }
                return None;
            }
            FrameNavigation::Name(name) => {
                if let Some(frame) = asked.frame {
                    let bounded = protocol::bounded_frame_name(name);
                    if self.last_sent_name.get(&frame) != Some(&bounded) {
                        self.last_sent_name.insert(frame, bounded.clone());
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "legacy unhandled send result"
                        )]
                        let _ = self.to_browser.send(RendererHostMsg::DidChangeName {
                            frame,
                            name: bounded,
                        });
                    }
                }
                return None;
            }
            FrameNavigation::Close => {
                if asked.top && self.is_main_frame {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self.to_browser.send(RendererHostMsg::RequestClose);
                }
                return None;
            }
            FrameNavigation::Focus => {
                if asked.top && self.is_main_frame {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self.to_browser.send(RendererHostMsg::RequestFocus);
                }
                return None;
            }
            FrameNavigation::Disown => {
                if let Some(frame) = asked.frame.filter(|_| asked.top && self.is_main_frame) {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self
                        .to_browser
                        .send(RendererHostMsg::DidChangeOpener { frame });
                }
                return None;
            }
        };
        // A reload is the frame's own.
        let initiator = match kind {
            BeginNavigationKind::Reload => asked.frame,
            BeginNavigationKind::To { .. } => asked.initiator,
        };
        let (Some(frame), Some(initiator)) = (asked.frame, initiator) else {
            tracing::warn!(?kind, "a navigation of a frame the browser doesn't know");
            return None;
        };
        if let Some(offset) = asked.scroll_offset
            && let Err(err) = self.to_browser.send(RendererHostMsg::UpdateState {
                frame,
                manual_scroll_restoration: asked.manual_scroll_restoration,
                scroll_offset: Some(protocol::Unverified::new(offset)),
            })
        {
            tracing::debug!(?err, "UpdateState send failed");
        }
        let id = self.scheduler.next_request_id();
        let sent = self.to_browser.send(RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Local(frame),
            initiator,
            id,
            kind,
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: protocol::network::LoadFlags::default(),
            has_user_activation: asked.has_user_activation,
            referrer_policy: if asked.noreferrer {
                protocol::network::ReferrerPolicy::NoReferrer
            } else {
                asked.referrer_policy
            },
        });
        match sent {
            Ok(()) => self.end_cancellation_window_after_task(id),
            // Not sent: dropped, as one the browser dropped, once the
            // engine has booked it.
            Err(error) => self
                .scheduler
                .post_not_sent(Some(self.local_root), id, error),
        }
        Some(id)
    }
    /// An iframe's navigation, sent as it is asked: the browser hears of
    /// its `srcdoc` as it is now, which an `about:srcdoc` document is
    /// (Blink tells it as the frame is made and as the attribute changes,
    /// each of which navigates it); then the navigation (`BeginNavigation`),
    /// with who asked as DevTools' `Network` has it (the script that set
    /// the attribute or inserted the iframe, or the parser's line), unless
    /// it goes nowhere (a fragment of the frame's document, a `javascript:`
    /// URL: the render thread does it after the call).
    fn commit_here(&mut self, frame: LocalFrameToken) {
        self.scheduler
            .post_internal(InternalTask::ChildCommit(self.local_root, frame));
    }

    fn stop_loading(&mut self, frame: LocalFrameToken) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::StopLoading { frame });
    }

    fn run_modal_dialog(
        &mut self,
        frame: LocalFrameToken,
        dialog: protocol::renderer::JavaScriptDialog,
    ) -> protocol::renderer::JavaScriptDialogReply {
        let reply = self
            .scheduler
            .sync_call_of(Some(self.local_root), |request_id| {
                self.to_browser.send(RendererHostMsg::RunModalDialog {
                    request_id,
                    frame,
                    dialog,
                })
            });
        match reply {
            Ok(protocol::renderer::RendererMsg::ModalDialogClosed { reply, .. }) => reply,
            // A call that failed (the tab closed as it waited, say) has no
            // answer: as if canceled.
            Ok(_) | Err(_) => protocol::renderer::JavaScriptDialogReply::Canceled,
        }
    }

    fn create_new_window(&mut self, asked: &dom_api::NewWindowAsked<'_>) -> dom_api::NewWindow {
        use protocol::renderer::{CreateNewWindowReply, RendererMsg};
        let Ok(url) = protocol::BoundedUrl::try_new(asked.url) else {
            return dom_api::NewWindow::Blocked;
        };
        let post_data = match asked.post_data {
            Some((ct, body)) => match crate::blob::to_post_data(ct.to_owned(), body) {
                Some(post_data) => Some(post_data),
                None => return dom_api::NewWindow::Blocked,
            },
            None => None,
        };
        let reply = self
            .scheduler
            .sync_call_of(Some(self.local_root), |request_id| {
                self.to_browser.send(RendererHostMsg::CreateNewWindow {
                    request_id,
                    opener: asked.opener,
                    url,
                    name: protocol::bounded_frame_name(asked.name),
                    user_gesture: asked.user_gesture,
                    noopener: asked.noopener,
                    noreferrer: asked.noreferrer,
                    referrer_policy: asked.referrer_policy,
                    post_data,
                    form_submission: asked.form_submission,
                })
            });
        // A call that failed opened nothing, as one the popup blocker
        // blocked: `null`, and the user's activation is kept.
        match reply {
            Ok(RendererMsg::NewWindowCreated {
                reply:
                    CreateNewWindowReply::Created {
                        page,
                        local_root,
                        devtools_frame_token,
                        frame_sink_id,
                        visual_properties,
                        hidden,
                        focused,
                        initial_loader,
                    },
                ..
            }) => dom_api::NewWindow::Opened(Box::new(self.opened_roots.create_opened_page(
                page,
                local_root,
                devtools_frame_token,
                frame_sink_id,
                visual_properties,
                hidden,
                focused,
                initial_loader,
            ))),
            Ok(RendererMsg::NewWindowCreated {
                reply: CreateNewWindowReply::Ignored,
                ..
            }) => dom_api::NewWindow::Ignored,
            Ok(RendererMsg::NewWindowCreated {
                reply: CreateNewWindowReply::Blocked,
                ..
            })
            | Ok(_)
            | Err(_) => dom_api::NewWindow::Blocked,
        }
    }

    fn navigate_child(
        &mut self,
        asked: &dom_api::ChildNavigationAsked<'_>,
        dom: &dom::Dom,
    ) -> Option<u64> {
        if let Some(frame) = asked.frame {
            let srcdoc = match asked.navigation {
                ChildNavigation::Srcdoc(markup) if !markup.is_empty() => {
                    if let Ok(srcdoc) =
                        protocol::BoundedSrcdoc::try_copy_from_slice(markup.as_bytes())
                    {
                        self.non_empty_srcdocs.insert(frame);
                        Some(srcdoc)
                    } else {
                        tracing::warn!(
                            bytes = markup.len(),
                            limit = protocol::MAX_SRCDOC_BYTES,
                            "iframe srcdoc exceeds IPC limit; committing empty about:srcdoc"
                        );
                        self.non_empty_srcdocs
                            .remove(&frame)
                            .then(protocol::BoundedSrcdoc::new)
                    }
                }
                ChildNavigation::Srcdoc(_)
                | ChildNavigation::Src(_)
                | ChildNavigation::AboutBlank => self
                    .non_empty_srcdocs
                    .remove(&frame)
                    .then(protocol::BoundedSrcdoc::new),
            };
            if let Some(srcdoc) = srcdoc {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = self
                    .to_browser
                    .send(RendererHostMsg::DidChangeSrcDoc { frame, srcdoc });
            }
        }
        // The engine does it (a fragment, a `javascript:` URL).
        if asked.here {
            return None;
        }
        let Ok(url) = protocol::BoundedUrl::try_new(child_navigation_url(asked.navigation.clone()))
        else {
            return None;
        };
        let kind = protocol::renderer::BeginNavigationKind::To {
            url,
            replace: false,
            post_data: None,
            form_submission: false,
        };
        let (Some(frame), Some(initiator)) = (asked.frame, asked.parent) else {
            tracing::warn!(?kind, "a navigation of a frame the browser doesn't know");
            return None;
        };
        if !asked.initial
            && let (protocol::FrameToken::Local(local), Some(offset)) = (frame, asked.scroll_offset)
            && let Err(err) = self.to_browser.send(RendererHostMsg::UpdateState {
                frame: local,
                manual_scroll_restoration: asked.manual_scroll_restoration,
                scroll_offset: Some(protocol::Unverified::new(offset)),
            })
        {
            tracing::debug!(?err, "UpdateState send failed");
        }
        if asked.initial
            && self.page_agent.any_enabled()
            && let (protocol::FrameToken::Local(local), Some(doc)) = (frame, asked.document)
        {
            let document = dom.read(|cx| u64::from(cx.node_id(doc.get(cx.gc)).get()));
            self.page_agent
                .initial_document_navigated_from(&local.to_string(), document);
        }
        let devtools_initiator = self
            .network_agent
            .enabled()
            .then(|| self.iframe_initiator(asked, dom));
        let referrer_policy =
            dom.read(|cx| dom_api::element_referrer_policy(cx, asked.owner.get(cx.gc)));
        let id = self.scheduler.next_request_id();
        let sent = self.to_browser.send(RendererHostMsg::BeginNavigation {
            frame,
            initiator,
            id,
            kind,
            devtools_initiator,
            history_in_new_child_frame: history_navigation_in_new_child_frame(
                asked.owner,
                asked.initial,
                dom,
            ),
            load_flags: child_navigation_load_flags(asked.owner, dom),
            has_user_activation: asked.has_user_activation,
            referrer_policy,
        });
        match sent {
            Ok(()) => self.end_cancellation_window_after_task(id),
            // Not sent: dropped, as one the browser dropped, once the
            // engine has booked it.
            Err(error) => self
                .scheduler
                .post_not_sent(Some(self.local_root), id, error),
        }
        Some(id)
    }
}

impl RendererFrameClient {
    /// Navigation `id`, just sent, may commit once the task that asked for
    /// it is over (`NavigationCancellationWindowEnded`; Blink posts
    /// `NotifyNavigationCancellationWindowEnded` to run after the task):
    /// after what the task asked before it went (its loads, the blob URLs
    /// it revoked, which go after the task), and with none the same task
    /// asked for after it (which takes its place) committing first.
    fn end_cancellation_window_after_task(&self, id: u64) {
        self.scheduler
            .post_internal(InternalTask::NavigationCancellationWindowEnded(id));
    }

    /// Who asked for an iframe's navigation, as DevTools'
    /// `Network.Initiator` (JSON): the script that asked, if `Network`
    /// wants stacks and script ran, else the line the parser made the
    /// iframe at, in its document.
    fn iframe_initiator(
        &self,
        asked: &dom_api::ChildNavigationAsked<'_>,
        dom: &dom::Dom,
    ) -> String {
        let stacks = self.network_agent.wants_stacks();
        let initiator = match asked.stack.filter(|_| stacks) {
            Some(stack) => Some(Initiator::Script(Rc::from(stack))),
            None => dom.read(|cx| {
                let owner = asked.owner.get(cx.gc);
                let line = cx.take_parser_load_line(owner)?;
                let url = cx.document_url(cx.document_of(owner))?.to_string();
                let url = url.split('#').next().unwrap_or_default().to_owned();
                Some(Initiator::Parser {
                    url,
                    line: line.saturating_sub(1),
                })
            }),
        };
        Initiator::to_json(initiator.as_ref()).to_string()
    }
}

/// The URL an iframe's navigation goes to: its `src`, `about:srcdoc` for
/// its `srcdoc`, or `about:blank`.
fn child_navigation_url(navigation: ChildNavigation) -> String {
    match navigation {
        ChildNavigation::Src(src) => src,
        ChildNavigation::Srcdoc(_) => "about:srcdoc".to_owned(),
        ChildNavigation::AboutBlank => "about:blank".to_owned(),
    }
}

/// How an iframe's navigation uses the HTTP cache by its parent's document's
/// load (`owner`'s, its iframe's document: Blink's `DetermineFrameCacheMode`
/// for the frame), until that one's `load`: past the cache in a reload that
/// bypassed it, stale or not back or forward.
fn child_navigation_load_flags(owner: &NodeRoot, dom: &dom::Dom) -> protocol::network::LoadFlags {
    let mode = dom.read(|cx| cx.subresource_cache_mode(cx.document_of(owner.get(cx.gc))));
    let mut flags = protocol::network::LoadFlags::default();
    match mode {
        dom::SubresourceCacheMode::Default => {}
        dom::SubresourceCacheMode::BypassCache => flags.bypass_cache = true,
        dom::SubresourceCacheMode::ForceCache => flags.skip_cache_validation = true,
    }
    flags
}

/// Whether an iframe's navigation of a frame that shows its initial
/// `about:blank`, `initial`, is the session history's (Blink's
/// `IsBackForwardNavigationInProgress`): its parent's document, its
/// iframe's (`owner`'s), was back or forward loaded and hasn't had its
/// `load` yet. A frame script makes after isn't.
fn history_navigation_in_new_child_frame(owner: &NodeRoot, initial: bool, dom: &dom::Dom) -> bool {
    initial
        && dom.read(|cx| {
            let parent = cx.document_of(owner.get(cx.gc));
            let history_load = cx.window_of(parent).is_some_and(|window| {
                cx.navigation_timing(window).is_some_and(|timing| {
                    timing.navigation_type == dom::NavigationType::BackForward
                })
            });
            history_load && !cx.is_completely_loaded(parent)
        })
}

impl RendererLoadSink {
    /// `request`, of `document`, sent as `request_id` through its loader,
    /// told to DevTools as it is: who asked, the script's stack if it wants
    /// stacks, else the parser's line, else the stylesheet or the importing
    /// module.
    fn send(
        &self,
        request_id: u64,
        document: dom::NodeId,
        mut request: ResourceRequest,
        origin: &dom_api::FetchOrigin,
    ) {
        let streaming = request.stream_response;
        let asked = AskedResource::new(document, request.url.as_str(), origin);
        request.load_flags = crate::loader::subresource_load_flags(&request, origin.cache_mode);
        if self.network_agent.cache_disabled() {
            request.load_flags = crate::loader::cache_disabled_load_flags(request.load_flags);
        }
        if self.network_agent.enabled()
            && let (Some(frame_id), Some(document_url)) =
                (origin.frame_token.clone(), origin.document_url.clone())
        {
            let initiator = if let Some(stack) = origin
                .stack
                .clone()
                .filter(|_| self.network_agent.wants_stacks())
            {
                Some(Initiator::Script(stack))
            } else if let Some(line) = origin.parser_line {
                Some(Initiator::Parser {
                    url: document_url
                        .split('#')
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    line: line.saturating_sub(1),
                })
            } else if let Some(sheet) = &origin.stylesheet {
                Some(Initiator::Css(sheet.clone()))
            } else {
                origin.importer.clone().map(Initiator::Import)
            };
            let at = super::network_agent::RequestFrame {
                frame_id,
                loader_id: crate::loader::devtools_loader_id(origin.loader, document),
                document_url,
            };
            self.network_agent.will_send(
                request_id,
                &request,
                super::network_agent::NetworkResourceKind::Default,
                at,
                initiator.as_ref(),
            );
        }
        self.request_urls
            .sent_by_sink(request_id, self.local_root, streaming, asked);
        let Some(loader) = origin
            .loader
            .map(|loader| loader.loader)
            .filter(|&loader| loader != 0)
        else {
            self.scheduler
                .post_request_failed(request_id, request.url.as_str());
            return;
        };
        let sent = self.to_browser.send(RendererHostMsg::FetchResource {
            request_id,
            worker: None,
            loader,
            request,
        });
        if let Err(error) = sent {
            self.scheduler
                .post_not_sent(Some(self.local_root), request_id, error);
        }
    }
}

/// What the DOM's engine sends as script asks (`dom_api::LoadSink`): a
/// `fetch()` at the call, told to DevTools as it goes, and cancelled at
/// once; a blob URL registered and revoked at once (Blink's `FetchManager`
/// starts its loader in the call). The engine records the `fetch()`es sent
/// (`Dom::note_fetch_sent`), which the render thread gives their responses
/// back by.
pub(super) struct RendererLoadSink {
    pub(super) local_root: LocalFrameToken,
    pub(super) to_browser: BrowserSender,
    /// Where a `fetch()` that went nowhere gets its network error, in a
    /// task of its own (`MainThreadTask::FetchFailed`).
    pub(super) scheduler: std::sync::Arc<crate::task_queue::MainThreadScheduler>,
    pub(super) request_urls: crate::loader::RequestUrls,
    pub(super) blob_urls: crate::loader::BlobUrls,
    /// Told of each `fetch()` as it is sent and cancelled. Shared (`Rc`):
    /// DevTools' agents are the render thread's, observers of what the
    /// page does as it does it (Blink's are its probes' `GarbageCollected`
    /// objects); it asks whether it is on before anything else.
    pub(super) network_agent: Rc<super::network_agent::NetworkAgent>,
    /// Active main-thread streaming `XMLHttpRequest` pipes, keyed by
    /// `request_id`, so `cancel_fetch` drops `Consumer` synchronously on abort.
    pub(super) xhr_streams: XhrStreams,
    pub(super) media_players: super::media_player::MediaPlayers,
}

/// Shared table of active main-thread streaming `XMLHttpRequest` responses.
pub(super) type XhrStreams =
    Rc<std::cell::RefCell<std::collections::HashMap<u64, ActiveXhrStream>>>;

/// Per-request DevTools `NetworkAgent` handles for streaming `fetch()` responses.
pub(super) type FetchStreamAgents =
    Rc<std::cell::RefCell<std::collections::HashMap<u64, Rc<super::network_agent::NetworkAgent>>>>;

/// Inline streaming-protocol `fetch()` heads awaiting their trailing
/// `ResourceComplete` message so DevTools and the page's `performance` receive
/// accurate encoded byte counts.
pub(super) type InlineFetchHeads =
    std::cell::RefCell<std::collections::HashMap<u64, Box<protocol::network::ResponseHead>>>;

/// Active streaming `keepalive` `fetch()` loads awaiting `ResourceComplete` or
/// stream cancellation (`request_id -> fetch_id`).
pub(super) type KeepaliveFetches = Rc<std::cell::RefCell<std::collections::HashMap<u64, u64>>>;

pub(super) fn finish_fetch_stream(
    request_urls: &crate::loader::RequestUrls,
    agents: &FetchStreamAgents,
    record: crate::fetch_stream::FetchStreamFinished,
) {
    request_urls.timings.ended(record.request_id, &record.end());
    request_urls.answered(record.request_id);
    let Some(agent) = agents.borrow_mut().remove(&record.request_id) else {
        return;
    };
    let devtools_result: protocol::network::LoadResult = match record.status {
        Some(status) => match status.error {
            Some(error) => Err(error),
            None => Ok(protocol::network::ResourceResponse {
                head: *record.head,
                body: protocol::BigBuffer::from(concat_bytes(record.devtools_bytes)),
                encoded_body_length: status.encoded_body_length,
            }),
        },
        None => Err(protocol::network::NetError::new(
            protocol::network::NetErrorCode::Aborted,
            record.head.url,
        )),
    };
    agent.did_finish(record.request_id, &devtools_result);
}

/// Tells the documents' `performance` of the loads that are over since the last
/// time: before script hears that they are, for its listeners may look for them
/// (as Blink's `ResourceFetcher::HandleLoaderFinish` does first).
pub(super) fn add_ended_loads(
    thread: &super::ThreadState,
    engine: &mut Option<Box<dyn ScriptEngine>>,
) {
    let _part = memory::part(Part::Dom);
    let Some(engine) = engine.as_mut() else {
        return;
    };
    let dom = engine.dom_mut();
    let mut ended = thread.request_urls.timings.take_ended();
    ended.extend(dom.read(|cx| cx.take_ended_image_loads()));
    let fonts = thread.web_fonts.borrow_mut().take_ended_fonts();
    ended.extend(fonts.into_iter().map(|font| font.ended()));
    if ended.is_empty() {
        return;
    }
    dom.mutate(|cx| {
        for load in ended {
            dom_api::add_ended_load(cx, load);
        }
    });
}

/// In-flight streaming `XMLHttpRequest` state on the renderer main thread.
pub(super) struct ActiveXhrStream {
    pub(super) fetch_id: u64,
    pub(super) head: Box<protocol::network::ResponseHead>,
    pub(super) body_pipe: Option<ipc::data_pipe::Consumer>,
    pub(super) completion: Option<protocol::network::CompletionStatus>,
    pub(super) devtools_bytes: Vec<bytes::Bytes>,
    pub(super) record_for_devtools: bool,
}

fn concat_bytes(pieces: Vec<bytes::Bytes>) -> bytes::Bytes {
    match pieces.len() {
        0 => bytes::Bytes::new(),
        1 => pieces.into_iter().next().unwrap_or_default(),
        _ => {
            let total: usize = pieces
                .iter()
                .fold(0usize, |acc, p| acc.saturating_add(p.len()));
            let mut out = bytes::BytesMut::with_capacity(total);
            for piece in pieces {
                out.extend_from_slice(&piece);
            }
            out.freeze()
        }
    }
}

impl RendererLoadSink {
    /// Request `request_id`, for `url`, which its document's Content
    /// Security Policy refused: in the table as one sent, it fails as the
    /// browser refusing it would, in a task of its own.
    fn refuse(&self, request_id: u64, url: &str, code: protocol::network::NetErrorCode) {
        self.request_urls
            .sent_by_sink(request_id, self.local_root, false, None);
        self.scheduler.post_request_refused(request_id, url, code);
    }
}

impl dom_api::LoadSink for RendererLoadSink {
    fn start_fetch(
        &mut self,
        _: FrameId,
        request: &dom::FetchRequest,
        origin: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        let document = request.document?;
        let Some(loader) = origin
            .loader
            .map(|loader| loader.loader)
            .filter(|&loader| loader != 0)
        else {
            self.scheduler
                .post_fetch_failed(self.local_root, request.id);
            return None;
        };
        if fetch_of_revoked_blob(&self.blob_urls, loader, request) {
            self.scheduler
                .post_fetch_failed(self.local_root, request.id);
            return None;
        }
        let Some(mut resource) = crate::loader::fetch_resource_request(request) else {
            self.scheduler
                .post_fetch_failed(self.local_root, request.id);
            return None;
        };
        resource.load_flags = crate::loader::subresource_load_flags(&resource, origin.cache_mode);
        if self.network_agent.cache_disabled() {
            resource.load_flags = crate::loader::cache_disabled_load_flags(resource.load_flags);
        }
        let asked = AskedResource::new(document, &request.url, origin)
            .map(|asked| asked.with_redirect(resource.redirect));
        let request_id = self.scheduler.next_request_id();
        // Told to DevTools as it is sent, before anything of its response
        // can come (Blink's `ResourceLoadObserverForFrame::WillSendRequest`).
        if self.network_agent.enabled()
            && let (Some(frame_id), Some(document_url)) =
                (origin.frame_token.clone(), origin.document_url.clone())
        {
            let initiator = origin
                .stack
                .clone()
                .filter(|_| self.network_agent.wants_stacks())
                .map(Initiator::Script);
            let at = super::network_agent::RequestFrame {
                frame_id,
                loader_id: crate::loader::devtools_loader_id(origin.loader, document),
                document_url,
            };
            let resource_kind = if request.is_xhr {
                super::network_agent::NetworkResourceKind::Xhr
            } else if request.is_beacon {
                super::network_agent::NetworkResourceKind::Ping
            } else {
                super::network_agent::NetworkResourceKind::Default
            };
            self.network_agent.will_send(
                request_id,
                &resource,
                resource_kind,
                at,
                initiator.as_ref(),
            );
        }
        let streaming = resource.stream_response;
        self.request_urls
            .sent_by_sink(request_id, self.local_root, streaming, asked);
        if self
            .to_browser
            .send(RendererHostMsg::FetchResource {
                request_id,
                worker: None,
                loader,
                request: resource,
            })
            .is_err()
        {
            // Not through the request's table, as other requests not sent
            // fail: a beacon has no fetch of the page's for that to fail,
            // and only a fetch that went nowhere gives back its keepalive
            // quota.
            self.request_urls
                .timings
                .ended(request_id, &LoadEnd::stopped(None));
            self.request_urls.cancelled(request_id);
            self.network_agent.did_cancel(request_id);
            self.scheduler
                .post_fetch_failed(self.local_root, request.id);
            return None;
        }
        Some(request_id)
    }

    fn refuse_fetch(
        &mut self,
        _: FrameId,
        request: &dom::FetchRequest,
        reason: dom::RefusalReason,
        origin: &dom_api::FetchOrigin,
    ) {
        if crate::resource_timing::tells_of_refused(request, reason)
            && let Some(document) = request.document
        {
            let asked = AskedResource::new(document, &request.url, origin);
            self.request_urls.timings.refused(asked);
        }
        self.scheduler
            .post_fetch_failed(self.local_root, request.id);
    }

    fn refuse_subresource(
        &mut self,
        _: FrameId,
        document: dom::NodeId,
        url: &str,
        reason: dom::RefusalReason,
        origin: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        self.request_urls
            .timings
            .refused(AskedResource::new(document, url, origin));
        let request_id = self.scheduler.next_request_id();
        self.refuse(request_id, url, crate::loader::refusal_code(reason));
        Some(request_id)
    }

    fn cancel_fetch(&mut self, request_id: u64) {
        let stream = self.xhr_streams.borrow_mut().remove(&request_id);
        let end = LoadEnd::stopped(stream.as_ref().map(|stream| &*stream.head));
        self.request_urls.timings.ended(request_id, &end);
        cancel_request(
            &self.to_browser,
            &self.network_agent,
            &self.request_urls,
            request_id,
            false,
        );
    }

    fn fetch_sync(
        &mut self,
        _: FrameId,
        request: &dom::FetchRequest,
        origin: &dom_api::FetchOrigin,
    ) -> dom_api::SyncXhrAnswer {
        let Some(document) = request.document else {
            return dom_api::SyncXhrOutcome::NetworkError.into();
        };
        let Some(loader) = origin
            .loader
            .map(|loader| loader.loader)
            .filter(|&loader| loader != 0)
        else {
            return dom_api::SyncXhrOutcome::NetworkError.into();
        };
        if fetch_of_revoked_blob(&self.blob_urls, loader, request) {
            return dom_api::SyncXhrOutcome::NetworkError.into();
        }
        let Some(mut resource) = crate::loader::fetch_resource_request(request) else {
            return dom_api::SyncXhrOutcome::NetworkError.into();
        };
        resource.load_flags = crate::loader::subresource_load_flags(&resource, origin.cache_mode);
        if self.network_agent.cache_disabled() {
            resource.load_flags = crate::loader::cache_disabled_load_flags(resource.load_flags);
        }
        // Clear `stream_response` before sending the whole-body synchronous
        // XHR load; DevTools receives `is_xhr = true` explicitly.
        resource.stream_response = false;
        let mut asked = AskedResource::new(document, &request.url, origin);
        let devtools_id = self.scheduler.next_request_id();
        let devtools_reported = if self.network_agent.enabled()
            && let (Some(frame_id), Some(document_url)) =
                (origin.frame_token.clone(), origin.document_url.clone())
        {
            let initiator = origin
                .stack
                .clone()
                .filter(|_| self.network_agent.wants_stacks())
                .map(Initiator::Script);
            let at = super::network_agent::RequestFrame {
                frame_id,
                loader_id: crate::loader::devtools_loader_id(origin.loader, document),
                document_url,
            };
            self.network_agent.will_send(
                devtools_id,
                &resource,
                super::network_agent::NetworkResourceKind::Xhr,
                at,
                initiator.as_ref(),
            );
            true
        } else {
            false
        };
        let mut sync_request_id = 0u64;
        let reply = self.scheduler.sync_call_of(Some(self.local_root), |id| {
            sync_request_id = id;
            self.to_browser.send(RendererHostMsg::FetchResourceSync {
                request_id: id,
                loader,
                request: resource,
            })
        });
        match reply {
            Ok(protocol::renderer::RendererMsg::SyncResourceResponse {
                redirects,
                violations,
                result,
                ..
            }) => {
                if let Some(asked) = &mut asked {
                    for hop in &redirects {
                        asked.redirected(&hop.response);
                    }
                }
                self.request_urls
                    .timings
                    .ended_unsent(asked, &LoadEnd::of_result(&result));
                if devtools_reported {
                    for hop in &redirects {
                        self.network_agent.did_redirect(devtools_id, hop);
                    }
                    self.network_agent.did_finish(devtools_id, &result);
                }
                dom_api::SyncXhrAnswer {
                    outcome: crate::loader::sync_xhr_outcome(result),
                    csp_violations: violations
                        .iter()
                        .filter_map(WireCspViolation::to_site)
                        .collect(),
                }
            }
            // Failed (or answered otherwise): a network error, XHR's
            // `NetworkError`. A load the browser may still have goes.
            failed => {
                self.request_urls
                    .timings
                    .ended_unsent(asked, &LoadEnd::stopped(None));
                if !matches!(failed, Err(RequestFailure::NotSent)) {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self.to_browser.send(RendererHostMsg::CancelSyncResource {
                        request_id: sync_request_id,
                    });
                }
                if devtools_reported {
                    self.network_agent.did_cancel(devtools_id);
                }
                dom_api::SyncXhrOutcome::NetworkError.into()
            }
        }
    }

    fn start_image_fetch(
        &mut self,
        _: FrameId,
        document: dom::NodeId,
        url: &str,
        cors: Option<dom::ScriptCors>,
        request_origin: Option<&str>,
        origin: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        // A blob URL revoked before the element resolved it: a network
        // error, without asking.
        let loader = origin.loader.map_or(0, |loader| loader.loader);
        if let Ok(parsed) = Url::parse(url)
            && parsed.scheme() == "blob"
            && self.blob_urls.is_revoked(loader, &parsed)
        {
            return None;
        }
        // From no document, no origin: the browser takes no request
        // without one.
        let request_origin = request_origin?;
        let Ok(mut request) = ResourceRequest::try_new(url, RequestDestination::Image) else {
            return None;
        };
        request.initiator = Some(request_origin.to_owned());
        request.referrer = crate::loader::sanitize_referrer_for_request(
            origin.referrer.as_deref(),
            RequestDestination::Image,
            Some(request_origin),
        );
        request.referrer_policy = origin.referrer_policy;
        request.upgrade_if_insecure = origin.upgrade_if_insecure;
        // By CORS when `crossorigin` is set, making allowed responses
        // origin-clean and disallowed ones network errors.
        if let Some(cors) = cors {
            request.mode = RequestMode::Cors;
            request.credentials = crate::loader::script_credentials(cors);
        }
        let request_id = self.scheduler.next_request_id();
        self.send(request_id, document, request, origin);
        Some(request_id)
    }

    fn create_media_player(
        &mut self,
        _: FrameId,
        load: &dom::MediaLoad,
        request_origin: Option<&str>,
        origin: &dom_api::FetchOrigin,
    ) -> Option<Box<dyn dom::MediaPlayer>> {
        if load.of_source {
            let id = (self.scheduler.next_request_id(), self.local_root);
            let players = &self.media_players;
            return Some(players.create_of_page(load, id, &self.scheduler));
        }
        // As an image's, a blob URL revoked before the element resolved it.
        let loader = origin.loader.map_or(0, |loader| loader.loader);
        if let Ok(parsed) = Url::parse(&load.url)
            && parsed.scheme() == "blob"
            && self.blob_urls.is_revoked(loader, &parsed)
        {
            return None;
        }
        let request_origin = request_origin?;
        let destination = if load.is_video {
            RequestDestination::Video
        } else {
            RequestDestination::Audio
        };
        let mut request = ResourceRequest::try_new(&load.url, destination).ok()?;
        request.initiator = Some(request_origin.to_owned());
        request.referrer = crate::loader::sanitize_referrer_for_request(
            origin.referrer.as_deref(),
            destination,
            Some(request_origin),
        );
        request.referrer_policy = origin.referrer_policy;
        request.upgrade_if_insecure = origin.upgrade_if_insecure;
        if let Some(cors) = load.cors {
            request.mode = RequestMode::Cors;
            request.credentials = crate::loader::script_credentials(cors);
        }
        request.stream_response = true;
        let request_id = self.scheduler.next_request_id();
        let request = super::media_player::MediaRequest {
            request,
            origin: origin.clone(),
            to_browser: self.to_browser.clone(),
            network_agent: Rc::clone(&self.network_agent),
            request_urls: self.request_urls.clone(),
        };
        let first = request.all_from(0);
        let id = (request_id, self.local_root);
        let player = self
            .media_players
            .create(load, id, request, &self.scheduler);
        self.send(request_id, load.document, first, origin);
        Some(player)
    }

    fn start_script_fetch(
        &mut self,
        _: FrameId,
        document: dom::NodeId,
        script: &dom::ScriptRequest,
        request_origin: Option<&str>,
        origin: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        let request_id = self.scheduler.next_request_id();
        // A blob URL revoked before (the browser hears of it only as the
        // loop turns): its network error, as the browser's would have
        // been, in a task of its own.
        let loader = origin.loader.map_or(0, |loader| loader.loader);
        if let Ok(parsed) = Url::parse(&script.url)
            && parsed.scheme() == "blob"
            && self.blob_urls.is_revoked(loader, &parsed)
        {
            self.request_urls
                .sent_by_sink(request_id, self.local_root, false, None);
            self.scheduler.post_request_failed(request_id, &script.url);
            return Some(request_id);
        }
        let request_origin = request_origin?;
        let destination = match script.module {
            Some(dom::ModuleType::Json) => RequestDestination::Json,
            Some(dom::ModuleType::Css) => RequestDestination::Style,
            Some(dom::ModuleType::JavaScript) | None => RequestDestination::Script,
        };
        let Ok(mut request) = ResourceRequest::try_new(&script.url, destination) else {
            self.request_urls
                .sent_by_sink(request_id, self.local_root, false, None);
            self.scheduler.post_request_failed(request_id, "");
            return Some(request_id);
        };
        request.initiator = Some(request_origin.to_owned());
        request.referrer = crate::loader::sanitize_referrer_for_request(
            origin.referrer.as_deref(),
            destination,
            Some(request_origin),
        );
        request.referrer_policy = origin.referrer_policy;
        request.upgrade_if_insecure = origin.upgrade_if_insecure;
        // A module's (and a `crossorigin` one's) by CORS, its credentials
        // mode the module map's or the attribute's.
        if let Some(cors) = script.cors {
            request.mode = RequestMode::Cors;
            request.credentials = crate::loader::script_credentials(cors);
        }
        self.send(request_id, document, request, origin);
        Some(request_id)
    }

    fn start_sheet_fetch(
        &mut self,
        _: FrameId,
        document: dom::NodeId,
        url: &str,
        cors: Option<dom::ScriptCors>,
        request_origin: Option<&str>,
        origin: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        let request_origin = request_origin?;
        let Ok(mut request) = ResourceRequest::try_new(url, RequestDestination::Style) else {
            return None;
        };
        request.initiator = Some(request_origin.to_owned());
        request.referrer = crate::loader::sanitize_referrer_for_request(
            origin.referrer.as_deref(),
            RequestDestination::Style,
            Some(request_origin),
        );
        request.referrer_policy = origin.referrer_policy;
        request.upgrade_if_insecure = origin.upgrade_if_insecure;
        // By CORS, which an origin that allows it makes origin-clean (and
        // one that doesn't, a network error).
        if let Some(cors) = cors {
            request.mode = RequestMode::Cors;
            request.credentials = crate::loader::script_credentials(cors);
        }
        let request_id = self.scheduler.next_request_id();
        self.send(request_id, document, request, origin);
        Some(request_id)
    }

    fn cache_disabled(&self) -> bool {
        self.network_agent.cache_disabled()
    }

    fn register_blob_url(&self, frame: FrameId, loader: u64, url: &str, data: &dom::BlobData) {
        self.blob_urls.register(url, frame, loader, data);
    }

    fn revoke_blob_url(&self, loader: u64, url: &str) {
        self.blob_urls.revoke(loader, url);
    }

    fn frame_gone(&self, frame: FrameId) {
        self.blob_urls.revoke_frame(frame);
    }
}

/// The renderer's request `request_id` cancelled: DevTools told, the
/// browser's load stopped; or, its document gone (`client_gone`), left to
/// the browser, which goes on with a keepalive request.
pub(super) fn cancel_request(
    to_browser: &BrowserSender,
    network_agent: &super::network_agent::NetworkAgent,
    request_urls: &crate::loader::RequestUrls,
    request_id: u64,
    client_gone: bool,
) {
    request_urls
        .timings
        .ended(request_id, &LoadEnd::stopped(None));
    request_urls.cancelled(request_id);
    network_agent.did_cancel(request_id);
    #[expect(
        clippy::let_underscore_must_use,
        reason = "legacy unhandled send result"
    )]
    let _ = to_browser.send(RendererHostMsg::CancelResource {
        request_id,
        worker: None,
        client_gone,
    });
}

/// What opens the frames' `localStorage` and tells the browser what script
/// changes in it (Blink's `StorageController` and its areas' pipes to the
/// browser's `StorageArea`s): bound once at the main-thread engine level; an
/// area opened is routed through the requesting `local_root` (`[Sync] GetAll`)
/// while changes go straight to the browser IO thread (`Put`, `Delete`,
/// `DeleteAll`).
pub(super) struct RendererStorageHost {
    pub(super) to_browser: BrowserSender,
    pub(super) scheduler: std::sync::Arc<crate::task_queue::MainThreadScheduler>,
}

impl dom_api::StorageHost for RendererStorageHost {
    fn open_storage_area(
        &self,
        local_root: LocalFrameToken,
        frame: LocalFrameToken,
        kind: dom::StorageKind,
    ) -> Option<dom_api::OpenedStorageArea> {
        let kind = match kind {
            dom::StorageKind::Local => protocol::renderer::StorageKind::Local,
            dom::StorageKind::Session => protocol::renderer::StorageKind::Session,
        };
        let reply = self
            .scheduler
            .sync_call_of(Some(local_root), |request_id| {
                self.to_browser
                    .bound(local_root)
                    .send(RendererHostMsg::OpenStorageArea {
                        frame,
                        kind,
                        request_id,
                    })
            })
            // Failed: none, HTML's `SecurityError`; asked again next time.
            .ok()?;
        match reply {
            protocol::renderer::RendererMsg::StorageAreaOpened { area, .. } => area,
            _ => None,
        }
    }

    fn storage_changed(&self, change: dom::StorageChange) {
        let mutation = match change.mutation {
            dom::StorageMutation::Set { key, value } => {
                let (Ok(key), Ok(value)) = (
                    protocol::BoundedStorageString::try_new(key),
                    protocol::BoundedStorageString::try_new(value),
                ) else {
                    return;
                };
                protocol::renderer::StorageChange::Set { key, value }
            }
            dom::StorageMutation::Remove { key } => {
                if protocol::renderer::storage_quota_for(&key, "")
                    > protocol::renderer::PER_STORAGE_AREA_QUOTA
                        .saturating_add(protocol::renderer::PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE)
                {
                    return;
                }
                let Ok(key) = protocol::BoundedStorageString::try_new(key) else {
                    return;
                };
                protocol::renderer::StorageChange::Remove { key }
            }
            dom::StorageMutation::Clear => protocol::renderer::StorageChange::Clear,
        };
        let url = protocol::BoundedUrl::try_new(change.url.as_str()).unwrap_or_else(|_| {
            // Oversized document URLs (> 2 MiB, e.g. huge hash) degrade to
            // `origin + "/"` (or `"about:blank"`) so browser-side origin
            // authorization still passes without dropping a conforming write.
            let degraded = url::Url::parse(&change.url)
                .ok()
                .filter(|parsed| parsed.origin().is_tuple())
                .map(|parsed| format!("{}/", parsed.origin().ascii_serialization()));
            degraded
                .and_then(|s| protocol::BoundedUrl::try_new(s).ok())
                .unwrap_or_else(|| protocol::BoundedUrl::try_new("about:blank").unwrap_or_default())
        });
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::ChangeStorage {
            area: change.area,
            change: mutation,
            source: change.source,
            url: protocol::Unverified::new(url),
        });
    }
}

/// What reads and writes the frames' cookies (Blink's `CookieJar` and the
/// frame's `RestrictedCookieManager`), through each document's loader: a
/// read is the answer the main thread waits for, every task left queued
/// (`[Sync] GetCookiesString`); a write is sent as the engine hands it
/// (`SetCookieFromString`). The engine gives the document's loader.
pub(super) struct RendererCookieHost {
    pub(super) to_browser: BrowserSender,
    pub(super) scheduler: std::sync::Arc<crate::task_queue::MainThreadScheduler>,
}

impl RendererCookieHost {
    /// Strips `#fragment` (which cookies never consult per RFC 6265 §5.1.4)
    /// before enforcing [`protocol::MAX_URL_BYTES`], so a document carrying an
    /// oversized `location.hash` can still read and write `document.cookie`.
    fn bounded_cookie_url(url: &str) -> Option<protocol::BoundedUrl> {
        let without_fragment = url.split('#').next().unwrap_or(url);
        protocol::BoundedUrl::try_new(without_fragment).ok()
    }
}

impl dom_api::CookieHost for RendererCookieHost {
    fn cookies(&self, loader: u64, url: &str) -> String {
        if loader == 0 {
            return String::new();
        }
        let Some(url) = Self::bounded_cookie_url(url) else {
            return String::new();
        };
        let reply = self.scheduler.sync_call(|request_id| {
            self.to_browser.send(RendererHostMsg::GetCookies {
                loader,
                url,
                request_id,
            })
        });
        // Failed: none, as for no cookie.
        match reply {
            Ok(protocol::renderer::RendererMsg::Cookies { cookies, .. }) => cookies,
            _ => String::new(),
        }
    }

    fn set_cookie(&self, loader: u64, url: &str, line: &str) {
        if loader == 0 {
            return;
        }
        let Some(url) = Self::bounded_cookie_url(url) else {
            return;
        };
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::SetCookie {
            loader,
            url,
            line: line.to_owned(),
        });
    }

    fn cookies_enabled(&self, loader: u64, url: &str) -> bool {
        if loader == 0 {
            return false;
        }
        let Some(url) = Self::bounded_cookie_url(url) else {
            return false;
        };
        let reply = self.scheduler.sync_call(|request_id| {
            self.to_browser.send(RendererHostMsg::CookiesEnabled {
                loader,
                url,
                request_id,
            })
        });
        // Failed: not enabled.
        matches!(
            reply,
            Ok(protocol::renderer::RendererMsg::CookiesEnabled { enabled: true, .. })
        )
    }
}

/// Whether `request` is of a blob URL revoked before the element or the
/// call resolved it (in its task, before the browser heard): a network
/// error, without asking.
fn fetch_of_revoked_blob(
    blob_urls: &crate::loader::BlobUrls,
    loader: u64,
    request: &dom::FetchRequest,
) -> bool {
    Url::parse(&request.url)
        .is_ok_and(|url| url.scheme() == "blob" && blob_urls.is_revoked(loader, &url))
}

/// What a subresource that failed is named by, in `DidFinishLoad`: where
/// its response came from (after redirects), or the URL asked for (`asked`)
/// if none came.
fn failed_url(result: &LoadResult, asked: Option<&str>) -> String {
    match result {
        Ok(response) => response.head.url.clone(),
        Err(error) => asked.map_or_else(|| error.detail.clone(), str::to_owned),
    }
}

/// Whether a `<link>`'s sheet that blocks `document`'s rendering is
/// loading (the DOM's, `Dom::sheets_block_render`).
fn sheets_block_render(dom: &Dom, document: &NodeRoot) -> bool {
    dom.sheets_block_render(dom.read(|cx| cx.node_id(document.get(cx.gc))))
}

/// Whether a `<link>`'s sheet that blocks `document`'s parser's scripts is
/// loading, though script may have taken its `<link>` away
/// (`Dom::sheets_pending_for_scripts`).
fn sheets_pending_for_scripts(dom: &Dom, document: &NodeRoot) -> bool {
    dom.sheets_pending_for_scripts(dom.read(|cx| cx.node_id(document.get(cx.gc))))
}

/// The DOM's name of a button.
/// The pointer the cursor `keyword` asks for (`auto` resolved already by
/// `dom_api`'s `select_cursor`; were it not, the arrow).
fn cursor_type(keyword: computed_style::CursorKeyword) -> CursorType {
    use computed_style::CursorKeyword as K;
    match keyword {
        K::Auto | K::Default => CursorType::Pointer,
        K::None => CursorType::None,
        K::ContextMenu => CursorType::ContextMenu,
        K::Help => CursorType::Help,
        K::Pointer => CursorType::Hand,
        K::Progress => CursorType::Progress,
        K::Wait => CursorType::Wait,
        K::Cell => CursorType::Cell,
        K::Crosshair => CursorType::Cross,
        K::Text => CursorType::IBeam,
        K::VerticalText => CursorType::VerticalText,
        K::Alias => CursorType::Alias,
        K::Copy => CursorType::Copy,
        K::Move | K::AllScroll => CursorType::Move,
        K::NoDrop => CursorType::NoDrop,
        K::NotAllowed => CursorType::NotAllowed,
        K::Grab => CursorType::Grab,
        K::Grabbing => CursorType::Grabbing,
        K::EResize => CursorType::EastResize,
        K::NResize => CursorType::NorthResize,
        K::NeResize => CursorType::NorthEastResize,
        K::NwResize => CursorType::NorthWestResize,
        K::SResize => CursorType::SouthResize,
        K::SeResize => CursorType::SouthEastResize,
        K::SwResize => CursorType::SouthWestResize,
        K::WResize => CursorType::WestResize,
        K::EwResize => CursorType::EastWestResize,
        K::NsResize => CursorType::NorthSouthResize,
        K::NeswResize => CursorType::NorthEastSouthWestResize,
        K::NwseResize => CursorType::NorthWestSouthEastResize,
        K::ColResize => CursorType::ColumnResize,
        K::RowResize => CursorType::RowResize,
        K::ZoomIn => CursorType::ZoomIn,
        K::ZoomOut => CursorType::ZoomOut,
    }
}

fn dom_button(button: MouseButton) -> dom_api::MouseButton {
    match button {
        MouseButton::Left => dom_api::MouseButton::Primary,
        MouseButton::Middle => dom_api::MouseButton::Auxiliary,
        MouseButton::Right => dom_api::MouseButton::Secondary,
    }
}

/// The modifier keys held, as the DOM's bits.
fn dom_modifiers(modifiers: Modifiers) -> u16 {
    [
        (modifiers.ctrl, dom::modifiers::CTRL),
        (modifiers.shift, dom::modifiers::SHIFT),
        (modifiers.alt, dom::modifiers::ALT),
        (modifiers.meta, dom::modifiers::META),
    ]
    .into_iter()
    .filter(|&(held, _)| held)
    .fold(0, |bits, (_, bit)| bits | bit)
}

/// The DOM's run of the update intersection observations steps, after
/// the frame's lifecycle (Blink's `IntersectionObserverController::
/// ComputeIntersections`): each observation of the observers of the
/// windows of the frame tree's `documents` (the rendering update's, in tree
/// order: `ScriptEngine::documents_in_tree_order`; but those in `blocked`,
/// whose rendering is blocked) computed (`paint::intersections`,
/// in the top-level frame's viewport) unless its observer's `delay` holds
/// it back, the results handed to `dom_api::update_intersections` by
/// window.
/// Nothing is done again while the frame's pre-paint, the observations,
/// the implicit root (`implicit`) and (for one that tracks visibility) the
/// paint are what they were last time (`computed`). In how many milliseconds the first held back is
/// due. The entries' task is the DOM's to queue (`Cx::queue_intersection_entry`).
/// What [`compute_intersections`] last computed from: the pre-paint, the
/// observations, the paint (if a visibility is tracked) and the implicit
/// root.
pub(super) type IntersectionsComputed = (u64, u64, Option<paint::PaintId>, paint::ImplicitRoot);

fn compute_intersections(
    dom: &mut Dom,
    frame: &mut Frame,
    documents: &[gfx::NodeId],
    blocked: &[NodeRoot],
    implicit: paint::ImplicitRoot,
    computed: &mut Option<IntersectionsComputed>,
) -> Option<f64> {
    let view = &frame.view;
    let document = view.document().clone();
    dom.mutate(|cx| {
        let top = document.get(cx.gc);
        cx.window_of(top)?;
        let tracked = computed.is_some_and(|(.., paint, _)| paint.is_some());
        let state = (
            view.pre_paints(),
            cx.intersection_version(),
            view.last_paint().filter(|_| tracked),
            implicit,
        );
        if *computed == Some(state) {
            return None;
        }
        // Each document of the frame tree in tree order, but those whose
        // rendering is blocked, with its window and its now.
        let blocked: Vec<gfx::NodeId> = blocked
            .iter()
            .map(|document| cx.node_id(document.get(cx.gc)))
            .collect();
        let documents: Vec<_> = documents
            .iter()
            .filter_map(|&document| cx.node_by_id(document))
            .filter(|document| !blocked.contains(&cx.node_id(*document)))
            .filter_map(|document| {
                let window = cx.window_of(document)?;
                Some((document, window, cx.now_since(Some(window))))
            })
            .collect();
        let shown: Vec<gfx::NodeId> = documents
            .iter()
            .map(|&(document, ..)| cx.node_id(document))
            .collect();
        let mut tracking = false;
        let mut due: Option<f64> = None;
        // By its window's index in `documents`.
        let mut observations = Vec::new();
        for (index, &(_, window, now)) in documents.iter().enumerate() {
            for observer in cx.window_intersection_observers(window) {
                let root = match cx.intersection_observer_root(observer) {
                    dom::IntersectionObserverRoot::Implicit => paint::IntersectionRoot::Implicit,
                    dom::IntersectionObserverRoot::Node(node)
                        if cx.kind(node) == dom::NodeKind::Document =>
                    {
                        paint::IntersectionRoot::Document(cx.node_id(node))
                    }
                    dom::IntersectionObserverRoot::Node(node) => {
                        paint::IntersectionRoot::Element(cx.node_id(node))
                    }
                    dom::IntersectionObserverRoot::Gone => continue,
                };
                let options = cx.intersection_observer_options(observer);
                tracking |= options.track_visibility;
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "milliseconds on the window's timeline, a double as Blink's"
                )]
                let delay = options.delay_micros as f64 / 1000.0;
                for observation in cx.intersection_observations(observer) {
                    if let Some(last) = observation.last_run
                        && now < last + delay
                    {
                        let wait = last + delay - now;
                        due = Some(due.map_or(wait, |due: f64| due.min(wait)));
                        continue;
                    }
                    // With the implicit root, one in a document no frame
                    // shows waits until it is in one (Chrome gives no entry
                    // then).
                    if matches!(root, paint::IntersectionRoot::Implicit)
                        && !shown.contains(&cx.node_id(cx.document_of(observation.target)))
                    {
                        continue;
                    }
                    // The top-level viewport's rect and margin aren't given
                    // to a target that isn't same origin-domain (Intersection
                    // Observer's `rootBounds` null, the margin not applied).
                    // The top-level document is another renderer's when
                    // this tree is embedded by one: another site's.
                    let other = matches!(root, paint::IntersectionRoot::Implicit)
                        && (implicit != paint::ImplicitRoot::Viewport
                            || !dom_api::same_origin_domain(
                                cx,
                                cx.document_of(observation.target),
                                top,
                            ));
                    observations.push((index, observer, observation.target, root, options, other));
                }
            }
        }
        *computed = due.is_none().then(|| {
            (
                state.0,
                state.1,
                view.last_paint().filter(|_| tracking),
                implicit,
            )
        });
        if observations.is_empty() {
            return due;
        }
        for &(index, observer, target, ..) in &observations {
            cx.set_intersection_observation_run(observer, target, documents[index].2);
        }
        let requests: Vec<paint::IntersectionRequest> = observations
            .iter()
            .map(
                |&(_, _, target, root, options, other)| paint::IntersectionRequest {
                    target: cx.node_id(target),
                    root,
                    root_margin: (!other).then_some(options.root_margin),
                    scroll_margin: options.scroll_margin,
                    visibility: options.track_visibility,
                },
            )
            .collect();
        // In the flat tree: a shadow root's host is around it (Blink's hit
        // test stops at a target, what is in it is the target); and through
        // the frames: a child frame's document is in its iframe.
        let contains = |target: gfx::NodeId, node: gfx::NodeId| {
            let mut at = cx.node_by_id(node);
            while let Some(n) = at {
                if cx.node_id(n) == target {
                    return true;
                }
                at = cx
                    .parent(n)
                    .or_else(|| cx.shadow_host(n))
                    .or_else(|| cx.frame_owner(n));
            }
            false
        };
        let geometry = view.intersections(cx.node_id(top), implicit, &requests, &contains);
        let mut by_window: Vec<Vec<dom_api::ComputedIntersection<'_>>> =
            documents.iter().map(|_| Vec::new()).collect();
        for (&(index, observer, target, .., other), geometry) in observations.iter().zip(geometry) {
            by_window[index].push(dom_api::ComputedIntersection {
                observer,
                target,
                target_rect: geometry.target,
                intersection_rect: geometry.intersection,
                // A target with no rect has a zero root rect too, as in
                // Chrome (WPT's `display-none.html`).
                root_bounds: match (other, geometry.target) {
                    (true, _) => None,
                    (false, None) => Some(gfx::RectF::default()),
                    (false, Some(_)) => Some(geometry.root.unwrap_or_default()),
                },
                is_visible: geometry.visible,
            });
        }
        // The DOM queues the task that delivers what they bring.
        for ((_, window, now), results) in documents.iter().zip(&by_window) {
            if !results.is_empty() {
                dom_api::update_intersections(&dom_api::ApiCx::new(cx), *window, results, *now);
            }
        }
        due
    })
}

/// Bounds a renderer-committed `javascript:` URL to `protocol::MAX_URL_BYTES`
/// while preserving the `javascript:` scheme required by the browser's
/// `RENDERER_COMMIT` check.
fn bounded_javascript_commit_url(reported: String) -> protocol::BoundedUrl {
    protocol::BoundedUrl::try_new(reported).unwrap_or_else(|_| {
        protocol::BoundedUrl::try_new("javascript:")
            .expect("literal javascript: URL fits BoundedUrl")
    })
}

/// Bounds a `DidOpenDocumentInputStream` opener URL to `protocol::MAX_URL_BYTES`,
/// downgrading oversized HTTP(S) tuple origins to `origin + "/"` so the browser
/// keeps the document on the same tuple origin.
fn bounded_opened_document_url(raw: &str) -> Option<protocol::BoundedUrl> {
    protocol::BoundedUrl::try_new(raw).ok().or_else(|| {
        let parsed = Url::parse(raw).ok()?;
        match parsed.origin() {
            ref origin @ url::Origin::Tuple(ref scheme, _, _)
                if matches!(scheme.as_str(), "http" | "https") =>
            {
                protocol::BoundedUrl::try_new(format!("{}/", origin.ascii_serialization())).ok()
            }
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use dom_api::{CookieHost, StorageHost};
    use protocol::renderer::{RendererMsg, Routed};
    use protocol::request::RequestFailure;

    use super::*;

    /// A browser that answers each call the renderer sends it with
    /// `answer`: what the renderer's hosts give its pages then.
    fn browser_answering(
        answer: impl Fn(&RendererHostMsg) -> RendererMsg + Send + 'static,
    ) -> (
        BrowserSender,
        std::sync::Arc<crate::task_queue::MainThreadScheduler>,
    ) {
        let (to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser, asked) = crossbeam_channel::unbounded::<Routed<RendererHostMsg>>();
        std::thread::spawn(move || {
            for Routed { local_root, msg } in asked {
                if to_renderer.send(local_root, answer(&msg)).is_err() {
                    return;
                }
            }
        });
        (BrowserSender::from(to_browser), renderer.scheduler.clone())
    }

    /// Fails the call `msg` for `reason`, in its answer's place.
    fn failed(msg: &RendererHostMsg, reason: RequestFailure) -> RendererMsg {
        RendererMsg::RequestFailed {
            id: msg.sync_request_id().expect("a sync call"),
            worker: None,
            reason,
        }
    }

    /// A cookie read that fails is no cookie, and cookies not enabled.
    #[test]
    fn a_cookie_call_that_fails_is_no_cookie() {
        for reason in [RequestFailure::Dropped, RequestFailure::ReplyRefused] {
            let (to_browser, scheduler) = browser_answering(move |msg| failed(msg, reason));
            let host = RendererCookieHost {
                to_browser,
                scheduler,
            };
            assert_eq!(host.cookies(1, "https://a.example/"), "");
            assert!(!host.cookies_enabled(1, "https://a.example/"));
        }
        // What the browser answers otherwise is given.
        let (to_browser, scheduler) = browser_answering(|msg| match msg {
            RendererHostMsg::GetCookies { request_id, .. } => RendererMsg::Cookies {
                request_id: *request_id,
                cookies: "a=b".to_owned(),
            },
            RendererHostMsg::CookiesEnabled { request_id, .. } => RendererMsg::CookiesEnabled {
                request_id: *request_id,
                enabled: true,
            },
            other => panic!("{other:?}"),
        });
        let host = RendererCookieHost {
            to_browser,
            scheduler,
        };
        assert_eq!(host.cookies(1, "https://a.example/"), "a=b");
        assert!(host.cookies_enabled(1, "https://a.example/"));
    }

    /// A storage area that fails to open is none (HTML's `SecurityError`).
    #[test]
    fn a_storage_area_that_fails_to_open_is_none() {
        let root = LocalFrameToken([1; 16]);
        let (to_browser, scheduler) =
            browser_answering(|msg| failed(msg, RequestFailure::ReplyRefused));
        let host = RendererStorageHost {
            to_browser,
            scheduler,
        };
        assert!(
            host.open_storage_area(root, root, dom::StorageKind::Local)
                .is_none()
        );
        let (to_browser, scheduler) = browser_answering(|msg| match msg {
            RendererHostMsg::OpenStorageArea { request_id, .. } => RendererMsg::StorageAreaOpened {
                request_id: *request_id,
                area: Some(protocol::renderer::OpenedStorageArea {
                    area: 3,
                    items: None,
                }),
            },
            other => panic!("{other:?}"),
        });
        let host = RendererStorageHost {
            to_browser,
            scheduler,
        };
        assert_eq!(
            host.open_storage_area(root, root, dom::StorageKind::Session)
                .map(|opened| opened.area),
            Some(3)
        );
    }

    /// A synchronous XHR whose call fails is a network error, XHR's
    /// `NetworkError`; the browser told to let go of its load, unless the
    /// request wasn't sent.
    #[test]
    fn a_sync_xhr_whose_call_fails_is_a_network_error() {
        use dom_api::LoadSink;

        let (cancelled, cancels) = crossbeam_channel::unbounded();
        let (to_browser, scheduler) = browser_answering(move |msg| match msg {
            RendererHostMsg::CancelSyncResource { request_id } => {
                cancelled.send(*request_id).unwrap();
                // Not a call: whatever it gets is no one's.
                RendererMsg::WasShown
            }
            msg => failed(msg, RequestFailure::ReplyRefused),
        });
        let log_agent = Rc::new(super::super::log_agent::LogAgent::new(to_browser.clone()));
        let mut sink = RendererLoadSink {
            local_root: LocalFrameToken([1; 16]),
            to_browser: to_browser.clone(),
            scheduler,
            request_urls: crate::loader::RequestUrls::default(),
            blob_urls: crate::loader::BlobUrls::new(to_browser.clone()),
            network_agent: Rc::new(super::super::network_agent::NetworkAgent::new(
                to_browser, 1, log_agent,
            )),
            xhr_streams: XhrStreams::default(),
            media_players: super::super::media_player::MediaPlayers::default(),
        };
        let request = dom::FetchRequest {
            id: 1,
            document: Some(dom::NodeId::from_raw(1)),
            url: "https://a.example/".to_owned(),
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            mode: dom::RequestMode::default(),
            credentials: dom::RequestCredentials::default(),
            redirect: dom::RequestRedirect::default(),
            cache: dom::RequestCache::default(),
            initiator: "https://a.example".to_owned(),
            referrer: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            keepalive: false,
            use_cors_preflight: false,
            upgrade_if_insecure: false,
            is_xhr: true,
            is_beacon: false,
            integrity: String::new(),
        };
        let origin = dom_api::FetchOrigin {
            loader: Some(dom::DocumentLoader {
                loader: 1,
                navigation: None,
            }),
            ..dom_api::FetchOrigin::default()
        };
        let answer = sink.fetch_sync(FrameId(0), &request, &origin);
        assert!(matches!(
            answer.outcome,
            dom_api::SyncXhrOutcome::NetworkError
        ));
        assert!(
            cancels
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_ok()
        );
    }

    /// `RendererLoadSink::start_fetch` records `resource.stream_response` in
    /// `RequestUrls` so a failed or CSP-refused SRI `fetch()` delivers a
    /// non-streaming `ResourceResponse` rather than `ResourceComplete`.
    #[test]
    fn start_fetch_records_non_streaming_for_sri_in_request_urls() {
        use dom_api::LoadSink;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser_tx, browser_rx) = crossbeam_channel::unbounded();
        let to_browser = BrowserSender::from(to_browser_tx);
        let log_agent = Rc::new(super::super::log_agent::LogAgent::new(to_browser.clone()));
        let request_urls = crate::loader::RequestUrls::default();
        let mut sink = RendererLoadSink {
            local_root: LocalFrameToken([1; 16]),
            to_browser: to_browser.clone(),
            scheduler: renderer.scheduler.clone(),
            request_urls: request_urls.clone(),
            blob_urls: crate::loader::BlobUrls::new(to_browser.clone()),
            network_agent: Rc::new(super::super::network_agent::NetworkAgent::new(
                to_browser, 1, log_agent,
            )),
            xhr_streams: XhrStreams::default(),
            media_players: super::super::media_player::MediaPlayers::default(),
        };
        let origin = dom_api::FetchOrigin {
            loader: Some(dom::DocumentLoader {
                loader: 1,
                navigation: None,
            }),
            ..dom_api::FetchOrigin::default()
        };
        let mut req = dom::FetchRequest {
            id: 1,
            document: Some(dom::NodeId::from_raw(1)),
            url: "https://a.example/data".to_owned(),
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            mode: dom::RequestMode::Cors,
            credentials: dom::RequestCredentials::SameOrigin,
            redirect: dom::RequestRedirect::Follow,
            cache: dom::RequestCache::Default,
            initiator: "https://a.example".to_owned(),
            referrer: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            keepalive: false,
            use_cors_preflight: false,
            is_xhr: false,
            is_beacon: false,
            integrity: String::new(),
            upgrade_if_insecure: false,
        };
        let plain_id = sink.start_fetch(FrameId(0), &req, &origin).expect("plain");
        req.id = 2;
        req.integrity = "sha256-KHIDZcXnR2oBHk9DrAA+5fFiR6JjudYjqoXtMR1zvzk=".to_owned();
        let sri_id = sink.start_fetch(FrameId(0), &req, &origin).expect("sri");

        assert!(matches!(
            request_urls.failure(plain_id),
            Some(RendererMsg::ResourceComplete { .. })
        ));
        assert!(matches!(
            request_urls.failure(sri_id),
            Some(RendererMsg::ResourceResponse { .. })
        ));
        assert_eq!(browser_rx.try_iter().count(), 2);
    }

    /// A media element's file is asked for as an image is, but that its head
    /// comes before its body.
    #[test]
    fn a_media_elements_file_is_asked_for() {
        use dom_api::LoadSink;

        let (_to_renderer, _compositor, renderer) = crate::task_queue::channel();
        let (to_browser_tx, browser_rx) = crossbeam_channel::unbounded();
        let to_browser = BrowserSender::from(to_browser_tx);
        let log_agent = Rc::new(super::super::log_agent::LogAgent::new(to_browser.clone()));
        let request_urls = crate::loader::RequestUrls::default();
        let blob_urls = crate::loader::BlobUrls::new(to_browser.clone());
        let media_players = super::super::media_player::MediaPlayers::default();
        let mut sink = RendererLoadSink {
            local_root: LocalFrameToken([1; 16]),
            to_browser: to_browser.clone(),
            scheduler: renderer.scheduler.clone(),
            request_urls: request_urls.clone(),
            blob_urls: blob_urls.clone(),
            network_agent: Rc::new(super::super::network_agent::NetworkAgent::new(
                to_browser, 1, log_agent,
            )),
            xhr_streams: XhrStreams::default(),
            media_players: media_players.clone(),
        };
        let mut origin = dom_api::FetchOrigin {
            loader: Some(dom::DocumentLoader {
                loader: 7,
                navigation: None,
            }),
            referrer: Some("https://a.example/page".to_owned()),
            referrer_policy: protocol::network::ReferrerPolicy::Origin,
            upgrade_if_insecure: true,
            ..dom_api::FetchOrigin::default()
        };
        let node = dom::NodeId::from_raw(1);
        let mut load = dom::MediaLoad {
            element: node,
            player: 1,
            document: node,
            url: "https://b.example/a.mp3".to_owned(),
            cors: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            upgrade_if_insecure: false,
            preload: dom::MediaPreload::Metadata,
            is_video: false,
            of_source: false,
        };
        let from = Some("https://a.example");
        for (is_video, cors, mode, credentials) in [
            (false, None, RequestMode::NoCors, CredentialsMode::Include),
            (
                true,
                Some(dom::ScriptCors::Anonymous),
                RequestMode::Cors,
                CredentialsMode::SameOrigin,
            ),
            (
                false,
                Some(dom::ScriptCors::UseCredentials),
                RequestMode::Cors,
                CredentialsMode::Include,
            ),
        ] {
            load.cors = cors;
            load.is_video = is_video;
            let player = sink.create_media_player(FrameId(0), &load, from, &origin);
            let sent = browser_rx.try_recv().unwrap().msg;
            let RendererHostMsg::FetchResource {
                request_id,
                loader: 7,
                request,
                ..
            } = sent
            else {
                panic!("{sent:?}");
            };
            assert_eq!(request.url.as_str(), "https://b.example/a.mp3");
            let (destination, kind) = if is_video {
                (
                    RequestDestination::Video,
                    site::mixed_content::ResourceKind::Video,
                )
            } else {
                (
                    RequestDestination::Audio,
                    site::mixed_content::ResourceKind::Audio,
                )
            };
            assert_eq!(request.destination, destination);
            assert_eq!((request.mode, request.credentials), (mode, credentials));
            assert_eq!(request.initiator.as_deref(), from);
            let referrer = request.referrer.as_ref().unwrap();
            referrer.verify_ref(|url| assert_eq!(url.as_str(), "https://a.example/page"));
            assert_eq!(
                request.referrer_policy,
                protocol::network::ReferrerPolicy::Origin
            );
            assert!(request.upgrade_if_insecure && request.stream_response);
            assert!(matches!(
                request_urls.failure(request_id),
                Some(RendererMsg::ResourceComplete { .. })
            ));
            let its_player = media_players.of(request_id).unwrap();
            assert_eq!(its_player.resource_kind(), kind);
            drop((player, its_player));
            assert!(media_players.of(request_id).is_none());
            assert!(matches!(
                browser_rx.try_recv().unwrap().msg,
                RendererHostMsg::CancelResource { .. }
            ));
        }

        // It can't be asked for, which is found out in a task.
        while renderer.scheduler.try_next(TaskQueues::ALL).is_some() {}
        let loader = origin.loader.take();
        let player = sink.create_media_player(FrameId(0), &load, from, &origin);
        assert!(player.is_some() && browser_rx.try_recv().is_err());
        let Some(crate::task_queue::MainThreadTask::Browser { msg, .. }) =
            renderer.scheduler.try_next(TaskQueues::ALL)
        else {
            panic!("it is left waiting");
        };
        let RendererMsg::ResourceResponse {
            request_id,
            result: Err(_),
            ..
        } = *msg
        else {
            panic!("{msg:?}");
        };
        assert!(media_players.of(request_id).is_some());
        drop(player);
        browser_rx.try_iter().for_each(drop);
        origin.loader = loader;

        // What its page gives it isn't asked for.
        load.of_source = true;
        let player = sink.create_media_player(FrameId(0), &load, None, &origin);
        assert!(player.is_some_and(|player| player.source().is_some()));
        assert!(browser_rx.try_recv().is_err());
        load.of_source = false;

        // From nowhere; and a blob that has just been revoked.
        origin.upgrade_if_insecure = false;
        assert!(
            sink.create_media_player(FrameId(0), &load, None, &origin)
                .is_none()
        );
        load.url = "blob:https://a.example/1".to_owned();
        let blob = dom::BlobData::from_shared(std::sync::Arc::from(&b"RIFF"[..]), String::new());
        blob_urls.register(&load.url, FrameId(0), 7, &blob);
        assert!(
            sink.create_media_player(FrameId(0), &load, from, &origin)
                .is_some()
        );
        blob_urls.revoke(7, &load.url);
        browser_rx.try_iter().for_each(drop);
        assert!(
            sink.create_media_player(FrameId(0), &load, from, &origin)
                .is_none()
        );
        assert!(browser_rx.try_recv().is_err(), "nothing is asked for");
    }

    /// A font call that fails is a font the system doesn't have.
    #[test]
    fn a_font_call_that_fails_is_no_font() {
        use text::FontDataService;

        let (to_browser, scheduler) = browser_answering(|msg| failed(msg, RequestFailure::Dropped));
        let mut fonts = crate::font_data::BrowserFontDataService {
            to_browser,
            scheduler,
        };
        assert!(fonts.family(0).is_none());
        assert!(fonts.fallback(*b"Latn", None).is_empty());
        assert!(fonts.files(&[0]).iter().all(Option::is_none));
        assert!(fonts.unique_name("Ahem").is_none());
    }

    /// `RendererCookieHost` strips `#fragment` before enforcing
    /// `protocol::MAX_URL_BYTES`, so a page carrying an oversized
    /// `location.hash` still reads and writes cookies while an oversized
    /// non-fragment URL fails locally without sending sync IPC.
    #[test]
    fn cookie_url_strips_fragment_before_enforcing_max_url_bytes() {
        let with_huge_hash = format!(
            "https://a.example/path?q=1#{}",
            "a".repeat(protocol::MAX_URL_BYTES + 1024)
        );
        assert_eq!(
            RendererCookieHost::bounded_cookie_url(&with_huge_hash).as_deref(),
            Some("https://a.example/path?q=1")
        );

        let prefix = "https://a.example/";
        let exact_path = format!(
            "{prefix}{}",
            "a".repeat(protocol::MAX_URL_BYTES - prefix.len())
        );
        assert_eq!(
            RendererCookieHost::bounded_cookie_url(&exact_path)
                .as_deref()
                .map(str::len),
            Some(protocol::MAX_URL_BYTES)
        );

        let over_path = format!(
            "{prefix}{}",
            "a".repeat(protocol::MAX_URL_BYTES - prefix.len() + 1)
        );
        assert!(RendererCookieHost::bounded_cookie_url(&over_path).is_none());
    }

    #[test]
    fn bounded_javascript_commit_url_preserves_scheme_when_oversized() {
        let short = "javascript:'ok'".to_string();
        assert_eq!(
            bounded_javascript_commit_url(short).as_str(),
            "javascript:'ok'"
        );

        let oversized = format!("javascript:'{}'", "a".repeat(protocol::MAX_URL_BYTES));
        assert_eq!(
            bounded_javascript_commit_url(oversized).as_str(),
            "javascript:"
        );
    }

    #[test]
    fn bounded_opened_document_url_downgrades_oversized_http_to_origin_slash() {
        let short = "https://a.example/path?q=1";
        assert_eq!(
            bounded_opened_document_url(short).as_deref(),
            Some("https://a.example/path?q=1")
        );

        let oversized_https = format!(
            "https://a.example:8443/{}",
            "x".repeat(protocol::MAX_URL_BYTES)
        );
        assert_eq!(
            bounded_opened_document_url(&oversized_https).as_deref(),
            Some("https://a.example:8443/")
        );

        let oversized_data = format!("data:text/html,{}", "x".repeat(protocol::MAX_URL_BYTES));
        assert!(bounded_opened_document_url(&oversized_data).is_none());
    }
}

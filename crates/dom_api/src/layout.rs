//! What a member reaches its document's frame's layout by (Blink's
//! `Document::UpdateStyleAndLayout` and the `LocalFrameView` it finds):
//! the host's (the renderer's), which the engine holds and lends each
//! operation (`ApiCx::with_layout`). CSSOM View's members bring style and
//! layout up to date through it, then read what layout gave (an element's
//! box, its fragments' rects, the viewport, what is at a point).

use std::any::Any;
use std::cell::Cell;
use std::sync::Arc;

use computed_style::ComputedStyle;
use dom::{Cx, NodeId, NodeRef, NodeRoot};
use gfx::{ElementBox, Path, PointF, RectF, SizeF, SvgGeometry, SvgTextChar, Viewport};

use crate::FrameId;

/// What a hit test found at a point (`FrameLayout::hit_test`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hit {
    /// The topmost element there; none outside every box.
    pub element: Option<NodeId>,
    /// The text node, if a run of the element's text was hit (`element`
    /// is the element whose style it has, its parent in the flat tree).
    pub text: Option<NodeId>,
    /// Whether the hit landed on `element`'s `::backdrop` pseudo-element box.
    pub hit_backdrop: bool,
}

/// Closest selectable DOM boundary point resolved by layout for a page pointer
/// hit ([`FrameLayout::page_position_for_point`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageCaretHit {
    /// UTF-16 code-unit `offset` within `#text` node `node`.
    Text {
        node: NodeId,
        offset: u32,
        affinity: gfx::CaretAffinity,
    },
    /// Before (`after == false`) or after (`after == true`) an atomic leaf
    /// element (`<img>`, `<br>`, replaced/form element).
    ElementEdge { node: NodeId, after: bool },
    /// Start (`offset = 0`) of an empty selectable container.
    EmptyContainer { node: NodeId },
}

/// Result of [`FrameLayout::page_position_for_point`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PagePositionHit {
    /// Closest selectable caret position, if any exists.
    pub caret: Option<PageCaretHit>,
    /// Topmost element directly under the pointer before clamping/fallback.
    pub hit_element: Option<NodeId>,
    /// Whether the directly hit element (or text run's element) has effective
    /// `user-select: none` (excluding editable elements whose used value is
    /// `contain`).
    pub hit_user_select_none: bool,
}

/// Vertical caret navigation step in a multi-line text control
/// ([`FrameLayout::text_control_move_vertical`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalStep {
    /// Move by a fixed number of visual lines (negative = up, positive = down).
    Lines(i32),
    /// Move up (`-1`) or down (`+1`) by one page of the control's visible height.
    Pages(i32),
}

/// One visual cluster span inside a rendered text run on a visual line, with
/// DOM UTF-16 `[start, end)` offsets and viewport X `[x_left, x_right]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisualTextCluster {
    pub start: u32,
    pub end: u32,
    pub x_left: f32,
    pub x_right: f32,
}

/// One laid-out visual item on a line, ordered left-to-right in viewport X.
#[derive(Debug, Clone, PartialEq)]
pub enum VisualLineItem {
    Text {
        node: NodeId,
        is_rtl: bool,
        clusters: Vec<VisualTextCluster>,
    },
    Atomic {
        node: NodeId,
        x_left: f32,
        x_right: f32,
    },
}

/// Explicit forced or soft line break ending a [`VisualLine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualLineEnd {
    None,
    SoftWrap,
    Break(NodeId),
    Newline { node: NodeId, offset: u32 },
}

/// One laid-out visual line in viewport CSS px for cross-node caret navigation
/// and `Selection.modify()`.
#[derive(Debug, Clone, PartialEq)]
pub struct VisualLine {
    pub block: Option<NodeId>,
    pub block_rtl: bool,
    pub rect: RectF,
    pub items: Vec<VisualLineItem>,
    pub end: VisualLineEnd,
    pub empty_block: Option<NodeId>,
    pub starts_block: bool,
}

/// Renderer-side face status delta reported back into `dom::FontFace` and
/// `dom::FontFaceSetData`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontFaceStatusChange {
    pub document: NodeId,
    pub runtime_id: u64,
    pub status: dom::FontFaceLoadStatus,
    pub rejection: Option<dom::FontFaceErrorKind>,
}

/// Batched font-loading updates emitted by the renderer's `WebFontStore` for
/// documents whose CSS Font Loading API state is active.
#[derive(Debug, Default)]
pub struct FontLoadingUpdates {
    pub rules_synced: Vec<(NodeId, Vec<dom::CssConnectedFaceInput>)>,
    pub status_changes: Vec<FontFaceStatusChange>,
}

impl FontLoadingUpdates {
    pub fn is_empty(&self) -> bool {
        self.rules_synced.is_empty() && self.status_changes.is_empty()
    }
}

/// Resolved CSS `font` shorthand query passed to
/// [`FontLoadingHost::match_attached_faces`].
pub struct FontMatchQuery<'a> {
    pub families: &'a [&'a str],
    pub weight: f32,
    pub style: computed_style::FontStyle,
    pub stretch: computed_style::FontStretch,
    pub text: &'a str,
}

/// Narrow bridge between `dom_api` and the renderer's `WebFontStore` (Blink's
/// `FontSelector` abstraction, reusable by workers).
///
/// Methods intentionally omit default empty bodies so real implementations fail
/// to compile if any hook is left unwired.
pub trait FontLoadingHost {
    /// Whether `document`'s CSS-connected `@font-face` entries changed since
    /// the last [`Self::sync_css_connected`] call.
    fn has_css_rules_update(&self, document: NodeId) -> bool;

    /// Marks `document` active for font-loading API deltas and returns its
    /// ordered CSS-connected `@font-face` rules and runtime statuses.
    fn sync_css_connected(&mut self, document: NodeId) -> Vec<dom::CssConnectedFaceInput>;

    /// Registers a valid script-created `FontFace` as detached until
    /// [`Self::attach_script_face`]. When `binary` is `Some`, schedules
    /// off-thread decoding outside the URL resource cache.
    fn register_script_face(
        &mut self,
        document: NodeId,
        rule: css::FontFaceRule,
        binary: Option<Vec<u8>>,
    ) -> u64;

    /// Appends `(owner_document, runtime_id)` to `document`'s active snapshot
    /// after its CSS-connected faces and schedules repaint if changed.
    fn attach_script_face(&mut self, document: NodeId, owner_document: NodeId, runtime_id: u64);

    /// Removes `runtime_id` from `document`'s active snapshot while keeping its
    /// runtime entry available if re-added later.
    fn detach_script_face(&mut self, document: NodeId, runtime_id: u64);

    /// Removes all script-added entries from `document`'s active snapshot.
    fn clear_script_faces(&mut self, document: NodeId);

    /// Updates descriptor metadata for `runtime_id` on `document` in place,
    /// keeping JS identity and any already-loaded font bytes intact.
    fn update_face_descriptors(
        &mut self,
        document: NodeId,
        runtime_id: u64,
        rule: Arc<css::FontFaceRule>,
    );

    /// Begins loading `runtime_id` on `document` if currently unloaded and
    /// returns its immediate status after checking `local()` and the cache.
    fn load_face(
        &mut self,
        cx: &Cx<'_, '_>,
        document: NodeId,
        runtime_id: u64,
    ) -> (dom::FontFaceLoadStatus, Option<dom::FontFaceErrorKind>);

    /// Returns ordered, deduplicated `runtime_id`s matching `query` among
    /// `document`'s attached faces using CSS Fonts 4 § 5.2 ranking.
    fn match_attached_faces(&self, document: NodeId, query: FontMatchQuery<'_>) -> Vec<u64>;

    /// Drains queued transitions into `Loading` for `document` so reading
    /// `document.fonts.ready` immediately after flushing layout observes newly
    /// activated CSS-connected or script-added faces (leaving settled entries
    /// queued so the script engine flushes cached `loaded` promise resolvers).
    fn take_loading_status_changes(&mut self, document: NodeId) -> Vec<FontFaceStatusChange>;
}

/// A frame tree's layout as its documents' members ask it: the host's.
pub trait FrameLayout: Any {
    /// Whether one of its frames shows `document`: the frame the queries
    /// that follow are of (a node's box, the viewport, what is at a
    /// point), until the next call.
    fn shows(&mut self, document: NodeId) -> bool;

    /// Style and layout of the whole frame tree brought up to date, in the
    /// member's operation (for queries that traverse child frames, such as hit
    /// testing and cross-frame coordinate mapping).
    fn update_style_and_layout(&mut self, cx: &Cx<'_, '_>);

    /// Style and layout brought up to date along the ancestor chain from the
    /// local root to the selected document's frame only (Blink's
    /// `Document::UpdateStyleAndLayoutTreeForNode`): skips unrelated sibling
    /// and descendant iframes.
    fn update_style_and_layout_for_selected(&mut self, cx: &Cx<'_, '_>) {
        self.update_style_and_layout(cx);
    }

    /// Style of the document brought up to date, nothing laid out (Blink's
    /// `Document::UpdateStyleAndLayoutTreeForElement`): what
    /// `getComputedStyle` reads of what layout doesn't decide.
    fn update_style(&mut self, cx: &Cx<'_, '_>) {
        self.update_style_and_layout(cx);
    }

    /// Style brought up to date for `node` (Blink's
    /// `Document::UpdateStyleAndLayoutTreeForElement`): stays style-only when
    /// no size query container affects `node`, and upgrades to layout when
    /// `node` (or an inclusive flat-tree ancestor) depends on a size container
    /// whose layout is pending or dirty.
    fn update_style_for_element(&mut self, cx: &Cx<'_, '_>, node: NodeId) {
        let _ = node;
        self.update_style(cx);
    }

    /// `node`'s box as last laid out, if it has one.
    fn element_box(&self, node: NodeId) -> Option<ElementBox>;

    /// `node`'s boxes' border boxes as last laid out, CSS px of the
    /// viewport (scrolled), in order; empty without one.
    fn client_rects(&self, node: NodeId) -> Vec<RectF>;

    /// `rect`, of the frame's viewport, in its local root's (the page's, or
    /// that of a subframe in another process); `None` if a frame between has
    /// no box. The frame is the local root by default.
    fn rect_in_local_root(&self, rect: RectF) -> Option<RectF> {
        Some(rect)
    }

    /// `node`'s scrollable overflow as last laid out, from its padding
    /// box's origin, at least the padding box (`scrollWidth`,
    /// `scrollHeight`); `None` without a box of its own (an inline
    /// element's). Apart from `element_box`, which doesn't work it out, as
    /// Blink's `OffsetWidth()` doesn't. None by default.
    fn scroll_size(&self, node: NodeId) -> Option<SizeF> {
        let _ = node;
        None
    }

    /// The rendering needs updating, at the next main frame (Blink's
    /// `LocalFrameView::ScheduleAnimation`, through `ChromeClient` to the
    /// widget): a fragment scrolled to, a load ended that the next frame
    /// tells. Nothing by default.
    fn schedule_frame(&mut self) {}

    /// Whether `document` currently has any remote `@font-face` load whose
    /// `font-display` period has not entered `failure`, delaying `load`
    /// completion (Blink's `Document::IsLoadCompleted`). False by default.
    fn has_pending_web_fonts(&self, _document: NodeId) -> bool {
        false
    }

    /// Optional CSS Font Loading Level 3 host bridge backed by the renderer's
    /// `WebFontStore`. `None` on headless layout mocks and workers until wired.
    fn font_loading(&mut self) -> Option<&mut dyn FontLoadingHost> {
        None
    }

    /// What the media queries of `document`'s frame see now (its viewport
    /// and device pixel ratio): none for a child frame given no size yet,
    /// or a document no frame shows. None by default.
    fn media_environment(&self, document: NodeId) -> Option<css::media::MediaEnvironment> {
        let _ = document;
        None
    }

    /// The CSS viewport size of `document`'s frame without looking up initial
    /// font metrics: used by registered custom-property serialization that
    /// needs viewport units without paying for font resolution.
    fn document_viewport(&self, document: NodeId) -> Option<SizeF> {
        self.media_environment(document)
            .map(|env| SizeF::new(env.width, env.height))
    }

    /// Active merged custom property registry (`@property` +
    /// `CSS.registerProperty()`) for `document`, used by `getComputedStyle()`
    /// to enumerate and resolve registered initial values and `<color>`
    /// `currentcolor`. None by default.
    fn property_registry(&self, document: NodeId) -> Option<Arc<css::PropertyRegistry>> {
        let _ = document;
        None
    }

    /// Resolves CSS Values 4 font-relative metrics (`ex`, `cap`, `ch`, `ic`,
    /// and `normal` `lh`) for `font` (used by Canvas 2D `font`,
    /// `letterSpacing`, and `wordSpacing`). Falls back to CSS Values 4
    /// synthetic metrics on headless mocks.
    fn font_relative_metrics(
        &self,
        font: &computed_style::FontDescription,
    ) -> css::FontRelativeMetrics {
        css::FontRelativeMetrics::fallback(font.size)
    }

    /// Resolves [`css::RootFontMetrics`] for the initial CSS font (`16px`,
    /// `line-height: normal`), used by `@media` and `<img sizes>`.
    fn initial_font_metrics(&self) -> css::RootFontMetrics {
        css::RootFontMetrics::INITIAL_FALLBACK
    }

    /// The boxes of text `text`'s data from `start` to `end` (UTF-16 code
    /// units), CSS px of the viewport (scrolled, unless it is in a box
    /// fixed to it), as last laid out (Blink's
    /// `LayoutText::AbsoluteQuadsForRange`); empty without a box. None by
    /// default.
    fn text_rects(&self, text: NodeId, start: u32, end: u32) -> Vec<RectF> {
        let _ = (text, start, end);
        Vec::new()
    }

    /// Rendered text of `element` per HTML § 3.2.6.1 (`HTMLElement.innerText`
    /// and `outerText` getters; Blink's `ElementInnerTextCollector`), as last
    /// laid out. Returns `None` when `element` is not being rendered or no
    /// layout is present, signalling the caller to fall back to `textContent`.
    fn rendered_text<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<String> {
        let _ = (cx, element);
        None
    }

    /// Layout-aware rendered plain text for DOM range `start..end` (Blink's
    /// `PlainText`, used by `Selection.toString()` and page copy). Returns
    /// `None` only when no layout implementation is attached (`NoLayout`),
    /// signalling callers to fall back to raw DOM range text.
    fn rendered_text_in_range<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        start: (NodeRef<'gc>, u32),
        end: (NodeRef<'gc>, u32),
        skip_user_select_none: bool,
    ) -> Option<String> {
        let _ = (cx, start, end, skip_user_select_none);
        None
    }

    /// Maps `point` (CSS px of `document`'s viewport) to the closest selectable
    /// general-page caret position (Blink's `LayoutObject::PositionForPoint`).
    /// Returns `None` without a laid-out frame.
    fn page_position_for_point<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        point: PointF,
    ) -> Option<PagePositionHit> {
        let _ = (cx, document, point);
        None
    }

    /// Where a caret goes at `point` (CSS px of the viewport of `element`'s
    /// frame) in `element`, the one hit there, and `text`, the text of it, if
    /// one was: whether or not it can be selected, which is what script asks
    /// (Blink's `HitTestResult::GetPosition`). Elements the page can't see
    /// into give their edges, a text control too. `None` without a laid-out
    /// frame.
    fn closest_caret_position<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        text: Option<NodeId>,
        point: PointF,
    ) -> Option<PageCaretHit> {
        let _ = (cx, element, text, point);
        None
    }

    /// Maps `point` (CSS px of `document`'s viewport) to the closest selectable
    /// caret position strictly within `container`'s laid-out subtree (used to
    /// clamp drag selections inside an editing host).
    fn page_position_for_point_in_element<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        container: NodeRef<'gc>,
        point: PointF,
    ) -> Option<PageCaretHit> {
        let _ = (cx, document, container, point);
        None
    }

    /// Performs one proportional drag-selection autoscroll step (capped at 32
    /// CSS px) when `point` (CSS px of `document`'s viewport) lies outside the
    /// visible bounds of a scrollable ancestor of `anchor` or `document`'s
    /// viewport. When `dry_run` is true, reports whether scrolling can happen
    /// without mutating scroll offsets.
    fn drag_autoscroll_step<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        anchor: NodeRef<'gc>,
        point: PointF,
        dry_run: bool,
    ) -> bool {
        let _ = (cx, document, anchor, point, dry_run);
        false
    }

    /// The first place a caret can be in editing host `host`, as last laid
    /// out (`layout::first_caret_position`: a text and an offset, or a
    /// parent and a child's index); its start by default.
    fn first_caret_position<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        host: NodeRef<'gc>,
    ) -> (NodeRef<'gc>, u32) {
        let _ = cx;
        (host, 0)
    }

    /// The frame's viewport as last laid out.
    fn viewport(&self) -> Viewport;

    /// The frame's size, CSS px, for `innerWidth` and `innerHeight`: what
    /// decides it laid out, not the document's own layout where that
    /// doesn't (Blink's `LocalDOMWindow::GetViewportSize`). By default, the
    /// viewport as it is, nothing laid out.
    fn viewport_size(&mut self, cx: &Cx<'_, '_>) -> SizeF {
        let _ = cx;
        self.viewport().size
    }

    /// Child frame `frame` made for iframe `owner` in the frame showing
    /// `parent`, its document `document` (whose id is `document_node`):
    /// shown at once, so that script reading its layout right after
    /// inserting the iframe finds it (Blink makes the `LocalFrameView` as
    /// the iframe is inserted). Nothing by default.
    fn child_frame_created(
        &mut self,
        frame: FrameId,
        parent: NodeId,
        owner: NodeId,
        document: NodeRoot,
        document_node: NodeId,
    ) {
        let _ = (frame, parent, owner, document, document_node);
    }

    /// `element` of `document` (the frame's, or one below it) scrolled into
    /// view once it is laid out; `document` itself: its top (HTML's
    /// "scroll to the fragment"). Nothing by default.
    fn scroll_to_fragment(&mut self, document: NodeId, element: NodeId) {
        let _ = (document, element);
    }

    /// Scrolls `element` of `document` into view as a fragment target
    /// immediately against the current layout (for synchronous same-document
    /// history traversal before `hashchange`). Falls back to
    /// [`Self::scroll_to_fragment`] by default.
    fn scroll_to_fragment_now(&mut self, document: NodeId, element: NodeId) {
        self.scroll_to_fragment(document, element);
    }

    /// Current viewport scroll offset (CSS px) eligible for persisting to
    /// session history for `document`, or `None` if `document` has not yet
    /// settled initial history restoration.
    fn history_scroll_offset(&self, document: NodeId) -> Option<PointF> {
        let _ = document;
        None
    }

    /// Restores a persisted session-history viewport scroll offset for
    /// `document` immediately against the current layout (clamped to the
    /// scrollable range, cancelling any pending fragment scroll).
    fn restore_scroll_offset(&mut self, document: NodeId, offset: PointF) {
        let _ = (document, offset);
    }

    /// Updates `document`'s scroll restoration mode (`"manual"` vs `"auto"`)
    /// so a loading document can suppress pending history or fragment scrolls
    /// if script switches to `"manual"` before restoration finishes.
    fn set_manual_scroll_restoration(&mut self, document: NodeId, manual: bool) {
        let _ = (document, manual);
    }

    /// Whether `document` should perform initial `#fragment` scrolling after
    /// `DOMContentLoaded` (`false` when history restoration is `"manual"` or a
    /// persisted scroll offset takes precedence).
    fn should_scroll_to_fragment(&self, document: NodeId) -> bool {
        let _ = document;
        true
    }

    /// Whether `document` still has an unapplied cross-document history scroll
    /// offset awaiting a post-`load` final layout pass.
    fn has_pending_history_scroll(&self, document: NodeId) -> bool {
        let _ = document;
        false
    }

    /// Finalizes any remaining cross-document history scroll restoration for
    /// `document` once its `load` event has completed, clearing the pending
    /// target so later DOM mutations are not overridden.
    fn finish_history_scroll_restoration(&mut self, document: NodeId) {
        let _ = document;
    }

    /// Child frame `frame` gone with its iframe, and the frames in it with
    /// it: no longer shown (Blink's `LocalFrame::Detach` disposes of its
    /// `LocalFrameView`). Nothing by default.
    fn child_frame_removed(&mut self, frame: FrameId) {
        let _ = frame;
    }

    /// Whether the frame's viewport is known: a child frame's once it was
    /// laid out (at its iframe's content box). Known by default.
    fn has_viewport(&self) -> bool {
        true
    }

    /// Where the browser window the frame is in is on the screen and how
    /// big, CSS px (Blink's `ChromeClient::RootWindowRect`): none in no
    /// browser window.
    fn window_screen_rect(&self) -> Option<RectF>;

    /// Where the web view viewport itself sits on the screen, CSS px
    /// (`RendererMsg::UpdateScreenRects`, Blink's `Widget::view_screen_rect`):
    /// includes window chrome offsets (tab strip, toolbar, sidebar) so
    /// `MouseEvent.screenX/Y` reflect screen coordinates. None by default.
    fn view_screen_rect(&self) -> Option<RectF> {
        None
    }

    /// Hosting monitor bounds (CSS px) and color depth excluding alpha
    /// (`RendererMsg::UpdateScreenRects`, Blink's `display::ScreenInfo`), if
    /// supplied by the browser. None by default (for layouts without a display).
    fn screen_info(&self) -> Option<protocol::renderer::ScreenInfo> {
        None
    }

    /// `node`'s computed style as last styled, if it has one.
    fn computed_style<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        node: NodeRef<'gc>,
    ) -> Option<Arc<ComputedStyle>>;

    /// `element`'s `pseudo`'s style as last styled, if it has one (one no
    /// rule gives content, none).
    fn pseudo_style<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        pseudo: computed_style::PseudoId,
    ) -> Option<Arc<ComputedStyle>> {
        let _ = (cx, element, pseudo);
        None
    }

    /// Computes `element`'s `::backdrop` style on demand when it is not in
    /// the top layer (so normal style recalc skipped `::backdrop`). `None` by
    /// default.
    fn compute_backdrop_style<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
    ) -> Option<Arc<ComputedStyle>> {
        let _ = (cx, element);
        None
    }

    /// The element at `point` (CSS px of the viewport) as laid out, the
    /// topmost: pre-painted first if it isn't; none outside the document.
    fn element_at(&mut self, point: PointF) -> Option<NodeId>;

    /// `point` (CSS px of the top-level frame's viewport, the frame tree's
    /// layout lent for the top-level document) in the viewport of the frame
    /// showing `document` (Blink's `ConvertFromRootFrame`: through its
    /// iframes' transforms and scrolling); none if no frame of the tree
    /// shows it (none by default, for a layout of one frame).
    fn point_in_frame(&mut self, document: NodeId, point: PointF) -> Option<PointF> {
        let _ = (document, point);
        None
    }

    /// What the pointer at `point` is over, as `element_at` finds it, and
    /// whether that is a run of the element's own text (the I-beam's,
    /// Blink's `HitTestResult::InnerNode` being a text node). By default,
    /// `element_at`'s element and no text.
    fn hit_test(&mut self, point: PointF) -> Hit {
        Hit {
            element: self.element_at(point),
            text: None,
            hit_backdrop: false,
        }
    }

    /// `point_in_frame` the other way: `point` in the viewport of the frame
    /// showing `document` in the top-level frame's (Blink's
    /// `ConvertToRootFrame`).
    fn point_from_frame(&mut self, document: NodeId, point: PointF) -> Option<PointF> {
        let _ = (document, point);
        None
    }

    /// Every element at `point`, the topmost first (`elementsFromPoint`'s
    /// hit test, WebDriver's in-view check): pre-painted first.
    fn elements_at(&mut self, point: PointF) -> Vec<NodeId>;

    /// An SVG element's geometry as last laid out (Blink's
    /// `SVGGraphicsElement` reading its layout object): the default (no
    /// box, identity matrices) if nothing around it is laid out.
    fn svg_geometry<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> SvgGeometry {
        let _ = (cx, element);
        SvgGeometry::default()
    }

    /// An SVG shape's path in its user space, for its length
    /// (`SVGGeometryElement`, Blink's `AsPath`): as laid out; one not
    /// rendered from its style; `None` without a style, where only a
    /// `<path>`'s data gives one.
    fn svg_shape_path<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<Path> {
        let _ = (cx, element);
        None
    }

    /// Whether `point`, in an SVG shape's user space, is in its fill area,
    /// or its stroke area (`stroke`): `false` for one with no layout node.
    fn svg_point_in_shape<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        point: PointF,
        stroke: bool,
    ) -> bool {
        let _ = (cx, element, point, stroke);
        false
    }

    /// The characters of an SVG `<text>`, or of a `<tspan>` or `<a>` in
    /// one, as laid out, in logical order; none for one not rendered.
    fn svg_text_chars<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Vec<SvgTextChar> {
        let _ = (cx, element);
        Vec::new()
    }

    /// Scrolls `scroller` (a scroll container of the frame showing
    /// `document`, or `document` for its viewport) to `offset`, CSS px,
    /// clamped to what it can scroll as last laid out (Blink's
    /// `ScrollableArea::SetScrollOffset`). Nothing by default.
    fn scroll_to(&mut self, document: NodeId, scroller: NodeId, offset: PointF) {
        let _ = (document, scroller, offset);
    }

    /// Like [`Self::scroll_to`], honoring `behavior` (`auto` resolves from the
    /// scroller's CSS `scroll-behavior`, `instant` cancels ongoing animations,
    /// `smooth` animates smoothly). Falls back to [`Self::scroll_to`] by default.
    fn scroll_to_with_behavior(
        &mut self,
        document: NodeId,
        scroller: NodeId,
        offset: PointF,
        behavior: gfx::ScrollBehaviorOption,
    ) {
        let _ = behavior;
        self.scroll_to(document, scroller, offset);
    }

    /// Scrolls `element` into view as `params` say, in each scrolling box
    /// around it through the frames around its own (Blink's
    /// `ScrollRectToVisible`), the frames laid out already. Nothing by
    /// default.
    fn scroll_into_view<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        params: gfx::ScrollIntoViewParams,
    ) {
        let _ = (cx, element, params);
    }

    /// Scrolls the caret of `document` into view as `scroll_into_view`
    /// does an element (Blink's `FrameSelection::RevealSelection`): the
    /// caret of its focused text control, or of the collapsed selection in
    /// its focused editing host, whether or not the page has the focus.
    /// Whether it has one: nothing if not. Nothing by default.
    fn scroll_caret_into_view<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        params: gfx::ScrollIntoViewParams,
    ) -> bool {
        let _ = (cx, document, params);
        false
    }

    /// Scrolls the focus endpoint of `document`'s selection inside its focused
    /// editing host into view (even when the selection is non-collapsed, e.g.
    /// during Shift-extended keyboard navigation in `contenteditable`; Blink's
    /// `FrameSelection::RevealSelection`). Nothing by default.
    fn scroll_selection_focus_into_view<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        params: gfx::ScrollIntoViewParams,
    ) -> bool {
        let _ = (cx, document, params);
        false
    }

    /// Updates layout for `document` and returns its laid-out [`VisualLine`]s
    /// in viewport CSS px, scoped to `scope` (an editing host) when `Some`.
    /// Returns `None` when no layout engine is attached (`NoLayout`).
    fn visual_lines<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        scope: Option<NodeRef<'gc>>,
    ) -> Option<Vec<VisualLine>> {
        let _ = (cx, document, scope);
        None
    }

    /// Scrolls the caret position at UTF-16 `offset` of text control `element`
    /// into view through its inner editor, the control itself (e.g. a
    /// `<textarea>`), and any ancestor scrollers (`FrameSelection::
    /// RevealSelection`). Works even when the control's selection is
    /// non-collapsed or read-only so Shift-selection and navigation keep the
    /// moving focus endpoint visible. Nothing by default.
    fn scroll_text_control_offset_into_view<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        offset: u32,
        params: gfx::ScrollIntoViewParams,
    ) -> bool {
        let _ = (cx, element, offset, params);
        false
    }

    /// Maps `point` (CSS px of the frame's viewport) to the nearest UTF-16
    /// offset and [`gfx::CaretAffinity`] inside text control `element`.
    /// Returns `None` without a laid-out inner editor.
    fn text_control_offset_for_point<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        point: PointF,
    ) -> Option<(u32, gfx::CaretAffinity)> {
        let _ = (cx, element, point);
        None
    }

    /// Returns the UTF-16 `[start, end)` bounds (excluding trailing `\n`) of
    /// the visual line containing `(offset, affinity)` inside text control
    /// `element`. Returns `None` without laid-out lines.
    fn text_control_visual_line_bounds<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        offset: u32,
        affinity: gfx::CaretAffinity,
    ) -> Option<(u32, u32)> {
        let _ = (cx, element, offset, affinity);
        None
    }

    /// Moves the caret vertically in text control `element` by `step` visual
    /// lines or pages, preserving `preferred_x` across consecutive vertical
    /// moves. Returns `(new_offset, new_affinity, preferred_x)` when movement
    /// reaches a different visual line, or `None` at the first/last line or
    /// without layout.
    fn text_control_move_vertical<'gc>(
        &self,
        cx: &Cx<'_, 'gc>,
        element: NodeRef<'gc>,
        offset: u32,
        affinity: gfx::CaretAffinity,
        preferred_x: Option<f32>,
        step: VerticalStep,
    ) -> Option<(u32, gfx::CaretAffinity, f32)> {
        let _ = (cx, element, offset, affinity, preferred_x, step);
        None
    }

    /// A scrolling `key` (the DOM's `key`: an arrow, PageUp, PageDown,
    /// Home, End, Space; Shift held: `shift`) scrolls the first box around
    /// `chain` that can move that way (the focused element and its
    /// ancestors, each frame's document among them, out through the
    /// frames), else the top-level viewport, by the key's step for it
    /// (Blink's `ScrollManager::LogicalScroll`); the frame tree's layout,
    /// lent for the top-level document. Whether it goes no further: anything
    /// moved, or a box's `overscroll-behavior` keeps it; not for another
    /// key, and not by default.
    fn keyboard_scroll(&mut self, chain: &[NodeId], key: &str, shift: bool) -> bool {
        let _ = (chain, key, shift);
        false
    }

    /// Scrolls `element` into view in its scroll container `container`
    /// only (a list box's option; Blink's `ScrollToOption`), once the
    /// document is next laid out. Nothing by default.
    fn scroll_into_view_in(&mut self, container: NodeId, element: NodeId) {
        let _ = (container, element);
    }

    /// Where `node`'s border box is painted, CSS px from its document's
    /// origin as last pre-painted (Blink's `FragmentData::PaintOffset`):
    /// what a device-pixel size snaps by. None without a box, or before
    /// the first pre-paint.
    fn paint_offset(&self, node: NodeId) -> Option<PointF> {
        let _ = node;
        None
    }

    /// The platform's system colors the document is styled with: what a
    /// canvas's colors parse a system color as. The defaults by default.
    fn system_colors(&self) -> gfx::SystemColors {
        gfx::SystemColors::DEFAULT
    }

    /// Draws what `canvas`'s context recorded onto its bitmap now, or sends
    /// it to the thread that has the bitmap, as `flush` says (too much
    /// recorded; its pixels read next). Nothing by default.
    fn flush_canvas(&mut self, cx: &Cx<'_, '_>, canvas: NodeId, flush: canvas::CanvasFlush) {
        let _ = (cx, canvas, flush);
    }

    /// Draws what an `OffscreenCanvas` 2D context recorded in `data` onto its
    /// bitmap, or sends it to the thread that has the bitmap or has the GPU process
    /// draw it. Nothing by default.
    fn flush_canvas_data(
        &mut self,
        data: &mut canvas::CanvasData,
        settings: canvas::CanvasSettings,
        flush: canvas::CanvasFlush,
    ) {
        let _ = (data, settings, flush);
    }

    /// Draws what an `OffscreenCanvas` 2D context recorded in `data`, as
    /// [`Self::flush_canvas_data`] does, and has that shown past the page: on the canvas
    /// that `on` is, or a new one. `None` if the GPU process doesn't draw it, or it has
    /// nothing yet, and by default.
    fn present_canvas_data(
        &mut self,
        data: &mut canvas::CanvasData,
        settings: canvas::CanvasSettings,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        let _ = (data, settings, on);
        None
    }

    /// Has `image`, if the GPU process has it, be shown past the page, as
    /// [`Self::present_canvas_data`] does what a context draws: for an `ImageBitmap` that is on
    /// an `OffscreenCanvas` now. `None` by default.
    fn present_image(
        &mut self,
        image: &gfx::ImageData,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        let _ = (image, on);
        None
    }

    /// The bitmaps of `OffscreenCanvas`es that the GPU process had and lost. None by
    /// default.
    fn lost_canvases(&self) -> Vec<Arc<canvas::CanvasResource>> {
        Vec::new()
    }

    /// Lets go of the bitmaps that no context has any more. Nothing by default.
    fn release_canvases(&mut self) {}

    /// A canvas's bitmap (`canvas::export::ExportBitmap`) as an image file
    /// of `encoding`, for `toDataURL`, on this thread, its pixels waited
    /// for if another thread fills them in (Blink's `ImageEncoder`): `None`
    /// if they never come or can't be encoded, and by default (a host with
    /// no encoders).
    fn encode_image(
        &mut self,
        bitmap: &canvas::export::ExportBitmap,
        encoding: canvas::export::ImageEncoding,
    ) -> Option<Vec<u8>> {
        let _ = (bitmap, encoding);
        None
    }

    /// `text` laid out on one line for a canvas's 2D context, in `style`
    /// (Blink's `Font` for the context's state, which both draws and
    /// measures it): the glyphs, the width and the first font's metrics,
    /// and where the glyphs put ink if `ink` (only `measureText` needs it,
    /// as in Blink). By default `None`: a host with no fonts, whose
    /// contexts draw no text and measure none.
    fn shape_canvas_text(
        &mut self,
        text: &str,
        style: &computed_style::CanvasTextStyle,
        ink: bool,
    ) -> Option<gfx::ShapedText> {
        let _ = (text, style, ink);
        None
    }

    /// The SVG image numbered `image` (`dom::SvgImageRef`), painted to be drawn into a box
    /// `size` big, CSS px. None if it isn't there, and by default: a host that has none.
    fn svg_drawing(
        &mut self,
        cx: &Cx<'_, '_>,
        image: u64,
        size: gfx::SizeF,
    ) -> Option<canvas::image::SvgDrawing> {
        let _ = (cx, image, size);
        None
    }

    /// `source` as `options` want it, made at once: `createImageBitmap`'s, which has it made
    /// by another thread. None if there is no image in it, and by default: a host that
    /// decodes none.
    fn image_bitmap(
        &mut self,
        source: canvas::bitmap::ImageBitmapSourceData,
        options: canvas::bitmap::ImageBitmapOptions,
    ) -> Option<canvas::bitmap::ImageBitmapData> {
        let _ = (source, options);
        None
    }

    /// A WebGL context as it is `wanted`, and what doesn't change of it, once it is there
    /// (Blink's `Platform::CreateWebGLGraphicsContextProvider`). The host says when there is
    /// news of one (`Cx::webgl_news`): it is lost, or there may be one where there was no
    /// room.
    /// By default there can't be one: a host with no GPU.
    fn create_webgl_context(
        &mut self,
        wanted: webgl::Wanted,
    ) -> Result<(Box<dyn webgl::Gpu>, webgl::Created), webgl::NoContext> {
        let _ = wanted;
        Err(webgl::NoContext::NoGpu)
    }

    /// The host's own type, for the host (`ScriptEngine::layout`).
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// Where the engine keeps the host's layout, lent to an operation by a
/// move (taken out and put back: no borrow flag), shared or whole alike.
pub type LayoutCell = Cell<Option<Box<dyn FrameLayout>>>;

/// All local roots' layouts in a single engine, boxed on the engine's state
/// apart from hot mutable fields so pure DOM operations only carry a
/// `&dyn LendLayout` fat pointer without touching this table.
#[derive(Default)]
pub struct Layouts {
    slots: Vec<(FrameId, LayoutCell)>,
}

impl Layouts {
    pub fn new() -> Self {
        Self { slots: Vec::new() }
    }

    /// Sets or replaces `root`'s layout.
    pub fn set(&mut self, root: FrameId, layout: Box<dyn FrameLayout>) {
        if let Some((_, cell)) = self.slots.iter_mut().find(|(id, _)| *id == root) {
            cell.set(Some(layout));
        } else {
            self.slots.push((root, Cell::new(Some(layout))));
        }
    }

    /// Borrows `root`'s layout mutably if installed.
    pub fn get_mut(&mut self, root: FrameId) -> Option<&mut dyn FrameLayout> {
        self.slots
            .iter_mut()
            .find(|(id, _)| *id == root)
            .and_then(|(_, cell)| cell.get_mut().as_deref_mut())
    }

    /// Takes `root`'s layout out without removing its slot.
    pub fn take(&mut self, root: FrameId) -> Option<Box<dyn FrameLayout>> {
        self.slots
            .iter_mut()
            .find(|(id, _)| *id == root)
            .and_then(|(_, cell)| cell.take())
    }

    /// Removes `root`'s slot and returns its layout, if any.
    pub fn remove(&mut self, root: FrameId) -> Option<Box<dyn FrameLayout>> {
        let index = self.slots.iter().position(|(id, _)| *id == root)?;
        self.slots.swap_remove(index).1.take()
    }

    /// Temporarily removes `root`'s layout via shared reference (for
    /// `DevToolsPage::show_root`).
    pub fn lend_root(&self, root: FrameId) -> Option<Box<dyn FrameLayout>> {
        self.slots
            .iter()
            .find(|(id, _)| *id == root)
            .and_then(|(_, cell)| cell.take())
    }

    /// Restores a layout taken by [`Self::lend_root`].
    pub fn restore_root(&self, root: FrameId, layout: Option<Box<dyn FrameLayout>>) {
        let Some(layout) = layout else {
            return;
        };
        if let Some((_, cell)) = self.slots.iter().find(|(id, _)| *id == root) {
            cell.set(Some(layout));
        }
    }
}

pub(crate) trait LendLayout {
    /// Lends the layout showing `document` (if `Some`), or if `fallback_any`
    /// is true and no layout shows `document` (or `document` is `None`),
    /// lends the first available layout.
    fn lend_for(
        &self,
        document: Option<NodeId>,
        fallback_any: bool,
        f: &mut dyn FnMut(&mut dyn FrameLayout),
    );

    /// Lends local root `root`'s layout, whatever it shows now (a view of
    /// a frame is made and dropped by its local root, not by a document);
    /// a host's one layout is every root's.
    fn lend_root_for(&self, root: FrameId, f: &mut dyn FnMut(&mut dyn FrameLayout));
}

impl LendLayout for LayoutCell {
    fn lend_root_for(&self, _: FrameId, f: &mut dyn FnMut(&mut dyn FrameLayout)) {
        if let Some(mut layout) = self.take() {
            f(&mut *layout);
            self.set(Some(layout));
        }
    }

    fn lend_for(
        &self,
        document: Option<NodeId>,
        fallback_any: bool,
        f: &mut dyn FnMut(&mut dyn FrameLayout),
    ) {
        if let Some(mut layout) = self.take() {
            let run = match document {
                Some(doc) => layout.shows(doc) || fallback_any,
                None => true,
            };
            if run {
                f(&mut *layout);
            }
            self.set(Some(layout));
        }
    }
}

impl LendLayout for Layouts {
    fn lend_root_for(&self, root: FrameId, f: &mut dyn FnMut(&mut dyn FrameLayout)) {
        if let Some(mut layout) = self.lend_root(root) {
            f(&mut *layout);
            self.restore_root(root, Some(layout));
        }
    }

    fn lend_for(
        &self,
        document: Option<NodeId>,
        fallback_any: bool,
        f: &mut dyn FnMut(&mut dyn FrameLayout),
    ) {
        if let Some(doc) = document {
            for (_, cell) in &self.slots {
                if let Some(mut layout) = cell.take() {
                    let matched = layout.shows(doc);
                    if matched {
                        f(&mut *layout);
                    }
                    cell.set(Some(layout));
                    if matched {
                        return;
                    }
                }
            }
        }
        if fallback_any {
            for (_, cell) in &self.slots {
                if let Some(mut layout) = cell.take() {
                    f(&mut *layout);
                    cell.set(Some(layout));
                    return;
                }
            }
        }
    }
}

/// A layout the host lends an operation of its own (DevTools' `CSS`
/// agent reading what `getComputedStyle` reads).
pub(crate) struct LentLayout<'l>(Cell<Option<&'l mut dyn FrameLayout>>);

impl<'l> LentLayout<'l> {
    pub(crate) fn new(layout: &'l mut dyn FrameLayout) -> Self {
        Self(Cell::new(Some(layout)))
    }
}

impl LendLayout for LentLayout<'_> {
    fn lend_root_for(&self, _: FrameId, f: &mut dyn FnMut(&mut dyn FrameLayout)) {
        if let Some(layout) = self.0.take() {
            f(&mut *layout);
            self.0.set(Some(layout));
        }
    }

    fn lend_for(
        &self,
        document: Option<NodeId>,
        fallback_any: bool,
        f: &mut dyn FnMut(&mut dyn FrameLayout),
    ) {
        if let Some(layout) = self.0.take() {
            let run = match document {
                Some(doc) => layout.shows(doc) || fallback_any,
                None => true,
            };
            if run {
                f(&mut *layout);
            }
            self.0.set(Some(layout));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockLayout {
        doc: NodeId,
        tag: f32,
    }

    impl FrameLayout for MockLayout {
        fn shows(&mut self, document: NodeId) -> bool {
            self.doc == document
        }
        fn update_style_and_layout(&mut self, _: &Cx<'_, '_>) {}
        fn element_box(&self, _: NodeId) -> Option<ElementBox> {
            None
        }
        fn client_rects(&self, _: NodeId) -> Vec<RectF> {
            Vec::new()
        }
        fn viewport(&self) -> Viewport {
            Viewport {
                size: SizeF::new(self.tag, 100.0),
                device_scale_factor: 1.0,
                scroll: PointF::new(0.0, 0.0),
                content_size: SizeF::new(self.tag, 100.0),
            }
        }
        fn window_screen_rect(&self) -> Option<RectF> {
            None
        }
        fn screen_info(&self) -> Option<protocol::renderer::ScreenInfo> {
            None
        }
        fn computed_style<'gc>(
            &self,
            _: &Cx<'_, 'gc>,
            _: NodeRef<'gc>,
        ) -> Option<Arc<ComputedStyle>> {
            None
        }
        fn element_at(&mut self, _: PointF) -> Option<NodeId> {
            None
        }
        fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
            Vec::new()
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    #[test]
    fn layouts_lend_for_matches_document_and_fallback_any() {
        let mut dom = dom::Dom::new();
        let (doc_a, doc_b, doc_c) = dom.mutate(|cx| {
            let a = cx.create_document(true);
            let b = cx.create_document(true);
            let c = cx.create_document(true);
            (cx.node_id(a), cx.node_id(b), cx.node_id(c))
        });
        let mut layouts = Layouts::new();
        layouts.set(
            FrameId(1),
            Box::new(MockLayout {
                doc: doc_a,
                tag: 10.0,
            }),
        );
        layouts.set(
            FrameId(2),
            Box::new(MockLayout {
                doc: doc_b,
                tag: 20.0,
            }),
        );

        let mut seen = None;
        layouts.lend_for(Some(doc_b), false, &mut |l| {
            seen = Some(l.viewport().size.width)
        });
        assert_eq!(seen, Some(20.0));

        let mut seen = None;
        layouts.lend_for(Some(doc_c), false, &mut |l| {
            seen = Some(l.viewport().size.width)
        });
        assert_eq!(
            seen, None,
            "unknown document without fallback lends nothing"
        );

        let mut seen = None;
        layouts.lend_for(Some(doc_c), true, &mut |l| {
            seen = Some(l.viewport().size.width)
        });
        assert_eq!(
            seen,
            Some(10.0),
            "fallback_any lends first available layout"
        );

        let removed = layouts.remove(FrameId(1));
        assert_eq!(removed.unwrap().viewport().size.width, 10.0);
        let mut seen = None;
        layouts.lend_for(Some(doc_a), false, &mut |l| {
            seen = Some(l.viewport().size.width)
        });
        assert_eq!(seen, None);
    }

    /// A local root's layout is lent by the root's number, whatever
    /// document it shows, and is back in its place after; a root with
    /// none, or one lent already, lends nothing. A host's single layout
    /// is any root's.
    #[test]
    fn a_roots_layout_is_lent_by_its_number() {
        let mut dom = dom::Dom::new();
        let (doc_a, doc_b) = dom.mutate(|cx| {
            let (a, b) = (cx.create_document(true), cx.create_document(true));
            (cx.node_id(a), cx.node_id(b))
        });
        let mock = |doc, tag| -> Box<dyn FrameLayout> { Box::new(MockLayout { doc, tag }) };
        let mut layouts = Layouts::new();
        layouts.set(FrameId(1), mock(doc_a, 10.0));
        layouts.set(FrameId(2), mock(doc_b, 20.0));
        let width = |layouts: &dyn LendLayout, root| {
            let mut seen = Vec::new();
            layouts.lend_root_for(FrameId(root), &mut |l| seen.push(l.viewport().size.width));
            seen
        };
        // The second root's, not the first that is there; twice: it is
        // put back.
        assert_eq!(width(&layouts, 2), [20.0]);
        assert_eq!(width(&layouts, 2), [20.0]);
        assert_eq!(width(&layouts, 1), [10.0]);
        assert_eq!(width(&layouts, 3), [] as [f32; 0]);
        // One lent already isn't lent again.
        let mut inner = Vec::new();
        layouts.lend_root_for(FrameId(1), &mut |_| inner = width(&layouts, 1));
        assert_eq!(inner, [] as [f32; 0]);
        assert_eq!(width(&layouts, 1), [10.0]);

        // A host with one layout: every root's, and back after.
        let cell: LayoutCell = Cell::new(Some(mock(doc_a, 30.0)));
        assert_eq!(width(&cell, 7), [30.0]);
        assert_eq!(width(&cell, 8), [30.0]);
        let mut held = mock(doc_a, 40.0);
        let lent = LentLayout::new(&mut *held);
        assert_eq!(width(&lent, 7), [40.0]);
        assert_eq!(width(&lent, 7), [40.0]);
    }
}

//! The tree of views: an arena of nodes, each a view and where it is. The
//! tree lays the views out (taffy, through its low-level traits, as the
//! `layout` crate does for boxes), paints them into display lists (one
//! layer, and one more for each view that scrolls its children), keeping
//! what each recorded until it asks to be painted again, hit tests and
//! dispatches the user's events.

use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use compositor_paint::DisplayItemList;
use gfx::{PointF, RectF, SizeF};
use taffy::{
    AvailableSpace, Cache, CacheTree, ContainingBlockClaims, DetailedGridInfo, DetailedLayoutInfo,
    Display, Layout, LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, Line, NodeId, OofPositioningArea, RequestedAxis,
    RunMode, SizingMode, Style, TraversePartialTree, compute_cached_layout, compute_flexbox_layout,
    compute_grid_layout, compute_hidden_layout, compute_leaf_layout, compute_oof_layout,
    compute_oof_layout_for_area,
};

use crate::animation::{Animated, AnimationMode, AnimationStep, Motion};
use crate::element::{AnyProps, Element, ElementKey};
use crate::event::{
    Clipboard, Cursor, Handled, ImeEvent, Key, KeyEvent, Modifiers, NamedKey, PointerButton,
    PointerEvent,
};
use crate::id::{AnyViewId, ViewId};
use crate::text::TextContexts;
use crate::transition::{DrawnLayer, LayerEffect, Transition};
use crate::view::{
    App, Container, CreateCtx, EventCtx, MeasureCtx, PaintCtx, Requests, Shared, View,
};

/// A slot of the arena: the node it holds now, if any, and how many views
/// it has held.
struct Slot {
    generation: u32,
    node: Option<Node>,
}

struct Node {
    parent: Option<AnyViewId>,
    /// In paint order: a later child is over an earlier one.
    children: Vec<AnyViewId>,
    /// Out-of-flow descendants (`position: absolute` / `fixed`) whose
    /// containing block is this node, in paint order (over in-flow children).
    hoisted: Vec<AnyViewId>,
    /// The containing block that claimed this out-of-flow node during layout;
    /// `None` for in-flow nodes, which are positioned in `parent`'s coordinates.
    containing_block: Option<AnyViewId>,
    style: Style,
    /// Where taffy put the node, in its containing block's coordinates (its
    /// parent's for in-flow nodes).
    layout: Layout,
    cache: Cache,
    /// Grid track positions saved by `compute_grid_layout` for positioning
    /// out-of-flow children in grid containers.
    grid_info: DetailedLayoutInfo<String>,
    /// Its bounds as last laid out, in its containing block's coordinates
    /// (unmoved by its scroll offset).
    bounds: RectF,
    /// It was shown when last laid out.
    shown: bool,
    /// How it goes to where it is laid out next ([`Element::animate_moves`]);
    /// `None`: it is there at once.
    moves: Option<Motion>,
    /// Where its left and its top are drawn, in the coordinates of `bounds`,
    /// while they are on their way there.
    on_its_way: Option<(Animated, Animated)>,
    /// How far its children reach, as last laid out (the far edges of
    /// taffy's scrollable overflow).
    content_size: SizeF,
    /// It asked to be painted again (or its size changed).
    needs_paint: bool,
    /// What it recorded last, and where in the tree's coordinates it was
    /// put: what the next paint keeps, if it is still asked for.
    painted: Option<Painted>,
}

impl Node {
    /// Where its top left is drawn, in its containing block's coordinates:
    /// `bounds`', or on the way there.
    fn drawn_at(&self) -> PointF {
        match &self.on_its_way {
            Some((x, y)) => PointF::new(x.value(), y.value()),
            None => PointF::new(self.bounds.x, self.bounds.y),
        }
    }
}

struct Painted {
    list: DisplayItemList,
    /// The layer it is in: `None` the tree's, else the one of the view that
    /// scrolls it.
    layer: Option<AnyViewId>,
    /// In that layer's coordinates.
    origin: PointF,
}

impl Painted {
    /// Where it may have drawn, in its layer's coordinates: every op's
    /// visual rect, an op recorded without one (which may draw anywhere)
    /// included, which the list's bounds leave out.
    fn drawn(&self) -> RectF {
        self.list
            .visual_rects()
            .iter()
            .fold(RectF::default(), |drawn, rect| drawn.union(rect))
            .offset(self.origin.x, self.origin.y)
    }
}

/// A view the description made, as last described: what the next
/// description is compared with.
struct Mounted<A: App> {
    id: AnyViewId,
    key: Option<ElementKey>,
    name: Option<&'static str>,
    props: Box<dyn AnyProps<A>>,
    style: Style,
    children: Vec<Mounted<A>>,
}

/// What the tree drew: its layers, in paint order. The first is the
/// tree's: every view but those a [`View::scroll_offset`] scrolls, which
/// are in a layer of that view's, over it, and those in a view that
/// [`View::paints_to_layer`], with it in a layer of its own. A view painted
/// after one of those (a later sibling) is in the layer under that one's.
#[derive(Debug, Clone)]
pub struct Frame {
    pub layers: Vec<FrameLayer>,
}

#[derive(Debug, Clone)]
pub struct FrameLayer {
    /// Whose layer: `None` the tree's, else the view that scrolls it, or
    /// that paints to it (the same view's layer from one frame to the
    /// next).
    pub owner: Option<AnyViewId>,
    /// The layer's size, CSS px: the tree's, the content's of the view
    /// that scrolls it (as large as the view at least), or the view's that
    /// paints to it.
    pub size: SizeF,
    /// Where its top left is drawn, in the tree's coordinates: moved by
    /// its view's scroll offset.
    pub origin: PointF,
    /// What of it shows, in the tree's coordinates: the bounds of the view
    /// that scrolls it, within the layers' around it. `None`: all of it.
    pub clip: Option<RectF>,
    pub display_list: Arc<DisplayItemList>,
    /// What changed since the layer's last frame, in its coordinates:
    /// only these need rastering again. `None`: all of it (the first
    /// frame, or a new size).
    pub invalidation: Option<Arc<[RectF]>>,
    /// How it is moved, scaled and faded now, `origin` and `clip` with it, if
    /// it is on its way in or out ([`View::layer_transition`]).
    pub effect: Option<LayerEffect>,
    /// Its view isn't shown anymore, and may not be in the tree: this is what
    /// it drew last, on its way out.
    pub leaving: bool,
}

/// A layer's place, as the last frame drew it: a new one, or one that
/// moved, is a change even if no view painted again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayerPlace {
    owner: Option<AnyViewId>,
    size: SizeF,
    origin: PointF,
    clip: Option<RectF>,
    /// The view whose [`View::layer_transition`] it comes in and goes out
    /// with: its owner, or one around that.
    transition: Option<AnyViewId>,
    effect: Option<LayerEffect>,
    leaving: bool,
}

/// A layer being painted.
struct LayerBuild {
    place: LayerPlace,
    list: DisplayItemList,
    damage: Vec<RectF>,
}

/// A tree of views of the app `A`, with a [`Container`] as its root.
pub struct ViewTree<A: App> {
    /// Each slot's view, apart from its node so that a view can be called
    /// while the tree's structure is read.
    views: Vec<Option<Box<dyn View<A>>>>,
    slots: Vec<Slot>,
    /// Slots free for a new view.
    free: Vec<u32>,
    root: AnyViewId,
    shared: Shared<A>,
    size: SizeF,
    /// Some view's size may have changed: laid out again before painting.
    needs_layout: bool,
    /// The layer is drawn again whole (first, or after a new size).
    needs_full_paint: bool,
    /// What changed outside what the next paint sees (views removed), in
    /// their layers' coordinates.
    damage: Vec<(Option<AnyViewId>, RectF)>,
    /// The layers the last frame drew.
    layers: Vec<DrawnLayer>,
    /// The views shown that have a [`View::layer_transition`], and those
    /// whose layers are on their way out.
    transitions: Vec<Transition>,
    /// The views whose layers are where they are shown, or gone, at once at
    /// the next paint ([`ViewTree::skip_transition`]).
    skipped: Vec<AnyViewId>,
    /// The views under the pointer, from the root down.
    hovered: Vec<AnyViewId>,
    /// The view that handled the press of a button still down, which gets
    /// the pointer until it comes up.
    captured: Option<(AnyViewId, PointerButton)>,
    focused: Option<AnyViewId>,
    /// The views with a value on its way, which hear of the next frame.
    animating: Vec<AnyViewId>,
    /// The views on their way to where they are laid out.
    moving: Vec<AnyViewId>,
    /// When the last frame they heard of was for; `None` while none is.
    last_frame_ms: Option<f64>,
    /// Every paint checks that no view's kept recording is stale (debug
    /// builds; see [`ViewTree::set_check_recordings`]).
    check_recordings: bool,
    /// The root's children as last described, and its style.
    described: Vec<Mounted<A>>,
    described_root_style: Option<Style>,
    /// The described views with names, by name.
    names: HashMap<&'static str, AnyViewId>,
}

impl<A: App> ViewTree<A> {
    pub fn new(theme: A::Theme, text: TextContexts) -> Self {
        let mut tree = Self {
            views: Vec::new(),
            slots: Vec::new(),
            free: Vec::new(),
            root: AnyViewId {
                index: 0,
                generation: 0,
            },
            shared: Shared {
                theme,
                text,
                clipboard: None,
                messages: Vec::new(),
                animation_mode: AnimationMode::default(),
            },
            size: SizeF::new(0.0, 0.0),
            needs_layout: true,
            needs_full_paint: true,
            damage: Vec::new(),
            layers: Vec::new(),
            transitions: Vec::new(),
            skipped: Vec::new(),
            hovered: Vec::new(),
            captured: None,
            focused: None,
            animating: Vec::new(),
            moving: Vec::new(),
            last_frame_ms: None,
            check_recordings: cfg!(debug_assertions),
            described: Vec::new(),
            described_root_style: None,
            names: HashMap::new(),
        };
        tree.root = tree.insert(Container).any();
        tree
    }

    pub fn root(&self) -> AnyViewId {
        self.root
    }

    pub fn size(&self) -> SizeF {
        self.size
    }

    /// The tree's size, CSS px: its root's.
    pub fn set_size(&mut self, size: SizeF) {
        if size != self.size {
            self.size = size;
            self.needs_layout = true;
            self.needs_full_paint = true;
            self.finish_animations();
        }
    }

    /// Whether every paint has each view record again and compares it with
    /// what it kept, panicking at a view that changed without asking to be
    /// painted again: on by default in debug builds, so that any test that
    /// paints checks it. Off for a test that counts paints.
    pub fn set_check_recordings(&mut self, check: bool) {
        self.check_recordings = check;
    }

    pub fn theme(&self) -> &A::Theme {
        &self.shared.theme
    }

    /// A new theme: everything is painted again.
    pub fn set_theme(&mut self, theme: A::Theme) {
        self.shared.theme = theme;
        self.start_over();
    }

    /// Text is in `language` from now on ([`TextContexts::set_language`]):
    /// everything is measured and painted again. Lines a view has kept are as
    /// they were until their text changes.
    pub fn set_language(&mut self, language: &str) {
        self.shared.text.set_language(language);
        self.start_over();
    }

    /// Every view is measured and painted again.
    fn start_over(&mut self) {
        for slot in &mut self.slots {
            if let Some(node) = &mut slot.node {
                node.needs_paint = true;
                node.cache.clear();
            }
        }
        self.needs_layout = true;
    }

    /// The text contexts the views use, for whatever draws beside the tree.
    pub fn text(&mut self) -> &mut TextContexts {
        &mut self.shared.text
    }

    /// The clipboard views may use ([`EventCtx::clipboard`]).
    pub fn set_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.shared.clipboard = Some(clipboard);
    }

    /// Borrows the clipboard attached to this tree, if any.
    pub fn clipboard_mut(&mut self) -> Option<&mut (dyn Clipboard + 'static)> {
        self.shared.clipboard.as_deref_mut()
    }

    /// What the views sent since the last call, in order.
    pub fn take_messages(&mut self) -> Vec<A::Message> {
        std::mem::take(&mut self.shared.messages)
    }

    // --- Structure ----------------------------------------------------------

    /// Adds `view` to the tree, in no parent yet (see
    /// [`ViewTree::append_child`]), with the default style.
    pub fn insert<T: View<A>>(&mut self, view: T) -> ViewId<T> {
        ViewId::new(self.insert_boxed(Box::new(view)))
    }

    fn insert_boxed(&mut self, view: Box<dyn View<A>>) -> AnyViewId {
        let node = Node {
            parent: None,
            children: Vec::new(),
            hoisted: Vec::new(),
            containing_block: None,
            style: Style::default(),
            layout: Layout::default(),
            cache: Cache::new(),
            grid_info: DetailedLayoutInfo::None,
            bounds: RectF::default(),
            shown: false,
            moves: None,
            on_its_way: None,
            content_size: SizeF::default(),
            needs_paint: true,
            painted: None,
        };
        match self.free.pop() {
            Some(index) => {
                let id = AnyViewId {
                    index,
                    generation: self.slots[index as usize].generation,
                };
                self.slots[id.slot()].node = Some(node);
                self.views[id.slot()] = Some(view);
                id
            }
            None => {
                let index =
                    u32::try_from(self.slots.len()).expect("fewer than u32::MAX views at once");
                self.slots.push(Slot {
                    generation: 0,
                    node: Some(node),
                });
                self.views.push(Some(view));
                AnyViewId {
                    index,
                    generation: 0,
                }
            }
        }
    }

    fn node(&self, id: AnyViewId) -> Option<&Node> {
        let slot = self.slots.get(id.slot())?;
        if slot.generation != id.generation {
            return None;
        }
        slot.node.as_ref()
    }

    fn node_mut(&mut self, id: AnyViewId) -> Option<&mut Node> {
        let slot = self.slots.get_mut(id.slot())?;
        if slot.generation != id.generation {
            return None;
        }
        slot.node.as_mut()
    }

    /// Whether `id` is a view in the tree.
    pub fn contains(&self, id: impl Into<AnyViewId>) -> bool {
        self.node(id.into()).is_some()
    }

    pub fn parent(&self, id: impl Into<AnyViewId>) -> Option<AnyViewId> {
        self.node(id.into())?.parent
    }

    pub fn children(&self, id: impl Into<AnyViewId>) -> &[AnyViewId] {
        self.node(id.into())
            .map(|node| node.children.as_slice())
            .unwrap_or_default()
    }

    /// Puts `child` last among `parent`'s children (over the others),
    /// taking it from its parent, if it had one.
    pub fn append_child(&mut self, parent: impl Into<AnyViewId>, child: impl Into<AnyViewId>) {
        let parent = parent.into();
        let index = self.children(parent).len();
        self.insert_child(parent, index, child);
    }

    /// Puts `child` at `index` among `parent`'s children (clamped to their
    /// number), taking it from its parent, if it had one.
    pub fn insert_child(
        &mut self,
        parent: impl Into<AnyViewId>,
        index: usize,
        child: impl Into<AnyViewId>,
    ) {
        let (parent, child) = (parent.into(), child.into());
        assert!(
            self.contains(parent) && self.contains(child),
            "views of the tree"
        );
        assert!(
            child != self.root && !self.is_ancestor(child, parent),
            "a view can't go under itself"
        );
        if self.parent(child) != Some(parent) {
            // Where it was says nothing there.
            let node = self.node_mut(child).expect("checked");
            node.shown = false;
            node.on_its_way = None;
        }
        self.detach(child);
        let node = self.node_mut(parent).expect("checked");
        let index = index.min(node.children.len());
        node.children.insert(index, child);
        self.node_mut(child).expect("checked").parent = Some(parent);
        self.mark_layout(parent);
    }

    /// Whether `ancestor` is `id` or above it.
    fn is_ancestor(&self, ancestor: AnyViewId, mut id: AnyViewId) -> bool {
        loop {
            if id == ancestor {
                return true;
            }
            match self.parent(id) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    /// Takes `id` from its parent; what it drew is drawn no more.
    fn detach(&mut self, id: AnyViewId) {
        let Some(parent) = self.parent(id) else {
            return;
        };
        // Detach any out-of-flow links pointing to containing blocks outside
        // the removed subtree so no stale id remains in a `hoisted` list.
        let mut stack = vec![id];
        let mut invalidated_cbs = Vec::new();
        while let Some(desc) = stack.pop() {
            let Some(node) = self.node(desc) else {
                continue;
            };
            let cb = node.containing_block;
            stack.extend(node.children.iter().copied());
            if let Some(cb) = cb
                && !self.is_ancestor(id, cb)
            {
                if let Some(cb_node) = self.node_mut(cb) {
                    cb_node.hoisted.retain(|&h| h != desc);
                }
                if let Some(desc_node) = self.node_mut(desc) {
                    desc_node.containing_block = None;
                }
                invalidated_cbs.push(cb);
            }
        }
        if let Some(node) = self.node_mut(parent) {
            node.children.retain(|&child| child != id);
        }
        if let Some(node) = self.node_mut(id) {
            node.parent = None;
        }
        self.forget_painted(id);
        self.mark_layout(parent);
        for cb in invalidated_cbs {
            self.mark_layout(cb);
        }
    }

    /// What `id` and the views under it drew is damage, and is drawn no
    /// more until they are painted again.
    fn forget_painted(&mut self, id: AnyViewId) {
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            let Some(node) = self.node_mut(id) else {
                continue;
            };
            let painted = node.painted.take();
            node.needs_paint = true;
            stack.extend(node.children.iter().copied());
            if let Some(painted) = painted {
                self.damage.push((painted.layer, painted.drawn()));
            }
        }
    }

    /// Removes `id` and the views under it from the tree.
    pub fn remove(&mut self, id: impl Into<AnyViewId>) {
        let id = id.into();
        assert!(id != self.root, "the root stays");
        if !self.contains(id) {
            return;
        }
        self.detach(id);
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            let slot = &mut self.slots[id.slot()];
            let Some(node) = slot.node.take() else {
                continue;
            };
            stack.extend(node.children);
            self.views[id.slot()] = None;
            // A slot whose generation has run out isn't used again: an id
            // of one of its old views would find the next.
            if let Some(next) = slot.generation.checked_add(1) {
                slot.generation = next;
                self.free.push(id.index);
            }
        }
        // The focus, the capture and the views hovered may still name a
        // removed view: what reads them asks whether it is still there,
        // and its id finds nothing (not even a later view in its slot).
        // Not so what was on its way: no frame is wanted for it.
        let mut animating = std::mem::take(&mut self.animating);
        let mut moving = std::mem::take(&mut self.moving);
        animating.retain(|&id| self.contains(id));
        moving.retain(|&id| self.contains(id));
        (self.animating, self.moving) = (animating, moving);
        self.rest_clock_if_still();
    }

    pub fn style(&self, id: impl Into<AnyViewId>) -> Option<&Style> {
        Some(&self.node(id.into())?.style)
    }

    /// How `id` is laid out among its siblings, and its children within
    /// it (taffy's `Style`: flex or grid containers; a view without
    /// children is sized by its `measure`).
    pub fn set_style(&mut self, id: impl Into<AnyViewId>, style: Style) {
        let id = id.into();
        if let Some(node) = self.node_mut(id) {
            node.style = style;
            self.mark_layout(id);
        }
    }

    /// `id`'s bounds as last laid out, in its parent's coordinates: where it
    /// is, or is on its way to ([`Element::animate_moves`]).
    pub fn bounds(&self, id: impl Into<AnyViewId>) -> Option<RectF> {
        Some(self.node(id.into())?.bounds)
    }

    /// `id`'s bounds as last laid out, in the tree's coordinates: moved by
    /// the scroll offsets of the views around it, but not by what is on its
    /// way there ([`Element::animate_moves`], [`View::layer_transition`]).
    pub fn absolute_bounds(&self, id: impl Into<AnyViewId>) -> Option<RectF> {
        let id = id.into();
        let bounds = self.node(id)?.bounds;
        let laid_out = |node: &Node| PointF::new(node.bounds.x, node.bounds.y);
        let origin = self.absolute_origin(id, laid_out)?;
        Some(RectF::new(origin.x, origin.y, bounds.width, bounds.height))
    }

    /// `id`'s top left in the tree's coordinates, each view's in its
    /// containing block's as `at` says.
    fn absolute_origin(&self, mut id: AnyViewId, at: impl Fn(&Node) -> PointF) -> Option<PointF> {
        let mut origin = PointF::new(0.0, 0.0);
        loop {
            let node = self.node(id)?;
            let at = at(node);
            origin.x += at.x;
            origin.y += at.y;
            match node.containing_block.or(node.parent) {
                Some(parent) => {
                    if let Some(offset) = self.scroll_offset(parent) {
                        origin.x -= offset.x;
                        origin.y -= offset.y;
                    }
                    id = parent;
                }
                None if id == self.root => return Some(origin),
                // Not under the root: nowhere.
                None => return None,
            }
        }
    }

    /// Whether `id` paints to a layer of its own ([`View::paints_to_layer`]).
    fn paints_to_layer(&self, id: AnyViewId) -> bool {
        self.views
            .get(id.slot())
            .and_then(|view| view.as_deref())
            .is_some_and(|view| view.paints_to_layer())
    }

    /// Whether `id` is `ancestor` or under it.
    pub fn is_within(&self, id: impl Into<AnyViewId>, ancestor: impl Into<AnyViewId>) -> bool {
        let (id, ancestor) = (id.into(), ancestor.into());
        self.contains(id) && self.is_ancestor(ancestor, id)
    }

    /// How far `id` scrolls its children, if it does
    /// ([`View::scroll_offset`]).
    fn scroll_offset(&self, id: AnyViewId) -> Option<PointF> {
        self.views.get(id.slot())?.as_deref()?.scroll_offset()
    }

    /// `id` and its ancestors are laid out again: their taffy caches are
    /// stale.
    fn mark_layout(&mut self, id: AnyViewId) {
        self.needs_layout = true;
        let mut at = Some(id);
        while let Some(id) = at {
            let Some(node) = self.node_mut(id) else {
                break;
            };
            node.cache.clear();
            at = node.parent;
        }
    }

    // --- Views --------------------------------------------------------------

    /// The view `id` names, if it is still in the tree.
    pub fn get<T: View<A>>(&self, id: ViewId<T>) -> Option<&T> {
        let id = id.any();
        self.node(id)?;
        let view: &dyn Any = self.views[id.slot()].as_deref()?;
        view.downcast_ref()
    }

    /// Changes the view `id` names from outside the tree: `change` gets it
    /// and a context to say what of it changed (as an event handler does),
    /// and its result is returned. `None` if the view is gone.
    pub fn update<T: View<A>, R>(
        &mut self,
        id: ViewId<T>,
        change: impl FnOnce(&mut T, &mut EventCtx<'_, A>) -> R,
    ) -> Option<R> {
        let any = id.any();
        self.call(any, |view, ctx| {
            let view: &mut dyn Any = view;
            let view = view.downcast_mut::<T>().expect("a ViewId<T> names a T");
            change(view, ctx)
        })
    }

    /// Calls the view `id` with a context, then does what it asked.
    fn call<R>(
        &mut self,
        id: AnyViewId,
        f: impl FnOnce(&mut dyn View<A>, &mut EventCtx<'_, A>) -> R,
    ) -> Option<R> {
        let node = self.node(id)?;
        let (size, content_size) = (node.bounds.size(), node.content_size);
        let focused = self.focused == Some(id);
        let view = self.views[id.slot()].as_deref_mut()?;
        let mut ctx = EventCtx {
            shared: &mut self.shared,
            size,
            content_size,
            focused,
            requests: Requests::default(),
        };
        let result = f(view, &mut ctx);
        let requests = ctx.requests;
        self.apply(id, requests);
        Some(result)
    }

    fn apply(&mut self, id: AnyViewId, requests: Requests) {
        if requests.layout {
            self.mark_layout(id);
        }
        if requests.paint
            && let Some(node) = self.node_mut(id)
        {
            node.needs_paint = true;
        }
        match requests.focus {
            Some(true) => self.set_focus(Some(id)),
            Some(false) if self.focused == Some(id) => self.set_focus(None),
            _ => {}
        }
        if requests.animation_frame && !self.animating.contains(&id) {
            self.animating.push(id);
        }
    }

    // --- Animation ----------------------------------------------------------

    /// What is animated from now on: nothing, unless this says otherwise.
    /// What is on its way and shouldn't be is there at the next frame.
    pub fn set_animation_mode(&mut self, mode: AnimationMode) {
        self.shared.animation_mode = mode;
    }

    pub fn animation_mode(&self) -> AnimationMode {
        self.shared.animation_mode
    }

    /// Whether a view has something on its way, or is itself: whoever
    /// drives the tree calls [`ViewTree::animation_frame`] at the display's
    /// next frame, then paints. While nothing is, no frame is needed.
    pub fn wants_animation_frame(&self) -> bool {
        !self.animating.is_empty() || self.is_moving()
    }

    /// Whether a view is on its way to another place
    /// ([`Element::animate_moves`]), or a layer in or out
    /// ([`View::layer_transition`]): what is under a point may change with
    /// the next frame.
    pub fn is_moving(&self) -> bool {
        !self.moving.is_empty() || self.transitions.iter().any(Transition::is_running)
    }

    /// A frame for `time_ms`, on any clock that goes on from one to the
    /// next, on a display that has one each `interval_ms`: what is on its
    /// way goes on by the time since the frame before. The first goes on by
    /// one interval, so that it already shows a change.
    pub fn animation_frame(&mut self, time_ms: f64, interval_ms: f64) {
        let elapsed_ms = match self.last_frame_ms.replace(time_ms) {
            Some(last) => time_ms - last,
            None => interval_ms,
        };
        self.step_animations(AnimationStep::new(elapsed_ms, self.shared.animation_mode));
    }

    /// What is on its way is there at once: while the user drags an edge,
    /// what it moves stays with the pointer. (A new size of the tree does
    /// so by itself.)
    pub fn finish_animations(&mut self) {
        self.step_animations(AnimationStep::new(0.0, AnimationMode::Off));
    }

    /// The layer of `view` is at the next paint where it is shown, or gone,
    /// at once, whatever its [`View::layer_transition`] says: for when it is
    /// something else of what is shown that changes, the view with it.
    pub fn skip_transition(&mut self, view: impl Into<AnyViewId>) {
        self.skipped.push(view.into());
    }

    fn step_animations(&mut self, step: AnimationStep) {
        for id in std::mem::take(&mut self.animating) {
            // Those not there yet ask for the next.
            self.call(id, |view, ctx| view.on_animation_frame(ctx, step));
        }
        let mut moving = std::mem::take(&mut self.moving);
        moving.retain(|&id| {
            let Some(node) = self.node_mut(id) else {
                return false;
            };
            node.on_its_way = node.on_its_way.and_then(|(mut x, mut y)| {
                x.advance(step);
                y.advance(step);
                (x.is_running() || y.is_running()).then_some((x, y))
            });
            node.on_its_way.is_some()
        });
        self.moving = moving;
        for transition in &mut self.transitions {
            transition.step(step);
        }
        self.rest_clock_if_still();
    }

    /// Nothing is on its way: the next to start does so at its own first
    /// frame, however long after the last one.
    fn rest_clock_if_still(&mut self) {
        if !self.wants_animation_frame() {
            self.last_frame_ms = None;
        }
    }

    // --- Description --------------------------------------------------------

    /// Makes the tree what `root` describes: `root` is the tree's root (a
    /// [`Container`]), its children the root's. The views described before
    /// are kept where the same type is at the same key (or place, among
    /// siblings without keys), given the new props only if they changed,
    /// moved if they moved; the others are made, or removed. The root's
    /// children are the description's: don't add views to the root by
    /// hand as well.
    pub fn describe(&mut self, root: Element<A>) {
        assert!(
            root.props.view_type() == std::any::TypeId::of::<Container>(),
            "the root is a container"
        );
        if self.described_root_style.as_ref() != Some(&root.style) {
            self.set_style(self.root, root.style.clone());
            self.described_root_style = Some(root.style);
        }
        let old = std::mem::take(&mut self.described);
        self.described = self.reconcile_children(self.root, old, root.children);
        self.names.clear();
        let mut stack: Vec<&Mounted<A>> = self.described.iter().collect();
        while let Some(mounted) = stack.pop() {
            if let Some(name) = mounted.name {
                let unique = self.names.insert(name, mounted.id).is_none();
                debug_assert!(unique, "two views named {name}");
            }
            stack.extend(&mounted.children);
        }
    }

    /// The described view named `name`, if it is a `T`.
    pub fn find<T: View<A>>(&self, name: &str) -> Option<ViewId<T>> {
        let id = *self.names.get(name)?;
        let view: &dyn Any = self.views[id.slot()].as_deref()?;
        view.is::<T>().then(|| ViewId::new(id))
    }

    /// `parent`'s children as `new` describes them, from `old`.
    fn reconcile_children(
        &mut self,
        parent: AnyViewId,
        old: Vec<Mounted<A>>,
        new: Vec<Element<A>>,
    ) -> Vec<Mounted<A>> {
        let mut keyed: HashMap<ElementKey, Mounted<A>> = HashMap::new();
        let mut unkeyed: VecDeque<Mounted<A>> = VecDeque::new();
        // Those not described anymore go first: what is after them is then
        // where it belongs among its siblings, and isn't put there anew.
        let keys: HashSet<&ElementKey> = new.iter().filter_map(|new| new.key.as_ref()).collect();
        let without_key = new.iter().filter(|new| new.key.is_none()).count();
        for mounted in old {
            match mounted.key.clone() {
                Some(key) if keys.contains(&key) => {
                    keyed.insert(key, mounted);
                }
                None if unkeyed.len() < without_key => unkeyed.push_back(mounted),
                _ => self.remove(mounted.id),
            }
        }
        let mut out = Vec::with_capacity(new.len());
        for (index, element) in new.into_iter().enumerate() {
            let candidate = match &element.key {
                Some(key) => keyed.remove(key),
                None => unkeyed.pop_front(),
            };
            let mounted = match candidate {
                Some(mounted) if mounted.props.view_type() == element.props.view_type() => {
                    self.update_mounted(mounted, element)
                }
                Some(mounted) => {
                    self.remove(mounted.id);
                    self.mount(element)
                }
                None => self.mount(element),
            };
            let is_new = self.parent(mounted.id).is_none();
            if self.children(parent).get(index) != Some(&mounted.id) {
                self.insert_child(parent, index, mounted.id);
            }
            if is_new {
                self.call(mounted.id, |view, ctx| view.on_added(ctx));
            }
            out.push(mounted);
        }
        out
    }

    /// A new view for `element`, and for its children.
    fn mount(&mut self, element: Element<A>) -> Mounted<A> {
        let view = element.props.create(&mut CreateCtx {
            shared: &mut self.shared,
        });
        let id = self.insert_boxed(view);
        self.set_style(id, element.style.clone());
        self.set_moves(id, element.moves);
        let children = element
            .children
            .into_iter()
            .map(|child| {
                let child = self.mount(child);
                self.append_child(id, child.id);
                child
            })
            .collect();
        Mounted {
            id,
            key: element.key,
            name: element.name,
            props: element.props,
            style: element.style,
            children,
        }
    }

    /// `mounted`'s view as `element` describes it now.
    fn update_mounted(&mut self, mut mounted: Mounted<A>, element: Element<A>) -> Mounted<A> {
        let id = mounted.id;
        if element.style != mounted.style {
            self.set_style(id, element.style.clone());
            mounted.style = element.style;
        }
        self.set_moves(id, element.moves);
        if !element.props.same(&*mounted.props) {
            let props = &element.props;
            self.call(id, |view, ctx| props.update(view, ctx));
            mounted.props = element.props;
        }
        mounted.name = element.name;
        mounted.children = self.reconcile_children(id, mounted.children, element.children);
        mounted
    }

    fn set_moves(&mut self, id: AnyViewId, moves: Option<Motion>) {
        if let Some(node) = self.node_mut(id) {
            node.moves = moves;
        }
    }

    // --- Layout -------------------------------------------------------------

    /// Lays the tree out, if anything changed that may move or size a view.
    pub fn layout(&mut self) {
        if !self.needs_layout {
            return;
        }
        self.needs_layout = false;
        let (width, height) = (self.size.width, self.size.height);
        let inputs = LayoutInput {
            run_mode: RunMode::PerformLayout,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: taffy::Size {
                width: Some(width),
                height: Some(height),
            },
            known_dimensions_are_definite: taffy::Size {
                width: true,
                height: true,
            },
            parent_size: taffy::Size {
                width: Some(width),
                height: Some(height),
            },
            available_space: taffy::Size {
                width: AvailableSpace::Definite(width),
                height: AvailableSpace::Definite(height),
            },
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let root = self.root;
        {
            let mut pass = LayoutPass {
                root: node_id(root),
                views: &mut self.views,
                slots: &mut self.slots,
                shared: &mut self.shared,
            };
            pass.compute_child_layout(node_id(root), inputs);
        }
        // The root is where the tree is; every other view where taffy put
        // it. One whose size changed paints again; one whose size or
        // content's changed hears it.
        let mut resized = Vec::new();
        // Those that go to where they are now, rather than being there, and
        // where they were drawn.
        let mut moves = Vec::new();
        let mut stack = vec![(root, true)];
        while let Some((id, shown)) = stack.pop() {
            let node = self.node_mut(id).expect("a child of the tree");
            let shown = shown && node.style.display != Display::None;
            if let Some(motion) = node.moves
                && shown
                && node.shown
            {
                moves.push((id, motion, node.drawn_at()));
            } else {
                node.on_its_way = None;
            }
            node.shown = shown;
            let bounds = if id == root {
                RectF::new(0.0, 0.0, width, height)
            } else {
                let layout = node.layout;
                RectF::new(
                    layout.location.x,
                    layout.location.y,
                    layout.size.width,
                    layout.size.height,
                )
            };
            // Its scrollable overflow's far edges (the content's border
            // boxes and the padding after them, from its top left).
            let overflow = node.layout.scrollable_overflow_rect.rect();
            let content_size = SizeF::new(overflow.right, overflow.bottom);
            if bounds.size() != node.bounds.size() {
                node.needs_paint = true;
            }
            if bounds.size() != node.bounds.size() || content_size != node.content_size {
                resized.push(id);
            }
            node.bounds = bounds;
            node.content_size = content_size;
            stack.extend(node.children.iter().map(|&child| (child, shown)));
        }
        let scrolled = moves.iter().map(|&(id, ..)| self.scroll_offset_around(id));
        let scrolled: Vec<PointF> = scrolled.collect();
        for id in resized {
            self.call(id, |view, ctx| view.on_layout(ctx));
        }
        // With a new size, everything is where it belongs at once.
        let mode = if self.needs_full_paint {
            AnimationMode::Off
        } else {
            self.shared.animation_mode
        };
        self.moving.clear();
        for ((id, motion, from), scrolled) in moves.into_iter().zip(scrolled) {
            // A list that got too short to be scrolled that far went back:
            // what it scrolls goes on from where it was seen.
            let now = self.scroll_offset_around(id);
            let node = self.node_mut(id).expect("just laid out");
            let to = node.bounds;
            let (mut x, mut y) = node
                .on_its_way
                .unwrap_or_else(|| (Animated::new(from.x), Animated::new(from.y)));
            x.shift(now.x - scrolled.x);
            y.shift(now.y - scrolled.y);
            x.go_to(to.x, motion, mode);
            y.go_to(to.y, motion, mode);
            let running = x.is_running() || y.is_running();
            node.on_its_way = running.then_some((x, y));
            if running {
                self.moving.push(id);
            }
        }
        self.rest_clock_if_still();
    }

    /// How far what `id` is in scrolls it.
    fn scroll_offset_around(&self, id: AnyViewId) -> PointF {
        let around = self
            .node(id)
            .and_then(|node| node.containing_block.or(node.parent));
        around
            .and_then(|around| self.scroll_offset(around))
            .unwrap_or_default()
    }

    // --- Painting -----------------------------------------------------------

    /// Lays out and paints what changed since the last frame; `None` if
    /// nothing did. Each view's recording is kept and drawn again where
    /// the view is now, until it asks to paint again.
    pub fn paint(&mut self) -> Option<Frame> {
        let frame = self.paint_changed();
        if self.check_recordings {
            let stale = self.stale_views();
            assert!(
                stale.is_empty(),
                "views changed without asking to be painted again: {stale:?}"
            );
        }
        frame
    }

    fn paint_changed(&mut self) -> Option<Frame> {
        self.layout();
        let full = std::mem::take(&mut self.needs_full_paint);
        let mut damage = std::mem::take(&mut self.damage);
        let mut changed = full || !damage.is_empty();
        let mut layers = vec![LayerBuild {
            place: LayerPlace {
                owner: None,
                size: self.size,
                origin: PointF::new(0.0, 0.0),
                clip: None,
                transition: None,
                effect: None,
                leaving: false,
            },
            list: DisplayItemList::new(),
            damage: Vec::new(),
        }];
        // Nothing comes in or goes out over some frames with a new size: it
        // would be where it isn't laid out anymore.
        let mode = if full {
            AnimationMode::Off
        } else {
            self.shared.animation_mode
        };
        for transition in &mut self.transitions {
            if self.skipped.contains(&transition.view) {
                transition.step(AnimationStep::new(0.0, AnimationMode::Off));
            }
        }
        // The views whose layers were on their way out, and are shown again.
        let mut back = Vec::new();
        // A view, where its parent is in their layer, and that layer.
        let mut stack = vec![(self.root, PointF::new(0.0, 0.0), 0)];
        while let Some((id, parent_origin, layer)) = stack.pop() {
            let node = self.node(id).expect("a child of the tree");
            if node.style.display == Display::None {
                if node.painted.is_some() {
                    changed = true;
                    self.forget_painted(id);
                    damage.append(&mut self.damage);
                }
                continue;
            }
            let at = node.drawn_at();
            let mut origin = PointF::new(parent_origin.x + at.x, parent_origin.y + at.y);
            // A view that paints to a layer starts one, at its top left.
            let mut layer = layer;
            if self.paints_to_layer(id) {
                debug_assert!(self.scroll_offset(id).is_none(), "a layer, or a scroller");
                let around = layers[layer].place;
                let index = layers.len();
                let size = node.bounds.size();
                let at = PointF::new(around.origin.x + origin.x, around.origin.y + origin.y);
                let mode = self.transition_mode(id, mode);
                let transition = self.transition_of_shown(id, size, at, mode, &mut back);
                debug_assert!(
                    transition.is_none() || around.transition.is_none(),
                    "a transition in another"
                );
                layers.push(LayerBuild {
                    place: LayerPlace {
                        owner: Some(id),
                        size,
                        origin: at,
                        clip: around.clip,
                        transition: transition.or(around.transition),
                        effect: None,
                        leaving: false,
                    },
                    list: DisplayItemList::new(),
                    damage: Vec::new(),
                });
                layer = index;
                origin = PointF::new(0.0, 0.0);
            }
            let node = self.node(id).expect("a child of the tree");
            let owner = layers[layer].place.owner;
            let repaint = node.needs_paint || node.painted.is_none();
            if repaint {
                let painted = self.paint_view(id, owner, origin);
                let node = self.node_mut(id).expect("a child of the tree");
                if let Some(old) = node.painted.replace(painted) {
                    damage.push((old.layer, old.drawn()));
                }
                changed = true;
                damage.push((owner, node.painted.as_ref().expect("just painted").drawn()));
            } else {
                let node = self.node_mut(id).expect("a child of the tree");
                let painted = node.painted.as_mut().expect("painted before");
                if painted.origin != origin || painted.layer != owner {
                    // Moved: where it was and where it is.
                    damage.push((painted.layer, painted.drawn()));
                    painted.origin = origin;
                    painted.layer = owner;
                    damage.push((owner, painted.drawn()));
                    changed = true;
                }
            }
            let node = self.node(id).expect("a child of the tree");
            let painted = node.painted.as_ref().expect("painted");
            layers[layer]
                .list
                .push_list_at(&painted.list, origin.x, origin.y);
            // A view that scrolls has its children in a layer of its own,
            // over its parent's, cut to it and moved by its offset.
            let (child_origin, child_layer) = match self.scroll_offset(id) {
                Some(offset) => {
                    let around = layers[layer].place;
                    let at = RectF::new(
                        around.origin.x + origin.x,
                        around.origin.y + origin.y,
                        node.bounds.width,
                        node.bounds.height,
                    );
                    let clip = around.clip.map_or(at, |clip| clip.intersect(&at));
                    let content = node.content_size;
                    let index = layers.len();
                    layers.push(LayerBuild {
                        place: LayerPlace {
                            owner: Some(id),
                            size: SizeF::new(
                                content.width.max(at.width),
                                content.height.max(at.height),
                            ),
                            origin: PointF::new(at.x - offset.x, at.y - offset.y),
                            clip: Some(clip),
                            transition: around.transition,
                            effect: None,
                            leaving: false,
                        },
                        list: DisplayItemList::new(),
                        damage: Vec::new(),
                    });
                    (PointF::new(0.0, 0.0), index)
                }
                None => (origin, layer),
            };
            // Out-of-flow descendants claimed by this containing block paint
            // over its in-flow children (pushed first onto the LIFO stack so
            // they pop last); in-flow children claimed by an ancestor are
            // painted by that containing block instead.
            let hoisted = node.hoisted.clone();
            let in_flow: Vec<AnyViewId> = node
                .children
                .iter()
                .copied()
                .filter(|&child| {
                    self.node(child)
                        .is_some_and(|child| child.containing_block.is_none())
                })
                .collect();
            stack.extend(
                hoisted
                    .into_iter()
                    .rev()
                    .map(|child| (child, child_origin, child_layer)),
            );
            stack.extend(
                in_flow
                    .into_iter()
                    .rev()
                    .map(|child| (child, child_origin, child_layer)),
            );
        }
        let leaving = self.update_transitions(&mut layers, mode);
        self.skipped.clear();
        let places = layers.iter().map(|layer| layer.place);
        let places = places.chain(leaving.iter().map(|(place, _)| *place));
        if !places.eq(self.layers.iter().map(|(place, _)| *place)) {
            changed = true;
        }
        if !changed {
            return None;
        }
        // Each layer's damage within it (an op that may draw anywhere
        // damages it all); a layer gone has none.
        for (owner, rect) in damage {
            if let Some(layer) = layers.iter_mut().find(|layer| layer.place.owner == owner) {
                let rect = rect.intersect(&RectF::from_size(layer.place.size));
                if !rect.is_empty() {
                    layer.damage.push(rect);
                }
            }
        }
        let before = std::mem::take(&mut self.layers);
        let mut drawn: Vec<(DrawnLayer, Option<Arc<[RectF]>>)> = layers
            .into_iter()
            .map(|mut layer| {
                layer.list.finalize();
                layer.damage.dedup();
                let place = layer.place;
                // Drawn whole: the tree's after a new size, or a layer new,
                // of a new size, or that was on its way out, and not kept up
                // to date.
                let whole = match place.owner {
                    None => full,
                    Some(_) => {
                        place.transition.is_some_and(|view| back.contains(&view))
                            || !before
                                .iter()
                                .any(|(old, _)| old.owner == place.owner && old.size == place.size)
                    }
                };
                let invalidation = (!whole).then(|| layer.damage.into());
                ((place, Arc::new(layer.list)), invalidation)
            })
            .collect();
        // Those on their way out are as they were, under what is shown now.
        drawn.splice(
            1..1,
            leaving
                .into_iter()
                .map(|layer| (layer, Some(Arc::from([])))),
        );
        let frame = Frame {
            layers: drawn
                .iter()
                .map(|((place, list), invalidation)| FrameLayer {
                    owner: place.owner,
                    size: place.size,
                    origin: place.origin,
                    clip: place.clip,
                    display_list: Arc::clone(list),
                    invalidation: invalidation.clone(),
                    effect: place.effect,
                    leaving: place.leaving,
                })
                .collect(),
        };
        self.layers = drawn.into_iter().map(|(layer, _)| layer).collect();
        Some(frame)
    }

    /// What of the transition of `id` is animated, where `mode` is of the
    /// others'.
    fn transition_mode(&self, id: AnyViewId, mode: AnimationMode) -> AnimationMode {
        if self.skipped.contains(&id) {
            AnimationMode::Off
        } else {
            mode
        }
    }

    /// The transition of `id`, if it has one: a view `size` large whose layer
    /// is at `origin` in the tree, and shown. One that wasn't comes in from
    /// now on; one whose layer was on its way out does from there, and is put
    /// in `back`.
    fn transition_of_shown(
        &mut self,
        id: AnyViewId,
        size: SizeF,
        origin: PointF,
        mode: AnimationMode,
        back: &mut Vec<AnyViewId>,
    ) -> Option<AnyViewId> {
        let how = self.views[id.slot()].as_deref()?.layer_transition(size)?;
        // Drawn in another layer until now: it is there already.
        let was_shown = self.node(id)?.painted.is_some();
        match self.transitions.iter_mut().find(|t| t.view == id) {
            Some(transition) => {
                transition.stay(how, origin);
                if transition.leaving.is_some() {
                    transition.come_back(mode);
                    back.push(id);
                }
            }
            None => {
                let mut transition = Transition::new(id, how, origin);
                if !was_shown {
                    transition.enter(mode);
                }
                self.transitions.push(transition);
            }
        }
        Some(id)
    }

    /// Sends out what was drawn of the views with a transition that aren't
    /// shown anymore, and forgets those whose layers have gone. Says in
    /// `layers`, the shown ones', how each is drawn now, and returns those on
    /// their way out.
    fn update_transitions(
        &mut self,
        layers: &mut [LayerBuild],
        mode: AnimationMode,
    ) -> Vec<DrawnLayer> {
        let mut transitions = std::mem::take(&mut self.transitions);
        transitions.retain_mut(|transition| {
            let view = transition.view;
            if layers.iter().any(|l| l.place.transition == Some(view)) {
                return true;
            }
            if self.node(view).is_some_and(|node| node.painted.is_some()) {
                // Shown, in another layer now.
                return false;
            }
            if transition.leaving.is_none() {
                let last = self.layers.iter();
                let last = last.filter(|(place, _)| place.transition == Some(view));
                let mode = self.transition_mode(view, mode);
                transition.leave(last.cloned().collect(), mode);
            }
            !transition.has_left()
        });
        let mut leaving = Vec::new();
        for transition in &transitions {
            let effect = transition.effect();
            for layer in layers.iter_mut() {
                if layer.place.transition == Some(transition.view) {
                    layer.place.effect = effect;
                }
            }
            for (place, list) in transition.leaving.iter().flatten() {
                let place = LayerPlace {
                    effect,
                    leaving: true,
                    ..*place
                };
                leaving.push((place, Arc::clone(list)));
            }
        }
        self.transitions = transitions;
        self.rest_clock_if_still();
        leaving
    }

    /// Records what `id` draws, to be put at `origin` in `layer`.
    fn paint_view(&mut self, id: AnyViewId, layer: Option<AnyViewId>, origin: PointF) -> Painted {
        let list = self.record(id);
        let node = self.node_mut(id).expect("a child of the tree");
        node.needs_paint = false;
        Painted {
            list,
            layer,
            origin,
        }
    }

    fn record(&mut self, id: AnyViewId) -> DisplayItemList {
        let size = self.node(id).expect("a child of the tree").bounds.size();
        let focused = self.focused == Some(id);
        let mut list = DisplayItemList::record();
        if let Some(view) = self.views[id.slot()].as_deref_mut() {
            let mut ctx = PaintCtx {
                shared: &mut self.shared,
                size,
                focused,
            };
            view.paint(&mut ctx, &mut list);
        }
        list.finalize();
        list
    }

    /// The views whose kept recording isn't what they would record now:
    /// one changed without asking to paint again. For tests: a view
    /// should list none after a paint.
    pub fn stale_views(&mut self) -> Vec<AnyViewId> {
        let ids: Vec<AnyViewId> = self.descendants(self.root);
        ids.into_iter()
            .filter(|&id| {
                let fresh = self.record(id);
                self.node(id)
                    .and_then(|node| node.painted.as_ref())
                    .is_some_and(|painted| painted.list != fresh)
            })
            .collect()
    }

    /// Every view of type `T` in the tree, in paint order (an earlier one
    /// under a later one).
    pub fn find_all<T: View<A>>(&self) -> Vec<ViewId<T>> {
        self.descendants(self.root)
            .into_iter()
            .filter(|&id| {
                self.views[id.slot()]
                    .as_deref()
                    .is_some_and(|view| (view as &dyn Any).is::<T>())
            })
            .map(ViewId::new)
            .collect()
    }

    /// `id` and every view under it, parents first.
    fn descendants(&self, id: AnyViewId) -> Vec<AnyViewId> {
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(self.children(id).iter().rev().copied());
        }
        out
    }

    /// [`Self::descendants`] but for those hidden (`Display::None`), with
    /// what is under them.
    fn shown_descendants(&self, id: AnyViewId) -> Vec<AnyViewId> {
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            let Some(node) = self.node(id) else {
                continue;
            };
            if node.style.display == Display::None {
                continue;
            }
            out.push(id);
            stack.extend(node.children.iter().rev().copied());
        }
        out
    }

    // --- Hit testing and events ---------------------------------------------

    /// The deepest view at `point` (the tree's coordinates) that is hit,
    /// and `point` in its coordinates: later children before earlier ones,
    /// children before their parent.
    pub fn hit_test(&self, point: PointF) -> Option<(AnyViewId, PointF)> {
        self.hit_test_in(self.root, point)
    }

    fn hit_test_in(&self, id: AnyViewId, point: PointF) -> Option<(AnyViewId, PointF)> {
        let node = self.node(id)?;
        if node.style.display == Display::None {
            return None;
        }
        // It, or its layer, may be on its way: what is hit is where it is
        // drawn.
        let at = node.drawn_at();
        let point = match self.transitions.iter().find(|t| t.view == id) {
            Some(transition) => transition.to_layout(point, at)?,
            None => point,
        };
        let local = PointF::new(point.x - at.x, point.y - at.y);
        let in_bounds = RectF::from_size(node.bounds.size()).contains(local);
        let scroll = self.scroll_offset(id);
        // A scroll container clips everything inside it, including hoisted
        // out-of-flow descendants; a non-scrolling containing block allows
        // out-of-flow descendants to extend past its bounds.
        if scroll.is_some() && !in_bounds {
            return None;
        }
        // Its children where it has scrolled them.
        let offset = scroll.unwrap_or_default();
        let in_children = PointF::new(local.x + offset.x, local.y + offset.y);
        for &child in node.hoisted.iter().rev() {
            if let Some(hit) = self.hit_test_in(child, in_children) {
                return Some(hit);
            }
        }
        if !in_bounds {
            return None;
        }
        for &child in node.children.iter().rev() {
            if self
                .node(child)
                .is_some_and(|child| child.containing_block.is_some())
            {
                continue;
            }
            if let Some(hit) = self.hit_test_in(child, in_children) {
                return Some(hit);
            }
        }
        let view = self.views[id.slot()].as_deref()?;
        view.hit_test(local).then_some((id, local))
    }

    /// `point`, in the tree's coordinates, in `id`'s, where it is drawn now.
    fn to_local(&self, id: AnyViewId, mut point: PointF) -> Option<PointF> {
        for transition in &self.transitions {
            if self.is_within(id, transition.view) {
                let origin = self.absolute_origin(transition.view, Node::drawn_at)?;
                point = transition.to_layout(point, origin)?;
            }
        }
        let origin = self.absolute_origin(id, Node::drawn_at)?;
        Some(PointF::new(point.x - origin.x, point.y - origin.y))
    }

    /// `id` and its ancestors, from the root down.
    fn path(&self, id: AnyViewId) -> Vec<AnyViewId> {
        let mut path = vec![id];
        let mut at = id;
        while let Some(parent) = self.parent(at) {
            path.push(parent);
            at = parent;
        }
        path.reverse();
        path
    }

    /// The pointer, in the tree's coordinates: to the view that has
    /// captured it, or else to the view under it, then up its ancestors
    /// until one handles it. A press handled captures the pointer for its
    /// handler until that button comes up. The views under the pointer
    /// hear that they are hovered, or no more.
    pub fn pointer(&mut self, event: PointerEvent) -> Handled {
        let hit = self.hit_test(event.position());
        self.set_hovered(hit.map(|(id, _)| id));
        if let PointerEvent::Wheel { .. } = event {
            // To what is under the pointer, whatever has captured it.
            let handled = match hit {
                Some((target, _)) => self.bubble_pointer(target, event),
                None => Handled::No,
            };
            // What is under it may have scrolled.
            let hit = self.hit_test(event.position());
            self.set_hovered(hit.map(|(id, _)| id));
            return handled;
        }
        let captured = self
            .captured
            .filter(|(id, _)| self.contains(*id))
            .map(|(id, _)| id);
        let handled = match captured {
            Some(id) => {
                let local = self.to_local(id, event.position()).unwrap_or_default();
                self.call(id, |view, ctx| view.on_pointer(ctx, &event.at(local)))
                    .unwrap_or(Handled::No)
            }
            None => match hit {
                Some((target, _)) => self.bubble_pointer(target, event),
                None => Handled::No,
            },
        };
        if let PointerEvent::Up { button, .. } = event
            && self.captured.is_some_and(|(_, with)| with == button)
        {
            self.captured = None;
        }
        handled
    }

    fn bubble_pointer(&mut self, target: AnyViewId, event: PointerEvent) -> Handled {
        let mut at = Some(target);
        while let Some(id) = at {
            let local = self.to_local(id, event.position()).unwrap_or_default();
            let handled = self
                .call(id, |view, ctx| view.on_pointer(ctx, &event.at(local)))
                .unwrap_or(Handled::No);
            if handled.is_handled() {
                if let PointerEvent::Down { button, .. } = event
                    && self.captured.is_none()
                {
                    self.captured = Some((id, button));
                }
                return Handled::Yes;
            }
            at = self.parent(id);
        }
        Handled::No
    }

    /// The pointer left the tree (it is over something else, or out of the
    /// window): nothing in the tree is hovered.
    pub fn pointer_left(&mut self) {
        self.set_hovered(None);
    }

    /// The view that has captured the pointer, if any.
    pub fn captured(&self) -> Option<AnyViewId> {
        self.captured
            .map(|(id, _)| id)
            .filter(|&id| self.contains(id))
    }

    /// The views from the root down to `target` are hovered, the others
    /// not: those that left hear it first, deepest first; then those that
    /// came, outermost first.
    fn set_hovered(&mut self, target: Option<AnyViewId>) {
        let now = target.map(|id| self.path(id)).unwrap_or_default();
        let before = std::mem::replace(&mut self.hovered, now.clone());
        for &id in before.iter().rev().filter(|id| !now.contains(id)) {
            self.call(id, |view, ctx| view.on_hover(ctx, false));
        }
        for &id in now.iter().filter(|id| !before.contains(id)) {
            self.call(id, |view, ctx| view.on_hover(ctx, true));
        }
    }

    /// What the pointer looks like at `point`: as the view that has
    /// captured it says, or else the view under it.
    pub fn cursor(&self, point: PointF) -> Cursor {
        let target = match self.captured() {
            Some(id) => self.to_local(id, point).map(|local| (id, local)),
            None => self.hit_test(point),
        };
        target
            .and_then(|(id, local)| Some(self.views[id.slot()].as_deref()?.cursor(local)))
            .unwrap_or_default()
    }

    /// The view that has the keys.
    pub fn focused(&self) -> Option<AnyViewId> {
        self.focused.filter(|&id| self.contains(id))
    }

    /// Gives the keys to `id` (`None`: to no view); the view that had them
    /// hears it first.
    pub fn set_focus(&mut self, id: Option<AnyViewId>) {
        let id = id.filter(|&id| self.contains(id));
        if id == self.focused {
            return;
        }
        if let Some(old) = std::mem::replace(&mut self.focused, id) {
            self.call(old, |view, ctx| view.on_focus(ctx, false));
        }
        if let Some(new) = id {
            self.call(new, |view, ctx| view.on_focus(ctx, true));
        }
    }

    /// Gives the focus to the view in `within` that Tab goes to from the
    /// focused one: the next one it stops at ([`View::is_focusable`]) in
    /// the order they are drawn, or `backwards` the one before, around the
    /// ends. If the focus is elsewhere, to the first, or the last. Returns
    /// which; `None`, the focus where it was, if Tab stops nowhere in it
    /// (Chromium's `FocusManager::AdvanceFocus`).
    pub fn advance_focus(
        &mut self,
        within: impl Into<AnyViewId>,
        backwards: bool,
    ) -> Option<AnyViewId> {
        let mut order = self.shown_descendants(within.into());
        if backwards {
            order.reverse();
        }
        let after = self
            .focused()
            .and_then(|focused| order.iter().position(|&id| id == focused))
            .map_or(0, |at| at.saturating_add(1));
        let (before, after) = order.split_at(after);
        let next = after
            .iter()
            .chain(before)
            .copied()
            .find(|&id| self.is_focusable(id))?;
        self.set_focus(Some(next));
        Some(next)
    }

    fn is_focusable(&self, id: AnyViewId) -> bool {
        self.views[id.slot()]
            .as_deref()
            .is_some_and(|view| view.is_focusable())
    }

    /// A key, to the focused view, then up its ancestors until one handles
    /// it; a Tab none of them does moves the focus, in a view that
    /// [`View::cycles_focus`]. Not handled if no view has the focus.
    pub fn key(&mut self, event: &KeyEvent) -> Handled {
        let handled = self.bubble_focused(|view, ctx| view.on_key(ctx, event));
        if handled.is_handled() {
            return handled;
        }
        self.traverse_focus(event)
    }

    /// Tab, or Shift+Tab, where it goes around. With another modifier it is
    /// a shortcut (Ctrl+Tab, the next tab).
    fn traverse_focus(&mut self, event: &KeyEvent) -> Handled {
        let Modifiers {
            shift,
            ctrl,
            alt,
            meta,
        } = event.modifiers;
        if !event.pressed || event.key != Key::Named(NamedKey::Tab) || ctrl || alt || meta {
            return Handled::No;
        }
        let Some(focused) = self.focused() else {
            return Handled::No;
        };
        let around = self.path(focused).into_iter().rfind(|id| {
            self.views[id.slot()]
                .as_deref()
                .is_some_and(|view| view.cycles_focus())
        });
        let Some(around) = around else {
            return Handled::No;
        };
        self.advance_focus(around, shift);
        // Even with nowhere to go: it doesn't leave a dialog.
        Handled::Yes
    }

    /// The input method's, as a key goes.
    pub fn ime(&mut self, event: &ImeEvent) -> Handled {
        self.bubble_focused(|view, ctx| view.on_ime(ctx, event))
    }

    fn bubble_focused(
        &mut self,
        mut handle: impl FnMut(&mut dyn View<A>, &mut EventCtx<'_, A>) -> Handled,
    ) -> Handled {
        let mut at = self.focused();
        while let Some(id) = at {
            let handled = self
                .call(id, |view, ctx| handle(view, ctx))
                .unwrap_or(Handled::No);
            if handled.is_handled() {
                return Handled::Yes;
            }
            at = self.parent(id);
        }
        Handled::No
    }
}

fn node_id(id: AnyViewId) -> NodeId {
    NodeId::from(id.slot())
}

fn slot_of(id: NodeId) -> usize {
    usize::from(id)
}

/// The tree as taffy sees it while laying out: its nodes by slot, the views
/// (which measure the leaves) and what they share, borrowed apart.
struct LayoutPass<'a, A: App> {
    root: NodeId,
    views: &'a mut [Option<Box<dyn View<A>>>],
    slots: &'a mut [Slot],
    shared: &'a mut Shared<A>,
}

impl<A: App> LayoutPass<'_, A> {
    fn any_id(&self, id: NodeId) -> AnyViewId {
        let slot = slot_of(id);
        AnyViewId {
            index: u32::try_from(slot).expect("fewer than u32::MAX views at once"),
            generation: self.slots[slot].generation,
        }
    }

    fn node(&self, id: NodeId) -> &Node {
        self.slots[slot_of(id)]
            .node
            .as_ref()
            .expect("taffy lays out the tree's nodes")
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.slots[slot_of(id)]
            .node
            .as_mut()
            .expect("taffy lays out the tree's nodes")
    }

    fn compute(&mut self, id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let node = self.node(id);
        let display = node.style.display;
        let has_children = !node.children.is_empty();
        // Under a hidden view, every view is hidden too, whatever its own
        // display (as `TaffyTree` does).
        if inputs.run_mode == RunMode::PerformHiddenLayout || display == Display::None {
            self.clear_hoisted_children(id);
            return compute_hidden_layout(self, id);
        }
        let mut output = match display {
            Display::Flex if has_children => compute_flexbox_layout(self, id, inputs),
            Display::Grid if has_children => compute_grid_layout(self, id, inputs),
            // Block containers aren't laid out yet: none of the views
            // needs one.
            _ => {
                debug_assert!(
                    !has_children,
                    "a view with children is a flex or grid container"
                );
                let index = slot_of(id);
                let style = &self.slots[index]
                    .node
                    .as_ref()
                    .expect("taffy lays out the tree's nodes")
                    .style;
                let view = self.views[index].as_deref_mut();
                let shared = &mut *self.shared;
                compute_leaf_layout(
                    inputs,
                    style,
                    |_, _| 0.0,
                    |known, available| {
                        let Some(view) = view else {
                            return taffy::Size::ZERO;
                        };
                        let size = view.measure(&mut MeasureCtx { shared }, known, available);
                        taffy::Size {
                            width: size.width,
                            height: size.height,
                        }
                    },
                )
            }
        };
        if inputs.run_mode == RunMode::PerformLayout {
            compute_oof_layout(self, id, &mut output);
            // The tree's root is the initial containing block: any out-of-flow
            // descendants not claimed by a positioned ancestor are laid out
            // against the root's size.
            if id == self.root && !output.oof_candidates.is_empty() {
                let candidates = output.oof_candidates.take();
                let direction = self.node(id).style.direction;
                let area = output.oof_positioning_area.unwrap_or(OofPositioningArea {
                    size: output.size,
                    offset: taffy::Point::ZERO,
                });
                let result = compute_oof_layout_for_area(
                    self,
                    id,
                    candidates.as_slice(),
                    area,
                    direction,
                    ContainingBlockClaims::ALL,
                );
                self.add_hoisted_children(id, &result.hoisted);
            }
        }
        output
    }
}

impl<A: App> TraversePartialTree for LayoutPass<'_, A> {
    type ChildIter<'b>
        = std::iter::Map<std::slice::Iter<'b, AnyViewId>, fn(&AnyViewId) -> NodeId>
    where
        Self: 'b;

    fn child_ids(&self, parent: NodeId) -> Self::ChildIter<'_> {
        self.node(parent)
            .children
            .iter()
            .map((|id: &AnyViewId| node_id(*id)) as fn(&AnyViewId) -> NodeId)
    }

    fn child_count(&self, parent: NodeId) -> usize {
        self.node(parent).children.len()
    }

    fn get_child_id(&self, parent: NodeId, index: usize) -> NodeId {
        node_id(self.node(parent).children[index])
    }
}

impl<A: App> LayoutPartialTree for LayoutPass<'_, A> {
    type CoreContainerStyle<'b>
        = &'b Style
    where
        Self: 'b;
    type CustomIdent = String;

    fn get_core_container_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn set_unrounded_layout(&mut self, id: NodeId, layout: &Layout) {
        self.node_mut(id).layout = *layout;
    }

    fn compute_child_layout(&mut self, id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        compute_cached_layout(self, id, inputs, |pass, id, inputs| {
            pass.compute(id, inputs)
        })
    }
}

impl<A: App> CacheTree for LayoutPass<'_, A> {
    fn cache_get(&self, id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.node(id).cache.get(input)
    }

    fn cache_store(&mut self, id: NodeId, input: &LayoutInput, output: LayoutOutput) {
        self.node_mut(id).cache.store(input, output);
    }

    fn cache_clear(&mut self, id: NodeId) {
        self.node_mut(id).cache.clear();
    }
}

impl<A: App> LayoutFlexboxContainer for LayoutPass<'_, A> {
    type FlexboxContainerStyle<'b>
        = &'b Style
    where
        Self: 'b;
    type FlexboxItemStyle<'b>
        = &'b Style
    where
        Self: 'b;

    fn get_flexbox_container_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn get_flexbox_child_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }
}

impl<A: App> LayoutGridContainer for LayoutPass<'_, A> {
    type GridContainerStyle<'b>
        = &'b Style
    where
        Self: 'b;
    type GridItemStyle<'b>
        = &'b Style
    where
        Self: 'b;

    fn get_grid_container_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn get_grid_child_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn set_detailed_grid_info(&mut self, id: NodeId, info: DetailedGridInfo<String>) {
        self.node_mut(id).grid_info = DetailedLayoutInfo::Grid(Box::new(info));
    }
}

impl<A: App> LayoutContainingBlock for LayoutPass<'_, A> {
    type OofItemStyle<'b>
        = &'b Style
    where
        Self: 'b;

    fn get_oof_item_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn clear_hoisted_children(&mut self, id: NodeId) {
        let cb = self.any_id(id);
        let old = std::mem::take(&mut self.node_mut(id).hoisted);
        for child in old {
            if let Some(slot) = self.slots.get_mut(child.slot())
                && slot.generation == child.generation
                && let Some(node) = &mut slot.node
                && node.containing_block == Some(cb)
            {
                node.containing_block = None;
            }
        }
    }

    fn add_hoisted_children(&mut self, id: NodeId, hoisted: &[NodeId]) {
        let cb = self.any_id(id);
        let children: Vec<AnyViewId> = hoisted.iter().map(|&child| self.any_id(child)).collect();
        for &child in &children {
            if let Some(node) = self.slots[child.slot()].node.as_mut() {
                node.containing_block = Some(cb);
            }
        }
        self.node_mut(id).hoisted.extend(children);
    }

    fn get_detailed_layout_info(&self, id: NodeId) -> &DetailedLayoutInfo<String> {
        &self.node(id).grid_info
    }
}

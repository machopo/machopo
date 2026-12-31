//! What a view is ([`View`]), and what it gets to work with while it
//! measures, paints and handles events: the contexts.

use std::any::Any;

use compositor_paint::DisplayItemList;
use gfx::{PointF, SizeF};
use taffy::{AvailableSpace, Size};

use crate::animation::{Animated, AnimationMode, AnimationStep, Motion};
use crate::event::{Clipboard, Cursor, Handled, ImeEvent, KeyEvent, PointerEvent};
use crate::text::TextContexts;
use crate::transition::LayerTransition;

/// The types a tree's views share: what they send whoever drives the tree,
/// and the theme they paint with. One type for both, so views and contexts
/// take one parameter.
pub trait App: 'static {
    /// What a view sends ([`EventCtx::submit`]), handled once the event
    /// it came from has been: the app's commands.
    type Message: 'static;
    /// The theme views paint with, the app's tokens (see [`crate::Token`]).
    type Theme: 'static;
}

/// A view: a node of the tree that measures, paints and handles events.
/// Where it is, and how it and its children are laid out, is the tree's
/// (its style); a view without children is a leaf, sized by
/// [`View::measure`].
///
/// Everything is in the view's own coordinates: CSS px from its top left.
pub trait View<A: App>: Any {
    /// A leaf's size, within what its parent offers: a known width or
    /// height is fixed, the available space is where it may wrap. The
    /// style's sizes, if set, win over it. None by default.
    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_, A>,
        known: Size<Option<f32>>,
        available: Size<AvailableSpace>,
    ) -> SizeF {
        let _ = (ctx, known, available);
        SizeF::new(0.0, 0.0)
    }

    /// Records the view's own drawing (not its children's: the tree adds
    /// those after it, over it). Called only when the view asked to be
    /// painted again, or its size changed: what it records is kept.
    fn paint(&mut self, ctx: &mut PaintCtx<'_, A>, list: &mut DisplayItemList) {
        let _ = (ctx, list);
    }

    /// Whether `position` is on the view, for hit testing; it is within
    /// the view's bounds. A view that isn't hit passes the point on to
    /// what is under it (its parent's other children, then its parent).
    fn hit_test(&self, position: PointF) -> bool {
        let _ = position;
        true
    }

    /// The view was described into a parent there before it, a new row of a
    /// list, say: not one that came with the list.
    fn on_added(&mut self, ctx: &mut EventCtx<'_, A>) {
        let _ = ctx;
    }

    /// The pointer: over the view, or anywhere while the view has captured
    /// it (by handling a press). One not handled goes on to the parent.
    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, A>, event: &PointerEvent) -> Handled {
        let _ = (ctx, event);
        Handled::No
    }

    /// The pointer came over the view (or one of its children), or left
    /// it.
    fn on_hover(&mut self, ctx: &mut EventCtx<'_, A>, hovered: bool) {
        let _ = (ctx, hovered);
    }

    /// A key, while the view or one of its children has the focus.
    fn on_key(&mut self, ctx: &mut EventCtx<'_, A>, event: &KeyEvent) -> Handled {
        let _ = (ctx, event);
        Handled::No
    }

    /// The input method's, while the view or one of its children has the
    /// focus.
    fn on_ime(&mut self, ctx: &mut EventCtx<'_, A>, event: &ImeEvent) -> Handled {
        let _ = (ctx, event);
        Handled::No
    }

    /// The view got the focus, or lost it.
    fn on_focus(&mut self, ctx: &mut EventCtx<'_, A>, focused: bool) {
        let _ = (ctx, focused);
    }

    /// Whether Tab stops at the view (Chromium's `View::IsFocusable`). It
    /// can be given the focus either way ([`crate::ViewTree::set_focus`],
    /// [`EventCtx::request_focus`]).
    fn is_focusable(&self) -> bool {
        false
    }

    /// Whether Tab goes around the views in this one, from the last to the
    /// first, while one of them has the focus, and never out of it: a
    /// dialog. A Tab no view around the focused one wants, with none of
    /// them such a view, is whoever drives the tree's to handle.
    fn cycles_focus(&self) -> bool {
        false
    }

    /// What the pointer looks like at `position`.
    fn cursor(&self, position: PointF) -> Cursor {
        let _ = position;
        Cursor::Default
    }

    /// Whether the view and its children are drawn in a layer of their
    /// own, over the layers before it (Chromium's
    /// `View::SetPaintToLayer`): whoever drives the tree can put that
    /// layer over what it draws beside the tree (a sidebar floated over
    /// the page). Read at every paint: a change needs no request beyond
    /// the one that changed it. Not for a view that scrolls.
    fn paints_to_layer(&self) -> bool {
        false
    }

    /// How the layer of a view `size` large, one that
    /// [`View::paints_to_layer`], comes in and goes out, instead of being
    /// there or not from one frame to the next. Read at every paint. What
    /// goes out is what the view drew last: the view is gone, or hidden
    /// ([`taffy::Display::None`]), already. Not for a view in another that
    /// has one.
    fn layer_transition(&self, size: SizeF) -> Option<LayerTransition> {
        let _ = size;
        None
    }

    /// `Some`: the view scrolls its children (a [`crate::ScrollView`]).
    /// They are drawn in a layer of their own, cut to the view's bounds
    /// and moved up and left by this offset; hit testing and their bounds
    /// in the tree's coordinates move with them. Scrolling changes only
    /// the offset: nothing is painted again. The tree reads it at every
    /// paint and hit test, so a change needs no request.
    fn scroll_offset(&self) -> Option<PointF> {
        None
    }

    /// The view was laid out again and its size, or its content's (what
    /// its children take, [`EventCtx::content_size`]), changed: a scroll
    /// container keeps its offset within them. Don't ask to be laid out
    /// again from here.
    fn on_layout(&mut self, ctx: &mut EventCtx<'_, A>) {
        let _ = ctx;
    }

    /// A frame, while a value the view sent somewhere
    /// ([`EventCtx::animate`]) is on its way: the view moves each of its
    /// values on ([`EventCtx::advance`]) and asks to be painted again if one
    /// changed. One it leaves out stays where it is.
    fn on_animation_frame(&mut self, ctx: &mut EventCtx<'_, A>, step: AnimationStep) {
        let _ = (ctx, step);
    }
}

/// A view that only holds others: it draws nothing and isn't hit itself,
/// only its children are. A tree's root is one.
#[derive(Debug, Default)]
pub struct Container;

impl<A: App> View<A> for Container {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }
}

/// What the tree's views share, lent to each while it is called.
pub(crate) struct Shared<A: App> {
    pub theme: A::Theme,
    pub text: TextContexts,
    pub clipboard: Option<Box<dyn Clipboard>>,
    pub messages: Vec<A::Message>,
    pub animation_mode: AnimationMode,
}

/// While a view is made from an element's props.
pub struct CreateCtx<'a, A: App> {
    pub(crate) shared: &'a mut Shared<A>,
}

impl<A: App> CreateCtx<'_, A> {
    pub fn theme(&self) -> &A::Theme {
        &self.shared.theme
    }

    pub fn text(&mut self) -> &mut TextContexts {
        &mut self.shared.text
    }
}

/// While a view measures.
pub struct MeasureCtx<'a, A: App> {
    pub(crate) shared: &'a mut Shared<A>,
}

impl<A: App> MeasureCtx<'_, A> {
    pub fn theme(&self) -> &A::Theme {
        &self.shared.theme
    }

    pub fn text(&mut self) -> &mut TextContexts {
        &mut self.shared.text
    }
}

/// While a view paints.
pub struct PaintCtx<'a, A: App> {
    pub(crate) shared: &'a mut Shared<A>,
    pub(crate) size: SizeF,
    pub(crate) focused: bool,
}

impl<A: App> PaintCtx<'_, A> {
    pub fn theme(&self) -> &A::Theme {
        &self.shared.theme
    }

    pub fn text(&mut self) -> &mut TextContexts {
        &mut self.shared.text
    }

    /// The text contexts and the theme at once, for painting text in the
    /// theme's colors.
    pub fn text_and_theme(&mut self) -> (&mut TextContexts, &A::Theme) {
        (&mut self.shared.text, &self.shared.theme)
    }

    /// The view's size, as laid out.
    pub fn size(&self) -> SizeF {
        self.size
    }

    /// Whether the view has the focus.
    pub fn is_focused(&self) -> bool {
        self.focused
    }
}

/// What a view asked of the tree while it was called; the tree does it
/// after.
#[derive(Debug, Default)]
pub(crate) struct Requests {
    pub paint: bool,
    pub layout: bool,
    /// `Some(true)`: take the focus; `Some(false)`: give it up.
    pub focus: Option<bool>,
    /// A value of the view's is on its way.
    pub animation_frame: bool,
}

/// While a view handles an event, or is changed from outside the tree
/// ([`crate::ViewTree::update`]). The view says what of it changed: the
/// tree paints or lays out again only what is asked.
pub struct EventCtx<'a, A: App> {
    pub(crate) shared: &'a mut Shared<A>,
    pub(crate) size: SizeF,
    pub(crate) content_size: SizeF,
    pub(crate) focused: bool,
    pub(crate) requests: Requests,
}

impl<A: App> EventCtx<'_, A> {
    pub fn theme(&self) -> &A::Theme {
        &self.shared.theme
    }

    pub fn text(&mut self) -> &mut TextContexts {
        &mut self.shared.text
    }

    /// The clipboard, if whoever drives the tree lent one.
    pub fn clipboard(&mut self) -> Option<&mut (dyn Clipboard + 'static)> {
        self.shared.clipboard.as_deref_mut()
    }

    /// The text contexts and the clipboard at once, for editing text.
    pub fn text_and_clipboard(
        &mut self,
    ) -> (&mut TextContexts, Option<&mut (dyn Clipboard + 'static)>) {
        (&mut self.shared.text, self.shared.clipboard.as_deref_mut())
    }

    /// The view's size, as last laid out.
    pub fn size(&self) -> SizeF {
        self.size
    }

    /// How far its children reach, as last laid out (the far edges of
    /// taffy's scrollable overflow): with its padding, from its top left.
    pub fn content_size(&self) -> SizeF {
        self.content_size
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// What the view draws changed: it is painted again.
    pub fn request_paint(&mut self) {
        self.requests.paint = true;
    }

    /// What decides the view's size changed: it is measured and laid out
    /// again, with its ancestors, and painted again.
    pub fn request_layout(&mut self) {
        self.requests.layout = true;
        self.requests.paint = true;
    }

    /// Sends `message` to whoever drives the tree, once the event has been
    /// handled.
    pub fn submit(&mut self, message: A::Message) {
        self.shared.messages.push(message);
    }

    /// Takes the keys.
    pub fn request_focus(&mut self) {
        self.requests.focus = Some(true);
    }

    /// Gives the keys up, if the view has them.
    pub fn resign_focus(&mut self) {
        self.requests.focus = Some(false);
    }

    /// Sends `value`, one of the view's, to `target`, from where it is and
    /// as fast as it goes now: the view hears of every frame on the way
    /// ([`View::on_animation_frame`]). It is there at once where the tree
    /// doesn't animate such a motion ([`AnimationMode`]), so ask to be
    /// painted again as for any other change.
    pub fn animate(&mut self, value: &mut Animated, target: f32, motion: Motion) {
        value.go_to(target, motion, self.shared.animation_mode);
        self.requests.animation_frame |= value.is_running();
    }

    /// Moves `value` on by a frame, and asks for the next if it isn't there
    /// yet. Whether it changed.
    pub fn advance(&mut self, value: &mut Animated, step: AnimationStep) -> bool {
        let changed = value.advance(step);
        self.requests.animation_frame |= value.is_running();
        changed
    }
}

//! A window's `Screen` (CSSOM View, Blink's `Screen`), its lazily created
//! `ScreenOrientation` event target (`EventTargetImpl::screen_orientation`,
//! Blink's `ScreenOrientation`), and its six legacy `BarProp` visibility
//! reflectors (HTML, Blink's `BarProp`).

use elise::{Gc, GcObject, JsEdge, Member};

use crate::{Cx, EventTargetImpl, Window, sites};

/// A window's `Screen`: cached lazily on [`Window`] so `window.screen` always
/// returns the same object.
#[derive(GcObject)]
pub struct Screen {
    window: Member<Window>,
    orientation: Member<EventTargetImpl>,
    wrapper: JsEdge,
}

/// One of a window's six `BarProp` objects (`locationbar`, `menubar`,
/// `personalbar`, `scrollbars`, `statusbar`, `toolbar`).
#[derive(GcObject)]
pub struct BarProp {
    window: Member<Window>,
    wrapper: JsEdge,
}

/// Identifies which `[SameObject]` `BarProp` slot on [`Window`] is accessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarPropKind {
    Locationbar,
    Menubar,
    Personalbar,
    Scrollbars,
    Statusbar,
    Toolbar,
}

impl<'gc> Cx<'_, 'gc> {
    /// `window`'s `Screen`, allocated on first access.
    pub fn window_screen(&self, window: Gc<'gc, Window>) -> Gc<'gc, Screen> {
        if let Some(screen) = window.screen.get(self.gc) {
            return screen;
        }
        let screen = self.gc.alloc_in(
            &sites::OTHER,
            ScreenInit {
                window: Some(window),
                orientation: None,
                wrapper: (),
            },
        );
        window.screen.set(self.gc, Some(screen));
        screen
    }

    /// Returns `window.screen.orientation` only if script has already created
    /// both objects, so screen updates do not allocate unused GC nodes.
    pub fn existing_screen_orientation(
        &self,
        window: Gc<'gc, Window>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        window.screen.get(self.gc)?.orientation.get(self.gc)
    }

    /// The owning window of `screen`.
    pub fn screen_window(&self, screen: Gc<'gc, Screen>) -> Gc<'gc, Window> {
        screen.window.get(self.gc).expect("a screen's window")
    }

    /// `screen`'s `ScreenOrientation` event target, allocated on first access.
    pub fn screen_orientation(&self, screen: Gc<'gc, Screen>) -> Gc<'gc, EventTargetImpl> {
        if let Some(orientation) = screen.orientation.get(self.gc) {
            return orientation;
        }
        let window = self.screen_window(screen);
        let orientation = self.create_event_target();
        self.set_event_target_context(orientation, Some(self.window_context(window)));
        orientation.screen_orientation.set(self.gc, Some(screen));
        screen.orientation.set(self.gc, Some(orientation));
        orientation
    }

    /// Whether `target` backs a `ScreenOrientation` wrapper.
    pub fn is_screen_orientation(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.screen_orientation.get(self.gc).is_some()
    }

    /// The window whose `screen.orientation` is `target`, if any.
    pub fn screen_orientation_window(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, Window>> {
        target
            .screen_orientation
            .get(self.gc)
            .and_then(|screen| screen.window.get(self.gc))
    }

    /// One of `window`'s six `BarProp` objects, cached per slot.
    pub fn window_bar_prop(&self, window: Gc<'gc, Window>, kind: BarPropKind) -> Gc<'gc, BarProp> {
        let slot = match kind {
            BarPropKind::Locationbar => &window.locationbar,
            BarPropKind::Menubar => &window.menubar,
            BarPropKind::Personalbar => &window.personalbar,
            BarPropKind::Scrollbars => &window.scrollbars,
            BarPropKind::Statusbar => &window.statusbar,
            BarPropKind::Toolbar => &window.toolbar,
        };
        if let Some(bar_prop) = slot.get(self.gc) {
            return bar_prop;
        }
        let bar_prop = self.gc.alloc_in(
            &sites::OTHER,
            BarPropInit {
                window: Some(window),
                wrapper: (),
            },
        );
        slot.set(self.gc, Some(bar_prop));
        bar_prop
    }

    /// The owning window of `bar_prop`.
    pub fn bar_prop_window(&self, bar_prop: Gc<'gc, BarProp>) -> Gc<'gc, Window> {
        bar_prop.window.get(self.gc).expect("a bar prop's window")
    }

    /// `window`'s `VisualViewport` event target, allocated on first access.
    pub fn window_visual_viewport(&self, window: Gc<'gc, Window>) -> Gc<'gc, EventTargetImpl> {
        if let Some(viewport) = window.visual_viewport.get(self.gc) {
            return viewport;
        }
        let viewport = self.create_event_target();
        self.set_event_target_context(viewport, Some(self.window_context(window)));
        viewport.visual_viewport.set(self.gc, Some(window));
        window.visual_viewport.set(self.gc, Some(viewport));
        viewport
    }

    /// Returns `window.visualViewport` only if script has already created it.
    pub fn existing_visual_viewport(
        &self,
        window: Gc<'gc, Window>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        window.visual_viewport.get(self.gc)
    }

    /// Whether `target` backs a `VisualViewport` wrapper.
    pub fn is_visual_viewport(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.visual_viewport.get(self.gc).is_some()
    }

    /// The owning window of `target` when it is a `VisualViewport`.
    pub fn visual_viewport_window(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, Window>> {
        target.visual_viewport.get(self.gc)
    }

    pub(crate) fn screen_wrapper_edge(&self, screen: Gc<'gc, Screen>) -> &'gc JsEdge {
        &screen.into_ref().wrapper
    }

    pub(crate) fn bar_prop_wrapper_edge(&self, bar_prop: Gc<'gc, BarProp>) -> &'gc JsEdge {
        &bar_prop.into_ref().wrapper
    }
}

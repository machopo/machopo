//! What a page's script that reads the clipboard has the user asked with
//! (Firefox's and WebKit's do; Chromium has a permission instead): a menu
//! with nothing but "Paste", where the pointer is. The page gets the
//! clipboard's text once the user picks it, and is refused if they do
//! anything else.
//!
//! The page decides when it comes up, and may have had the user click or type
//! at that very place: for a moment it shows grey, and what is done to it then
//! only starts the moment over (as Views' `InputEventActivationProtector`
//! does).

use std::time::{Duration, Instant};

use browser::ClipboardReadId;
use compositor_paint::DisplayItemList;
use gfx::{Color, PointF, RectF};
use protocol::TabId;
use protocol::renderer::{MenuItem, MenuItemKind};
use ui::TextContexts;

use crate::popup_menu::PopupMenu;

const FONT_SIZE: f32 = 13.0;

/// What a key did to the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteMenuKey {
    /// It is still open.
    Open,
    /// The user gave the page the clipboard.
    Picked,
    /// The user closed it.
    Closed,
}

pub struct PasteMenu {
    menu: PopupMenu,
    read: ClipboardReadId,
    /// How long the user is given to see it: nobody who reads it is quicker.
    interval: Duration,
    /// From when what the user does to it is meant for it: never, if that is
    /// further off than the clock goes.
    settled_at: Option<Instant>,
    /// It shows as something that can be picked.
    enabled: bool,
    /// A button went down on it, meant for it.
    pressed: bool,
}

impl PasteMenu {
    /// Asks for `tab`'s page's `read` with an item that says `label`, beside
    /// `anchor` and within `bounds` (the tab's web view), both CSS px of the
    /// window.
    #[expect(
        clippy::too_many_arguments,
        reason = "each is asked of something else by the one place that makes it"
    )]
    pub fn new(
        tab: TabId,
        read: ClipboardReadId,
        label: String,
        anchor: RectF,
        bounds: RectF,
        interval: Duration,
        now: Instant,
        text: &mut TextContexts,
    ) -> Self {
        let menu = protocol::renderer::PopupMenu {
            bounds: anchor,
            font_size: FONT_SIZE,
            color: Color::BLACK,
            items: vec![MenuItem {
                label,
                kind: MenuItemKind::Option,
                enabled: false,
                rtl: false,
            }],
            selected: None,
            right_aligned: false,
        };
        Self {
            menu: PopupMenu::new(tab, menu, anchor, bounds, text),
            read,
            interval,
            settled_at: now.checked_add(interval),
            enabled: false,
            pressed: false,
        }
    }

    pub fn tab(&self) -> TabId {
        self.menu.tab()
    }

    /// The read it asks for.
    pub fn read(&self) -> ClipboardReadId {
        self.read
    }

    /// Where it is, CSS px of the window.
    pub fn rect(&self) -> RectF {
        self.menu.rect()
    }

    pub fn contains(&self, point: PointF) -> bool {
        self.menu.contains(point)
    }

    /// Whether it shows as something that can be picked.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Whether its item is highlighted.
    pub fn is_highlighted(&self) -> bool {
        self.menu.highlighted().is_some()
    }

    /// When it stops being grey, while it is.
    pub fn enabled_at(&self) -> Option<Instant> {
        self.settled_at.filter(|_| !self.enabled)
    }

    /// It is `now`, and the pointer is at `point`. Whether the menu shows
    /// differently.
    pub fn tick(&mut self, now: Instant, point: PointF) -> bool {
        let changed = self.settle(now);
        if changed {
            self.menu.mouse_move(point);
        }
        changed
    }

    /// Stops being grey if it is time. Whether it did.
    fn settle(&mut self, now: Instant) -> bool {
        let settles = !self.enabled && self.settled_at.is_some_and(|at| now >= at);
        if settles {
            self.set_enabled(true);
        }
        settles
    }

    /// What the user did at `now` wasn't meant for it: it is grey from then
    /// on for as long as at first.
    fn start_over(&mut self, now: Instant) {
        self.settled_at = now.checked_add(self.interval);
        self.set_enabled(false);
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.menu.set_enabled(0, enabled);
    }

    /// The pointer moved to `point`. Whether the menu shows differently.
    pub fn pointer_moved(&mut self, point: PointF) -> bool {
        if self.menu.contains(point) {
            self.menu.mouse_move(point)
        } else {
            // An Enter typed at the page mustn't pick what the pointer only
            // passed over.
            self.menu.unhighlight()
        }
    }

    /// The primary button went down on it.
    pub fn mouse_down(&mut self, now: Instant, point: PointF) {
        self.settle(now);
        self.pressed = self.enabled;
        if self.pressed {
            self.menu.mouse_move(point);
        } else {
            self.start_over(now);
        }
    }

    /// The primary button went up at `point`: whether that picks its item. It
    /// does if it went down on it too: a button that was down as the menu came
    /// up is the page's.
    pub fn mouse_up(&mut self, point: PointF) -> bool {
        std::mem::take(&mut self.pressed) && self.menu.mouse_up(point).is_some()
    }

    /// A key went down.
    pub fn key(&mut self, key: &str, now: Instant) -> PasteMenuKey {
        self.settle(now);
        match key {
            "Escape" => return PasteMenuKey::Closed,
            "ArrowDown" | "ArrowUp" | "Home" | "End" => {
                self.menu.key("Home", false);
            }
            "Enter" | " " if self.is_highlighted() => return PasteMenuKey::Picked,
            // Typed at the page, by a user who hasn't seen the menu yet.
            _ => self.start_over(now),
        }
        PasteMenuKey::Open
    }

    /// Its picture, from its top left.
    pub fn paint(&mut self, text: &mut TextContexts) -> DisplayItemList {
        self.menu.paint(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_millis(500);
    const WEB_VIEW: RectF = RectF::new(200.0, 40.0, 600.0, 500.0);
    /// Where the pointer is as the menu comes up, and somewhere else on it.
    const POINTER: PointF = PointF::new(300.0, 200.0);
    const ON_IT: PointF = PointF::new(310.0, 210.0);
    const OFF_IT: PointF = PointF::new(300.0, 400.0);

    fn menu_at(anchor: RectF, interval: Duration, now: Instant) -> PasteMenu {
        PasteMenu::new(
            TabId(1),
            ClipboardReadId::for_testing(7),
            "Paste".to_owned(),
            anchor,
            WEB_VIEW,
            interval,
            now,
            &mut TextContexts::new(true),
        )
    }

    /// One at the pointer, and the time `ms` after it came up.
    fn menu() -> (PasteMenu, impl Fn(u64) -> Instant) {
        let start = Instant::now();
        let anchor = RectF::new(POINTER.x, POINTER.y, 0.0, 0.0);
        (menu_at(anchor, INTERVAL, start), move |ms| {
            start + Duration::from_millis(ms)
        })
    }

    #[test]
    fn it_is_at_the_pointer_and_within_the_page() {
        let (menu, _) = menu();
        assert_eq!(menu.tab(), TabId(1));
        assert_eq!(menu.read(), ClipboardReadId::for_testing(7));
        assert_eq!((menu.rect().x, menu.rect().y), (POINTER.x, POINTER.y));
        assert!(menu.contains(ON_IT) && !menu.contains(OFF_IT));

        // However far out what it goes beside is.
        for anchor in [
            RectF::new(0.0, 0.0, 10.0, 10.0),
            RectF::new(5000.0, 5000.0, 10.0, 10.0),
        ] {
            let rect = menu_at(anchor, INTERVAL, Instant::now()).rect();
            assert!(rect.x >= WEB_VIEW.x && rect.right() <= WEB_VIEW.right());
            assert!(rect.y >= WEB_VIEW.y && rect.bottom() <= WEB_VIEW.bottom());
        }
    }

    #[test]
    fn a_click_picks_it_once_it_has_shown_for_a_while() {
        let (mut menu, at) = menu();
        assert_eq!(menu.enabled_at(), Some(at(500)));
        assert!(!menu.tick(at(499), POINTER));
        assert!(!menu.is_enabled());
        assert!(menu.tick(at(500), POINTER), "no longer grey");
        assert!(menu.is_enabled() && menu.is_highlighted());
        assert_eq!(menu.enabled_at(), None);
        assert!(!menu.tick(at(501), POINTER), "nothing new");

        menu.mouse_down(at(600), ON_IT);
        assert!(menu.mouse_up(ON_IT));
    }

    /// Though nothing has ticked since: the window was busy.
    #[test]
    fn a_click_at_the_very_time_picks_it() {
        let (mut menu, at) = menu();
        menu.mouse_down(at(500), ON_IT);
        assert!(menu.mouse_up(ON_IT));
    }

    #[test]
    fn a_press_while_it_is_grey_starts_the_time_over() {
        let (mut menu, at) = menu();
        menu.mouse_down(at(400), ON_IT);
        assert!(!menu.mouse_up(ON_IT));
        assert_eq!(menu.enabled_at(), Some(at(900)));
        // The second click of a series that goes on.
        menu.mouse_down(at(899), ON_IT);
        assert!(!menu.mouse_up(ON_IT));
        assert!(!menu.tick(at(900), ON_IT));
        assert!(menu.tick(at(1399), ON_IT));
        menu.mouse_down(at(1400), ON_IT);
        assert!(menu.mouse_up(ON_IT));
    }

    #[test]
    fn only_a_press_and_release_both_on_it_pick_it() {
        let (mut menu, at) = menu();
        menu.tick(at(500), ON_IT);
        assert!(!menu.mouse_up(ON_IT), "pressed on the page");
        menu.mouse_down(at(600), ON_IT);
        assert!(!menu.mouse_up(OFF_IT));
        assert!(!menu.mouse_up(ON_IT), "that press is over");
    }

    #[test]
    fn keys_pick_it_once_it_is_highlighted() {
        let (mut menu, at) = menu();
        menu.tick(at(500), OFF_IT);
        assert!(!menu.is_highlighted());
        assert_eq!(menu.key("ArrowDown", at(600)), PasteMenuKey::Open);
        assert!(menu.is_highlighted());
        assert_eq!(menu.key("Enter", at(601)), PasteMenuKey::Picked);

        for (arrow, pick) in [("ArrowUp", " "), ("Home", "Enter"), ("End", "Enter")] {
            let (mut menu, at) = self::menu();
            menu.tick(at(500), OFF_IT);
            menu.key(arrow, at(600));
            assert_eq!(menu.key(pick, at(601)), PasteMenuKey::Picked, "{arrow}");
        }
        // Closing it needs no time.
        assert_eq!(self::menu().0.key("Escape", at(0)), PasteMenuKey::Closed);
    }

    /// Enter held down on the page's button, and what is typed there.
    #[test]
    fn keys_meant_for_the_page_start_the_time_over() {
        let (mut menu, at) = menu();
        menu.pointer_moved(ON_IT);
        assert!(!menu.is_highlighted(), "grey");
        for ms in (30..2000).step_by(30) {
            assert_eq!(menu.key("Enter", at(ms)), PasteMenuKey::Open);
        }
        assert_eq!(menu.enabled_at(), Some(at(1980 + 500)));

        // So does one that comes after it can be picked: the user isn't
        // looking at it.
        menu.tick(at(2480), ON_IT);
        assert!(menu.is_highlighted());
        assert_eq!(menu.key("a", at(2500)), PasteMenuKey::Open);
        assert!(!menu.is_enabled() && !menu.is_highlighted());
        assert_eq!(menu.key("Enter", at(2510)), PasteMenuKey::Open);
    }

    #[test]
    fn what_the_pointer_leaves_is_not_highlighted() {
        let (mut menu, at) = menu();
        menu.tick(at(500), OFF_IT);
        assert!(menu.pointer_moved(ON_IT));
        assert!(!menu.pointer_moved(ON_IT), "as before");
        assert!(menu.pointer_moved(OFF_IT));
        assert!(!menu.pointer_moved(OFF_IT));
        assert_eq!(menu.key("Enter", at(600)), PasteMenuKey::Open);
    }

    #[test]
    fn with_no_interval_it_can_be_picked_at_once() {
        let now = Instant::now();
        let anchor = RectF::new(POINTER.x, POINTER.y, 0.0, 0.0);
        let mut menu = menu_at(anchor, Duration::ZERO, now);
        menu.mouse_down(now, ON_IT);
        assert!(menu.mouse_up(ON_IT));
    }
}

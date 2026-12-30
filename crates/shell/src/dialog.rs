//! The card on a tab that asks the user something for its page: its title,
//! what it says, and its buttons (Views' `DialogDelegate`, for a dialog that
//! is modal to its tab). What each says is made by its own
//! ([`crate::javascript_dialog`], [`crate::external_protocol_dialog`]).
//!
//! It is described inside its tab's web view, which places it: in the middle
//! across, and from a little above its top, over what no page can draw on,
//! so that a card a page draws doesn't look like it. It is painted to a
//! layer of its own, which [`crate::browser_view`] puts over the page.

use compositor_paint::DisplayItemList;
use gfx::{PointF, SizeF};
use protocol::TabId;
use ui::taffy::prelude::{auto, length, percent};
use ui::taffy::{
    AlignItems, FlexDirection, JustifyContent, Overflow, Point, Position, Rect, Size, Style,
};
use ui::{
    Button, ButtonProps, Checkbox, CheckboxProps, Component, ControlColor, CreateCtx, Element,
    EventCtx, Handled, Key, KeyEvent, Modifiers, NamedKey, PaintCtx, Paragraph, ParagraphProps,
    PointerButton, PointerEvent, ScrollView, TextField, TextFieldProps, View,
};

use crate::card::{SHADOW_MARGIN, card_rect, paint_card};
use crate::chrome::{BrowserUi, UiMessage};

/// The card's width in a web view that has the room, CSS px (Chromium's
/// `DISTANCE_MODAL_DIALOG_PREFERRED_WIDTH`).
const CARD_WIDTH: f32 = 448.0;
/// How far above its web view's top the card starts, CSS px: over the
/// toolbar, or half of the gap around the page beside a sidebar.
const RISE: f32 = 4.0;
const CARD_PADDING: f32 = 16.0;
const SECTION_GAP: f32 = 12.0;
const BUTTON_GAP: f32 = 8.0;
const TITLE_FONT_SIZE: f32 = 14.0;
const MESSAGE_FONT_SIZE: f32 = 13.0;

/// The names of the views the browser looks for.
pub const DIALOG: &str = "dialog";
pub const FIELD: &str = "dialog-field";
pub const CHECKBOX: &str = "dialog-checkbox";
pub const OK: &str = "dialog-ok";
pub const CANCEL: &str = "dialog-cancel";
pub const MESSAGE: &str = "dialog-message";

/// Which of a tab's dialogs one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DialogId {
    /// Its page's `alert()`, `confirm()` or `prompt()`
    /// ([`browser::JavaScriptDialog::id`]).
    JavaScript(u64),
    /// Whether another program may open a URL
    /// ([`browser::ExternalProtocolDialog::id`]).
    ExternalProtocol(u64),
}

/// One of a dialog's buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogButton {
    Ok,
    Cancel,
}

impl DialogButton {
    /// Its view's name.
    pub fn name(self) -> &'static str {
        match self {
            DialogButton::Ok => OK,
            DialogButton::Cancel => CANCEL,
        }
    }

    /// What pressing it sends, in dialog `id`.
    fn message(self, id: DialogId) -> UiMessage {
        match self {
            DialogButton::Ok => UiMessage::AcceptDialog(id),
            DialogButton::Cancel => UiMessage::CancelDialog(id),
        }
    }
}

/// The dialog the active tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogState {
    pub tab: TabId,
    pub id: DialogId,
    pub title: String,
    pub message: String,
    /// What its text field has in it at first, if it has one.
    pub field: Option<String>,
    /// The text of its checkbox, if it has one: not checked at first.
    pub checkbox: Option<String>,
    /// Its buttons' text.
    pub ok: String,
    pub cancel: Option<String>,
    /// The button that Enter presses, and that has the keys at first where
    /// there is no field.
    pub default_button: DialogButton,
}

/// `dialog`'s card, in its web view. `mac`: keys as on macOS.
pub fn describe_dialog(dialog: &DialogState, mac: bool) -> Element<BrowserUi> {
    let text = |text: &str, font_size, bold| {
        Element::new::<Paragraph>(ParagraphProps {
            text: text.to_owned(),
            font_size,
            bold,
            color: ControlColor::Text,
        })
        .style(fixed())
    };
    let button = |text: &str, button: DialogButton| {
        Element::new::<Button<UiMessage>>(ButtonProps {
            text: text.to_owned(),
            prominent: button == dialog.default_button,
            mac,
            on_press: button.message(dialog.id),
        })
        .name(button.name())
        .style(fixed())
    };
    let message = (!dialog.message.is_empty()).then(|| {
        Element::new::<ScrollView>(())
            .name(MESSAGE)
            .style(Style {
                flex_direction: FlexDirection::Column,
                // The rest keeps its height in a low window.
                flex_shrink: 1.0,
                min_size: Size {
                    width: length(0.0),
                    height: length(0.0),
                },
                overflow: Point {
                    x: Overflow::Visible,
                    y: Overflow::Scroll,
                },
                ..Style::default()
            })
            .child(text(&dialog.message, MESSAGE_FONT_SIZE, false))
    });
    let field = dialog.field.as_ref().map(|text| {
        Element::new::<TextField>(TextFieldProps {
            text: text.clone(),
            mac,
        })
        .name(FIELD)
        .style(fixed())
    });
    let checkbox = dialog.checkbox.as_ref().map(|text| {
        Element::new::<Checkbox>(CheckboxProps {
            text: text.clone(),
            checked: false,
        })
        .name(CHECKBOX)
        .style(Style {
            // Right of its text isn't on it.
            align_self: Some(AlignItems::START),
            ..fixed()
        })
    });
    let cancel = dialog.cancel.as_ref();
    let cancel = cancel.map(|text| button(text, DialogButton::Cancel));
    let ok = button(&dialog.ok, DialogButton::Ok);
    let buttons = Element::container()
        .style(Style {
            justify_content: JustifyContent::FLEX_END,
            gap: Size {
                width: length(BUTTON_GAP),
                height: length(0.0),
            },
            ..fixed()
        })
        .children(cancel)
        .child(ok);
    let padding = length(SHADOW_MARGIN + CARD_PADDING);
    let props = DialogViewProps {
        id: dialog.id,
        default_button: dialog.default_button,
    };
    Element::new::<DialogView>(props.clone())
        // Another dialog's views are others: nothing typed in the one
        // before is in it.
        .key(match dialog.id {
            DialogId::JavaScript(id) => ("javascript", id),
            DialogId::ExternalProtocol(id) => ("external-protocol", id),
        })
        .name(DIALOG)
        .style(Style {
            position: Position::Absolute,
            flex_direction: FlexDirection::Column,
            inset: Rect {
                left: length(0.0),
                right: length(0.0),
                top: length(-(RISE + SHADOW_MARGIN)),
                bottom: auto(),
            },
            margin: Rect {
                left: auto(),
                right: auto(),
                top: length(0.0),
                bottom: length(0.0),
            },
            padding: Rect {
                left: padding,
                right: padding,
                top: padding,
                bottom: padding,
            },
            max_size: Size {
                width: length(CARD_WIDTH + 2.0 * SHADOW_MARGIN),
                height: percent(1.0),
            },
            gap: Size {
                width: length(0.0),
                height: length(SECTION_GAP),
            },
            ..Style::default()
        })
        .child(text(&dialog.title, TITLE_FONT_SIZE, true))
        .children(message)
        .children(field)
        .children(checkbox)
        .child(buttons)
}

/// As high as it is, however little room there is.
fn fixed() -> Style {
    Style {
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// The card's root: Tab goes around in it, and the keys its views leave,
/// Enter and Escape, are its buttons' (Views' `DialogClientView`).
pub struct DialogView {
    props: DialogViewProps,
    size: SizeF,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogViewProps {
    id: DialogId,
    default_button: DialogButton,
}

impl Component<BrowserUi> for DialogView {
    type Props = DialogViewProps;

    fn create(props: &Self::Props, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
            size: SizeF::default(),
        }
    }

    fn set_props(&mut self, props: &Self::Props, _: &mut EventCtx<'_, BrowserUi>) {
        self.props = props.clone();
    }
}

impl View<BrowserUi> for DialogView {
    fn on_layout(&mut self, ctx: &mut EventCtx<'_, BrowserUi>) {
        self.size = ctx.size();
    }

    fn paints_to_layer(&self) -> bool {
        true
    }

    fn hit_test(&self, point: PointF) -> bool {
        card_rect(self.size).contains(point)
    }

    fn cycles_focus(&self) -> bool {
        true
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        paint_card(ctx, list);
    }

    fn on_pointer(&mut self, _: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => Handled::Yes,
            _ => Handled::No,
        }
    }

    fn on_key(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &KeyEvent) -> Handled {
        let button = match event.key {
            Key::Named(NamedKey::Enter) => self.props.default_button,
            // Nothing to cancel in an alert: it closes, as canceled.
            Key::Named(NamedKey::Escape) => DialogButton::Cancel,
            _ => return Handled::No,
        };
        if !event.pressed || event.modifiers != Modifiers::NONE {
            return Handled::No;
        }
        // Not one still held from before the dialog opened, or from the
        // dialog before it: the user hasn't answered this one.
        if !event.repeat {
            ctx.submit(button.message(self.props.id));
        }
        Handled::Yes
    }
}

#[cfg(test)]
mod tests {
    use gfx::RectF;
    use ui::Clipboard;

    use super::*;
    use crate::chrome::{Chrome, UiLayout, UiState, WebViewSlot};

    struct NoClipboard;

    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
    }

    const ID: DialogId = DialogId::JavaScript(7);

    /// A `confirm()`'s.
    fn confirm(message: &str) -> DialogState {
        DialogState {
            tab: TabId(0),
            id: ID,
            title: "example.com says".to_owned(),
            message: message.to_owned(),
            field: None,
            checkbox: None,
            ok: "OK".to_owned(),
            cancel: Some("Cancel".to_owned()),
            default_button: DialogButton::Ok,
        }
    }

    fn alert(message: &str) -> DialogState {
        DialogState {
            cancel: None,
            ..confirm(message)
        }
    }

    fn prompt(text: &str, message: &str) -> DialogState {
        DialogState {
            field: Some(text.to_owned()),
            ..confirm(message)
        }
    }

    /// The UI's state, `dialog` open on the page of its one tab.
    fn state(dialog: Option<DialogState>) -> UiState {
        UiState {
            width: 800.0,
            height: 600.0,
            tabs: vec![TabId(0)],
            titles: vec!["Page".to_owned()],
            shown: vec![TabId(0)],
            dialog,
            ..UiState::default()
        }
    }

    fn chrome(state: UiState) -> Chrome {
        let mut chrome = Chrome::new(state.mac, Box::new(NoClipboard));
        chrome.update(state);
        chrome.tree.layout();
        chrome
    }

    fn page(chrome: &Chrome) -> RectF {
        let page = chrome.tree.find_all::<WebViewSlot>()[0];
        chrome.tree.absolute_bounds(page).unwrap()
    }

    fn button(chrome: &Chrome, name: &str) -> Option<RectF> {
        chrome.tree.absolute_bounds(chrome.dialog_button(name)?)
    }

    fn center(rect: RectF) -> PointF {
        PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    }

    fn key(key: NamedKey) -> KeyEvent {
        KeyEvent {
            key: Key::Named(key),
            text: None,
            modifiers: Modifiers::NONE,
            pressed: true,
            repeat: false,
        }
    }

    #[test]
    fn the_card_is_over_the_top_of_the_page_in_its_middle() {
        for layout in [UiLayout::Horizontal, UiLayout::Sidebar] {
            let open = UiState {
                layout,
                ..state(Some(confirm("Sure?")))
            };
            let chrome = chrome(open);
            let (page, card) = (page(&chrome), chrome.dialog_card_rect().unwrap());
            assert_eq!(card.width, 448.0, "{layout:?}");
            assert_eq!(card.y, page.y - 4.0, "{layout:?}");
            let off = card.x + card.width / 2.0 - (page.x + page.width / 2.0);
            assert!(off.abs() <= 0.5, "{layout:?}: {off} off the middle");
            // Its last row: Cancel, then OK at the right.
            let ok = button(&chrome, OK).unwrap();
            let cancel = button(&chrome, CANCEL).unwrap();
            assert_eq!(ok.right(), card.right() - 16.0);
            assert_eq!(ok.bottom(), card.bottom() - 16.0);
            assert_eq!(cancel.right(), ok.x - 8.0);
            assert_eq!(cancel.y, ok.y);
        }
    }

    #[test]
    fn the_card_fits_a_small_window() {
        // Narrow: its shadow's margin is left on either side.
        let chrome_of = |width, height, message: &str| {
            chrome(UiState {
                width,
                height,
                ..state(Some(prompt("a", message)))
            })
        };
        let narrow = chrome_of(300.0, 600.0, "Sure?");
        let card = narrow.dialog_card_rect().unwrap();
        assert_eq!((card.x, card.right()), (12.0, 288.0));
        // Low: the message scrolls, and what is under it stays in the card.
        let low = chrome_of(800.0, 300.0, &"line\n".repeat(20));
        let card = low.dialog_card_rect().unwrap();
        assert!(card.bottom() <= 300.0, "{card:?}");
        let message = low.tree.find::<ScrollView>(MESSAGE).unwrap();
        let message = low.tree.absolute_bounds(message).unwrap();
        assert!(message.height > 18.0, "{message:?}");
        let field = low.tree.find::<TextField>(FIELD).unwrap();
        let field = low.tree.absolute_bounds(field).unwrap();
        assert_eq!(field.y, message.bottom() + 12.0);
        let ok = button(&low, OK).unwrap();
        assert_eq!(ok.y, field.bottom() + 12.0);
        assert_eq!(ok.bottom(), card.bottom() - 16.0);
    }

    #[test]
    fn each_kind_has_its_views() {
        let views = |dialog| {
            let chrome = chrome(state(Some(dialog)));
            (
                chrome.tree.find::<ScrollView>(MESSAGE).is_some(),
                chrome.dialog_text().map(str::to_owned),
                button(&chrome, CANCEL).is_some(),
                button(&chrome, OK).is_some(),
            )
        };
        assert_eq!(views(alert("a")), (true, None, false, true));
        assert_eq!(views(confirm("a")), (true, None, true, true));
        let typed = Some("mine".to_owned());
        assert_eq!(views(prompt("mine", "a")), (true, typed, true, true));
        // No message, no room for one.
        let empty = Some(String::new());
        assert_eq!(views(prompt("", "")), (false, empty, true, true));
        let none = chrome(state(None));
        assert!(none.dialog_view().is_none());
        assert!(none.dialog_card_rect().is_none());
    }

    #[test]
    fn its_buttons_and_keys_answer_it() {
        let mut chrome = chrome(state(Some(confirm("Sure?"))));
        let accept = [UiMessage::AcceptDialog(ID)];
        let cancel = [UiMessage::CancelDialog(ID)];
        for (name, answer) in [(OK, &accept), (CANCEL, &cancel)] {
            let at = center(button(&chrome, name).unwrap());
            for event in [
                PointerEvent::Down {
                    position: at,
                    button: PointerButton::Primary,
                    click_count: 1,
                    modifiers: Modifiers::NONE,
                },
                PointerEvent::Up {
                    position: at,
                    button: PointerButton::Primary,
                    click_count: 1,
                    modifiers: Modifiers::NONE,
                },
            ] {
                chrome.tree.pointer(event);
            }
            assert_eq!(chrome.tree.take_messages(), answer, "{name}");
        }
        let view = chrome.dialog_view().unwrap();
        chrome.tree.set_focus(Some(view.any()));
        for (named, answer) in [(NamedKey::Enter, &accept), (NamedKey::Escape, &cancel)] {
            assert_eq!(chrome.tree.key(&key(named)), Handled::Yes);
            assert_eq!(chrome.tree.take_messages(), answer, "{named:?}");
            // Held from before the dialog: it isn't an answer, and nobody
            // else's key.
            let held = KeyEvent {
                repeat: true,
                ..key(named)
            };
            assert_eq!(chrome.tree.key(&held), Handled::Yes);
            // Nor its key up, nor a shortcut.
            let up = KeyEvent {
                pressed: false,
                ..key(named)
            };
            assert_eq!(chrome.tree.key(&up), Handled::No);
            let shortcut = KeyEvent {
                modifiers: Modifiers {
                    meta: true,
                    ..Modifiers::NONE
                },
                ..key(named)
            };
            assert_eq!(chrome.tree.key(&shortcut), Handled::No);
            assert_eq!(chrome.tree.take_messages(), []);
        }
        assert_eq!(chrome.tree.key(&key(NamedKey::Backspace)), Handled::No);
    }

    /// Where OK is what the user has to mean: Enter is Cancel, and it has
    /// the keys at first.
    #[test]
    fn a_dialogs_default_may_be_to_cancel() {
        let id = DialogId::ExternalProtocol(7);
        let asks = DialogState {
            id,
            ok: "Open it".to_owned(),
            default_button: DialogButton::Cancel,
            ..confirm("Sure?")
        };
        let mut chrome = chrome(state(None));
        chrome.update(state(Some(asks)));
        chrome.tree.layout();
        assert_eq!(chrome.tree.focused(), chrome.dialog_button(CANCEL));
        let view = chrome.dialog_view().unwrap();
        for named in [NamedKey::Enter, NamedKey::Escape] {
            chrome.tree.set_focus(Some(view.any()));
            assert_eq!(chrome.tree.key(&key(named)), Handled::Yes);
            assert_eq!(chrome.tree.take_messages(), [UiMessage::CancelDialog(id)]);
        }
        let prominent = |chrome: &Chrome, name| {
            let button = chrome.tree.find::<Button<UiMessage>>(name).unwrap();
            chrome.tree.get(button).unwrap().is_prominent()
        };
        assert!(prominent(&chrome, CANCEL) && !prominent(&chrome, OK));
        // One of the page's after it, of the same number, is another.
        chrome.update(state(Some(prompt("a", "Name?"))));
        assert!(chrome.dialog_field_focused());
        assert!(prominent(&chrome, OK) && !prominent(&chrome, CANCEL));
    }

    /// Between what the card says and its buttons, not checked at first; a
    /// checkbox checked in one dialog isn't in the next.
    #[test]
    fn a_dialog_may_have_a_checkbox() {
        const TEXT: &str = "Always allow https://a.example to open links of this type in the \
                            associated app";
        let asks = |id| DialogState {
            id: DialogId::ExternalProtocol(id),
            checkbox: Some(TEXT.to_owned()),
            default_button: DialogButton::Cancel,
            ..confirm("Sure?")
        };
        let mut chrome = chrome(state(None));
        chrome.update(state(Some(asks(7))));
        chrome.tree.layout();
        let checkbox = chrome.dialog_checkbox().unwrap();
        let bounds = chrome.tree.absolute_bounds(checkbox).unwrap();
        let card = chrome.dialog_card_rect().unwrap();
        let message = chrome.tree.find::<ScrollView>(MESSAGE).unwrap();
        let message = chrome.tree.absolute_bounds(message).unwrap();
        let cancel = button(&chrome, CANCEL).unwrap();
        assert_eq!(bounds.x, message.x);
        assert_eq!(bounds.y, message.bottom() + 12.0);
        assert_eq!(cancel.y, bounds.bottom() + 12.0);
        assert!(bounds.right() <= card.right() - 16.0, "{bounds:?}");
        // A text of two lines.
        assert_eq!(bounds.height, 42.0);

        assert!(!chrome.dialog_checked());
        assert_eq!(chrome.tree.focused(), chrome.dialog_button(CANCEL));
        let click = |chrome: &mut Chrome, position| {
            let (button, click_count) = (PointerButton::Primary, 1);
            let modifiers = Modifiers::NONE;
            chrome.tree.pointer(PointerEvent::Down {
                position,
                button,
                click_count,
                modifiers,
            });
            chrome.tree.pointer(PointerEvent::Up {
                position,
                button,
                click_count,
                modifiers,
            });
        };
        let beside = PointF::new(bounds.right() + 2.0, bounds.y + 12.0);
        click(&mut chrome, beside);
        assert!(!chrome.dialog_checked());
        click(&mut chrome, center(bounds));
        assert!(chrome.dialog_checked());
        assert_eq!(chrome.tree.take_messages(), [], "it answers nothing");
        assert_eq!(chrome.tree.focused(), chrome.dialog_button(CANCEL));
        // What else changes in the window leaves it.
        let mut loading = state(Some(asks(7)));
        loading.url = "https://b.example/".to_owned();
        chrome.update(loading);
        assert!(chrome.dialog_checked());
        chrome.update(state(Some(asks(8))));
        assert!(!chrome.dialog_checked());
        // Beside a short text is nothing.
        chrome.update(state(Some(DialogState {
            checkbox: Some("Always".to_owned()),
            ..asks(9)
        })));
        chrome.tree.layout();
        let checkbox = chrome.dialog_checkbox().unwrap();
        let bounds = chrome.tree.absolute_bounds(checkbox).unwrap();
        assert!(bounds.width < 100.0, "{bounds:?}");
        chrome.update(state(Some(confirm("Sure?"))));
        assert!(chrome.dialog_checkbox().is_none());
        assert!(!chrome.dialog_checked());
    }

    #[test]
    fn a_press_on_the_card_is_not_the_pages() {
        let mut chrome = chrome(state(Some(alert("a"))));
        let card = chrome.dialog_card_rect().unwrap();
        let view = chrome.dialog_view().unwrap().any();
        let hit = |chrome: &Chrome, x, y| {
            let hit = chrome.tree.hit_test(PointF::new(x, y));
            hit.is_some_and(|(hit, _)| hit == view)
        };
        assert!(hit(&chrome, card.x + 1.0, card.y + 1.0));
        assert!(hit(&chrome, card.right() - 1.0, card.bottom() - 1.0));
        // Its shadow is.
        assert!(!hit(&chrome, card.x - 1.0, card.y + 20.0));
        assert!(!hit(&chrome, card.x + 20.0, card.bottom() + 1.0));
        let down = |button| PointerEvent::Down {
            position: PointF::new(card.x + 1.0, card.y + 1.0),
            button,
            click_count: 1,
            modifiers: Modifiers::NONE,
        };
        let primary = chrome.tree.pointer(down(PointerButton::Primary));
        assert_eq!(primary, Handled::Yes);
        assert!(chrome.has_focus(), "it keeps the keys");
    }

    #[test]
    fn a_dialog_that_opens_has_the_keys_and_keeps_them() {
        let mut chrome = chrome(state(None));
        assert!(!chrome.has_focus());
        // From the address field too.
        chrome.focus_omnibox();
        let confirm = confirm("a");
        chrome.update(state(Some(confirm.clone())));
        chrome.tree.layout();
        assert!(!chrome.omnibox_focused());
        assert_eq!(chrome.tree.focused(), chrome.dialog_button(OK));
        // Tab goes around in it.
        chrome.tree.key(&key(NamedKey::Tab));
        assert_eq!(chrome.tree.focused(), chrome.dialog_button(CANCEL));
        // What else changes in the window leaves them where they are.
        let mut loading = state(Some(confirm.clone()));
        loading.url = "https://b.example/".to_owned();
        chrome.update(loading.clone());
        assert_eq!(chrome.tree.focused(), chrome.dialog_button(CANCEL));
        // The address field has them while the user is in it.
        chrome.focus_omnibox();
        loading.url = "https://c.example/".to_owned();
        chrome.update(loading.clone());
        assert!(chrome.omnibox_focused());
        chrome.blur_omnibox();
        assert_eq!(chrome.tree.focused(), chrome.dialog_button(OK));
        // Taken away some other way, they come back.
        chrome.tree.set_focus(None);
        chrome.update(loading);
        assert_eq!(chrome.tree.focused(), chrome.dialog_button(OK));
        // Closed, they are the page's; but not from under who types in the
        // address field.
        chrome.focus_omnibox();
        chrome.update(state(None));
        assert!(chrome.omnibox_focused());
        chrome.update(state(Some(confirm)));
        assert!(!chrome.omnibox_focused());
        chrome.update(state(None));
        assert!(!chrome.has_focus());
        chrome.blur_omnibox();
        assert!(!chrome.has_focus());
    }

    #[test]
    fn the_next_dialog_has_a_field_of_its_own() {
        let mut chrome = chrome(state(Some(prompt("first", "a"))));
        assert!(chrome.dialog_field_focused());
        let typed = ui::ImeEvent::Commit("typed".to_owned());
        chrome.tree.ime(&typed);
        // All of the default is selected.
        assert_eq!(chrome.dialog_text(), Some("typed"));
        let field = chrome.tree.find::<TextField>(FIELD).unwrap();
        let bounds = chrome.tree.absolute_bounds(field).unwrap();
        let area = chrome.dialog_ime_area().unwrap();
        assert!(
            bounds.contains(PointF::new(area.x, area.y)),
            "{area:?} in {bounds:?}"
        );
        chrome.focus_omnibox();
        assert!(!chrome.dialog_field_focused());
        assert_eq!(chrome.dialog_ime_area(), None);
        // The same message again, in another tab, or of another kind.
        for next in [
            DialogState {
                id: DialogId::JavaScript(8),
                ..prompt("first", "a")
            },
            DialogState {
                tab: TabId(1),
                id: DialogId::JavaScript(8),
                ..prompt("first", "a")
            },
            DialogState {
                tab: TabId(1),
                id: DialogId::ExternalProtocol(8),
                ..prompt("first", "a")
            },
        ] {
            chrome.focus_omnibox();
            let tab = next.tab;
            chrome.update(UiState {
                tabs: vec![TabId(0), TabId(1)],
                titles: vec![String::new(); 2],
                shown: vec![tab],
                ..state(Some(next))
            });
            chrome.tree.layout();
            assert!(chrome.dialog_field_focused(), "{tab:?}");
            assert_eq!(chrome.dialog_text(), Some("first"));
            chrome.tree.ime(&typed);
        }
        chrome.update(state(Some(alert("a"))));
        assert_eq!(chrome.dialog_text(), None);
        assert_eq!(chrome.dialog_ime_area(), None);
        assert!(!chrome.dialog_field_focused());
    }
}

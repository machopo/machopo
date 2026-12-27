//! The card of a page's `alert()`, `confirm()` or `prompt()` on its tab
//! (Chromium's `JavaScriptTabModalDialogViewViews`): which site it is of,
//! what it says, and its buttons.
//!
//! It is described inside its tab's web view, which places it: in the middle
//! across, and from a little above its top, over what no page can draw on,
//! so that a card a page draws doesn't look like it. It is painted to a
//! layer of its own, which [`crate::browser_view`] puts over the page.

use browser::JavaScriptDialog;
use compositor_paint::DisplayItemList;
use gfx::{PointF, SizeF};
use protocol::TabId;
use protocol::renderer::JavaScriptDialogType;
use ui::taffy::prelude::{auto, length, percent};
use ui::taffy::{FlexDirection, JustifyContent, Overflow, Point, Position, Rect, Size, Style};
use ui::{
    Button, ButtonProps, Component, CreateCtx, Element, EventCtx, Handled, Key, KeyEvent,
    Modifiers, NamedKey, PaintCtx, Paragraph, ParagraphProps, PointerButton, PointerEvent,
    ScrollView, TextField, TextFieldProps, View,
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

/// How much of a message is shown: this many lines, one longer than this
/// many characters counting as more (Chromium's `kMessageTextMaxRows` and
/// `kMessageTextMaxCols`).
const MAX_ROWS: usize = 24;
const MAX_COLUMNS: usize = 80;

/// The names of the views the browser looks for.
pub const DIALOG: &str = "javascript-dialog";
pub const FIELD: &str = "javascript-dialog-field";
pub const OK: &str = "javascript-dialog-ok";
pub const CANCEL: &str = "javascript-dialog-cancel";
pub const MESSAGE: &str = "javascript-dialog-message";

/// The dialog the active tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaScriptDialogState {
    pub tab: TabId,
    /// Which of the tab's dialogs it is ([`JavaScriptDialog::id`]).
    pub id: u64,
    pub kind: JavaScriptDialogType,
    pub title: String,
    pub message: String,
}

impl JavaScriptDialogState {
    pub fn new(tab: TabId, dialog: &JavaScriptDialog) -> Self {
        Self {
            tab,
            id: dialog.id,
            kind: dialog.kind.clone(),
            title: title(&dialog.origin, dialog.same_origin_as_main_frame),
            message: shown_message(&dialog.message),
        }
    }
}

/// Who says it (Chromium's `JavaScriptDialogManager::GetTitle`): the host,
/// and the port if it isn't its scheme's. As it is written in ASCII: letters
/// of another script that look like these are told apart. All of it, however
/// long, on as many lines as that takes: cut off, it could be another
/// site's.
fn title(origin: &url::Origin, same_origin_as_main_frame: bool) -> String {
    if !origin.is_tuple() {
        let page = if same_origin_as_main_frame {
            "This page"
        } else {
            "An embedded page on this page"
        };
        return format!("{page} says");
    }
    let origin = origin.ascii_serialization();
    let site = ["https://", "http://"]
        .iter()
        .find_map(|scheme| origin.strip_prefix(scheme))
        .unwrap_or(&origin);
    if same_origin_as_main_frame {
        format!("{site} says")
    } else {
        format!("An embedded page at {site} says")
    }
}

/// As much of `message` as is shown.
fn shown_message(message: &str) -> String {
    let (mut rows, mut columns) = (1_usize, 0_usize);
    for (at, letter) in message.char_indices() {
        if letter == '\n' {
            rows = rows.saturating_add(1);
            columns = 0;
        } else if columns == MAX_COLUMNS {
            rows = rows.saturating_add(1);
            columns = 1;
        } else {
            columns = columns.saturating_add(1);
        }
        if rows > MAX_ROWS {
            return format!("{}…", &message[..at]);
        }
    }
    message.to_owned()
}

/// `dialog`'s card, in its web view. `mac`: keys as on macOS.
pub fn describe_dialog(dialog: &JavaScriptDialogState, mac: bool) -> Element<BrowserUi> {
    let text = |text: &str, font_size, bold| {
        Element::new::<Paragraph>(ParagraphProps {
            text: text.to_owned(),
            font_size,
            bold,
        })
        .style(fixed())
    };
    let button = |text: &str, prominent, on_press| {
        Element::new::<Button<UiMessage>>(ButtonProps {
            text: text.to_owned(),
            prominent,
            mac,
            on_press,
        })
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
    let field = match &dialog.kind {
        JavaScriptDialogType::Prompt { default_value } => Some(
            Element::new::<TextField>(TextFieldProps {
                text: default_value.as_str().to_owned(),
                mac,
            })
            .name(FIELD)
            .style(fixed()),
        ),
        JavaScriptDialogType::Alert | JavaScriptDialogType::Confirm => None,
    };
    let cancel = (dialog.kind != JavaScriptDialogType::Alert).then(|| {
        let on_press = UiMessage::CancelJavaScriptDialog(dialog.id);
        button("Cancel", false, on_press).name(CANCEL)
    });
    let ok = button("OK", true, UiMessage::AcceptJavaScriptDialog(dialog.id)).name(OK);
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
    Element::new::<JavaScriptDialogView>(JavaScriptDialogViewProps { id: dialog.id })
        // Another dialog's views are others: nothing typed in the one
        // before is in it.
        .key(dialog.id)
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
pub struct JavaScriptDialogView {
    id: u64,
    size: SizeF,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaScriptDialogViewProps {
    id: u64,
}

impl Component<BrowserUi> for JavaScriptDialogView {
    type Props = JavaScriptDialogViewProps;

    fn create(props: &Self::Props, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            id: props.id,
            size: SizeF::default(),
        }
    }

    fn set_props(&mut self, props: &Self::Props, _: &mut EventCtx<'_, BrowserUi>) {
        self.id = props.id;
    }
}

impl View<BrowserUi> for JavaScriptDialogView {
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
        let message = match event.key {
            Key::Named(NamedKey::Enter) => UiMessage::AcceptJavaScriptDialog(self.id),
            // Nothing to cancel in an alert: it closes, as canceled.
            Key::Named(NamedKey::Escape) => UiMessage::CancelJavaScriptDialog(self.id),
            _ => return Handled::No,
        };
        if !event.pressed || event.modifiers != Modifiers::NONE {
            return Handled::No;
        }
        // Not one still held from before the dialog opened, or from the
        // dialog before it: the user hasn't answered this one.
        if !event.repeat {
            ctx.submit(message);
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

    fn dialog(kind: JavaScriptDialogType, message: &str) -> JavaScriptDialogState {
        JavaScriptDialogState {
            tab: TabId(0),
            id: 7,
            kind,
            title: "example.com says".to_owned(),
            message: message.to_owned(),
        }
    }

    fn prompt(default_value: &str) -> JavaScriptDialogType {
        JavaScriptDialogType::Prompt {
            default_value: protocol::bounded_dialog_text(default_value),
        }
    }

    /// The UI's state, `dialog` open on the page of its one tab.
    fn state(dialog: Option<JavaScriptDialogState>) -> UiState {
        UiState {
            width: 800.0,
            height: 600.0,
            tabs: vec![TabId(0)],
            titles: vec!["Page".to_owned()],
            shown: vec![TabId(0)],
            javascript_dialog: dialog,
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
    fn the_title_says_who_speaks() {
        let title_of = |url: &str, same| title(&url::Url::parse(url).unwrap().origin(), same);
        assert_eq!(title_of("https://example.com/a", true), "example.com says");
        assert_eq!(title_of("http://example.com/a", true), "example.com says");
        assert_eq!(
            title_of("https://example.com:8443/a", true),
            "example.com:8443 says"
        );
        assert_eq!(
            title_of("https://ad.example/a", false),
            "An embedded page at ad.example says"
        );
        assert_eq!(title_of("data:text/html,a", true), "This page says");
        assert_eq!(
            title_of("data:text/html,a", false),
            "An embedded page on this page says"
        );
        // Its Cyrillic "а" is told from "a".
        assert_eq!(
            title_of("https://аpple.example/", true),
            "xn--pple-43d.example says"
        );
        let long = format!("{}example.com", "a.".repeat(100));
        assert_eq!(
            title_of(&format!("https://{long}/"), true),
            format!("{long} says")
        );
    }

    #[test]
    fn the_state_is_of_the_dialog() {
        let origin = url::Url::parse("https://a.example").unwrap().origin();
        let shown = JavaScriptDialogState::new(
            TabId(3),
            &JavaScriptDialog {
                id: 9,
                kind: JavaScriptDialogType::Confirm,
                message: "a\n".repeat(30),
                origin,
                same_origin_as_main_frame: false,
            },
        );
        assert_eq!((shown.tab, shown.id), (TabId(3), 9));
        assert_eq!(shown.kind, JavaScriptDialogType::Confirm);
        assert_eq!(shown.title, "An embedded page at a.example says");
        assert_eq!(shown.message, format!("{}a…", "a\n".repeat(23)));
    }

    #[test]
    fn a_long_message_is_cut_off() {
        let same = |message: &str| assert_eq!(shown_message(message), message);
        same("");
        same("one\n\ntwo\n");
        // 24 lines, and as many of 80 characters.
        let lines = format!("{}last", "line\n".repeat(23));
        same(&lines);
        assert_eq!(
            shown_message(&format!("{lines}\nmore")),
            format!("{lines}…")
        );
        let wide = "é".repeat(24 * 80);
        same(&wide);
        assert_eq!(shown_message(&format!("{wide}é")), format!("{wide}…"));
        // A line of 81 is two; one of 80 and its end, one.
        let two = format!("{}\n", "x".repeat(81));
        assert_eq!(
            shown_message(&two.repeat(13)),
            format!("{}…", &two.repeat(12)[..12 * 82 - 1])
        );
        let one = format!("{}\n", "x".repeat(80));
        assert_eq!(
            shown_message(&one.repeat(24)),
            format!("{}…", &one.repeat(24)[..24 * 81 - 1])
        );
    }

    #[test]
    fn the_card_is_over_the_top_of_the_page_in_its_middle() {
        for layout in [UiLayout::Horizontal, UiLayout::Sidebar] {
            let open = UiState {
                layout,
                ..state(Some(dialog(JavaScriptDialogType::Confirm, "Sure?")))
            };
            let chrome = chrome(open);
            let (page, card) = (page(&chrome), chrome.javascript_dialog_card_rect().unwrap());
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
                ..state(Some(dialog(prompt("a"), message)))
            })
        };
        let narrow = chrome_of(300.0, 600.0, "Sure?");
        let card = narrow.javascript_dialog_card_rect().unwrap();
        assert_eq!((card.x, card.right()), (12.0, 288.0));
        // Low: the message scrolls, and what is under it stays in the card.
        let low = chrome_of(800.0, 300.0, &"line\n".repeat(20));
        let card = low.javascript_dialog_card_rect().unwrap();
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
        let views = |kind, message| {
            let chrome = chrome(state(Some(dialog(kind, message))));
            (
                chrome.tree.find::<ScrollView>(MESSAGE).is_some(),
                chrome.javascript_dialog_text().map(str::to_owned),
                button(&chrome, CANCEL).is_some(),
                button(&chrome, OK).is_some(),
            )
        };
        let alert = JavaScriptDialogType::Alert;
        assert_eq!(views(alert, "a"), (true, None, false, true));
        let confirm = JavaScriptDialogType::Confirm;
        assert_eq!(views(confirm, "a"), (true, None, true, true));
        let typed = Some("mine".to_owned());
        assert_eq!(views(prompt("mine"), "a"), (true, typed, true, true));
        // No message, no room for one.
        assert_eq!(
            views(prompt(""), ""),
            (false, Some(String::new()), true, true)
        );
        let none = chrome(state(None));
        assert!(none.javascript_dialog_view().is_none());
        assert!(none.javascript_dialog_card_rect().is_none());
    }

    #[test]
    fn its_buttons_and_keys_answer_it() {
        let mut chrome = chrome(state(Some(dialog(JavaScriptDialogType::Confirm, "Sure?"))));
        let accept = [UiMessage::AcceptJavaScriptDialog(7)];
        let cancel = [UiMessage::CancelJavaScriptDialog(7)];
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
        let view = chrome.javascript_dialog_view().unwrap();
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

    #[test]
    fn a_press_on_the_card_is_not_the_pages() {
        let mut chrome = chrome(state(Some(dialog(JavaScriptDialogType::Alert, "a"))));
        let card = chrome.javascript_dialog_card_rect().unwrap();
        let view = chrome.javascript_dialog_view().unwrap().any();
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
        let confirm = dialog(JavaScriptDialogType::Confirm, "a");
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
        let mut chrome = chrome(state(Some(dialog(prompt("first"), "a"))));
        assert!(chrome.dialog_field_focused());
        let typed = ui::ImeEvent::Commit("typed".to_owned());
        chrome.tree.ime(&typed);
        // All of the default is selected.
        assert_eq!(chrome.javascript_dialog_text(), Some("typed"));
        let field = chrome.tree.find::<TextField>(FIELD).unwrap();
        let bounds = chrome.tree.absolute_bounds(field).unwrap();
        let area = chrome.javascript_dialog_ime_area().unwrap();
        assert!(
            bounds.contains(PointF::new(area.x, area.y)),
            "{area:?} in {bounds:?}"
        );
        chrome.focus_omnibox();
        assert!(!chrome.dialog_field_focused());
        assert_eq!(chrome.javascript_dialog_ime_area(), None);
        // The same message again, or in another tab.
        for next in [
            JavaScriptDialogState {
                id: 8,
                ..dialog(prompt("first"), "a")
            },
            JavaScriptDialogState {
                tab: TabId(1),
                id: 8,
                ..dialog(prompt("first"), "a")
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
            assert_eq!(chrome.javascript_dialog_text(), Some("first"));
            chrome.tree.ime(&typed);
        }
        let alert = dialog(JavaScriptDialogType::Alert, "a");
        chrome.update(state(Some(alert)));
        assert_eq!(chrome.javascript_dialog_text(), None);
        assert_eq!(chrome.javascript_dialog_ime_area(), None);
        assert!(!chrome.dialog_field_focused());
    }
}

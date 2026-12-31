//! The address field's icon that says a site may have other programs open its
//! URLs without the user being asked, and its bubble, where they take that
//! back. Chromium has no such thing: it forgets them all at once, with the
//! browsing data.
//!
//! Their button and frame are the other bubbles' too ([`crate::bubble`]).

use browser::ExternalProtocolPermission;
use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{PointF, SizeF};
use ui::taffy::prelude::length;
use ui::taffy::{AlignItems, FlexDirection, Overflow, Point, Size, Style};
use ui::{Button, ButtonProps, Element, Paragraph, ParagraphProps, ScrollView};

use crate::bubble::{self, CardPlace, Indicator};
use crate::chrome::{BrowserUi, UiMessage};
use crate::theme::{BrowserTheme, ColorToken};

const TEXT_FONT_SIZE: f32 = 12.5;
const ROW_GAP: f32 = 8.0;
/// Between a row's text and its button.
const BUTTON_GAP: f32 = 12.0;

/// The icon at the end of the address field, while there is anything to take
/// back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExternalProtocolIndicator;

impl Indicator for ExternalProtocolIndicator {
    const ON_PRESS: UiMessage = UiMessage::OpenExternalProtocolBubble;

    /// A window, and an arrow out of it (`12x12`, in the middle).
    fn paint(self, size: SizeF, theme: &BrowserTheme, list: &mut DisplayItemList) {
        let left = (size.width - 12.0) / 2.0;
        let top = (size.height - 12.0) / 2.0;
        let edge = [
            (5.0, 1.5),
            (1.0, 1.5),
            (1.0, 11.0),
            (10.5, 11.0),
            (10.5, 7.0),
        ];
        let shaft = [(5.0, 7.0), (11.0, 1.0)];
        let head = [(7.25, 1.0), (11.0, 1.0), (11.0, 4.75)];
        let color = theme.color(ColorToken::Icon);
        for line in [&edge[..], &shaft, &head] {
            for ends in line.windows(2) {
                let at = |(x, y): (f32, f32)| PointF::new(left + x, top + y);
                list.push_op(PaintOp::DrawLine {
                    p0: at(ends[0]),
                    p1: at(ends[1]),
                    flags: PaintFlags::stroke(color, 1.5),
                });
            }
        }
    }
}

/// The bubble, open.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalProtocolBubbleState {
    /// What can be taken back.
    pub permissions: Vec<ExternalProtocolPermission>,
    /// Where its card is.
    pub place: CardPlace,
}

/// `state`'s views, to mount as a child of `Chrome`'s root. `mac`: keys as on
/// macOS.
pub fn describe_bubble(state: &ExternalProtocolBubbleState, mac: bool) -> Element<BrowserUi> {
    let rows = state.permissions.iter().map(|permission| {
        let origin = permission.origin.ascii_serialization();
        let scheme = &permission.scheme;
        let text = Element::new::<Paragraph>(ParagraphProps {
            text: format!("{origin} can open {scheme}: links"),
            font_size: TEXT_FONT_SIZE,
            bold: false,
        })
        .style(Style {
            flex_grow: 1.0,
            flex_shrink: 1.0,
            flex_basis: length(0.0),
            min_size: Size {
                width: length(0.0),
                height: length(0.0),
            },
            ..Style::default()
        });
        let remove = Element::new::<Button<UiMessage>>(ButtonProps {
            text: "Remove".to_owned(),
            prominent: false,
            mac,
            on_press: UiMessage::DisallowExternalProtocol(permission.clone()),
        })
        .style(Style {
            flex_shrink: 0.0,
            ..Style::default()
        });
        Element::container()
            .style(Style {
                flex_direction: FlexDirection::Row,
                flex_shrink: 0.0,
                align_items: AlignItems::CENTER,
                gap: Size {
                    width: length(BUTTON_GAP),
                    height: length(0.0),
                },
                ..Style::default()
            })
            .child(text)
            .child(remove)
    });
    let list = Element::new::<ScrollView>(())
        .name("external-protocol-bubble-list")
        .style(Style {
            flex_direction: FlexDirection::Column,
            flex_shrink: 1.0,
            min_size: Size {
                width: length(0.0),
                height: length(0.0),
            },
            overflow: Point {
                x: Overflow::Visible,
                y: Overflow::Scroll,
            },
            gap: Size {
                width: length(0.0),
                height: length(ROW_GAP),
            },
            ..Style::default()
        })
        .children(rows);
    let content = bubble::content(
        "Opened in other apps without asking",
        "external-protocol-bubble-close",
        UiMessage::CloseExternalProtocolBubble,
    )
    .child(list);
    bubble::describe("external-protocol-bubble", state.place, content)
}

#[cfg(test)]
mod tests {
    use gfx::RectF;
    use ui::{Clipboard, CloseButton, Modifiers, PointerButton, PointerEvent, View, ViewId};

    use super::*;
    use crate::bubble::CARD_WIDTH;
    use crate::chrome::{Chrome, UiLayout, UiState};
    use crate::omnibox::Omnibox;
    use crate::popup_bubble::{PopupBubbleState, PopupIndicator};
    use crate::storage_access_bubble::StorageAccessIndicator;

    struct NoClipboard;

    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
    }

    fn permission(url: &str, scheme: &str) -> ExternalProtocolPermission {
        ExternalProtocolPermission {
            origin: url::Url::parse(url).unwrap().origin(),
            scheme: scheme.to_owned(),
        }
    }

    fn two() -> Vec<ExternalProtocolPermission> {
        vec![
            permission("https://a.example", "slack"),
            permission("https://b.example:8443", "zoom"),
        ]
    }

    /// The UI's state, the bubble open on `permissions`.
    fn open(permissions: Vec<ExternalProtocolPermission>) -> UiState {
        UiState {
            width: 800.0,
            height: 600.0,
            external_protocol_indicator: true,
            external_protocol_bubble: Some(ExternalProtocolBubbleState {
                permissions,
                place: CardPlace {
                    origin: PointF::new(470.0, 70.0),
                    max_height: 220.0,
                    grows_from: PointF::new(700.0, 64.0),
                },
            }),
            ..UiState::default()
        }
    }

    fn chrome(state: UiState) -> Chrome {
        let mut chrome = Chrome::new(state.mac, Box::new(NoClipboard));
        chrome.update(state);
        chrome.tree.layout();
        chrome
    }

    fn click(chrome: &mut Chrome, rect: RectF) {
        let position = PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
        chrome.tree.pointer(PointerEvent::Down {
            position,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        chrome.tree.pointer(PointerEvent::Up {
            position,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
    }

    fn bounds<V: View<BrowserUi>>(chrome: &Chrome) -> Vec<RectF> {
        let views: Vec<ViewId<V>> = chrome.tree.find_all::<V>();
        let bounds = |id| chrome.tree.absolute_bounds(id).unwrap();
        views.into_iter().map(bounds).collect()
    }

    #[test]
    fn each_can_be_taken_back() {
        let mut chrome = chrome(open(two()));
        let card = chrome.external_protocol_bubble_card_rect().unwrap();
        assert_eq!((card.x, card.y, card.width), (470.0, 70.0, CARD_WIDTH));
        let buttons = bounds::<Button<UiMessage>>(&chrome);
        assert_eq!(buttons.len(), 2);
        for (button, taken_back) in buttons.into_iter().zip(two()) {
            assert_eq!(button.right(), card.right() - 12.0);
            click(&mut chrome, button);
            assert_eq!(
                chrome.tree.take_messages(),
                [UiMessage::DisallowExternalProtocol(taken_back)]
            );
        }
        let close = bounds::<CloseButton<UiMessage>>(&chrome)[0];
        assert!(card.contains(PointF::new(close.x, close.y)));
        click(&mut chrome, close);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::CloseExternalProtocolBubble]
        );
    }

    #[test]
    fn each_row_says_which_site_and_which_links() {
        let of = |permissions: Vec<ExternalProtocolPermission>| {
            let mut chrome = chrome(open(permissions));
            let frame = chrome.tree.paint().unwrap();
            let bubble = chrome.external_protocol_bubble_view().unwrap().any();
            let list = chrome
                .tree
                .find::<ScrollView>("external-protocol-bubble-list")
                .unwrap();
            let owners: Vec<_> = frame.layers.iter().map(|layer| layer.owner).collect();
            assert_eq!(owners, [None, Some(bubble), Some(list.any())]);
            assert_eq!(chrome.tree.stale_views(), []);
            let texts = chrome.tree.find_all::<Paragraph>();
            let text = |id: ViewId<Paragraph>| chrome.tree.get(id).unwrap().text().to_owned();
            texts.into_iter().map(text).collect::<Vec<_>>()
        };
        assert_eq!(
            of(two()),
            [
                "https://a.example can open slack: links",
                "https://b.example:8443 can open zoom: links",
            ]
        );
    }

    /// As the platform has it: Enter is a dialog's on macOS, and there is
    /// none here.
    #[test]
    fn enter_presses_a_button_that_has_the_keys_but_on_macos() {
        use ui::{Handled, Key, KeyEvent, NamedKey};
        for mac in [false, true] {
            let mut chrome = chrome(UiState { mac, ..open(two()) });
            let button = chrome.tree.find_all::<Button<UiMessage>>()[0];
            chrome.tree.set_focus(Some(button.any()));
            let handled = chrome.tree.key(&KeyEvent {
                key: Key::Named(NamedKey::Enter),
                text: Some("\r".to_owned()),
                modifiers: Modifiers::NONE,
                pressed: true,
                repeat: false,
            });
            let messages = chrome.tree.take_messages();
            if mac {
                assert_eq!((handled, messages), (Handled::No, vec![]));
            } else {
                let first = two().swap_remove(0);
                assert_eq!(messages, [UiMessage::DisallowExternalProtocol(first)]);
            }
        }
    }

    #[test]
    fn many_scroll_and_a_long_one_goes_on_under_itself() {
        let long = format!("https://{}.example", "a".repeat(60));
        let mut permissions = vec![permission(&long, "slack")];
        for i in 0..12 {
            permissions.push(permission(&format!("https://{i}.example"), "slack"));
        }
        let chrome = chrome(open(permissions));
        let card = chrome.external_protocol_bubble_card_rect().unwrap();
        assert_eq!(card.height, 220.0);
        let texts = bounds::<Paragraph>(&chrome);
        assert!(texts[0].height > texts[1].height, "{texts:?}");
        let buttons = bounds::<Button<UiMessage>>(&chrome);
        for (text, button) in texts.iter().zip(&buttons) {
            assert_eq!(text.right() + 12.0, button.x);
            assert_eq!(button.width, buttons[0].width);
        }
        assert!(buttons.last().unwrap().bottom() > card.bottom());
        // All of what scrolls can be seen.
        let list = bounds::<ScrollView>(&chrome)[0];
        assert_eq!(list.bottom(), card.bottom() - 12.0);
    }

    /// Not even where the card has nothing on it.
    #[test]
    fn what_is_under_the_card_isnt_pressed() {
        let mut state = open(two());
        state.external_protocol_bubble = None;
        let mut chrome = chrome(state);
        let under = bounds::<Omnibox>(&chrome)[0];
        click(&mut chrome, under);
        assert!(chrome.omnibox_focused());
        chrome.blur_omnibox();

        let mut state = open(two());
        let bubble = state.external_protocol_bubble.as_mut().unwrap();
        // The edge of the card is over the field's middle.
        bubble.place.origin = PointF::new(
            under.x + under.width / 2.0 - 4.0,
            under.y + under.height / 2.0 - 4.0,
        );
        chrome.update(state);
        chrome.tree.layout();
        click(&mut chrome, under);
        assert!(!chrome.omnibox_focused());
        assert_eq!(chrome.tree.take_messages(), []);
    }

    /// Lines alone, all of them within its button; with something behind them
    /// while its bubble is open.
    #[test]
    fn its_icon_is_drawn_in_its_button() {
        let theme = BrowserTheme::light();
        for bubble_open in [false, true] {
            let mut state = open(two());
            if !bubble_open {
                state.external_protocol_bubble = None;
            }
            let mut chrome = chrome(state);
            let icon = chrome.external_protocol_indicator_rect().unwrap();
            let frame = chrome.tree.paint().unwrap();
            let ops = frame.layers[0].display_list.ops();
            let pressed = ops.iter().any(|op| {
                matches!(op, PaintOp::DrawRRect { rrect, flags }
                    if rrect.rect.size() == icon.size()
                        && flags.color == theme.color(ColorToken::ButtonHover))
            });
            assert_eq!(pressed, bubble_open);
        }
        let size = SizeF::new(24.0, 24.0);
        let mut list = DisplayItemList::default();
        ExternalProtocolIndicator.paint(size, &theme, &mut list);
        let room = RectF::from_size(size).inset(5.0);
        assert_eq!(list.ops().len(), 7);
        for op in list.ops() {
            let PaintOp::DrawLine { p0, p1, flags } = op else {
                panic!("{op:?}");
            };
            assert!(room.contains(*p0) && room.contains(*p1), "{p0:?} {p1:?}");
            assert_eq!(flags.color, theme.color(ColorToken::Icon));
        }
    }

    /// Another opened in its place starts at its top, and has nothing of the
    /// one before.
    #[test]
    fn another_bubble_has_views_of_its_own() {
        let popups = UiState {
            popup_bubble: Some(PopupBubbleState {
                origin: None,
                allowed: false,
                urls: vec!["https://a.example/".to_owned(); 20],
                extra_blocked: 0,
                place: CardPlace {
                    origin: PointF::new(470.0, 70.0),
                    max_height: 220.0,
                    grows_from: PointF::new(700.0, 64.0),
                },
            }),
            external_protocol_bubble: None,
            ..open(two())
        };
        let mut chrome = chrome(popups);
        let before = chrome.popup_bubble_view().unwrap();
        chrome.update(open(two()));
        assert_eq!(chrome.popup_bubble_view(), None);
        assert_ne!(chrome.external_protocol_bubble_view(), Some(before));
    }

    /// Beside the others' icons, in the address field; a press on it is not
    /// one on the field.
    #[test]
    fn its_icon_is_in_the_address_field_while_there_is_any() {
        for layout in [UiLayout::Horizontal, UiLayout::Sidebar] {
            let state = |external, storage_access, popup| UiState {
                layout,
                width: 800.0,
                height: 600.0,
                external_protocol_indicator: external,
                storage_access_indicator: storage_access,
                popup_indicator: popup,
                ..UiState::default()
            };
            let all = state(
                true,
                StorageAccessIndicator::Active,
                PopupIndicator::Blocked,
            );
            let mut chrome = chrome(all);
            let field = chrome.tree.absolute_bounds(chrome.omnibox).unwrap();
            let icon = chrome.external_protocol_indicator_rect().unwrap();
            let storage_access = chrome.storage_access_indicator_rect().unwrap();
            let popup = chrome.popup_indicator_rect().unwrap();
            assert_eq!(icon.size(), SizeF::new(24.0, 24.0));
            assert_eq!(icon.right() + 2.0, storage_access.x, "{layout:?}");
            assert_eq!(storage_access.right() + 2.0, popup.x);
            assert!(field.x < icon.x && popup.right() < field.right());
            // The URL ends before the first of them.
            let inset = chrome.omnibox().trailing_inset();
            assert_eq!(field.right() - inset, icon.x - 4.0);
            click(&mut chrome, icon);
            assert!(!chrome.omnibox_focused());
            assert_eq!(
                chrome.tree.take_messages(),
                [UiMessage::OpenExternalProtocolBubble]
            );

            chrome.update(state(
                true,
                StorageAccessIndicator::Hidden,
                PopupIndicator::Hidden,
            ));
            chrome.tree.layout();
            let alone = chrome.external_protocol_indicator_rect().unwrap();
            assert_eq!(alone, popup);
            let inset = chrome.omnibox().trailing_inset();
            assert_eq!(field.right() - inset, alone.x - 4.0);
            chrome.update(state(
                false,
                StorageAccessIndicator::Hidden,
                PopupIndicator::Hidden,
            ));
            assert_eq!(chrome.external_protocol_indicator_rect(), None);
            assert_eq!(chrome.omnibox().trailing_inset(), 0.0);
        }
    }
}

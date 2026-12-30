//! Storage Access API omnibox indicator and floating permission / management
//! bubble (Chromium's `StorageAccessIconView` and
//! `StorageAccessBubbleContents`).
//!
//! Their button and frame are the other bubbles' too ([`crate::bubble`]).

use browser::{STORAGE_ACCESS_EXPLICIT_LIFETIME, StorageAccessPromptResponse};
use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RRectF, RectF, SizeF};
use l10n::UiStrings;
use ui::taffy::prelude::{auto, length};
use ui::taffy::{
    AlignItems, AvailableSpace, FlexDirection, JustifyContent, Overflow, Point, Size, Style,
};
use ui::{
    Button, ButtonProps, Component, ControlColor, CreateCtx, Cursor, Element, EventCtx, Handled,
    MeasureCtx, PaintCtx, PointerButton, PointerEvent, ScrollView, Separator, TextContexts, View,
};

use crate::bubble::{self, CardPlace, Indicator};
use crate::chrome::{BrowserUi, UiMessage};
use crate::theme::{BrowserTheme, ColorToken};

const FONT_SIZE: f32 = 12.5;
const NOTE_FONT_SIZE: f32 = 11.5;
/// Between what the prompt says.
const PROMPT_GAP: f32 = 4.0;
/// Between its buttons.
const ACTION_GAP: f32 = 8.0;
const REMOVE_SIZE: f32 = 20.0;
const ENTRY_ROW_HEIGHT: f32 = 28.0;
const TOGGLE_FONT_SIZE: f32 = 11.0;
const TOGGLE_HEIGHT: f32 = 22.0;
/// So that it stays as wide as it is changed, in most languages.
const TOGGLE_MIN_WIDTH: f32 = 72.0;
/// Between its text and its edge.
const TOGGLE_PADDING: f32 = 10.0;
const FADE_WIDTH: f32 = 20.0;
const FADE_STEPS: u8 = 8;

/// How long what the user allows lasts.
const ALLOWED_DAYS: u64 = STORAGE_ACCESS_EXPLICIT_LIFETIME.as_secs() / (24 * 60 * 60);

/// State of the trailing Storage Access icon inside the address field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StorageAccessIndicator {
    /// No pending prompt and no recorded decisions for the active top-level site.
    #[default]
    Hidden,
    /// An unanswered `requestStorageAccess()` prompt is waiting for the user.
    Prompting,
    /// One or more stored Allow/Deny entries exist for the active top-level site.
    Active,
}

/// One persisted Allow/Deny entry shown in the manage list of
/// [`StorageAccessBubbleState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageAccessGrantEntry {
    /// Serialized schemeful embedded site (e.g. `"https://idp.example"`).
    pub embedded_site: String,
    /// `true` for 30-day `Allow`, `false` for persistent `Deny`.
    pub allowed: bool,
}

/// Snapshot describing the open Storage Access permission/management bubble.
#[derive(Debug, Clone, PartialEq)]
pub struct StorageAccessBubbleState {
    /// Serialized schemeful top-level site (e.g. `"https://shop.example"`).
    pub top_level_site: String,
    /// Pending embedded site requesting Storage Access, when in prompt mode.
    pub pending: Option<String>,
    /// Stored Allow/Deny entries under `top_level_site` for management/revocation.
    pub entries: Vec<StorageAccessGrantEntry>,
    /// Where its card is.
    pub place: CardPlace,
}

impl Indicator for StorageAccessIndicator {
    const ON_PRESS: UiMessage = UiMessage::OpenStorageAccessBubble;

    fn paint(self, size: SizeF, theme: &BrowserTheme, list: &mut DisplayItemList) {
        // Stylized horizontal key (`14x8` centered in `24x24`): circular bow on
        // the left, shaft extending right, and two teeth pointing down.
        let icon_color = theme.color(ColorToken::Icon);
        let cy = size.height / 2.0;
        let left = (size.width - 14.0) / 2.0;
        let bow = RectF::new(left, cy - 3.25, 6.5, 6.5);
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(bow, 3.25),
                flags: PaintFlags::stroke(icon_color, 1.5),
            },
            Some(bow.inset(-1.0)),
        );
        let shaft_start = bow.right();
        let shaft_end = left + 14.0;
        list.push_op(PaintOp::DrawLine {
            p0: PointF::new(shaft_start, cy),
            p1: PointF::new(shaft_end, cy),
            flags: PaintFlags::stroke(icon_color, 1.5),
        });
        for tooth_x in [shaft_end - 3.5, shaft_end - 0.75] {
            list.push_op(PaintOp::DrawLine {
                p0: PointF::new(tooth_x, cy),
                p1: PointF::new(tooth_x, cy + 3.0),
                flags: PaintFlags::stroke(icon_color, 1.5),
            });
        }
        if self == StorageAccessIndicator::Prompting {
            // Accent notification dot at the bottom-right corner while a prompt
            // awaits user response.
            let r = 3.5;
            let cx = size.width - 5.0;
            let dot_y = size.height - 5.0;
            let dot = RectF::new(cx - r, dot_y - r, r * 2.0, r * 2.0);
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(dot, r),
                    flags: PaintFlags::fill(theme.color(ColorToken::BubbleAccent)),
                },
                Some(dot),
            );
        }
    }
}

/// Builds the floating `Position::Absolute` Storage Access bubble element to
/// mount as a child of `Chrome`'s root container.
/// `mac`: keys as on macOS.
pub fn describe_bubble(
    state: &StorageAccessBubbleState,
    mac: bool,
    strings: &mut UiStrings,
) -> Element<BrowserUi> {
    let title_text = if state.pending.is_some() {
        strings.cookies_ask()
    } else {
        strings.cookies_title()
    };
    let mut content = bubble::content(
        title_text,
        "storage-access-bubble-close",
        UiMessage::CloseStorageAccessBubble,
    );

    if let Some(embedded_site) = &state.pending {
        let prompt_body = bubble::words_of_a_site("storage-access-bubble-prompt", PROMPT_GAP)
            .child(bubble::bold_text(embedded_site.clone(), FONT_SIZE))
            .child(note(strings.cookies_wants_to_use(&state.top_level_site)))
            .child(note(strings.cookies_duration(ALLOWED_DAYS)));
        let action = |text, name, response| {
            Element::new::<Button<UiMessage>>(ButtonProps {
                text,
                prominent: response == StorageAccessPromptResponse::Allow,
                mac,
                on_press: UiMessage::RespondStorageAccess(response),
            })
            .name(name)
            .style(Style {
                flex_shrink: 0.0,
                ..Style::default()
            })
        };
        let actions = Element::container()
            .style(Style {
                flex_direction: FlexDirection::Row,
                flex_shrink: 0.0,
                justify_content: JustifyContent::FLEX_END,
                gap: Size {
                    width: length(ACTION_GAP),
                    height: length(0.0),
                },
                ..Style::default()
            })
            .child(action(
                strings.block(),
                "storage-access-block-btn",
                StorageAccessPromptResponse::Deny,
            ))
            .child(action(
                strings.allow(),
                "storage-access-allow-btn",
                StorageAccessPromptResponse::Allow,
            ));
        content = content.child(prompt_body).child(actions);
    }

    if state.pending.is_some() && !state.entries.is_empty() {
        content = content.child(Element::new::<Separator>(()).style(Style {
            flex_shrink: 0.0,
            size: Size {
                width: auto(),
                height: length(1.0),
            },
            ..Style::default()
        }));
    }

    if !state.entries.is_empty() {
        if state.pending.is_none() {
            content = content.child(note(strings.cookies_sites_on(&state.top_level_site)));
        }
        let rows = state.entries.iter().enumerate().map(|(index, entry)| {
            Element::container()
                .key(index as u64)
                .style(Style {
                    flex_direction: FlexDirection::Row,
                    flex_shrink: 0.0,
                    align_items: AlignItems::CENTER,
                    gap: Size {
                        width: length(6.0),
                        height: length(0.0),
                    },
                    size: Size {
                        width: auto(),
                        height: length(ENTRY_ROW_HEIGHT),
                    },
                    ..Style::default()
                })
                .child(
                    Element::new::<SiteName>(SiteNameProps {
                        site: entry.embedded_site.clone(),
                    })
                    .style(Style {
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        min_size: Size {
                            width: length(0.0),
                            height: length(ENTRY_ROW_HEIGHT),
                        },
                        ..Style::default()
                    }),
                )
                .child(
                    Element::new::<EntryToggleButton>(EntryToggleProps {
                        embedded_site: entry.embedded_site.clone(),
                        allowed: entry.allowed,
                        label: if entry.allowed {
                            strings.allowed()
                        } else {
                            strings.blocked()
                        },
                    })
                    .style(Style {
                        flex_shrink: 0.0,
                        ..Style::default()
                    }),
                )
                .child(
                    Element::new::<EntryRemoveButton>(EntryRemoveProps {
                        embedded_site: entry.embedded_site.clone(),
                    })
                    .style(Style {
                        flex_shrink: 0.0,
                        size: Size {
                            width: length(REMOVE_SIZE),
                            height: length(REMOVE_SIZE),
                        },
                        ..Style::default()
                    }),
                )
        });
        let list = Element::new::<ScrollView>(())
            .name("storage-access-bubble-list")
            .style(Style {
                flex_direction: FlexDirection::Column,
                flex_shrink: bubble::LIST_SHRINK,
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
                    height: length(4.0),
                },
                ..Style::default()
            })
            .children(rows);
        content = content.child(list);
    }

    bubble::describe("storage-access-bubble", state.place, content)
}

fn note(text: String) -> Element<BrowserUi> {
    bubble::text(text, NOTE_FONT_SIZE, ControlColor::MutedText)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SiteNameProps {
    site: String,
}

/// The site a row is about, fading out where it is too long for it.
struct SiteName {
    props: SiteNameProps,
}

impl Component<BrowserUi> for SiteName {
    type Props = SiteNameProps;

    fn create(props: &SiteNameProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
        }
    }

    fn set_props(&mut self, props: &SiteNameProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for SiteName {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let area = RectF::from_size(ctx.size());
        let (text, theme) = ctx.text_and_theme();
        paint_faded_label(
            list,
            text,
            &self.props.site,
            area,
            theme.color(ColorToken::BubbleText),
            theme.color(ColorToken::BubbleBackground),
        );
    }
}

/// The pill at the end of an entry's row, which says whether its site is
/// allowed, and changes it when it is clicked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryToggleProps {
    pub embedded_site: String,
    pub allowed: bool,
    /// What it says.
    pub label: String,
}

pub struct EntryToggleButton {
    props: EntryToggleProps,
    hovered: bool,
    pressed: bool,
}

impl EntryToggleButton {
    /// What it says.
    #[cfg(test)]
    pub(crate) fn label(&self) -> &str {
        &self.props.label
    }
}

impl Component<BrowserUi> for EntryToggleButton {
    type Props = EntryToggleProps;

    fn create(props: &EntryToggleProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
            hovered: false,
            pressed: false,
        }
    }

    fn set_props(&mut self, props: &EntryToggleProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_layout();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for EntryToggleButton {
    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_, BrowserUi>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        let text = ctx
            .text()
            .label(&self.props.label, TOGGLE_FONT_SIZE)
            .width();
        let width = (text.ceil() + 2.0 * TOGGLE_PADDING).max(TOGGLE_MIN_WIDTH);
        SizeF::new(width, TOGGLE_HEIGHT)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        let (text, theme) = ctx.text_and_theme();
        let rrect = RRectF::uniform(rect, rect.height / 2.0);
        if self.hovered {
            list.push(
                PaintOp::DrawRRect {
                    rrect,
                    flags: PaintFlags::fill(theme.color(ColorToken::BubbleRowHover)),
                },
                Some(rect),
            );
        }
        let accent = if self.props.allowed {
            theme.color(ColorToken::BubbleAccent)
        } else {
            theme.color(ColorToken::PopupBadge)
        };
        let border = rect.inset(0.5);
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(border, (border.height / 2.0).max(0.0)),
                flags: PaintFlags::stroke(accent, 1.0),
            },
            Some(rect),
        );
        let layout = text.label(&self.props.label, TOGGLE_FONT_SIZE);
        let left = ((rect.width - layout.width()) / 2.0).round();
        let top = ((rect.height - layout.height()) / 2.0).round();
        ui::text::paint_glyphs(list, &layout, PointF::new(left, top), accent);
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                self.pressed = true;
                Handled::Yes
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                position,
                ..
            } if self.pressed => {
                self.pressed = false;
                if RectF::from_size(ctx.size()).contains(position) {
                    ctx.submit(UiMessage::SetStorageAccessAllowed {
                        embedded_site: self.props.embedded_site.clone(),
                        allowed: !self.props.allowed,
                    });
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            ctx.request_paint();
        }
    }

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Default
    }
}

/// Small `×` button removing a stored Allow/Deny entry (resetting to `Prompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRemoveProps {
    pub embedded_site: String,
}

pub struct EntryRemoveButton {
    props: EntryRemoveProps,
    hovered: bool,
    pressed: bool,
}

impl Component<BrowserUi> for EntryRemoveButton {
    type Props = EntryRemoveProps;

    fn create(props: &EntryRemoveProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
            hovered: false,
            pressed: false,
        }
    }

    fn set_props(&mut self, props: &EntryRemoveProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for EntryRemoveButton {
    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        let theme = ctx.theme();
        if self.hovered {
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(rect, rect.width / 2.0),
                    flags: PaintFlags::fill(theme.color(ColorToken::ButtonHover)),
                },
                Some(rect),
            );
        }
        let cx = rect.width / 2.0;
        let cy = rect.height / 2.0;
        let d = 3.5;
        let color = theme.color(ColorToken::Icon);
        for (from, to) in [((-d, -d), (d, d)), ((-d, d), (d, -d))] {
            list.push_op(PaintOp::DrawLine {
                p0: PointF::new(cx + from.0, cy + from.1),
                p1: PointF::new(cx + to.0, cy + to.1),
                flags: PaintFlags::stroke(color, 1.4),
            });
        }
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                self.pressed = true;
                Handled::Yes
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                position,
                ..
            } if self.pressed => {
                self.pressed = false;
                if RectF::from_size(ctx.size()).contains(position) {
                    ctx.submit(UiMessage::ClearStorageAccessEntry(
                        self.props.embedded_site.clone(),
                    ));
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            ctx.request_paint();
        }
    }

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Default
    }
}

fn paint_faded_label(
    list: &mut DisplayItemList,
    text: &mut TextContexts,
    label: &str,
    area: RectF,
    color: Color,
    background: Color,
) {
    let layout = text.label(label, FONT_SIZE);
    list.push_op(PaintOp::Save);
    list.push_op(PaintOp::ClipRect {
        rect: area,
        anti_alias: false,
    });
    let top = area.y + ((area.height - layout.height()) / 2.0).round();
    ui::text::paint_glyphs(list, &layout, PointF::new(area.x, top), color);
    if layout.width() > area.width && area.width > 0.0 {
        let fade = FADE_WIDTH.min(area.width);
        let step = fade / f32::from(FADE_STEPS);
        for i in 0..FADE_STEPS {
            #[expect(
                clippy::arithmetic_side_effects,
                clippy::cast_possible_truncation,
                reason = "i < FADE_STEPS: (i + 1) * 255 / FADE_STEPS is 255 at most"
            )]
            let alpha = (u16::from(i + 1) * 255 / u16::from(FADE_STEPS)) as u8;
            let rect = RectF::new(
                area.right() - fade + f32::from(i) * step,
                area.y,
                step,
                area.height,
            );
            list.push(
                PaintOp::DrawRect {
                    rect,
                    flags: PaintFlags::fill(Color::rgba(
                        background.r,
                        background.g,
                        background.b,
                        alpha,
                    )),
                },
                Some(rect),
            );
        }
    }
    list.push_op(PaintOp::Restore);
}

#[cfg(test)]
mod tests {
    use ui::{Clipboard, CloseButton, Modifiers, ViewTree};

    use super::*;
    use crate::bubble::CARD_WIDTH;
    use crate::chrome::{Chrome, UiLayout, UiState};
    use crate::popup_bubble::PopupIndicator;
    use crate::theme::{BrowserTheme, ColorMode};

    struct NoClipboard;
    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
    }

    fn center(r: RectF) -> PointF {
        PointF::new(r.x + r.width / 2.0, r.y + r.height / 2.0)
    }

    fn click(tree: &mut ViewTree<BrowserUi>, at: PointF) {
        tree.pointer(PointerEvent::Down {
            position: at,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        tree.pointer(PointerEvent::Up {
            position: at,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
    }

    #[test]
    fn storage_access_indicator_sits_beside_popup_indicator_in_both_layouts() {
        for layout in [UiLayout::Horizontal, UiLayout::Sidebar] {
            let mut chrome = Chrome::new(true, Box::new(NoClipboard));
            chrome.update(UiState {
                layout,
                width: 800.0,
                height: 600.0,
                url: "https://shop.example/checkout".into(),
                popup_indicator: PopupIndicator::Blocked,
                storage_access_indicator: StorageAccessIndicator::Prompting,
                ..UiState::default()
            });
            chrome.tree.layout();
            let omni = chrome.tree.absolute_bounds(chrome.omnibox).unwrap();
            let sa_btn = chrome
                .storage_access_indicator_rect()
                .expect("storage access indicator mounted");
            let pop_btn = chrome
                .popup_indicator_rect()
                .expect("popup indicator mounted");
            assert_eq!(sa_btn.size(), SizeF::new(24.0, 24.0));
            assert!(
                sa_btn.x >= omni.x && sa_btn.right() <= pop_btn.x,
                "storage access icon sits cleanly left of popup icon inside omnibox in {layout:?}"
            );
            assert_eq!(chrome.tree.cursor(center(sa_btn)), Cursor::Default);

            // Clicking emits OpenStorageAccessBubble without focusing omnibox.
            click(&mut chrome.tree, center(sa_btn));
            assert!(!chrome.omnibox_focused());
            assert_eq!(
                chrome.tree.take_messages(),
                [UiMessage::OpenStorageAccessBubble]
            );

            // Prompting state paints accent notification dot; Active state omits it.
            let frame_prompting = chrome.tree.paint().unwrap();
            let accent = BrowserTheme::light().color(ColorToken::BubbleAccent);
            let has_dot = |frame: &ui::Frame| {
                let mut ops = frame
                    .layers
                    .iter()
                    .flat_map(|layer| layer.display_list.ops());
                ops.any(
                    |op| matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == accent),
                )
            };
            assert!(has_dot(&frame_prompting));

            chrome.update(UiState {
                layout,
                width: 800.0,
                height: 600.0,
                url: "https://shop.example/checkout".into(),
                popup_indicator: PopupIndicator::Blocked,
                storage_access_indicator: StorageAccessIndicator::Active,
                ..UiState::default()
            });
            let frame_active = chrome.tree.paint().unwrap();
            assert!(!has_dot(&frame_active));
            assert_eq!(chrome.tree.stale_views(), []);
        }
    }

    #[test]
    fn bubble_handles_prompt_buttons_manage_entries_hit_test_and_dark_mode() {
        let mut chrome = Chrome::new(true, Box::new(NoClipboard));
        let bubble_state = StorageAccessBubbleState {
            top_level_site: "https://shop.example".into(),
            pending: Some("https://idp.example".into()),
            entries: vec![
                StorageAccessGrantEntry {
                    embedded_site: "https://sso.example".into(),
                    allowed: true,
                },
                StorageAccessGrantEntry {
                    embedded_site: "https://ads.example".into(),
                    allowed: false,
                },
            ],
            place: CardPlace {
                origin: PointF::new(470.0, 70.0),
                max_height: 300.0,
                grows_from: PointF::new(700.0, 64.0),
            },
        };
        chrome.update(UiState {
            width: 800.0,
            height: 600.0,
            storage_access_indicator: StorageAccessIndicator::Prompting,
            storage_access_bubble: Some(bubble_state),
            ..UiState::default()
        });
        let frame = chrome.tree.paint().unwrap();
        let bubble_id = chrome
            .storage_access_bubble_view()
            .expect("storage access bubble mounted");
        let list_id = chrome
            .tree
            .find::<ScrollView>("storage-access-bubble-list")
            .expect("entries list mounted");
        assert!(chrome.tree.is_within(list_id, bubble_id));
        // The root's, the bubble's, the prompt's and the list's.
        assert_eq!(frame.layers.len(), 4);
        assert_eq!(frame.layers[1].owner, Some(bubble_id.any()));
        assert_eq!(frame.layers[3].owner, Some(list_id.any()));

        let card = chrome.storage_access_bubble_card_rect().unwrap();
        assert_eq!(card.x, 470.0);
        assert_eq!(card.y, 70.0);
        assert_eq!(card.width, CARD_WIDTH);

        // Transparent shadow margin outside the card is NOT hit by the bubble.
        assert!(
            chrome
                .tree
                .hit_test(PointF::new(card.x - 4.0, card.y + 10.0))
                .is_none_or(|(id, _)| !chrome.tree.is_within(id, bubble_id))
        );

        let allow_btn = chrome
            .tree
            .find::<Button<UiMessage>>("storage-access-allow-btn")
            .unwrap();
        let block_btn = chrome
            .tree
            .find::<Button<UiMessage>>("storage-access-block-btn")
            .unwrap();
        let rows = chrome.tree.children(list_id).to_vec();
        let row0_children = chrome.tree.children(rows[0]).to_vec();
        let row1_children = chrome.tree.children(rows[1]).to_vec();
        let toggle_0 = row0_children[1];
        let remove_1 = row1_children[2];
        let close_btn = chrome
            .tree
            .find::<CloseButton<UiMessage>>("storage-access-bubble-close")
            .unwrap();

        let allow_pos = center(chrome.tree.absolute_bounds(allow_btn).unwrap());
        let block_pos = center(chrome.tree.absolute_bounds(block_btn).unwrap());
        let toggle_pos = center(chrome.tree.absolute_bounds(toggle_0).unwrap());
        let remove_pos = center(chrome.tree.absolute_bounds(remove_1).unwrap());
        let close_pos = center(chrome.tree.absolute_bounds(close_btn).unwrap());
        click(&mut chrome.tree, allow_pos);
        click(&mut chrome.tree, block_pos);
        click(&mut chrome.tree, toggle_pos);
        click(&mut chrome.tree, remove_pos);
        click(&mut chrome.tree, close_pos);
        assert_eq!(
            chrome.tree.take_messages(),
            [
                UiMessage::RespondStorageAccess(StorageAccessPromptResponse::Allow),
                UiMessage::RespondStorageAccess(StorageAccessPromptResponse::Deny),
                UiMessage::SetStorageAccessAllowed {
                    embedded_site: "https://sso.example".into(),
                    allowed: false,
                },
                UiMessage::ClearStorageAccessEntry("https://ads.example".into()),
                UiMessage::CloseStorageAccessBubble,
            ]
        );

        // Dark mode repaints with dark bubble background and no stale views.
        chrome.set_color_mode(ColorMode::Dark);
        let dark = chrome.tree.paint().unwrap();
        let dark_bg = BrowserTheme::dark().color(ColorToken::BubbleBackground);
        assert!(dark.layers[1].display_list.ops().iter().any(|op| {
            matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == dark_bg)
        }));
        assert_eq!(chrome.tree.stale_views(), []);
    }

    #[test]
    fn a_toggle_is_as_wide_as_what_it_says() {
        let mut tree = ViewTree::<BrowserUi>::new(BrowserTheme::light(), TextContexts::new(true));
        let toggles = ["No", "Allowed in every place there is"].map(|label| {
            Element::new::<EntryToggleButton>(EntryToggleProps {
                embedded_site: String::new(),
                allowed: true,
                label: label.to_owned(),
            })
            .key(label)
            .style(Style {
                flex_shrink: 0.0,
                ..Style::default()
            })
        });
        tree.describe(Element::container().children(toggles));
        tree.set_size(SizeF::new(800.0, 600.0));
        tree.layout();
        let widths = tree.find_all::<EntryToggleButton>().into_iter().map(|id| {
            let label = tree.get(id).unwrap().label().to_owned();
            (label, tree.absolute_bounds(id).unwrap().width)
        });
        let widths: Vec<_> = widths.collect();
        // One of a short word isn't harder to hit.
        assert_eq!(widths[0].1, TOGGLE_MIN_WIDTH);
        let text = tree.text().label(&widths[1].0, TOGGLE_FONT_SIZE).width();
        assert_eq!(widths[1].1, text.ceil() + 2.0 * TOGGLE_PADDING);
    }
}

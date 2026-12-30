//! The browser's own UI on `ui`'s tree, in one of two layouts: the tab
//! strip above the toolbar (back, forward, reload and the address field),
//! or a sidebar down the window's left side with the same buttons and field
//! and a row for each tab, after Zen's. The UI is described from a snapshot
//! of the browser's state ([`UiState`]) each time that changes, and the tree
//! keeps the views that are still the same. The tree covers the window: the
//! web views are where its [`WebViewSlot`]s are laid out.

use base::numerics::{clamp_round, saturated_cast};
use gfx::{PointF, Rect, RectF, SizeF};
use l10n::UiStrings;
use protocol::TabId;
use ui::taffy::prelude::{fr, length, line, minmax, percent};
use ui::taffy::{
    AlignItems, Display, FlexDirection, JustifyContent, Overflow, Point, Position, Size, Style,
};
use ui::{
    Animated, AnimationStep, AnyViewId, Checkbox, Clipboard, Component, CreateCtx, Element,
    EventCtx, ScrollView, TextContexts, TextField, View, ViewId, ViewTree,
};

use crate::browser_view::Command;
use crate::bubble::{BubbleView, Indicator, IndicatorButton, IndicatorButtonProps};
use crate::card::SHADOW_MARGIN;
use crate::dialog::{self, DialogId, DialogState, DialogView, describe_dialog};
use crate::external_protocol_bubble::{
    self, ExternalProtocolBubbleState, ExternalProtocolIndicator,
};
use crate::fullscreen_bubble::{self, FullscreenBubble};
use crate::omnibox::{Omnibox, OmniboxProps};
use crate::popup_bubble::{self, PopupBubbleState, PopupIndicator};
use crate::sidebar::{
    NewTabRow, SidebarBackdrop, SidebarEdge, SidebarEdgeProps, SidebarPanel, SidebarPanelProps,
    SidebarTab, SidebarTabProps,
};
use crate::storage_access_bubble::{self, StorageAccessBubbleState, StorageAccessIndicator};
use crate::tab_strip::{TabStrip, TabStripProps};
use crate::theme::{BrowserTheme, ColorMode, SizeToken, motion};
use crate::toolbar::{self, Button, NavButton, NavButtonProps, ToolbarRow};

/// What the browser UI's views share: they send [`UiMessage`]s and paint
/// with a [`BrowserTheme`].
pub struct BrowserUi;

impl ui::App for BrowserUi {
    type Message = UiMessage;
    type Theme = BrowserTheme;
}

/// What a view of the browser UI asks of the browser view.
#[derive(Debug, Clone, PartialEq)]
pub enum UiMessage {
    /// What a shortcut would do too.
    Command(Command),
    /// Show this tab, in the tab strip or the sidebar.
    SelectTabById(TabId),
    /// Close this tab (its close button, or the middle button on it).
    CloseTabById(TabId),
    /// Enter in the address field: go to what was typed, as typed.
    Navigate(String),
    /// The sidebar's edge dragged: the width it would be, CSS px.
    ResizeSidebar(f32),
    /// The address field's popup blocker icon was clicked.
    OpenPopupBubble,
    /// The popup blocker bubble's close button was clicked.
    ClosePopupBubble,
    /// A radio option inside the popup blocker bubble changed site permission.
    SetPopupAllowed(bool),
    /// A blocked popup row inside the bubble was clicked to reopen it.
    OpenBlockedPopup(usize),
    /// The address field's Storage Access icon was clicked.
    OpenStorageAccessBubble,
    /// The Storage Access bubble's close button was clicked.
    CloseStorageAccessBubble,
    /// The user clicked Allow or Block on a pending Storage Access prompt.
    RespondStorageAccess(browser::StorageAccessPromptResponse),
    /// The user toggled an existing site's Storage Access decision in manage mode.
    SetStorageAccessAllowed {
        embedded_site: String,
        allowed: bool,
    },
    /// The user removed an existing site's Storage Access decision (back to Prompt).
    ClearStorageAccessEntry(String),
    /// The address field's icon of what opens in other programs was clicked.
    OpenExternalProtocolBubble,
    /// Its bubble's close button was clicked.
    CloseExternalProtocolBubble,
    /// The user is to be asked again before what this allows.
    DisallowExternalProtocol(browser::ExternalProtocolPermission),
    /// OK on this dialog of the active tab's, with what is in its field.
    AcceptDialog(DialogId),
    /// Cancel on it.
    CancelDialog(DialogId),
}

/// Which way the UI is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiLayout {
    /// The tab strip above the toolbar, above the page.
    #[default]
    Horizontal,
    /// A sidebar down the left, the page right of it.
    Sidebar,
}

/// What the UI shows of the browser: all a description of it reads.
#[derive(Debug, Clone, PartialEq)]
pub struct UiState {
    pub layout: UiLayout,
    /// The tabs, in order, their titles, and the active one's index.
    pub tabs: Vec<TabId>,
    pub titles: Vec<String>,
    pub active: usize,
    /// The web contents shown, the active tab's first; a layout may show
    /// only some of them.
    pub shown: Vec<TabId>,
    /// The active tab's URL.
    pub url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// Editing keys as on macOS.
    pub mac: bool,
    /// The window's size, CSS px, and its scale.
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    /// How high the tab strip is, CSS px: the toolbar starts there, a whole
    /// physical px, which the strip's own height in CSS px needn't be at
    /// every scale.
    pub strip_height: f32,
    /// How wide the sidebar is, CSS px.
    pub sidebar_width: f32,
    /// The sidebar collapsed: the page takes the window, and the sidebar
    /// is shown only floated over it.
    pub sidebar_collapsed: bool,
    /// Collapsed, floated over the page.
    pub sidebar_floating: bool,
    /// State of the trailing popup blocker icon inside the address field.
    pub popup_indicator: PopupIndicator,
    /// Open popup blocker bubble snapshot, or `None` when closed.
    pub popup_bubble: Option<PopupBubbleState>,
    /// State of the trailing Storage Access icon inside the address field.
    pub storage_access_indicator: StorageAccessIndicator,
    /// Open Storage Access permission/management bubble snapshot, or `None` when closed.
    pub storage_access_bubble: Option<StorageAccessBubbleState>,
    /// Whether the icon shows of what opens in other programs without asking.
    pub external_protocol_indicator: bool,
    /// Its bubble, while open.
    pub external_protocol_bubble: Option<ExternalProtocolBubbleState>,
    /// The dialog the active tab shows.
    pub dialog: Option<DialogState>,
    /// Tab fullscreen active: hides browser chrome and expands the web view
    /// to fill the window with square corners (`radius = 0`).
    pub fullscreen: bool,
    /// Show the floating exit hint pill (`ExclusiveAccessBubble`).
    pub fullscreen_bubble: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            layout: UiLayout::Horizontal,
            tabs: Vec::new(),
            titles: Vec::new(),
            active: 0,
            shown: Vec::new(),
            url: String::new(),
            can_go_back: false,
            can_go_forward: false,
            mac: cfg!(target_os = "macos"),
            width: 0.0,
            height: 0.0,
            scale: 1.0,
            strip_height: crate::tab_strip::HEIGHT,
            sidebar_width: BrowserTheme::light().size(SizeToken::SidebarWidth),
            sidebar_collapsed: false,
            sidebar_floating: false,
            popup_indicator: PopupIndicator::Hidden,
            popup_bubble: None,
            storage_access_indicator: StorageAccessIndicator::Hidden,
            storage_access_bubble: None,
            external_protocol_indicator: false,
            external_protocol_bubble: None,
            dialog: None,
            fullscreen: false,
            fullscreen_bubble: false,
        }
    }
}

/// The browser UI as it is now: the tab strip, then the toolbar's row of
/// back, forward and reload and the address field, as wide as the window.
pub fn horizontal(
    state: &UiState,
    theme: &BrowserTheme,
    strings: &mut UiStrings,
) -> Element<BrowserUi> {
    let button_size = theme.size(SizeToken::ToolbarButton);
    let button = |button: Button, name, enabled| {
        Element::new::<NavButton>(NavButtonProps { button, enabled })
            .name(name)
            .style(Style {
                flex_shrink: 0.0,
                size: Size {
                    width: length(button_size),
                    height: length(button_size),
                },
                ..Style::default()
            })
    };
    Element::container()
        .style(Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        })
        .child(
            Element::new::<TabStrip>(TabStripProps {
                tabs: state.tabs.clone(),
                titles: state.titles.clone(),
                active: state.active,
            })
            .name("tab-strip")
            .style(Style {
                display: if state.fullscreen {
                    Display::None
                } else {
                    Display::Flex
                },
                flex_shrink: 0.0,
                size: Size {
                    width: percent(1.0),
                    height: length(state.strip_height),
                },
                ..Style::default()
            }),
        )
        .child(
            Element::new::<ToolbarRow>(())
                .name("toolbar")
                .style(Style {
                    display: if state.fullscreen {
                        Display::None
                    } else {
                        Display::Flex
                    },
                    ..toolbar_style(theme)
                })
                .child(button(Button::Back, "back", state.can_go_back))
                .child(button(Button::Forward, "forward", state.can_go_forward))
                .child(button(Button::Reload, "reload", true))
                .child(omnibox_element(state, theme, field_style(theme))),
        )
        .children(first_web_view(state, None))
        .children(bubble(state, strings))
        .children(
            state
                .fullscreen_bubble
                .then(|| fullscreen_bubble::describe_bubble(state.width, strings)),
        )
}

/// The UI laid out down a sidebar on the left: back, forward and reload,
/// the address field, a new tab row and a row for each tab; its edge, which
/// drags; the page right of it.
pub fn sidebar(
    state: &UiState,
    theme: &BrowserTheme,
    strings: &mut UiStrings,
) -> Element<BrowserUi> {
    let padding = theme.size(SizeToken::SidebarPadding);
    let button_size = theme.size(SizeToken::ToolbarButton);
    let fixed = |width, height| Style {
        flex_shrink: 0.0,
        size: Size { width, height },
        ..Style::default()
    };
    let button = |button: Button, name, enabled| {
        Element::new::<NavButton>(NavButtonProps { button, enabled })
            .name(name)
            .style(fixed(length(button_size), length(button_size)))
    };
    let tabs = state
        .tabs
        .iter()
        .zip(&state.titles)
        .enumerate()
        .map(|(index, (&tab, title))| {
            Element::new::<SidebarTab>(SidebarTabProps {
                tab,
                title: title.clone(),
                active: index == state.active,
            })
            .key(u64::from(tab.0))
            .animate_moves(motion::TAB)
            .style(fixed(
                ui::taffy::Dimension::auto(),
                ui::taffy::Dimension::auto(),
            ))
        });
    let gap = theme.size(SizeToken::CardGap);
    let collapsed = state.sidebar_collapsed;
    // The same view expanded, hidden and floated: what is typed in its
    // field stays.
    let panel = Element::new::<SidebarPanel>(SidebarPanelProps {
        floating: collapsed,
    })
    .name("sidebar")
    .style(Style {
        display: if state.fullscreen || (collapsed && !state.sidebar_floating) {
            Display::None
        } else {
            Display::Flex
        },
        grid_row: line(1),
        grid_column: line(1),
        justify_self: Some(AlignItems::START),
        flex_direction: FlexDirection::Column,
        padding: ui::taffy::Rect {
            left: length(padding),
            right: length(padding),
            top: length(padding),
            bottom: length(padding),
        },
        gap: Size {
            width: length(0.0),
            height: length(padding),
        },
        size: Size {
            width: length(state.sidebar_width),
            height: percent(1.0),
        },
        ..Style::default()
    })
    .child(
        Element::container()
            .style(Style {
                flex_direction: FlexDirection::Row,
                flex_shrink: 0.0,
                align_items: AlignItems::CENTER,
                gap: Size {
                    width: length(theme.size(SizeToken::ToolbarGap)),
                    height: length(0.0),
                },
                ..Style::default()
            })
            .child(button(Button::Back, "back", state.can_go_back))
            .child(button(Button::Forward, "forward", state.can_go_forward))
            .child(button(Button::Reload, "reload", true)),
    )
    .child(omnibox_element(
        state,
        theme,
        fixed(
            ui::taffy::Dimension::auto(),
            length(theme.size(SizeToken::FieldHeight)),
        ),
    ))
    .child(
        Element::new::<NewTabRow>(strings.new_tab())
            .name("new-tab")
            .style(fixed(
                ui::taffy::Dimension::auto(),
                ui::taffy::Dimension::auto(),
            )),
    )
    // The rows scroll under the buttons, the field and New
    // Tab, which stay.
    .child(
        Element::new::<ScrollView>(())
            .name("tabs")
            .style(Style {
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                // As tall as the sidebar leaves it, not its rows.
                overflow: Point {
                    x: Overflow::Visible,
                    y: Overflow::Scroll,
                },
                gap: Size {
                    width: length(0.0),
                    height: length(2.0),
                },
                ..Style::default()
            })
            .children(tabs),
    );
    // Under the panel: where it is (nothing when collapsed or in tab
    // fullscreen), the gap right of it with the edge that drags it, and the
    // page, a card in the gaps (edge-to-edge with square corners in fullscreen).
    let place = if state.fullscreen {
        Vec::new()
    } else if collapsed {
        vec![Element::container().style(fixed(length(gap), percent(1.0)))]
    } else {
        vec![
            Element::container().style(fixed(length(state.sidebar_width), percent(1.0))),
            Element::new::<SidebarEdge>(SidebarEdgeProps {
                width: state.sidebar_width,
            })
            .name("sidebar-edge")
            .style(fixed(length(gap), percent(1.0))),
        ]
    };
    let page = Element::new::<SidebarBackdrop>(())
        .style(Style {
            grid_row: line(1),
            grid_column: line(1),
            flex_direction: FlexDirection::Row,
            ..Style::default()
        })
        .children(place)
        .children(first_web_view(
            state,
            (!state.fullscreen).then_some(Card {
                gap,
                radius: theme.size(SizeToken::CardRadius),
            }),
        ));
    // One cell, the page's row and the panel over it: the window's size,
    // whatever is in it (`minmax(0, 1fr)`, not `1fr`, whose minimum is
    // its content's).
    Element::container()
        .style(Style {
            display: Display::Grid,
            grid_template_columns: vec![minmax(length(0.0), fr(1.0))],
            grid_template_rows: vec![minmax(length(0.0), fr(1.0))],
            ..Style::default()
        })
        .child(page)
        .child(panel)
        .children(bubble(state, strings))
        .children(
            state
                .fullscreen_bubble
                .then(|| fullscreen_bubble::describe_bubble(state.width, strings)),
        )
}

/// The bubble open under the address field, if one is.
fn bubble(state: &UiState, strings: &mut UiStrings) -> Option<Element<BrowserUi>> {
    if let Some(bubble) = &state.popup_bubble {
        Some(popup_bubble::describe_bubble(bubble, strings))
    } else if let Some(bubble) = &state.storage_access_bubble {
        let mac = state.mac;
        Some(storage_access_bubble::describe_bubble(bubble, mac, strings))
    } else {
        let bubble = state.external_protocol_bubble.as_ref()?;
        let mac = state.mac;
        Some(external_protocol_bubble::describe_bubble(
            bubble, mac, strings,
        ))
    }
}

/// The address field, in both layouts: the URL pill, with
/// its trailing page-action buttons (other programs, Storage Access and popup
/// blocker) mounted as in-flow flex children when shown.
fn omnibox_element(state: &UiState, theme: &BrowserTheme, mut style: Style) -> Element<BrowserUi> {
    let button_size = theme.size(SizeToken::OmniboxActionButton);
    let action_inset = theme.size(SizeToken::OmniboxActionInset);
    const ICON_GAP: f32 = 2.0;
    fn button<I: Indicator>(
        name: &'static str,
        size: f32,
        indicator: I,
        active: bool,
    ) -> Element<BrowserUi> {
        Element::new::<IndicatorButton<I>>(IndicatorButtonProps { indicator, active })
            .name(name)
            .style(Style {
                flex_shrink: 0.0,
                size: Size {
                    width: length(size),
                    height: length(size),
                },
                ..Style::default()
            })
    }
    let external_protocol = state.external_protocol_indicator.then(|| {
        button(
            "external-protocol-indicator",
            button_size,
            ExternalProtocolIndicator,
            state.external_protocol_bubble.is_some(),
        )
    });
    let shows_storage_access = state.storage_access_indicator != StorageAccessIndicator::Hidden;
    let storage_access = shows_storage_access.then(|| {
        button(
            "storage-access-indicator",
            button_size,
            state.storage_access_indicator,
            state.storage_access_bubble.is_some(),
        )
    });
    let shows_popup = state.popup_indicator != PopupIndicator::Hidden;
    let popup = shows_popup.then(|| {
        button(
            "popup-indicator",
            button_size,
            state.popup_indicator,
            state.popup_bubble.is_some(),
        )
    });
    let buttons: Vec<_> = [external_protocol, storage_access, popup]
        .into_iter()
        .flatten()
        .collect();
    let mut trailing_inset = 0.0;
    if !buttons.is_empty() {
        let widths = buttons.iter().map(|_| button_size + ICON_GAP).sum::<f32>();
        trailing_inset = widths - ICON_GAP + action_inset + 4.0;
        style.flex_direction = FlexDirection::Row;
        style.justify_content = JustifyContent::FLEX_END;
        style.align_items = AlignItems::CENTER;
        style.gap = Size {
            width: length(ICON_GAP),
            height: length(0.0),
        };
        style.padding.right = length(action_inset);
    }
    Element::new::<Omnibox>(OmniboxProps {
        url: state.url.clone(),
        mac: state.mac,
        trailing_inset,
    })
    .name("omnibox")
    .style(style)
    .children(buttons)
}

/// The UI as `state` says it is laid out.
pub fn describe(
    state: &UiState,
    theme: &BrowserTheme,
    strings: &mut UiStrings,
) -> Element<BrowserUi> {
    match state.layout {
        UiLayout::Horizontal => horizontal(state, theme, strings),
        UiLayout::Sidebar => sidebar(state, theme, strings),
    }
}

/// A web view as a card: its gaps to what is around it, and its corners.
#[derive(Debug, Clone, Copy)]
struct Card {
    gap: f32,
    radius: f32,
}

/// The active tab's web view, taking the rest of its parent: the layouts
/// show one web contents (another, like a docked DevTools', needs a layout
/// of its own). As a card, with gaps above, right and below it (the one
/// left of it is its parent's). The page's dialog is in it, which places it.
fn first_web_view(state: &UiState, card: Option<Card>) -> Option<Element<BrowserUi>> {
    let &tab = state.shown.first()?;
    let gap = card.map_or(0.0, |card| card.gap);
    Some(
        Element::new::<WebViewSlot>(WebViewSlotProps {
            tab,
            radius: card.map_or(0.0, |card| card.radius),
        })
        .key(u64::from(tab.0))
        .style(Style {
            // What is in it is placed by it.
            position: Position::Relative,
            flex_grow: 1.0,
            flex_shrink: 1.0,
            flex_basis: length(0.0),
            min_size: Size {
                width: length(0.0),
                height: length(0.0),
            },
            margin: ui::taffy::Rect {
                left: length(0.0),
                right: length(gap),
                top: length(gap),
                bottom: length(gap),
            },
            ..Style::default()
        })
        .children(
            state
                .dialog
                .as_ref()
                .map(|dialog| describe_dialog(dialog, state.mac)),
        ),
    )
}

/// Which web contents a web view slot shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WebViewSlotProps {
    pub tab: TabId,
    /// Its corners' radius, CSS px: 0 square.
    pub radius: f32,
}

/// Where a web view is (Chromium's `views::WebView`): it draws nothing and
/// isn't hit itself; the browser view puts the web contents' surface where
/// it is laid out, and sends it the input there.
///
/// Laid out at another size as the sidebar slides, it shows its page at that
/// size once there is something to show of it, which fades in where it is
/// over what it showed before (Safari's). It is where it is laid out at
/// once: only its left edge is still drawn beside the sidebar's.
pub struct WebViewSlot {
    tab: TabId,
    radius: f32,
    /// How much shows of its page at the size it is now.
    opacity: Animated,
    /// Where its left edge is drawn, CSS px of the window, while that isn't
    /// where it is laid out.
    left: Option<Animated>,
}

impl WebViewSlot {
    pub fn tab(&self) -> TabId {
        self.tab
    }

    /// Its corners' radius, CSS px.
    pub fn radius(&self) -> f32 {
        self.radius
    }

    /// How much shows of its page at the size it is now, over what it showed
    /// before.
    pub fn opacity(&self) -> f32 {
        self.opacity.value()
    }

    /// Where its left edge is drawn, CSS px of the window, if not where it is
    /// laid out.
    pub fn left(&self) -> Option<f32> {
        self.left.map(|left| left.value())
    }

    /// Whether it is drawn as it is laid out.
    pub fn is_settled(&self) -> bool {
        self.left.is_none() && self.opacity.value() == 1.0
    }

    /// Its left edge was laid out at `from`, CSS px of the window, and is at
    /// `to` now, where nothing shows of its page yet.
    pub fn slide(&mut self, from: f32, to: f32, ctx: &mut EventCtx<'_, BrowserUi>) {
        self.opacity.snap_to(0.0);
        // On its way already, it turns from where it is drawn.
        let left = self.left.get_or_insert(Animated::new(from));
        ctx.animate(left, to, motion::SIDEBAR);
    }

    /// There is something to show of its page at the size it is now.
    pub fn fade_in(&mut self, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.opacity.target() != 1.0 {
            ctx.animate(&mut self.opacity, 1.0, motion::PAGE);
        }
    }

    /// It is drawn as it is laid out from now on.
    pub fn settle(&mut self) {
        self.opacity.snap_to(1.0);
        self.left = None;
    }
}

impl Component<BrowserUi> for WebViewSlot {
    type Props = WebViewSlotProps;

    fn create(props: &WebViewSlotProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            tab: props.tab,
            radius: props.radius,
            opacity: Animated::new(1.0),
            left: None,
        }
    }

    fn set_props(&mut self, props: &WebViewSlotProps, _: &mut EventCtx<'_, BrowserUi>) {
        self.tab = props.tab;
        self.radius = props.radius;
    }
}

impl View<BrowserUi> for WebViewSlot {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    // It draws nothing: the browser view asks it how its surface is drawn.
    fn on_animation_frame(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, step: AnimationStep) {
        ctx.advance(&mut self.opacity, step);
        if let Some(left) = &mut self.left {
            ctx.advance(left, step);
            self.left.take_if(|left| !left.is_running());
        }
    }
}

/// Which of the UI's layers are over others of it, from the lowest: all but
/// the first are over the web views too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiStack {
    /// What scrolls in the window's own layer.
    Window,
    /// The sidebar beside the page, which it is over only as it slides.
    BesidePage,
    /// The page's dialog.
    Dialog,
    /// The sidebar floated over the page.
    Sidebar,
    /// The bubbles, and the fullscreen exit hint.
    Bubble,
}

/// A layout of the browser's own: the UI for a state, instead of the one
/// its `layout` names (tests that show two web views lay them out so).
pub type CustomLayout = Box<dyn Fn(&UiState, &BrowserTheme, &mut UiStrings) -> Element<BrowserUi>>;

/// The tree and the views the browser view talks to.
pub struct Chrome {
    pub tree: ViewTree<BrowserUi>,
    /// The horizontal layout's.
    pub tab_strip: Option<ViewId<TabStrip>>,
    pub toolbar: Option<ViewId<ToolbarRow>>,
    /// Back, forward and reload, in `Button::ALL`'s order: every layout
    /// has them, and the address field.
    pub buttons: [ViewId<NavButton>; 3],
    pub omnibox: ViewId<Omnibox>,
    /// The sidebar's list of tabs, which scrolls.
    pub tab_list: Option<ViewId<ScrollView>>,
    /// What the UI was last described from.
    state: UiState,
    /// What it says, in the UI's language.
    strings: UiStrings,
    custom: Option<CustomLayout>,
}

impl Chrome {
    /// In English, until [`Self::set_application_locale`]. `test_fonts`: Lato
    /// for every family, as the renderer's test fonts.
    pub fn new(test_fonts: bool, clipboard: Box<dyn Clipboard>) -> Self {
        let mut tree = ViewTree::new(BrowserTheme::light(), TextContexts::new(test_fonts));
        tree.set_clipboard(clipboard);
        let state = UiState::default();
        let mut strings = UiStrings::new(&l10n::ENGLISH);
        tree.describe(describe(&state, tree.theme(), &mut strings));
        let mut chrome = Self {
            tab_strip: None,
            toolbar: None,
            tab_list: None,
            buttons: [
                found(&tree, "back"),
                found(&tree, "forward"),
                found(&tree, "reload"),
            ],
            omnibox: found(&tree, "omnibox"),
            tree,
            state,
            strings,
            custom: None,
        };
        chrome.find_views();
        chrome
    }

    /// The views the browser view talks to, in the layout described last.
    fn find_views(&mut self) {
        let tree = &self.tree;
        self.tab_strip = tree.find("tab-strip");
        self.toolbar = tree.find("toolbar");
        self.tab_list = tree.find("tabs");
        self.buttons = [
            found(tree, "back"),
            found(tree, "forward"),
            found(tree, "reload"),
        ];
        self.omnibox = found(tree, "omnibox");
    }

    /// Reads plain text from the window's clipboard, if attached.
    pub fn read_clipboard(&mut self) -> Option<String> {
        self.tree
            .clipboard_mut()
            .and_then(|clipboard| clipboard.read())
    }

    /// The window's clipboard, if attached.
    pub fn clipboard(&mut self) -> Option<&mut (dyn ui::Clipboard + 'static)> {
        self.tree.clipboard_mut()
    }

    /// Paints the UI light or dark from now on: all of it again, if that's
    /// a change. The sizes are the same, so nothing moves.
    pub fn set_color_mode(&mut self, mode: ColorMode) {
        if self.tree.theme().mode() != mode {
            self.tree.set_theme(BrowserTheme::new(mode));
        }
    }

    pub fn color_mode(&self) -> ColorMode {
        self.tree.theme().mode()
    }

    /// Says all of it again in the language of `locale`, or English, in that
    /// language's fonts. Best before anything is shown: a tab's title drawn
    /// already may stay in the fonts it was in.
    pub fn set_application_locale(&mut self, locale: &l10n::Locale) {
        self.strings = UiStrings::new(locale);
        self.tree.set_language(&locale.to_string());
        let state = self.state.clone();
        self.describe(&state);
    }

    /// What the browser says itself, in the UI's language, for what is
    /// described outside of it.
    pub fn strings(&mut self) -> &mut UiStrings {
        &mut self.strings
    }

    /// That, and what it is laid out with, for what is drawn beside the tree.
    pub fn text_and_strings(&mut self) -> (&mut TextContexts, &mut UiStrings) {
        (self.tree.text(), &mut self.strings)
    }

    /// Lays the UI out with `layout` from now on, instead of as the state
    /// says (`None`: as it says).
    pub fn set_custom_layout(&mut self, layout: Option<CustomLayout>) {
        self.custom = layout;
        let state = self.state.clone();
        self.describe(&state);
    }

    /// Describes the UI again from `state`, if it changed: only the views
    /// whose props changed are touched. A dialog that opened has the keys,
    /// whatever had them.
    pub fn update(&mut self, state: UiState) {
        if state != self.state {
            let dialog = self.open_dialog();
            self.take_state(state);
            if self.open_dialog() != dialog {
                self.focus_dialog();
            }
        }
        self.keep_dialog_focused();
    }

    fn take_state(&mut self, state: UiState) {
        let (list, active) = (
            self.tab_list,
            self.state.tabs.get(self.state.active).copied(),
        );
        // The sidebar slides as it is collapsed and shown again, not as the
        // window becomes another one with it or without.
        let same = (state.layout, state.fullscreen) == (self.state.layout, self.state.fullscreen);
        let before = self.sidebar_panel();
        self.describe(&state);
        if !same {
            for panel in before.into_iter().chain(self.sidebar_panel()) {
                self.tree.skip_transition(panel);
            }
        }
        self.state = state;
        // Another tab shown, or the list new (the sidebar laid out anew):
        // its row is scrolled to, if it is out of sight.
        if self.tab_list != list || self.state.tabs.get(self.state.active).copied() != active {
            self.reveal_active_tab();
        }
    }

    /// Scrolls the sidebar's list as little as shows the active tab's row
    /// (Chromium's `ScrollRectToVisible`).
    fn reveal_active_tab(&mut self) {
        let Some(list) = self.tab_list else {
            return;
        };
        // Where the row is now: the list laid out with it.
        self.tree.layout();
        let Some(row) = self.tree.children(list).get(self.state.active).copied() else {
            return;
        };
        if let Some(rect) = self.tree.bounds(row) {
            self.tree
                .update(list, |list, ctx| list.scroll_rect_to_visible(rect, ctx));
        }
    }

    fn describe(&mut self, state: &UiState) {
        self.tree.set_size(SizeF::new(state.width, state.height));
        let element = match &self.custom {
            Some(layout) => layout(state, self.tree.theme(), &mut self.strings),
            None => describe(state, self.tree.theme(), &mut self.strings),
        };
        self.tree.describe(element);
        self.find_views();
    }

    pub fn state(&self) -> &UiState {
        &self.state
    }

    /// The web views the UI lays out, in paint order: the web contents
    /// each shows, and where, physical px of the window at `scale`, whole
    /// pixels (a page between two would be blurred; what is drawn, the size
    /// a renderer is told and where clicks land all agree).
    pub fn web_views(&mut self, scale: f32) -> Vec<(TabId, Rect)> {
        self.tree.layout();
        let tree = &self.tree;
        tree.find_all::<WebViewSlot>()
            .into_iter()
            .filter_map(|id| {
                let tab = tree.get(id)?.tab();
                let at = tree.absolute_bounds(id)?;
                let x0: i32 = clamp_round(at.x * scale);
                let y0: i32 = clamp_round(at.y * scale);
                let x1: i32 = clamp_round(at.right() * scale);
                let y1: i32 = clamp_round(at.bottom() * scale);
                Some((
                    tab,
                    Rect::new(
                        x0,
                        y0,
                        saturated_cast(x1.saturating_sub(x0)),
                        saturated_cast(y1.saturating_sub(y0)),
                    ),
                ))
            })
            .collect()
    }

    /// The corners' radius of the web view showing `tab`, CSS px.
    pub fn web_view_radius(&self, tab: TabId) -> f32 {
        self.web_view_slot(tab).map_or(0.0, WebViewSlot::radius)
    }

    /// Where the web view showing `tab` is, and how much of it shows.
    pub fn web_view_slot(&self, tab: TabId) -> Option<&WebViewSlot> {
        self.tree.get(self.web_view_slot_id(tab)?)
    }

    fn web_view_slot_id(&self, tab: TabId) -> Option<ViewId<WebViewSlot>> {
        let slots = self.tree.find_all::<WebViewSlot>().into_iter();
        let shows = |id: &ViewId<WebViewSlot>| self.tree.get(*id).map(WebViewSlot::tab);
        slots.into_iter().find(|id| shows(id) == Some(tab))
    }

    /// Changes the slot of the web view showing `tab`, if it is shown.
    pub fn update_web_view_slot(
        &mut self,
        tab: TabId,
        change: impl FnOnce(&mut WebViewSlot, &mut EventCtx<'_, BrowserUi>),
    ) {
        if let Some(slot) = self.web_view_slot_id(tab) {
            self.tree.update(slot, change);
        }
    }

    /// The sidebar, while it is laid out, shown or not.
    fn sidebar_panel(&self) -> Option<ViewId<SidebarPanel>> {
        self.tree.find("sidebar")
    }

    /// The sidebar, while it floats over the page (collapsed and shown).
    pub fn floating_panel(&self) -> Option<ViewId<SidebarPanel>> {
        let panel = self.sidebar_panel()?;
        let floating = self.tree.get(panel)?.is_floating();
        let shown = self
            .tree
            .style(panel)
            .is_some_and(|style| style.display != Display::None);
        (floating && shown).then_some(panel)
    }

    /// The bubble that is open, whichever it is.
    fn bubble_view(&self) -> Option<ViewId<BubbleView>> {
        self.popup_bubble_view()
            .or_else(|| self.storage_access_bubble_view())
            .or_else(|| self.external_protocol_bubble_view())
    }

    /// Where the layer of `view`, one of the tree's, is among the others.
    pub fn stack_of(&self, view: AnyViewId) -> UiStack {
        let is_in =
            |root: Option<AnyViewId>| root.is_some_and(|root| self.tree.is_within(view, root));
        if is_in(self.bubble_view().map(ViewId::any))
            || is_in(self.fullscreen_bubble_view().map(ViewId::any))
        {
            UiStack::Bubble
        } else if is_in(self.floating_panel().map(ViewId::any)) {
            UiStack::Sidebar
        } else if is_in(self.sidebar_panel().map(ViewId::any)) {
            UiStack::BesidePage
        } else if is_in(self.dialog_view().map(ViewId::any)) {
            UiStack::Dialog
        } else {
            UiStack::Window
        }
    }

    /// Whether the open bubble's card is at `point`, CSS px of the window, as
    /// it is drawn now.
    pub fn is_over_bubble(&self, point: PointF) -> bool {
        self.stack_at(point) == Some(UiStack::Bubble)
    }

    /// Whether the open bubble's card or the floating sidebar is.
    pub fn is_over_page(&self, point: PointF) -> bool {
        matches!(
            self.stack_at(point),
            Some(UiStack::Bubble | UiStack::Sidebar)
        )
    }

    fn stack_at(&self, point: PointF) -> Option<UiStack> {
        let (view, _) = self.tree.hit_test(point)?;
        Some(self.stack_of(view))
    }

    /// The trailing popup blocker icon inside the address field, while shown.
    pub fn popup_indicator_view(&self) -> Option<ViewId<IndicatorButton<PopupIndicator>>> {
        self.tree.find("popup-indicator")
    }

    /// The floating popup blocker bubble root, while open.
    pub fn popup_bubble_view(&self) -> Option<ViewId<BubbleView>> {
        self.tree.find("popup-bubble")
    }

    /// The trailing Storage Access icon inside the address field, while shown.
    pub fn storage_access_indicator_view(
        &self,
    ) -> Option<ViewId<IndicatorButton<StorageAccessIndicator>>> {
        self.tree.find("storage-access-indicator")
    }

    /// The floating Storage Access bubble root, while open.
    pub fn storage_access_bubble_view(&self) -> Option<ViewId<BubbleView>> {
        self.tree.find("storage-access-bubble")
    }

    /// The floating fullscreen exit hint bubble, while visible.
    pub fn fullscreen_bubble_view(&self) -> Option<ViewId<FullscreenBubble>> {
        self.tree.find("fullscreen-bubble")
    }

    /// The visible pill bounds of the fullscreen exit hint bubble (excluding
    /// transparent outer shadow padding) in window CSS px.
    pub fn fullscreen_bubble_pill_rect(&self) -> Option<RectF> {
        let id = self.fullscreen_bubble_view()?;
        let bounds = self.tree.absolute_bounds(id)?;
        Some(bounds.inset(fullscreen_bubble::SHADOW_MARGIN))
    }

    /// The trailing popup blocker icon's rect in window CSS px, while shown.
    pub fn popup_indicator_rect(&self) -> Option<RectF> {
        self.indicator_rect(self.popup_indicator_view()?)
    }

    /// The open popup blocker bubble's visible card rect (excluding transparent
    /// outer shadow padding) in window CSS px.
    pub fn popup_bubble_card_rect(&self) -> Option<RectF> {
        self.bubble_card_rect(self.popup_bubble_view()?)
    }

    /// The trailing Storage Access icon's rect in window CSS px, while shown.
    pub fn storage_access_indicator_rect(&self) -> Option<RectF> {
        self.indicator_rect(self.storage_access_indicator_view()?)
    }

    /// The open Storage Access bubble's visible card rect (excluding transparent
    /// outer shadow padding) in window CSS px.
    pub fn storage_access_bubble_card_rect(&self) -> Option<RectF> {
        self.bubble_card_rect(self.storage_access_bubble_view()?)
    }

    /// The bubble of what opens in other programs without asking, while open.
    pub fn external_protocol_bubble_view(&self) -> Option<ViewId<BubbleView>> {
        self.tree.find("external-protocol-bubble")
    }

    /// Its icon in the address field, while it shows, in window CSS px.
    pub fn external_protocol_indicator_rect(&self) -> Option<RectF> {
        type Icon = IndicatorButton<ExternalProtocolIndicator>;
        let icon = self.tree.find::<Icon>("external-protocol-indicator")?;
        self.indicator_rect(icon)
    }

    /// Its card, as [`Self::popup_bubble_card_rect`].
    pub fn external_protocol_bubble_card_rect(&self) -> Option<RectF> {
        self.bubble_card_rect(self.external_protocol_bubble_view()?)
    }

    /// Where an icon in the address field shows: nowhere while the field
    /// doesn't.
    fn indicator_rect<I: Indicator>(&self, icon: ViewId<IndicatorButton<I>>) -> Option<RectF> {
        if self.state.fullscreen
            || (self.state.layout == UiLayout::Sidebar
                && self.state.sidebar_collapsed
                && !self.state.sidebar_floating)
        {
            return None;
        }
        self.tree.absolute_bounds(icon)
    }

    fn bubble_card_rect(&self, bubble: ViewId<BubbleView>) -> Option<RectF> {
        let bounds = self.tree.absolute_bounds(bubble)?;
        Some(bounds.inset(SHADOW_MARGIN))
    }

    pub fn omnibox(&self) -> &Omnibox {
        self.tree.get(self.omnibox).expect("the toolbar keeps it")
    }

    /// The tab strip, in the horizontal layout.
    pub fn tab_strip(&self) -> Option<&TabStrip> {
        self.tree.get(self.tab_strip?)
    }

    /// Whether the address field has the keys.
    pub fn omnibox_focused(&self) -> bool {
        self.tree.focused() == Some(self.omnibox.any())
    }

    /// Whether something of the UI has the keys, the address field or a
    /// dialog, and not the page.
    pub fn has_focus(&self) -> bool {
        self.tree.focused().is_some()
    }

    /// Gives the address field the keys, everything in it selected (again,
    /// what was typed kept, if it has them already: Cmd+L while editing).
    pub fn focus_omnibox(&mut self) {
        if self.omnibox_focused() {
            self.tree.update(self.omnibox, |omnibox, ctx| {
                omnibox.focus(ctx.text());
                ctx.request_paint();
            });
        } else {
            self.tree.set_focus(Some(self.omnibox.any()));
        }
    }

    /// The address field gives the keys up, if it has them: the URL comes
    /// back. To the page's dialog, if it has one open.
    pub fn blur_omnibox(&mut self) {
        if self.omnibox_focused() {
            self.tree.set_focus(None);
            self.keep_dialog_focused();
        }
    }

    /// Which dialog is shown.
    pub fn open_dialog(&self) -> Option<(TabId, DialogId)> {
        let dialog = self.state.dialog.as_ref()?;
        Some((dialog.tab, dialog.id))
    }

    /// While a dialog is shown, the page under it gets no key: they are the
    /// dialog's, unless something else of the UI has them.
    fn keep_dialog_focused(&mut self) {
        if !self.has_focus() {
            self.focus_dialog();
        }
    }

    /// Gives the dialog shown the keys, if there is one: its field, or else
    /// its default button.
    fn focus_dialog(&mut self) {
        let field = self.dialog_field().map(ViewId::any);
        let into = field.or_else(|| {
            let dialog = self.state.dialog.as_ref()?;
            self.dialog_button(dialog.default_button.name())
        });
        if into.is_some() {
            self.tree.set_focus(into);
        }
    }

    fn dialog_field(&self) -> Option<ViewId<TextField>> {
        self.tree.find(dialog::FIELD)
    }

    pub fn dialog_field_focused(&self) -> bool {
        let field = self.dialog_field().map(ViewId::any);
        field.is_some() && self.tree.focused() == field
    }

    /// The dialog's button `name`d so.
    pub fn dialog_button(&self, name: &str) -> Option<AnyViewId> {
        let button: ViewId<ui::Button<UiMessage>> = self.tree.find(name)?;
        Some(button.any())
    }

    /// The active tab's dialog, while it is shown.
    pub fn dialog_view(&self) -> Option<ViewId<DialogView>> {
        self.tree.find(dialog::DIALOG)
    }

    /// Its card, CSS px of the window.
    pub fn dialog_card_rect(&self) -> Option<RectF> {
        let bounds = self.tree.absolute_bounds(self.dialog_view()?)?;
        Some(bounds.inset(SHADOW_MARGIN))
    }

    /// What is typed in its field, if it has one.
    pub fn dialog_text(&self) -> Option<&str> {
        Some(self.tree.get(self.dialog_field()?)?.text())
    }

    /// The dialog's checkbox, if it has one.
    pub fn dialog_checkbox(&self) -> Option<ViewId<Checkbox>> {
        self.tree.find(dialog::CHECKBOX)
    }

    /// Whether it is checked: not, where there is none.
    pub fn dialog_checked(&self) -> bool {
        let checkbox = self.dialog_checkbox().and_then(|id| self.tree.get(id));
        checkbox.is_some_and(Checkbox::is_checked)
    }

    /// While its field has the keys, where the input method's window should
    /// keep off, CSS px of the window.
    pub fn dialog_ime_area(&mut self) -> Option<RectF> {
        if !self.dialog_field_focused() {
            return None;
        }
        let field = self.dialog_field()?;
        let at = self.tree.absolute_bounds(field)?;
        let area = self
            .tree
            .update(field, |field, ctx| field.ime_cursor_area(ctx))?;
        Some(area.offset(at.x, at.y))
    }

    /// Whether back and forward are enabled.
    pub fn history(&self) -> (bool, bool) {
        let enabled = |id| {
            self.tree
                .get(id)
                .is_some_and(|button: &NavButton| button.is_enabled())
        };
        (enabled(self.buttons[0]), enabled(self.buttons[1]))
    }
}

/// The view the description names `name`: a horizontal and a vertical UI
/// name theirs alike, and keep them while they last.
fn found<T: ui::View<BrowserUi>>(tree: &ViewTree<BrowserUi>, name: &str) -> ViewId<T> {
    tree.find(name).expect("the description names it")
}

/// The toolbar's row: as wide as the window, `toolbar::HEIGHT` high, the
/// buttons then the field across it, centered down it.
fn toolbar_style(theme: &BrowserTheme) -> Style {
    let padding = theme.size(SizeToken::ToolbarPadding);
    Style {
        flex_direction: FlexDirection::Row,
        flex_shrink: 0.0,
        align_items: AlignItems::CENTER,
        padding: ui::taffy::Rect {
            left: length(padding),
            right: length(padding),
            top: length(0.0),
            bottom: length(0.0),
        },
        gap: Size {
            width: length(theme.size(SizeToken::ToolbarGap)),
            height: length(0.0),
        },
        size: Size {
            width: percent(1.0),
            height: length(toolbar::HEIGHT),
        },
        ..Style::default()
    }
}

/// The address field: what the buttons leave of the row, the gap before
/// it two of the buttons'.
fn field_style(theme: &BrowserTheme) -> Style {
    Style {
        flex_grow: 1.0,
        flex_shrink: 1.0,
        flex_basis: length(0.0),
        min_size: Size {
            width: length(0.0),
            height: length(0.0),
        },
        size: Size {
            width: ui::taffy::Dimension::auto(),
            height: length(theme.size(SizeToken::FieldHeight)),
        },
        margin: ui::taffy::Rect {
            left: length(theme.size(SizeToken::ToolbarGap)),
            right: length(0.0),
            top: length(0.0),
            bottom: length(0.0),
        },
        ..Style::default()
    }
}

#[cfg(test)]
mod tests {
    use gfx::{PointF, RectF};
    use ui::{Modifiers, PointerButton, PointerEvent};

    use super::*;

    struct NoClipboard;

    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
    }

    /// The UI's state, 800 CSS px wide.
    fn state() -> UiState {
        UiState {
            width: 800.0,
            height: 600.0,
            ..UiState::default()
        }
    }

    /// The UI for `state()`, laid out.
    fn chrome() -> Chrome {
        let mut chrome = Chrome::new(true, Box::new(NoClipboard));
        chrome.update(state());
        chrome.tree.layout();
        chrome
    }

    fn set_history(chrome: &mut Chrome, can_go_back: bool, can_go_forward: bool) {
        chrome.update(UiState {
            can_go_back,
            can_go_forward,
            ..state()
        });
    }

    fn rect(chrome: &Chrome, id: impl Into<ui::AnyViewId>) -> RectF {
        chrome.tree.absolute_bounds(id).unwrap()
    }

    fn center(rect: RectF) -> PointF {
        PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    }

    fn click(chrome: &mut Chrome, at: PointF, button: PointerButton) {
        let modifiers = Modifiers::NONE;
        chrome.tree.pointer(PointerEvent::Down {
            position: at,
            button,
            click_count: 1,
            modifiers,
        });
        chrome.tree.pointer(PointerEvent::Up {
            position: at,
            button,
            click_count: 1,
            modifiers,
        });
    }

    #[test]
    fn the_toolbar_lays_its_buttons_then_the_field_across_it() {
        let chrome = chrome();
        let top = crate::tab_strip::HEIGHT;
        assert_eq!(
            rect(&chrome, chrome.toolbar.unwrap()),
            RectF::new(0.0, top, 800.0, toolbar::HEIGHT)
        );
        // 6 in, 28 square, 4 apart, centered down the toolbar.
        for (i, x) in [6.0, 38.0, 70.0].into_iter().enumerate() {
            assert_eq!(
                rect(&chrome, chrome.buttons[i]),
                RectF::new(x, top + 6.0, 28.0, 28.0)
            );
        }
        // Then the field, 4 more after the gap, to 6 from the end.
        assert_eq!(
            rect(&chrome, chrome.omnibox),
            RectF::new(106.0, top + 5.0, 800.0 - 106.0 - 6.0, 30.0)
        );
        // The strip above.
        assert_eq!(
            rect(&chrome, chrome.tab_strip.unwrap()),
            RectF::new(0.0, 0.0, 800.0, top)
        );
    }

    #[test]
    fn a_button_is_pressed_by_down_and_up_on_it_while_enabled() {
        let mut chrome = chrome();
        let back = center(rect(&chrome, chrome.buttons[0]));
        let reload = center(rect(&chrome, chrome.buttons[2]));
        // Back is disabled with nothing to go back to.
        click(&mut chrome, back, PointerButton::Primary);
        assert_eq!(chrome.tree.take_messages(), []);
        set_history(&mut chrome, true, false);
        assert_eq!(chrome.history(), (true, false));
        click(&mut chrome, back, PointerButton::Primary);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::Command(Command::Back)]
        );
        // Down on one, up on another: nothing.
        chrome.tree.pointer(PointerEvent::Down {
            position: back,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        chrome.tree.pointer(PointerEvent::Up {
            position: reload,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(chrome.tree.take_messages(), []);
        // Another button does nothing.
        click(&mut chrome, reload, PointerButton::Middle);
        assert_eq!(chrome.tree.take_messages(), []);
        click(&mut chrome, reload, PointerButton::Primary);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::Command(Command::Reload)]
        );
    }

    #[test]
    fn only_an_enabled_button_lights_up_under_the_pointer() {
        let mut chrome = chrome();
        chrome.tree.paint();
        let forward = center(rect(&chrome, chrome.buttons[1]));
        let hover = chrome
            .tree
            .theme()
            .color(crate::theme::ColorToken::ButtonHover);
        let lit = |chrome: &mut Chrome| {
            let frame = chrome.tree.paint();
            frame.is_some_and(|frame| {
                // A button's circle, in its own coordinates (the field is
                // that color too while it hasn't the keys).
                frame.layers[0].display_list.ops().iter().any(|op| {
                    matches!(
                        op,
                        compositor_paint::PaintOp::DrawRRect { rrect, flags }
                            if flags.color == hover && rrect.rect == RectF::new(0.0, 0.0, 28.0, 28.0)
                    )
                })
            })
        };
        chrome.tree.pointer(PointerEvent::Move {
            position: forward,
            modifiers: Modifiers::NONE,
        });
        assert!(!lit(&mut chrome));
        // Enabled under the pointer, it lights up.
        set_history(&mut chrome, false, true);
        assert!(lit(&mut chrome));
        chrome.tree.pointer_left();
        assert!(!lit(&mut chrome));
        assert_eq!(chrome.tree.stale_views(), []);
    }

    #[test]
    fn a_click_in_the_field_focuses_it_with_its_ring() {
        let mut chrome = chrome();
        chrome.update(UiState {
            url: "https://a.test/".into(),
            ..state()
        });
        let field = center(rect(&chrome, chrome.omnibox));
        click(&mut chrome, field, PointerButton::Primary);
        assert!(chrome.omnibox_focused());
        assert_eq!(chrome.omnibox().selected_text(), Some("https://a.test/"));
        let ring = chrome
            .tree
            .theme()
            .color(crate::theme::ColorToken::FocusRing);
        let frame = chrome.tree.paint().unwrap();
        assert!(frame.layers[0].display_list.ops().iter().any(|op| matches!(
            op,
            compositor_paint::PaintOp::DrawRRect { flags, .. } if flags.color == ring
        )));
        // Cmd+L again selects all, what was typed kept.
        chrome.tree.update(chrome.omnibox, |omnibox, ctx| {
            omnibox.mouse_down(ctx.text(), PointF::new(0.0, 5.0), false);
            omnibox.mouse_up();
            ctx.request_paint();
        });
        assert_eq!(chrome.omnibox().selected_text(), None);
        chrome.focus_omnibox();
        assert_eq!(chrome.omnibox().selected_text(), Some("https://a.test/"));
        chrome.blur_omnibox();
        assert!(!chrome.omnibox_focused());
        chrome.tree.paint();
        assert_eq!(chrome.tree.stale_views(), []);
    }

    #[test]
    fn a_new_color_mode_paints_everything_and_the_same_one_nothing() {
        let mut chrome = chrome();
        chrome.tree.paint();
        chrome.set_color_mode(ColorMode::Light);
        assert!(chrome.tree.paint().is_none());
        chrome.set_color_mode(ColorMode::Dark);
        assert_eq!(chrome.color_mode(), ColorMode::Dark);
        let toolbar = BrowserTheme::dark().color(crate::theme::ColorToken::ToolbarBackground);
        let frame = chrome.tree.paint().unwrap();
        let ops = frame.layers[0].display_list.ops();
        assert!(ops.iter().any(|op| matches!(
            op,
            compositor_paint::PaintOp::DrawRect { flags, .. } if flags.color == toolbar
        )));
        // Painted all again: as if dark from the start.
        let mut fresh = Chrome::new(true, Box::new(NoClipboard));
        fresh.set_color_mode(ColorMode::Dark);
        fresh.update(state());
        let fresh = fresh.tree.paint().unwrap();
        assert_eq!(ops, fresh.layers[0].display_list.ops());
        chrome.set_color_mode(ColorMode::Dark);
        assert!(chrome.tree.paint().is_none());
    }

    #[test]
    fn a_press_on_a_disabled_button_is_the_toolbar_s_even_once_it_is_enabled() {
        let mut chrome = chrome();
        let back = center(rect(&chrome, chrome.buttons[0]));
        chrome.tree.pointer(PointerEvent::Down {
            position: back,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(chrome.tree.captured(), Some(chrome.toolbar.unwrap().any()));
        // The page it was on has history now: the up isn't a press.
        set_history(&mut chrome, true, false);
        chrome.tree.pointer(PointerEvent::Up {
            position: back,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(chrome.tree.take_messages(), []);
    }

    #[test]
    fn a_press_on_the_toolbar_s_background_keeps_the_pointer() {
        let mut chrome = chrome();
        // Between reload and the field.
        let at = PointF::new(100.0, crate::tab_strip::HEIGHT + 20.0);
        chrome.tree.pointer(PointerEvent::Down {
            position: at,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(chrome.tree.captured(), Some(chrome.toolbar.unwrap().any()));
        // Not with another button.
        chrome.tree.pointer(PointerEvent::Up {
            position: at,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        chrome.tree.pointer(PointerEvent::Down {
            position: at,
            button: PointerButton::Secondary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(chrome.tree.captured(), None);
    }

    #[test]
    fn the_tab_strip_sends_what_its_clicks_ask() {
        let mut chrome = chrome();
        chrome.update(UiState {
            tabs: vec![TabId(1), TabId(2)],
            titles: vec!["a".into(), "b".into()],
            ..state()
        });
        chrome.tree.paint();
        let tab = center(chrome.tab_strip().unwrap().tab_rect(1));
        let close = center(chrome.tab_strip().unwrap().close_rect(0));
        let new_tab = center(chrome.tab_strip().unwrap().new_tab_rect());
        click(&mut chrome, tab, PointerButton::Primary);
        click(&mut chrome, close, PointerButton::Primary);
        click(&mut chrome, tab, PointerButton::Middle);
        click(&mut chrome, new_tab, PointerButton::Primary);
        assert_eq!(
            chrome.tree.take_messages(),
            [
                UiMessage::SelectTabById(TabId(2)),
                UiMessage::CloseTabById(TabId(1)),
                UiMessage::CloseTabById(TabId(2)),
                UiMessage::Command(Command::NewTab),
            ]
        );
        // Hovered, painted again; left, again.
        chrome.tree.pointer(PointerEvent::Move {
            position: tab,
            modifiers: Modifiers::NONE,
        });
        assert!(chrome.tree.paint().is_some());
        chrome.tree.pointer_left();
        assert!(chrome.tree.paint().is_some());
        assert_eq!(chrome.tree.stale_views(), []);
    }
}

#[cfg(test)]
mod description_tests {
    use super::*;

    struct NoClipboard;

    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
    }

    #[test]
    fn the_horizontal_ui_is_the_strip_then_the_toolbar_from_the_state() {
        let mut chrome = Chrome::new(true, Box::new(NoClipboard));
        let state = UiState {
            tabs: vec![TabId(1), TabId(2)],
            titles: vec!["one".into(), "two".into()],
            active: 1,
            url: "https://a.test/".into(),
            can_go_back: true,
            can_go_forward: false,
            mac: true,
            width: 640.0,
            height: 480.0,
            strip_height: 34.0,
            ..UiState::default()
        };
        chrome.update(state.clone());
        let root = chrome.tree.root();
        assert_eq!(
            chrome.tree.children(root),
            [
                chrome.tab_strip.unwrap().any(),
                chrome.toolbar.unwrap().any()
            ]
        );
        assert_eq!(chrome.tab_strip().unwrap().titles(), ["one", "two"]);
        assert_eq!(chrome.omnibox().text(), "https://a.test/");
        assert_eq!(chrome.history(), (true, false));
        assert_eq!(chrome.tree.size(), SizeF::new(640.0, 480.0));
        chrome.tree.paint();
        // The same views, told what changed.
        let views = (chrome.tab_strip, chrome.omnibox, chrome.buttons);
        chrome.update(UiState {
            tabs: vec![TabId(1)],
            titles: vec!["one".into()],
            active: 0,
            url: "https://b.test/".into(),
            can_go_back: false,
            ..state
        });
        assert_eq!(views, (chrome.tab_strip, chrome.omnibox, chrome.buttons));
        assert!(chrome.tree.contains(chrome.tab_strip.unwrap()));
        assert_eq!(chrome.tab_strip().unwrap().titles(), ["one"]);
        assert_eq!(chrome.omnibox().text(), "https://b.test/");
        assert_eq!(chrome.history(), (false, false));
        // Checked: each view changed asked to be painted again.
        chrome.tree.paint();
    }
}

#[cfg(test)]
mod made_from_props_tests {
    use super::*;

    #[test]
    fn buttons_made_from_a_state_with_history_are_enabled() {
        // A UI described for the first time with history: the buttons are
        // made from the props, not told after.
        let mut tree = ViewTree::<BrowserUi>::new(BrowserTheme::light(), TextContexts::new(true));
        let state = UiState {
            can_go_back: true,
            can_go_forward: true,
            width: 400.0,
            height: 300.0,
            ..UiState::default()
        };
        let mut strings = UiStrings::new(&l10n::ENGLISH);
        tree.describe(horizontal(&state, tree.theme(), &mut strings));
        for name in ["back", "forward", "reload"] {
            let button: ViewId<NavButton> = found(&tree, name);
            assert!(tree.get(button).unwrap().is_enabled(), "{name}");
        }
    }
}

#[cfg(test)]
mod web_view_tests {
    use super::*;
    use crate::browser_view_layout::tab_strip_height;

    struct NoClipboard;

    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
    }

    /// Where the tab's web view is in a window `width` × `height` physical
    /// px at `scale`, laid out `layout`, as the browser view lays it out.
    fn web_view(layout: UiLayout, width: u32, height: u32, scale: f32) -> Rect {
        web_view_with(layout, width, height, scale, 260.0)
    }

    fn web_view_with(
        layout: UiLayout,
        width: u32,
        height: u32,
        scale: f32,
        sidebar_width: f32,
    ) -> Rect {
        let mut chrome = Chrome::new(true, Box::new(NoClipboard));
        chrome.update(UiState {
            layout,
            tabs: vec![TabId(0)],
            titles: vec!["a".into()],
            shown: vec![TabId(0)],
            width: width as f32 / scale,
            height: height as f32 / scale,
            scale,
            strip_height: tab_strip_height(scale) as f32 / scale,
            sidebar_width,
            ..UiState::default()
        });
        let views = chrome.web_views(scale);
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].0, TabId(0));
        views[0].1
    }

    #[test]
    fn the_page_is_under_the_toolbar_on_a_whole_pixel() {
        let horizontal = |w, h, scale| web_view(UiLayout::Horizontal, w, h, scale);
        // 34 + 40 CSS px at 1x; 51 + 60 px at 1.5x.
        assert_eq!(horizontal(400, 300, 1.0), Rect::new(0, 74, 400, 226));
        assert_eq!(horizontal(600, 450, 1.5), Rect::new(0, 111, 600, 339));
        // At 1.33x, 45.22px and 53.2px: the page starts on a whole pixel.
        assert_eq!(horizontal(400, 300, 1.33), Rect::new(0, 98, 400, 202));
        // Shorter than the tab strip and the toolbar: nothing left of it.
        assert!(horizontal(400, 50, 1.0).is_empty());
    }

    #[test]
    fn the_page_is_a_card_right_of_the_sidebar() {
        // 260 + the gap of 8 CSS px in, 8 from the other edges.
        assert_eq!(
            web_view(UiLayout::Sidebar, 800, 600, 1.0),
            Rect::new(268, 8, 524, 584)
        );
        assert_eq!(
            web_view(UiLayout::Sidebar, 1200, 900, 1.5),
            Rect::new(402, 12, 786, 876)
        );
        // Dragged to 261: the page from 403.5px, rounded half away from 0.
        assert_eq!(
            web_view_with(UiLayout::Sidebar, 1200, 900, 1.5, 261.0),
            Rect::new(404, 12, 784, 876)
        );
    }
}

#[cfg(test)]
mod sidebar_tests {
    use compositor_paint::PaintOp;
    use gfx::RectF;
    use ui::{Modifiers, PointerButton, PointerEvent};

    use super::*;

    struct NoClipboard;

    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
    }

    /// Three tabs, the second active, in the sidebar of an 800 × 600 window.
    fn state() -> UiState {
        UiState {
            layout: UiLayout::Sidebar,
            tabs: vec![TabId(1), TabId(2), TabId(3)],
            titles: vec!["one".into(), "two".into(), "three".into()],
            active: 1,
            shown: vec![TabId(2)],
            width: 800.0,
            height: 600.0,
            ..UiState::default()
        }
    }

    fn chrome(state: UiState) -> Chrome {
        let mut chrome = Chrome::new(true, Box::new(NoClipboard));
        chrome.update(state);
        chrome.tree.layout();
        chrome.tree.paint();
        chrome
    }

    fn rows(chrome: &Chrome) -> Vec<ViewId<SidebarTab>> {
        chrome.tree.find_all()
    }

    fn rect(chrome: &Chrome, id: impl Into<ui::AnyViewId>) -> RectF {
        chrome.tree.absolute_bounds(id).unwrap()
    }

    fn center(rect: RectF) -> PointF {
        PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    }

    fn press(chrome: &mut Chrome, at: PointF, button: PointerButton, down: bool) {
        let modifiers = Modifiers::NONE;
        chrome.tree.pointer(if down {
            PointerEvent::Down {
                position: at,
                button,
                click_count: 1,
                modifiers,
            }
        } else {
            PointerEvent::Up {
                position: at,
                button,
                click_count: 1,
                modifiers,
            }
        });
    }

    fn click(chrome: &mut Chrome, at: PointF, button: PointerButton) {
        press(chrome, at, button, true);
        press(chrome, at, button, false);
    }

    /// A row's close button's center: 10 from its end.
    fn close_of(row: RectF) -> PointF {
        PointF::new(row.right() - 10.0 - 8.0, row.y + row.height / 2.0)
    }

    #[test]
    fn the_sidebar_is_the_buttons_the_field_new_tab_and_a_row_a_tab() {
        let chrome = chrome(state());
        assert!(chrome.tab_strip.is_none() && chrome.toolbar.is_none());
        let sidebar = chrome.tree.find::<SidebarPanel>("sidebar").unwrap();
        assert_eq!(rect(&chrome, sidebar), RectF::new(0.0, 0.0, 260.0, 600.0));
        // 8 in: the buttons, then the field under them, then new tab, then
        // the rows, 8 apart.
        assert_eq!(
            rect(&chrome, chrome.buttons[0]),
            RectF::new(8.0, 8.0, 28.0, 28.0)
        );
        assert_eq!(
            rect(&chrome, chrome.omnibox),
            RectF::new(8.0, 44.0, 244.0, 30.0)
        );
        let new_tab = chrome.tree.find::<NewTabRow>("new-tab").unwrap();
        assert_eq!(rect(&chrome, new_tab), RectF::new(8.0, 82.0, 244.0, 36.0));
        let rows = rows(&chrome);
        assert_eq!(rows.len(), 3);
        assert_eq!(rect(&chrome, rows[0]), RectF::new(8.0, 126.0, 244.0, 36.0));
        assert_eq!(rect(&chrome, rows[1]).y, 126.0 + 38.0);
        // The gap with the edge in it, then the page. The middle 4 of the
        // gap's 8 drag; its sides are only the gap.
        let edge = chrome.tree.find::<SidebarEdge>("sidebar-edge").unwrap();
        assert_eq!(rect(&chrome, edge), RectF::new(260.0, 0.0, 8.0, 600.0));
        assert_eq!(
            chrome.tree.cursor(center(rect(&chrome, edge))),
            ui::Cursor::ResizeHorizontal
        );
        for x in [261.0, 266.5] {
            let hit = chrome.tree.hit_test(PointF::new(x, 300.0));
            assert_ne!(hit.map(|(id, _)| id), Some(edge.any()), "{x}");
        }
    }

    #[test]
    fn a_tab_s_row_stays_its_own_as_tabs_open_close_and_move() {
        let mut chrome = chrome(state());
        let before = rows(&chrome);
        // The first closed, a fourth at the end, the last two swapped.
        chrome.update(UiState {
            tabs: vec![TabId(3), TabId(2), TabId(4)],
            titles: vec!["three".into(), "two".into(), "four".into()],
            active: 1,
            ..state()
        });
        let after = rows(&chrome);
        assert_eq!(after[..2], [before[2], before[1]]);
        assert!(!chrome.tree.contains(before[0]));
        assert!(!before.contains(&after[2]));
        chrome.tree.paint();
    }

    #[test]
    fn rows_select_close_and_open_tabs() {
        let mut chrome = chrome(state());
        let rows = rows(&chrome);
        let first = rect(&chrome, rows[0]);
        let active = rect(&chrome, rows[1]);
        // A press on a row shows its tab at once.
        press(&mut chrome, center(first), PointerButton::Primary, true);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::SelectTabById(TabId(1))]
        );
        press(&mut chrome, center(first), PointerButton::Primary, false);
        assert_eq!(chrome.tree.take_messages(), []);
        // The active row's close button, down and up on it.
        click(&mut chrome, close_of(active), PointerButton::Primary);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::CloseTabById(TabId(2))]
        );
        // Down on it, up off it: nothing.
        press(&mut chrome, close_of(active), PointerButton::Primary, true);
        press(&mut chrome, center(first), PointerButton::Primary, false);
        assert_eq!(chrome.tree.take_messages(), []);
        // The middle button closes the row it clicks.
        click(&mut chrome, center(first), PointerButton::Middle);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::CloseTabById(TabId(1))]
        );
        // The new tab row: down and up on it, not off it.
        let new_tab = chrome.tree.find::<NewTabRow>("new-tab").unwrap();
        let at = center(rect(&chrome, new_tab));
        press(&mut chrome, at, PointerButton::Primary, true);
        press(&mut chrome, center(first), PointerButton::Primary, false);
        assert_eq!(chrome.tree.take_messages(), []);
        click(&mut chrome, at, PointerButton::Primary);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::Command(Command::NewTab)]
        );
        chrome.tree.paint();
    }

    #[test]
    fn another_language_is_said_at_once() {
        let mut chrome = chrome(state());
        // The glyphs of every layer: the sidebar is one, its tabs' list too.
        let said = |chrome: &mut Chrome| {
            let frame = chrome.tree.paint()?;
            let layers = frame.layers.iter();
            let ops = layers.flat_map(|layer| layer.display_list.ops());
            let glyphs = ops.filter_map(|op| match op {
                compositor_paint::PaintOp::DrawGlyphs { glyphs, .. } => Some(glyphs.to_vec()),
                _ => None,
            });
            Some(glyphs.collect::<Vec<_>>())
        };
        // English already.
        chrome.set_application_locale(&l10n::ENGLISH);
        let english = said(&mut chrome).unwrap();
        assert_eq!(said(&mut chrome), None);
        chrome.set_application_locale(&"zh-TW".parse().unwrap());
        let chinese = said(&mut chrome).unwrap();
        // And still is as the state changes.
        chrome.update(UiState {
            active: 0,
            ..state()
        });
        chrome.tree.paint();
        chrome.update(state());
        assert_eq!(said(&mut chrome).unwrap(), chinese);
        chrome.set_application_locale(&l10n::ENGLISH);
        assert_eq!(said(&mut chrome).unwrap(), english);
        assert_ne!(english, chinese);
        let mut fresh = Chrome::new(true, Box::new(NoClipboard));
        fresh.update(state());
        assert_eq!(said(&mut fresh).unwrap(), english);
    }

    #[test]
    fn a_row_not_active_has_its_close_button_under_the_pointer() {
        let mut chrome = chrome(state());
        let first = rect(&chrome, rows(&chrome)[0]);
        // The pointer over the row, it has a close button (a press comes
        // with the pointer over it).
        click(&mut chrome, close_of(first), PointerButton::Primary);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::CloseTabById(TabId(1))]
        );
        // Hovered and left, painted each time.
        chrome.tree.pointer(PointerEvent::Move {
            position: center(first),
            modifiers: Modifiers::NONE,
        });
        assert!(chrome.tree.paint().is_some());
        chrome.tree.pointer_left();
        assert!(chrome.tree.paint().is_some());
    }

    /// How opaque the rows' close buttons are painted, from the top, and
    /// where the first row's title is cut off.
    fn painted(chrome: &mut Chrome) -> (Vec<u8>, f32) {
        let list = chrome.tab_list.unwrap().any();
        let frame = chrome.tree.paint().expect("something changed");
        let layer = frame.layers.iter().find(|layer| layer.owner == Some(list));
        let ops = layer.expect("the rows scroll").display_list.ops();
        let crosses = ops.iter().filter_map(|op| match op {
            PaintOp::DrawPath { flags, .. } => Some(flags.color.a),
            _ => None,
        });
        // The first clip is the first row's title's.
        let title = ops.iter().find_map(|op| match op {
            PaintOp::ClipRect { rect, .. } => Some(rect.right()),
            _ => None,
        });
        (crosses.collect(), title.unwrap())
    }

    fn hover(chrome: &mut Chrome, at: PointF) {
        chrome.tree.pointer(PointerEvent::Move {
            position: at,
            modifiers: Modifiers::NONE,
        });
    }

    #[test]
    fn a_row_s_close_button_shows_at_once_and_fades_out() {
        let mut chrome = chrome(state());
        chrome.tree.set_animation_mode(ui::AnimationMode::Full);
        let first = center(rect(&chrome, rows(&chrome)[0]));
        // The title's room beside a close button and without one.
        let (beside, alone) = (244.0 - 10.0 - 16.0 - 4.0, 244.0 - 12.0);
        hover(&mut chrome, first);
        assert_eq!(painted(&mut chrome), (vec![255, 255], beside));
        assert!(!chrome.tree.wants_animation_frame());
        // Half of a fade's 200 ms leaves 18 %.
        chrome.tree.pointer_left();
        assert_eq!(painted(&mut chrome), (vec![255, 255], beside));
        chrome.tree.animation_frame(0.0, 100.0);
        assert_eq!(painted(&mut chrome), (vec![46, 255], beside));
        // The pointer back on it, it shows as at first; and off again.
        hover(&mut chrome, first);
        assert_eq!(painted(&mut chrome), (vec![255, 255], beside));
        chrome.tree.pointer_left();
        chrome.tree.animation_frame(100.0, 10.0);
        assert_eq!(painted(&mut chrome), (vec![46, 255], beside));
        // Gone, the title has its room.
        chrome.tree.animation_frame(1000.0, 10.0);
        assert_eq!(painted(&mut chrome), (vec![255], alone));
        assert!(!chrome.tree.wants_animation_frame());
    }

    #[test]
    fn the_close_button_of_a_tab_no_more_active_fades_out() {
        let mut chrome = chrome(state());
        chrome.tree.set_animation_mode(ui::AnimationMode::Full);
        chrome.update(UiState {
            active: 0,
            ..state()
        });
        assert_eq!(painted(&mut chrome).0, [255, 255]);
        chrome.tree.animation_frame(0.0, 100.0);
        assert_eq!(painted(&mut chrome).0, [255, 46]);
        // A new title meanwhile leaves it on its way.
        chrome.update(UiState {
            active: 0,
            titles: vec!["one".into(), "2".into(), "three".into()],
            ..state()
        });
        assert_eq!(painted(&mut chrome).0, [255, 46]);
        chrome.tree.animation_frame(1000.0, 100.0);
        assert_eq!(painted(&mut chrome).0, [255]);
    }

    /// How far down each row is drawn in the list, and how much of it shows.
    fn rows_seen(chrome: &mut Chrome) -> Vec<(f32, f32)> {
        let frame = chrome.tree.paint().expect("a frame");
        let layer = frame.layers.iter().find(|layer| layer.clip.is_some());
        let mut seen = Vec::new();
        for op in layer.expect("the rows scroll").display_list.ops() {
            match op {
                PaintOp::Translate { dy, .. } => seen.push((*dy, 1.0)),
                PaintOp::SaveLayerAlpha { alpha, .. } => seen.last_mut().unwrap().1 = *alpha,
                _ => {}
            }
        }
        seen
    }

    #[test]
    fn a_new_tab_s_row_fades_in_where_it_is_and_the_others_make_room() {
        let mut chrome = chrome(state());
        chrome.tree.set_animation_mode(ui::AnimationMode::Full);
        // What is left of the way after 100 ms of a fade's 200, and of a
        // tab's 210.
        let left = |duration: f32| {
            let t = std::f32::consts::TAU * 100.0 / duration;
            (1.0 + t) * (-t).exp()
        };
        let faded = 1.0 - left(200.0);
        let moved = |from: f32, to: f32| to + (from - to) * left(210.0);
        chrome.update(UiState {
            tabs: vec![TabId(1), TabId(4), TabId(2), TabId(3)],
            titles: ["one", "four", "two", "three"].map(String::from).to_vec(),
            ..state()
        });
        assert_eq!(
            rows_seen(&mut chrome),
            [(0.0, 1.0), (38.0, 0.0), (38.0, 1.0), (76.0, 1.0)]
        );
        chrome.tree.animation_frame(0.0, 100.0);
        let seen = rows_seen(&mut chrome);
        let expected = [
            (0.0, 1.0),
            (38.0, faded),
            (moved(38.0, 76.0), 1.0),
            (moved(76.0, 114.0), 1.0),
        ];
        for (seen, expected) in std::iter::zip(&seen, &expected) {
            let close = |a: f32, b: f32, by| (a - b).abs() < by;
            let same = close(seen.0, expected.0, 0.05) && close(seen.1, expected.1, 0.001);
            assert!(same, "{seen:?}, not {expected:?}");
        }
        chrome.tree.animation_frame(1000.0, 100.0);
        assert_eq!(
            rows_seen(&mut chrome),
            [(0.0, 1.0), (38.0, 1.0), (76.0, 1.0), (114.0, 1.0)]
        );
        assert!(!chrome.tree.wants_animation_frame());
    }

    #[test]
    fn a_closed_tab_s_row_is_gone_at_once_and_those_under_it_move_up() {
        let mut chrome = chrome(state());
        chrome.tree.set_animation_mode(ui::AnimationMode::Full);
        let third = rows(&chrome)[2];
        chrome.update(UiState {
            tabs: vec![TabId(1), TabId(3)],
            titles: vec!["one".into(), "three".into()],
            ..state()
        });
        assert_eq!(rows_seen(&mut chrome), [(0.0, 1.0), (76.0, 1.0)]);
        // It is pressed where it is drawn.
        let at = PointF::new(100.0, 126.0 + 76.0 + 18.0);
        click(&mut chrome, at, PointerButton::Primary);
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::SelectTabById(TabId(3))]
        );
        assert_eq!(rows(&chrome)[1], third);
        chrome.tree.animation_frame(0.0, 1000.0);
        assert_eq!(rows_seen(&mut chrome), [(0.0, 1.0), (38.0, 1.0)]);
        assert!(!chrome.tree.wants_animation_frame());
    }

    #[test]
    fn a_sidebar_just_laid_out_has_its_rows_there() {
        let mut chrome = chrome(UiState {
            layout: UiLayout::Horizontal,
            ..state()
        });
        chrome.tree.set_animation_mode(ui::AnimationMode::Full);
        chrome.update(state());
        let there = [(0.0, 1.0), (38.0, 1.0), (76.0, 1.0)];
        assert_eq!(rows_seen(&mut chrome), there);
        assert!(!chrome.tree.wants_animation_frame());
        // Nor do the rows come from anywhere in one that was hidden while a
        // tab closed.
        let collapsed = |floating| UiState {
            sidebar_collapsed: true,
            sidebar_floating: floating,
            tabs: vec![TabId(1), TabId(3)],
            titles: vec!["one".into(), "three".into()],
            ..state()
        };
        chrome.update(collapsed(false));
        chrome.tree.paint();
        chrome.update(collapsed(true));
        assert_eq!(rows_seen(&mut chrome), there[..2]);
    }

    #[test]
    fn dragging_the_edge_asks_for_the_width_under_the_pointer() {
        let mut chrome = chrome(state());
        let edge = chrome.tree.find::<SidebarEdge>("sidebar-edge").unwrap();
        let grab = PointF::new(264.0, 300.0);
        assert_eq!(rect(&chrome, edge).x, 260.0);
        press(&mut chrome, grab, PointerButton::Primary, true);
        chrome.tree.pointer(PointerEvent::Move {
            position: PointF::new(304.0, 300.0),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::ResizeSidebar(300.0)]
        );
        // The browser takes it: the edge is there now, and a further move
        // goes on from it.
        chrome.update(UiState {
            sidebar_width: 300.0,
            ..state()
        });
        chrome.tree.layout();
        assert_eq!(rect(&chrome, edge).x, 300.0);
        chrome.tree.pointer(PointerEvent::Move {
            position: PointF::new(294.0, 300.0),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::ResizeSidebar(290.0)]
        );
        press(
            &mut chrome,
            PointF::new(294.0, 300.0),
            PointerButton::Primary,
            false,
        );
        chrome.tree.pointer(PointerEvent::Move {
            position: PointF::new(400.0, 300.0),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(chrome.tree.take_messages(), [], "let go");
    }

    #[test]
    fn switching_layouts_keeps_the_page_where_the_layout_puts_it() {
        let mut chrome = chrome(UiState {
            layout: UiLayout::Horizontal,
            ..state()
        });
        assert!(chrome.tab_strip.is_some());
        let horizontal = chrome.web_views(1.0);
        chrome.update(state());
        assert!(chrome.tab_strip.is_none());
        let sidebar = chrome.web_views(1.0);
        assert_eq!(horizontal, [(TabId(2), Rect::new(0, 74, 800, 526))]);
        assert_eq!(sidebar, [(TabId(2), Rect::new(268, 8, 524, 584))]);
        chrome.tree.paint();
    }

    /// `count` tabs, the one at `active` shown, in the sidebar of an
    /// 800 × 600 window: the rows (36 high, 2 apart) from 126, the list
    /// down to 592, 466 high.
    fn many(count: u32, active: usize) -> UiState {
        let tabs: Vec<TabId> = (1..=count).map(TabId).collect();
        UiState {
            titles: tabs.iter().map(|tab| format!("tab {}", tab.0)).collect(),
            shown: vec![tabs[active]],
            tabs,
            active,
            ..state()
        }
    }

    fn scrolled(chrome: &Chrome) -> f32 {
        let list = chrome.tab_list.unwrap();
        chrome.tree.get(list).unwrap().offset().y
    }

    fn wheel(chrome: &mut Chrome, at: PointF, dy: f32) {
        chrome.tree.pointer(PointerEvent::Wheel {
            position: at,
            delta: PointF::new(0.0, dy),
            modifiers: Modifiers::NONE,
        });
    }

    #[test]
    fn the_rows_scroll_in_a_layer_of_their_own_under_what_stays() {
        let mut chrome = chrome(many(20, 0));
        let list = chrome.tab_list.unwrap();
        assert_eq!(rect(&chrome, list), RectF::new(8.0, 126.0, 244.0, 466.0));
        let field = rect(&chrome, chrome.omnibox);
        wheel(&mut chrome, PointF::new(100.0, 300.0), 100.0);
        assert_eq!(scrolled(&chrome), 100.0);
        let frame = chrome.tree.paint().unwrap();
        let [_, _, rows] = &frame.layers[..] else {
            panic!("the tree's layer, the sidebar's and the rows'")
        };
        assert_eq!(rows.owner, Some(list.any()));
        // 20 rows of 36, 2 apart; moved up by the scroll, cut to the list.
        assert_eq!(rows.size, SizeF::new(244.0, 758.0));
        assert_eq!(rows.origin, PointF::new(8.0, 26.0));
        assert_eq!(rows.clip, Some(RectF::new(8.0, 126.0, 244.0, 466.0)));
        // The field and the buttons stay.
        assert_eq!(rect(&chrome, chrome.omnibox), field);
        // No further than the last row: 758 in 466.
        wheel(&mut chrome, PointF::new(100.0, 300.0), 1000.0);
        assert_eq!(scrolled(&chrome), 292.0);
        // Over the field the wheel scrolls nothing.
        wheel(&mut chrome, center(field), -50.0);
        assert_eq!(scrolled(&chrome), 292.0);
    }

    #[test]
    fn a_row_scrolled_to_is_the_one_clicked() {
        let mut chrome = chrome(many(20, 0));
        wheel(&mut chrome, PointF::new(100.0, 300.0), 100.0);
        chrome.tree.take_messages();
        // 126 + 18 down the window, 100 + 18 down the list: the fourth row
        // (114 to 150).
        click(
            &mut chrome,
            PointF::new(100.0, 126.0 + 18.0),
            PointerButton::Primary,
        );
        assert_eq!(
            chrome.tree.take_messages(),
            [UiMessage::SelectTabById(TabId(4))]
        );
    }

    #[test]
    fn the_active_tab_s_row_is_scrolled_to_when_another_is_shown() {
        // The last shown: its row's bottom at the list's.
        let mut chrome = chrome(many(20, 19));
        assert_eq!(scrolled(&chrome), 292.0);
        // The first: its top at the top.
        chrome.update(many(20, 0));
        assert_eq!(scrolled(&chrome), 0.0);
        // The eleventh (380 to 416) shows already: nothing moves.
        chrome.update(many(20, 10));
        assert_eq!(scrolled(&chrome), 0.0);
        // A new title isn't another tab: the list stays where it was put.
        wheel(&mut chrome, PointF::new(100.0, 300.0), 40.0);
        let mut renamed = many(20, 10);
        renamed.titles[3] = "renamed".into();
        chrome.update(renamed);
        assert_eq!(scrolled(&chrome), 40.0);
        // Back in the sidebar after the horizontal layout: a new list,
        // scrolled to the tab.
        chrome.update(UiState {
            layout: UiLayout::Horizontal,
            ..many(20, 19)
        });
        assert!(chrome.tab_list.is_none());
        chrome.update(many(20, 19));
        assert_eq!(scrolled(&chrome), 292.0);
    }

    #[test]
    fn closing_tabs_keeps_the_list_within_its_rows() {
        let mut chrome = chrome(many(20, 19));
        assert_eq!(scrolled(&chrome), 292.0);
        // The first ten closed, the same tab shown (so not scrolled to):
        // 378 of rows in 466, nothing to scroll.
        let mut fewer = many(20, 19);
        fewer.tabs.drain(..10);
        fewer.titles.drain(..10);
        fewer.active = 9;
        chrome.update(fewer);
        chrome.tree.layout();
        assert_eq!(scrolled(&chrome), 0.0);
    }

    #[test]
    fn collapsed_the_page_takes_the_window_and_the_sidebar_floats_over_it() {
        let collapsed = UiState {
            sidebar_collapsed: true,
            ..state()
        };
        let mut chrome = chrome(collapsed.clone());
        // Hidden: the page a card in the whole window.
        assert_eq!(chrome.floating_panel(), None);
        assert_eq!(
            chrome.web_views(1.0),
            [(TabId(2), Rect::new(8, 8, 784, 584))]
        );
        assert_eq!(chrome.web_view_radius(TabId(2)), 8.0);
        assert_eq!(chrome.tree.hit_test(PointF::new(100.0, 144.0)), None);
        // Floating: over the page, which stays; a layer of its own, the
        // list's in it.
        let field = chrome.omnibox;
        chrome.update(UiState {
            sidebar_floating: true,
            ..collapsed.clone()
        });
        let panel = chrome.floating_panel().unwrap();
        assert_eq!(
            chrome.web_views(1.0),
            [(TabId(2), Rect::new(8, 8, 784, 584))]
        );
        assert_eq!(rect(&chrome, panel), RectF::new(0.0, 0.0, 260.0, 600.0));
        let row = rows(&chrome)[0];
        assert_eq!(
            chrome
                .tree
                .hit_test(PointF::new(100.0, 144.0))
                .map(|(id, _)| id),
            Some(row.any())
        );
        let frame = chrome.tree.paint().unwrap();
        let owners: Vec<_> = frame.layers.iter().map(|layer| layer.owner).collect();
        let list = chrome.tab_list.unwrap();
        assert_eq!(owners, [None, Some(panel.any()), Some(list.any())]);
        assert!(chrome.tree.is_within(list, panel));
        // The same field, hidden, floated and expanded.
        assert_eq!(chrome.omnibox, field);
        chrome.update(collapsed);
        assert_eq!(chrome.floating_panel(), None);
        chrome.update(state());
        assert_eq!(chrome.omnibox, field);
        assert_eq!(chrome.floating_panel(), None);
        assert_eq!(
            chrome.tree.paint().unwrap().layers.len(),
            3,
            "the tree's, the sidebar's and the list's"
        );
    }

    #[test]
    fn the_sidebar_slides_only_as_it_is_collapsed_and_shown_again() {
        let mut chrome = chrome(state());
        chrome.tree.set_animation_mode(ui::AnimationMode::Full);
        let base = state();
        let collapsed = UiState {
            sidebar_collapsed: true,
            ..state()
        };
        let across = UiState {
            layout: UiLayout::Horizontal,
            ..state()
        };
        let fullscreen = UiState {
            fullscreen: true,
            ..state()
        };
        for (to, slides) in [
            (&collapsed, true),
            (&base, true),
            (&across, false),
            (&base, false),
            (&fullscreen, false),
            (&base, false),
        ] {
            chrome.update(to.clone());
            let frame = chrome.tree.paint().unwrap();
            // Its layer, and its rows'.
            let on_the_way = frame.layers.iter().filter(|layer| layer.effect.is_some());
            assert_eq!(on_the_way.count(), if slides { 2 } else { 0 }, "{to:?}");
            assert_eq!(chrome.tree.wants_animation_frame(), slides);
            chrome.tree.finish_animations();
            chrome.tree.paint();
        }
    }

    #[test]
    fn a_web_view_s_page_shows_as_its_slot_says() {
        let mut chrome = chrome(state());
        chrome.tree.set_animation_mode(ui::AnimationMode::Full);
        let (tab, mut time) = (TabId(2), 0.0);
        let mut step = |chrome: &mut Chrome, ms: f64| {
            time += ms;
            chrome.tree.animation_frame(time, ms);
        };
        let slot = |chrome: &Chrome| {
            let slot = chrome.web_view_slot(tab).unwrap();
            (slot.left(), slot.opacity(), slot.is_settled())
        };
        assert_eq!(slot(&chrome), (None, 1.0, true));
        chrome.update_web_view_slot(tab, |slot, ctx| slot.slide(268.0, 8.0, ctx));
        assert_eq!(slot(&chrome), (Some(268.0), 0.0, false));
        // Its edge doesn't wait for the page.
        step(&mut chrome, 100.0);
        let (left, opacity, _) = slot(&chrome);
        let left = left.expect("on its way");
        assert!((50.0..250.0).contains(&left), "{left}");
        assert_eq!(opacity, 0.0);
        // Turned back, it goes on from where it is, and a little further at
        // first: it was on its way there.
        chrome.update_web_view_slot(tab, |slot, ctx| slot.slide(8.0, 268.0, ctx));
        assert_eq!(slot(&chrome), (Some(left), 0.0, false));
        step(&mut chrome, 5.0);
        assert!(slot(&chrome).0.is_some_and(|now| now < left));
        // There, it still waits; then the page fades in, once.
        step(&mut chrome, 5000.0);
        assert_eq!(slot(&chrome), (None, 0.0, false));
        assert!(!chrome.tree.wants_animation_frame());
        chrome.update_web_view_slot(tab, |slot, ctx| slot.fade_in(ctx));
        step(&mut chrome, 100.0);
        let (_, halfway, _) = slot(&chrome);
        assert!((0.1..0.9).contains(&halfway), "{halfway}");
        chrome.update_web_view_slot(tab, |slot, ctx| slot.fade_in(ctx));
        assert_eq!(slot(&chrome).1, halfway);
        chrome.update_web_view_slot(tab, |slot, _| slot.settle());
        assert_eq!(slot(&chrome), (None, 1.0, true));
        // Settled before anything of it is there.
        chrome.update_web_view_slot(tab, |slot, ctx| slot.slide(268.0, 8.0, ctx));
        chrome.update_web_view_slot(tab, |slot, _| slot.settle());
        assert_eq!(slot(&chrome), (None, 1.0, true));
        // An edge that has far to go is still on its way with all of the page
        // there.
        chrome.update_web_view_slot(tab, |slot, ctx| {
            slot.slide(1e7, 8.0, ctx);
            slot.fade_in(ctx);
        });
        while slot(&chrome).1 < 1.0 {
            step(&mut chrome, 10.0);
        }
        let (left, _, settled) = slot(&chrome);
        assert!(left.is_some() && !settled);
        step(&mut chrome, 5000.0);
        assert_eq!(slot(&chrome), (None, 1.0, true));
        // Another tab's has none.
        assert!(chrome.web_view_slot(TabId(1)).is_none());
    }

    #[test]
    fn fullscreen_hides_chrome_and_zeroes_radius_in_both_layouts() {
        for (layout, collapsed, floating) in [
            (UiLayout::Horizontal, false, false),
            (UiLayout::Sidebar, false, false),
            (UiLayout::Sidebar, true, true),
        ] {
            let base = UiState {
                layout,
                sidebar_collapsed: collapsed,
                sidebar_floating: floating,
                popup_indicator: PopupIndicator::Blocked,
                ..state()
            };
            let mut chrome = chrome(base.clone());
            let field = chrome.omnibox;
            let normal_views = chrome.web_views(1.0);
            assert_eq!(normal_views.len(), 1);
            assert_ne!(
                normal_views[0].1,
                Rect::new(0, 0, 800, 600),
                "non-fullscreen must reserve chrome/card space in {layout:?}"
            );
            if layout == UiLayout::Sidebar {
                assert_eq!(chrome.web_view_radius(TabId(2)), 8.0);
            }

            // Entering fullscreen hides chrome, expands web view edge-to-edge
            // with square corners, suppresses floating sidebar & popup indicator,
            // and keeps the omnibox view mounted.
            chrome.update(UiState {
                fullscreen: true,
                fullscreen_bubble: true,
                ..base.clone()
            });
            chrome.tree.paint();
            assert_eq!(chrome.omnibox, field);
            assert_eq!(
                chrome.web_views(1.0),
                [(TabId(2), Rect::new(0, 0, 800, 600))],
                "fullscreen web view must fill entire window in {layout:?}"
            );
            assert_eq!(chrome.web_view_radius(TabId(2)), 0.0);
            assert_eq!(chrome.floating_panel(), None);
            assert_eq!(chrome.popup_indicator_rect(), None);
            assert!(chrome.fullscreen_bubble_view().is_some());
            assert!(chrome.fullscreen_bubble_pill_rect().is_some());

            // Exiting fullscreen restores original bounds, card radius, and omnibox.
            chrome.update(base);
            chrome.tree.paint();
            assert_eq!(chrome.omnibox, field);
            assert_eq!(chrome.web_views(1.0), normal_views);
            assert!(chrome.fullscreen_bubble_view().is_none());
            if layout == UiLayout::Sidebar {
                assert_eq!(chrome.web_view_radius(TabId(2)), 8.0);
            }
        }
    }
}

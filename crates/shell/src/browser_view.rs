//! `BrowserView`: what a browser window shows, the browser's own UI (the
//! tab strip and the toolbar, a tree of `ui`'s views, `chrome`) and the web
//! views, and where its input goes. Its tabs are a
//! `TabStripModel`; the first web view shows the active one. A
//! `BrowserViewLayout` gives each its bounds; drawing, the renderers' sizes
//! and hit testing all follow them. The browser draws through its own
//! compositor (Chromium's `ui::Compositor`, a `cc::LayerTreeHost`): the UI's
//! tree is the root layer, and each web view's surface is
//! a `SurfaceLayer`, which Viz fills with that renderer's frames. A new
//! frame from a renderer needs nothing from the browser.
//!
//! Kept apart from winit (`window` translates its events), so tests can
//! drive a window's worth of browser with plain calls.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use browser::{
    BadMessageReason, ClipboardReadAnswer, ContentsEvent, ExternalProtocolHandler,
    ExternalProtocolPermission, ExternalProtocolReply, InitiatedElsewhere, NewWindowParams,
    OpenUrlParams, Peers, PermissionChange, RenderProcessHosts, RendererId, Route,
    StorageAccessDecision, WebContents,
};
use compositor::mojo_embedder::ChannelLayerTreeFrameSink;
use compositor::{
    ClipNode, ClipNodeId, EffectNode, EffectNodeId, Layer, LayerId, LayerProperties, LayerTreeHost,
    LayerTreeSettings, PictureLayer, PropertyTrees, RenderSurfaceReason, SingleThreadProxy,
    SurfaceLayer, TransformNode, TransformNodeId,
};
use gfx::{Color, PointF, Rect, RectF, Size, SizeF, Transform};
use protocol::control_channel::SendError;
use protocol::input::{InputEvent, Modifiers, MouseButton, ScrollDelta};
use protocol::message_name::Named;
use protocol::renderer::{
    CursorType, JavaScriptDialogReply, PopupMenuResult, RendererHostMsg, WindowOpenDisposition,
};
use protocol::viz::{
    AggregatedHitTestRegion, BeginFrameArgs, ChildProcessId, CompositorFrameSinkClientMsg,
    CompositorFrameSinkSender, DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES, FrameSinkClient, FrameSinkId,
    ParentLocalSurfaceIdAllocator, VizMsg, VizSender,
};
use protocol::{LocalFrameToken, TabId};
use winit::keyboard::{Key, ModifiersState, NamedKey, PhysicalKey};

use crate::browser_view_layout::tab_strip_height;
use crate::bubble::CardPlace;
use crate::chrome::{Chrome, CustomLayout, UiLayout, UiMessage, UiStack, UiState};
use crate::dialog::{DialogId, DialogState};
use crate::external_protocol_bubble::ExternalProtocolBubbleState;
use crate::external_protocol_dialog;
use crate::fullscreen_bubble;
use crate::input_event_activation_protector::InputEventActivationProtector;
use crate::javascript_dialog;
use crate::keyboard::{self, KeyInput};
use crate::mouse::double_click_interval;
use crate::omnibox::Clipboard;
use crate::omnibox::Omnibox;
use crate::paste_menu::{PasteMenu, PasteMenuKey};
use crate::popup_bubble::{PopupBubbleState, PopupIndicator};
use crate::popup_menu::{KeyOutcome, PopupMenu};
use crate::sad_tab::{self, SadTab, SadTabLayout};
use crate::storage_access_bubble::{
    StorageAccessBubbleState, StorageAccessGrantEntry, StorageAccessIndicator,
};
use crate::tab_strip::TabStrip;
use crate::tab_strip_model::TabStripModel;
use crate::theme::{BrowserTheme, ColorMode, SizeToken};
use crate::url_fixup::fixup_url;
use crate::web_view_fade::{PlacedSurface, WebViewFade, right_of};

/// The browser's own frame sink: the root of a window's `Display`.
pub const BROWSER_FRAME_SINK: FrameSinkId = FrameSinkId {
    client_id: 0,
    sink_id: 1,
};

/// The CSS keyword for `cursor` (`all-scroll` looks as `move` does).
pub fn cursor_name(cursor: CursorType) -> &'static str {
    use CursorType as C;
    match cursor {
        C::Pointer => "default",
        C::Cross => "crosshair",
        C::Hand => "pointer",
        C::IBeam => "text",
        C::Wait => "wait",
        C::Help => "help",
        C::EastResize => "e-resize",
        C::NorthResize => "n-resize",
        C::NorthEastResize => "ne-resize",
        C::NorthWestResize => "nw-resize",
        C::SouthResize => "s-resize",
        C::SouthEastResize => "se-resize",
        C::SouthWestResize => "sw-resize",
        C::WestResize => "w-resize",
        C::NorthSouthResize => "ns-resize",
        C::EastWestResize => "ew-resize",
        C::NorthEastSouthWestResize => "nesw-resize",
        C::NorthWestSouthEastResize => "nwse-resize",
        C::ColumnResize => "col-resize",
        C::RowResize => "row-resize",
        C::Move => "move",
        C::VerticalText => "vertical-text",
        C::Cell => "cell",
        C::ContextMenu => "context-menu",
        C::Alias => "alias",
        C::Progress => "progress",
        C::NoDrop => "no-drop",
        C::Copy => "copy",
        C::None => "none",
        C::NotAllowed => "not-allowed",
        C::ZoomIn => "zoom-in",
        C::ZoomOut => "zoom-out",
        C::Grab => "grab",
        C::Grabbing => "grabbing",
    }
}

/// What a browser shortcut or button does (Chrome's commands, in
/// `chrome/browser/ui`): these never reach the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Back,
    Forward,
    Reload,
    /// Reload past the HTTP cache (Chrome's `IDC_RELOAD_BYPASSING_CACHE`).
    ReloadBypassingCache,
    /// Focus the address field, everything selected.
    FocusLocation,
    /// A new tab after the others, shown.
    NewTab,
    /// Close the active tab; the last one closes the window.
    CloseTab,
    /// Show the tab after the active one, the first after the last.
    NextTab,
    /// Show the tab before the active one, the last before the first.
    PreviousTab,
    /// Show the tab at this index, if there is one.
    SelectTab(usize),
    SelectLastTab,
    /// Lay the UI out down a sidebar, or across the top again.
    ToggleSidebar,
    /// Collapse the sidebar, or expand it again (in the sidebar layout).
    ToggleSidebarCollapsed,
}

/// The shortcut `key` is, with `modifiers` held, on macOS (`mac`) or
/// elsewhere:
/// - back / forward: Cmd+[ / Cmd+] and Cmd+← / Cmd+→ on macOS (the arrows
///   only outside the address field, where they move the caret), Alt+← /
///   Alt+→ elsewhere;
/// - reload: Cmd+R / Ctrl+R, and F5; past the HTTP cache, with Shift
///   (Shift+Cmd+R / Ctrl+Shift+R, Shift+F5), and Ctrl+F5;
/// - the address field: Cmd+L / Ctrl+L, Alt+D, F6;
/// - tabs: Cmd+T / Ctrl+T opens one, Cmd+W / Ctrl+W closes one; Ctrl+Tab
///   and Ctrl+Shift+Tab show the next and the previous, as do
///   Cmd+Option+→ / ← and Cmd+Shift+] / [ on macOS, Ctrl+PageDown /
///   PageUp elsewhere; Cmd+1 to 8 / Ctrl+1 to 8 show that tab, 9 the last.
///
/// The crate's README.md lists them for users ("鍵盤和滑鼠"); keep it
/// in step.
pub fn command_for(
    key: &Key,
    modifiers: ModifiersState,
    mac: bool,
    in_field: bool,
) -> Option<Command> {
    let primary = if mac {
        modifiers.super_key()
    } else {
        modifiers.control_key()
    };
    let history = if mac {
        modifiers.super_key() && !in_field
    } else {
        modifiers.alt_key()
    };
    let ctrl = modifiers.control_key();
    let shift = modifiers.shift_key();
    let mac_tabs = mac && modifiers.super_key() && modifiers.alt_key();
    match key {
        // Shift+F5 and Ctrl+F5 bypass the cache, as in Chrome.
        Key::Named(NamedKey::F5) if shift || ctrl => Some(Command::ReloadBypassingCache),
        Key::Named(NamedKey::F5) => Some(Command::Reload),
        Key::Named(NamedKey::F6) => Some(Command::FocusLocation),
        Key::Named(NamedKey::Tab) if ctrl && shift => Some(Command::PreviousTab),
        Key::Named(NamedKey::Tab) if ctrl => Some(Command::NextTab),
        Key::Named(NamedKey::PageUp) if ctrl && !mac => Some(Command::PreviousTab),
        Key::Named(NamedKey::PageDown) if ctrl && !mac => Some(Command::NextTab),
        Key::Named(NamedKey::ArrowLeft) if mac_tabs => Some(Command::PreviousTab),
        Key::Named(NamedKey::ArrowRight) if mac_tabs => Some(Command::NextTab),
        Key::Named(NamedKey::ArrowLeft) if history => Some(Command::Back),
        Key::Named(NamedKey::ArrowRight) if history => Some(Command::Forward),
        // winit's logical key ignores Ctrl, so this is the letter. Shift
        // makes [ and ] the braces on most layouts.
        Key::Character(c) => match c.to_lowercase().as_str() {
            "r" if primary && shift => Some(Command::ReloadBypassingCache),
            "r" if primary => Some(Command::Reload),
            // Safari's to show or hide its sidebar; before Cmd+L.
            "l" if primary && shift => Some(Command::ToggleSidebarCollapsed),
            "l" if primary => Some(Command::FocusLocation),
            "d" if modifiers.alt_key() && !mac => Some(Command::FocusLocation),
            "t" if primary => Some(Command::NewTab),
            // Shift with the comma types `<` on most layouts.
            "," | "<" if primary && shift => Some(Command::ToggleSidebar),
            "w" if primary => Some(Command::CloseTab),
            "{" if primary && mac => Some(Command::PreviousTab),
            "}" if primary && mac => Some(Command::NextTab),
            "[" if primary && mac && shift => Some(Command::PreviousTab),
            "]" if primary && mac && shift => Some(Command::NextTab),
            "[" if primary && mac => Some(Command::Back),
            "]" if primary && mac => Some(Command::Forward),
            "9" if primary => Some(Command::SelectLastTab),
            digit @ ("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8") if primary => {
                // 1 to 8: the first to the eighth.
                Some(Command::SelectTab(
                    digit.parse::<usize>().ok()?.checked_sub(1)?,
                ))
            }
            _ => None,
        },
        _ => None,
    }
}

/// What a point in the window is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// The browser's own UI, the tree's.
    Chrome,
    /// The web view showing this tab.
    WebView(TabId),
}

/// `views::WebView`, with where its `RenderWidgetHostViewAura` is: shows
/// one of the view's web contents. Its bounds are the one place the page's
/// position comes from: the size its renderer is told, where its surface
/// is drawn, and the point its input is at.
#[derive(Debug, Clone, Copy)]
struct WebView {
    contents: TabId,
    /// Physical px of the window.
    bounds: Rect,
    /// Its corners' radius, CSS px: a card's.
    radius: f32,
}

/// Makes the web contents of new tabs and takes back closed ones
/// (Chromium's `Browser`, which makes tabs with the window's profile; the
/// window's makes their frame sinks known to Viz, as
/// `HostFrameSinkManager` does, and forgets them).
pub trait TabFactory {
    fn create(&mut self, hosts: &mut RenderProcessHosts, tab: TabId)
    -> Result<WebContents, String>;
    /// Makes a new tab for script's `window.open()` sharing `opener`'s
    /// renderer (`WebContents::new_window_in`), returning the new tab and
    /// the dedicated `initial_loader` registered for its initial
    /// `about:blank` document.
    fn create_window(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
        opener: &WebContents,
        params: &NewWindowParams,
    ) -> Result<(WebContents, u64), String>;
    /// Shuts `contents` down: its tab was closed.
    fn destroy(&mut self, hosts: &mut RenderProcessHosts, contents: WebContents);
}

/// What Viz tells the browser's own compositor that the UI thread is
/// woken for, by the end the view registers `BROWSER_FRAME_SINK` with
/// (Chromium's `ui::Compositor` hears both through its
/// `LayerTreeFrameSink`). Called on Viz's thread: the embedder posts it to
/// the UI thread, which calls [`BrowserWindow::on_ui_begin_frame`] or
/// [`BrowserView::did_lose_context`].
///
/// [`BrowserWindow::on_ui_begin_frame`]: crate::browser_window::BrowserWindow::on_ui_begin_frame
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UiFrameSinkEvent {
    /// A `BeginFrame` for `BROWSER_FRAME_SINK`.
    BeginFrame(BeginFrameArgs),
    /// The toolbar's shared images are gone: Viz took a new GPU device, or
    /// had no memory for one of them. Its tiles go on again.
    ContextLost,
}

/// A bubble under its icon in the address field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bubble {
    /// The popup blocker's.
    Popup,
    /// Storage Access: its prompt, or what was decided.
    StorageAccess,
    /// What opens in other programs without asking.
    ExternalProtocol,
}

pub struct BrowserView {
    tabs: TabStripModel<WebContents>,
    /// What the web views after the first show (as Chromium's docked
    /// DevTools are): not tabs.
    others: Vec<WebContents>,
    /// Renderer processes owned by this window's tabs and other web views.
    hosts: RenderProcessHosts,
    /// Without one, no new tab opens.
    factory: Option<Box<dyn TabFactory>>,
    /// The first shows the active tab.
    web_views: Vec<WebView>,
    /// Those that the sidebar made another size, until what they show at it
    /// has faded in.
    web_view_fades: Vec<WebViewFade>,
    /// Latest Viz aggregated hit-test snapshot, propagated to all live tabs
    /// and any newly created tabs.
    hit_test_regions: Arc<[AggregatedHitTestRegion]>,
    /// The web view the pointer was last over, so leaving it for browser
    /// chrome, a popup, another tab, or outside the window triggers
    /// `WebContents::pointer_left`.
    hovered_web_view: Option<TabId>,
    /// The tab each tab opened from a link was opened from, while both are
    /// open (`TabStripModel`'s openers).
    openers: HashMap<TabId, TabId>,
    /// No tab id below it is given again.
    next_tab: u32,
    /// The last tab was closed: the window closes, and its tab with it.
    close_requested: bool,
    /// Which way the UI is laid out.
    ui_layout: UiLayout,
    /// The sidebar's width, CSS px, as last dragged.
    sidebar_width: f32,
    /// The sidebar collapsed (Cmd+Shift+L), and floating over the page now.
    sidebar_collapsed: bool,
    sidebar_floating: bool,
    /// `ui::Compositor`.
    compositor: LayerTreeHost<SingleThreadProxy>,
    /// Its shared images, which it owns: for tests to see their pool.
    shared_images: std::sync::Weak<compositor::SharedImages>,
    /// The tab strip and the toolbar (Chromium's `TopContainerView`), one
    /// layer, painted where it changed.
    chrome: Chrome,
    /// The UI's layers as last painted (the tree's, then one for each view
    /// that scrolls its children): given the compositor again while only
    /// other layers change, so that they keep their tiles.
    chrome_layers: Vec<ui::FrameLayer>,
    /// The compositor's layer for each view that has one, while it is
    /// there: a layer keeps its tiles from one frame to the next. And which
    /// layers it is over, for one whose view has gone while it is on its way
    /// out.
    chrome_layer_ids: HashMap<ui::AnyViewId, (LayerId, UiStack)>,
    /// Their ids: after the browser's own layers' (the UI's 1, the web
    /// views' from 2, the dropdown's 50, sad tabs' from 100).
    next_chrome_layer_id: SequenceNumber<u32>,
    /// What the UI's last frame changed, as given its layer (`None`: all
    /// of it), for tests.
    chrome_invalidation: Option<Arc<[RectF]>>,
    /// How many times the UI was brought up to date (`update`), for tests
    /// of what is to leave it as it is.
    ui_updates: u64,
    /// What a web view whose renderer has gone shows.
    sad_tab: SadTab,
    /// Where sad tabs were last drawn, physical px, and their corners.
    sad_drawn: Vec<(Rect, f32, sad_tab::Reason)>,
    /// The surfaces of live web views last placed as `Layer::Surface`.
    surfaces_drawn: Vec<PlacedSurface>,
    /// Device scale factor at which `surfaces_drawn` was last submitted.
    scale_drawn: f32,
    /// Viz channel for `BROWSER_FRAME_SINK`'s `FrameSinkHierarchy` updates.
    viz: VizSender,
    /// The end Viz tells `BROWSER_FRAME_SINK`'s client by, which it was
    /// registered with: a GPU process started again is told it again.
    ui_frame_sink_client: FrameSinkClient,
    /// Child sinks currently registered under `BROWSER_FRAME_SINK` in Viz.
    registered_hierarchy: HashSet<FrameSinkId>,
    /// Physical px.
    size: Size,
    scale: f32,
    /// Latest interactive `(size, scale)` coalesced until the next Viz
    /// `BeginFrame` for `BROWSER_FRAME_SINK`.
    pending_resize: Option<(Size, f32)>,
    /// Latest interactive sidebar width (CSS px) coalesced until the next Viz
    /// `BeginFrame` for `BROWSER_FRAME_SINK` (or mouse-up).
    pending_sidebar_width: Option<f32>,
    /// Where the window is on the screen, CSS px.
    origin: PointF,
    /// Hosting platform monitor metrics (CSS px bounds and color depth).
    screen_info: Option<protocol::renderer::ScreenInfo>,
    local_surface_id_allocator: ParentLocalSurfaceIdAllocator,
    /// CSS px of the window.
    pointer: PointF,
    /// Whether the pointer is in the window: it moved there and hasn't
    /// left (unknown at first, as if not).
    pointer_in_window: bool,
    modifiers: ModifiersState,
    /// Where the primary button went down: it gets the moves and the up.
    captured: Option<Target>,
    /// The web view keys go to while the address field doesn't have them:
    /// the last one a button went down in (aura's `FocusClient`).
    focused: TabId,
    /// The physical keys that went down in the page and are still down:
    /// their key-ups go there too.
    keys_down_in_page: HashSet<PhysicalKey>,
    /// The mouse buttons down (the DOM's `buttons` bits), and the click
    /// count of each one's last press (the primary, the middle and the
    /// secondary), which its release has too.
    buttons: u16,
    click_counts: [u32; 3],
    /// The window is the active one (`Widget::IsActive`); a view with no
    /// platform window (headless, the scenarios') counts as one.
    window_focused: bool,
    mac: bool,
    /// What relative paths typed in the address field are from.
    cwd: PathBuf,
    /// A select's dropdown, over everything (`popup_menu`): it has the
    /// mouse over it and every key while it is open.
    popup: Option<PopupMenu>,
    /// The dropdown shows differently: the layers are made again.
    popup_dirty: bool,
    /// The primary button went down in the dropdown: its up is the
    /// dropdown's too.
    pressed_in_popup: bool,
    /// What the user is asked with for a page that reads the clipboard, in
    /// the dropdown's place: there is one of the two at most.
    paste_menu: Option<PasteMenu>,
    /// How long it is grey as it comes up.
    paste_menu_interval: Duration,
    /// Which of the address field's bubbles is open, one at a time, and where
    /// it is.
    bubble: Option<(Bubble, CardPlace)>,
    /// Window-wide popup blocker override set by automation
    /// (`Machopo.setBlockPopups`), applied to existing and newly opened tabs.
    block_popups_override: Option<bool>,
    /// Window-wide Storage Access prompt override set by automation
    /// (`Machopo.setStorageAccessPrompts`), applied to existing and newly opened tabs.
    storage_access_prompts_override: Option<bool>,
    /// Whether the tabs show the dialogs their pages open, where that isn't
    /// what the tab was made with (`Machopo.setJavaScriptDialogs`).
    javascript_dialogs_override: Option<bool>,
    /// What opens other programs' URLs for the tabs, where that isn't what
    /// each was made with (`Machopo.registerApplication`).
    external_protocol_handler_override: Option<ExternalProtocolHandler>,
    /// Keeps a click that was the page's from starting another program.
    dialog_protector: InputEventActivationProtector,
    /// One-shot hint from `AutomationSession` when direct page key injection
    /// (`Input.dispatchKeyEvent` or WebDriver `ElementSendKeys`) bypassed
    /// `BrowserView::key`: wrap the next `TakeFocus` back into this tab
    /// instead of moving focus to the address field.
    wrap_next_take_focus: Option<TabId>,
    /// Independent browser-level fullscreen flag (CDP / WebDriver window state);
    /// stacks with `tab_fullscreen` so exiting DOM fullscreen preserves an
    /// already-fullscreen browser window.
    browser_fullscreen: bool,
    /// Window origin and size (CSS px) saved right before entering
    /// `browser_fullscreen`, restored when returning to `"normal"`.
    saved_normal_bounds: Option<(PointF, SizeF)>,
    /// Active tab in DOM Element Fullscreen (`Element.requestFullscreen()`).
    tab_fullscreen: Option<TabId>,
    /// Whether interactive fullscreen exit hint bubbles (`ExclusiveAccessBubble`)
    /// should be displayed on entering `tab_fullscreen` (disabled in headless
    /// and automation screenshot modes).
    show_fullscreen_bubble: bool,
    /// Auto-hide deadline for the floating fullscreen exit hint bubble.
    fullscreen_bubble_until: Option<Instant>,
}

impl BrowserView {
    /// `viz` takes the browser's frames, for `BROWSER_FRAME_SINK`, and
    /// the toolbar's tiles as shared images.
    /// `test_fonts` as for the renderer: the toolbar's text too.
    pub fn new(
        web_contents: WebContents,
        hosts: RenderProcessHosts,
        viz: impl Into<VizSender>,
        test_fonts: bool,
        clipboard: Box<dyn Clipboard>,
    ) -> Self {
        Self::new_with_ui_frame_sink(
            web_contents,
            hosts,
            viz,
            test_fonts,
            clipboard,
            Box::new(|_| {}),
        )
    }

    /// Like [`Self::new`], invoking `on_ui_frame_sink` on Viz's thread with
    /// what Viz tells `BROWSER_FRAME_SINK` that the UI thread is to act on.
    /// The embedder wakes the UI thread for it.
    pub fn new_with_ui_frame_sink(
        web_contents: WebContents,
        hosts: RenderProcessHosts,
        viz: impl Into<VizSender>,
        test_fonts: bool,
        clipboard: Box<dyn Clipboard>,
        on_ui_frame_sink: Box<dyn Fn(UiFrameSinkEvent) + Send + Sync>,
    ) -> Self {
        let viz = viz.into();
        // `BROWSER_FRAME_SINK` with Viz, so interactive resize coalescing
        // can follow Viz's 60 Hz `BeginFrame`s, and the buffers of the
        // toolbar's shared images come back to their pool when Viz is done
        // with their pixels.
        let sink = CompositorFrameSinkSender::new(BROWSER_FRAME_SINK, viz.clone());
        let shared_images = compositor::SharedImages::new(move |msg| sink.send(msg));
        let returned = Arc::downgrade(&shared_images);
        let pool = returned.clone();
        let client = FrameSinkClient::new(move |msg| match msg {
            CompositorFrameSinkClientMsg::OnBeginFrame(args) => {
                on_ui_frame_sink(UiFrameSinkEvent::BeginFrame(args));
            }
            CompositorFrameSinkClientMsg::SharedImagePixelsReturned(mailbox) => {
                if let Some(images) = returned.upgrade() {
                    images.pixels_returned(mailbox);
                }
            }
            CompositorFrameSinkClientMsg::ContextLost => {
                on_ui_frame_sink(UiFrameSinkEvent::ContextLost);
            }
            // The UI has no videos.
            CompositorFrameSinkClientMsg::VideoFramesShown(_) => {}
        });
        let _ = viz.send(VizMsg::RegisterFrameSinkId(
            BROWSER_FRAME_SINK,
            ChildProcessId::BROWSER,
            client.clone(),
        ));
        let frame_sink = ChannelLayerTreeFrameSink::new(CompositorFrameSinkSender::new(
            BROWSER_FRAME_SINK,
            viz.clone(),
        ));
        let tab = web_contents.tab();
        Self {
            tabs: TabStripModel::new(web_contents),
            others: Vec::new(),
            hosts,
            factory: None,
            // Where the UI lays them out, once the window has a size.
            web_views: Vec::new(),
            web_view_fades: Vec::new(),
            hit_test_regions: Arc::from([]),
            hovered_web_view: None,
            openers: HashMap::new(),
            next_tab: 0,
            close_requested: false,
            ui_layout: UiLayout::Horizontal,
            sidebar_width: BrowserTheme::light().size(SizeToken::SidebarWidth),
            sidebar_collapsed: false,
            sidebar_floating: false,
            compositor: LayerTreeHost::new_single_threaded(
                LayerTreeSettings {
                    shared_images,
                    ..LayerTreeSettings::default()
                },
                Box::new(frame_sink),
            ),
            shared_images: pool,
            chrome: Chrome::new(test_fonts, clipboard),
            chrome_layers: Vec::new(),
            chrome_layer_ids: HashMap::new(),
            next_chrome_layer_id: SequenceNumber::starting_at(1000),
            chrome_invalidation: None,
            ui_updates: 0,
            sad_tab: SadTab::default(),
            sad_drawn: Vec::new(),
            surfaces_drawn: Vec::new(),
            scale_drawn: 1.0,
            viz,
            ui_frame_sink_client: client,
            registered_hierarchy: HashSet::new(),
            size: Size::new(0, 0),
            scale: 1.0,
            pending_resize: None,
            pending_sidebar_width: None,
            origin: PointF::new(0.0, 0.0),
            screen_info: None,
            local_surface_id_allocator: ParentLocalSurfaceIdAllocator::default(),
            pointer: PointF::new(0.0, 0.0),
            pointer_in_window: false,
            modifiers: ModifiersState::empty(),
            captured: None,
            focused: tab,
            window_focused: true,
            keys_down_in_page: HashSet::new(),
            buttons: 0,
            click_counts: [1; 3],
            mac: cfg!(target_os = "macos"),
            cwd: std::env::current_dir().unwrap_or_default(),
            popup: None,
            popup_dirty: false,
            pressed_in_popup: false,
            paste_menu: None,
            paste_menu_interval: crate::mouse::double_click_interval(),
            bubble: None,
            block_popups_override: None,
            storage_access_prompts_override: None,
            javascript_dialogs_override: None,
            external_protocol_handler_override: None,
            dialog_protector: InputEventActivationProtector::new(double_click_interval()),
            wrap_next_take_focus: None,
            browser_fullscreen: false,
            saved_normal_bounds: None,
            tab_fullscreen: None,
            show_fullscreen_bubble: false,
            fullscreen_bubble_until: None,
        }
    }

    /// Whether a tab is currently in DOM Element Fullscreen (hiding browser
    /// chrome and intercepting `Escape`).
    pub fn is_tab_fullscreen(&self) -> bool {
        self.tab_fullscreen.is_some()
    }

    /// Whether the browser window itself is in browser-level fullscreen
    /// (independent of DOM Element Fullscreen).
    pub fn is_browser_fullscreen(&self) -> bool {
        self.browser_fullscreen
    }

    /// Sets browser-level fullscreen state (independent of DOM Element
    /// Fullscreen), saving current normal bounds when entering from non-fullscreen.
    pub fn set_browser_fullscreen(&mut self, fullscreen: bool) {
        if fullscreen {
            if !self.browser_fullscreen && !self.size.is_empty() {
                let scale = if self.scale > 0.0 && self.scale.is_finite() {
                    self.scale
                } else {
                    1.0
                };
                self.saved_normal_bounds = Some((
                    self.origin,
                    SizeF::new(
                        self.size.width as f32 / scale,
                        self.size.height as f32 / scale,
                    ),
                ));
            }
            self.browser_fullscreen = true;
        } else {
            self.browser_fullscreen = false;
            self.saved_normal_bounds = None;
        }
    }

    /// Exits browser-level and any active tab-level fullscreen (for CDP
    /// `windowState: "normal"` / WebDriver `SetWindowRect`), returning the
    /// saved pre-fullscreen normal bounds if any.
    pub fn exit_all_fullscreen(&mut self) -> Option<(PointF, SizeF)> {
        self.browser_fullscreen = false;
        let saved = self.saved_normal_bounds.take();
        self.exit_tab_fullscreen();
        saved
    }

    /// Normal window origin and size (CSS px) saved before entering browser
    /// fullscreen, if any.
    pub fn saved_normal_bounds(&self) -> Option<(PointF, SizeF)> {
        self.saved_normal_bounds
    }

    /// Hosting platform monitor metrics, if reported by the platform window.
    pub fn screen_info(&self) -> Option<protocol::renderer::ScreenInfo> {
        self.screen_info
    }

    /// Whether the platform window should be in OS borderless fullscreen:
    /// true when either browser-level or tab-level fullscreen is active.
    pub fn wants_window_fullscreen(&self) -> bool {
        self.browser_fullscreen || self.tab_fullscreen.is_some()
    }

    /// Enables or disables the 3-second `ExclusiveAccessBubble` exit hint
    /// shown when entering DOM tab fullscreen.
    pub fn set_show_fullscreen_bubble(&mut self, show: bool) {
        self.show_fullscreen_bubble = show;
        if !show && self.fullscreen_bubble_until.take().is_some() {
            self.update();
        }
    }

    /// Whether the floating fullscreen exit hint bubble is currently visible.
    pub fn is_fullscreen_bubble_visible(&self) -> bool {
        self.tab_fullscreen.is_some() && self.fullscreen_bubble_until.is_some()
    }

    /// Visible pill bounds of the fullscreen exit hint bubble in window CSS px.
    pub fn fullscreen_bubble_rect(&self) -> Option<RectF> {
        self.chrome.fullscreen_bubble_pill_rect()
    }

    /// Hides the fullscreen exit hint bubble once its 3-second deadline passes.
    /// Returns `true` if visibility changed and a new UI frame was submitted.
    pub fn tick_fullscreen_bubble(&mut self, now: Instant) -> bool {
        if self
            .fullscreen_bubble_until
            .is_some_and(|deadline| now >= deadline)
        {
            self.fullscreen_bubble_until = None;
            self.update();
            return true;
        }
        false
    }

    /// Synchronizes browser state when the OS window exited fullscreen
    /// externally (for example via the macOS green button, menu bar, or WM).
    pub fn on_os_exited_fullscreen(&mut self) {
        self.browser_fullscreen = false;
        self.saved_normal_bounds = None;
        self.exit_tab_fullscreen();
    }

    fn enter_tab_fullscreen(&mut self, tab: TabId, now: Instant) {
        self.close_popup(PopupMenuResult::Canceled { by_press: false });
        self.dismiss_bubble();
        self.chrome.blur_omnibox();
        self.sidebar_floating = false;
        if self.captured == Some(Target::Chrome) {
            self.captured = None;
        }
        self.tab_fullscreen = Some(tab);
        self.fullscreen_bubble_until = self
            .show_fullscreen_bubble
            .then(|| now.checked_add(fullscreen_bubble::DURATION))
            .flatten();
        self.relayout();
        self.update();
    }

    fn exit_tab_fullscreen_ui(&mut self) {
        self.tab_fullscreen = None;
        self.fullscreen_bubble_until = None;
        self.relayout();
        self.update();
    }

    fn exit_tab_fullscreen(&mut self) {
        let Some(tab) = self.tab_fullscreen.take() else {
            return;
        };
        self.fullscreen_bubble_until = None;
        self.relayout();
        if let Some(contents) = self.contents_mut(tab) {
            contents.exit_fullscreen();
        }
        self.update();
    }

    /// The dropdown shown, if any.
    pub fn popup_menu(&self) -> Option<&PopupMenu> {
        self.popup.as_ref()
    }

    /// State of the trailing popup blocker icon in the address field.
    pub fn popup_indicator(&self) -> PopupIndicator {
        let active = self.tabs.active();
        if active.is_crashed() {
            return PopupIndicator::Hidden;
        }
        let has_blocked = !active.blocked_popups().is_empty();
        if active.is_popup_allowed_for_top_origin()
            && (active.popup_allowed_on_page() || has_blocked)
        {
            PopupIndicator::Allowed
        } else if has_blocked {
            PopupIndicator::Blocked
        } else {
            PopupIndicator::Hidden
        }
    }

    /// Whether the popup blocker bubble is currently open.
    pub fn is_popup_bubble_open(&self) -> bool {
        self.bubble_place(Bubble::Popup).is_some()
    }

    /// The trailing popup blocker button's rect in window CSS px, while shown.
    pub fn popup_indicator_rect(&self) -> Option<RectF> {
        self.chrome.popup_indicator_rect()
    }

    /// The open popup blocker bubble's visible card rect in window CSS px.
    pub fn popup_bubble_rect(&self) -> Option<RectF> {
        self.bubble_place(Bubble::Popup)
            .and_then(|_| self.chrome.popup_bubble_card_rect())
    }

    /// Where `bubble`'s card is placed, while it is the one open.
    fn bubble_place(&self, bubble: Bubble) -> Option<CardPlace> {
        let (open, place) = self.bubble?;
        (open == bubble).then_some(place)
    }

    /// `bubble`'s icon in the address field, while it shows, in window CSS px.
    fn indicator_rect(&self, bubble: Bubble) -> Option<RectF> {
        match bubble {
            Bubble::Popup => self.popup_indicator_rect(),
            Bubble::StorageAccess => self.storage_access_indicator_rect(),
            Bubble::ExternalProtocol => self.external_protocol_indicator_rect(),
        }
    }

    /// Closes the bubble that is open, without dismissing a pending Storage
    /// Access prompt (used on layout toggle or resize so the user can still
    /// answer).
    fn close_bubble(&mut self) {
        self.bubble = None;
    }

    /// Closes the bubble that is open, and rejects any unanswered Storage
    /// Access prompt on the active tab once without persisting `Deny`.
    fn dismiss_bubble(&mut self) {
        self.close_bubble();
        if self.tabs.active().pending_storage_access_prompt().is_some() {
            self.tabs
                .active_mut()
                .dismiss_storage_access_prompt(&self.hosts);
        }
    }

    /// Opens `bubble` under its icon, if that shows, without stealing web
    /// focus. A press on the icon of the one that is open closes it before
    /// the icon hears of it (`mouse_input_with_count`).
    fn open_bubble(&mut self, bubble: Bubble) {
        let has_icon = match bubble {
            Bubble::Popup => self.popup_indicator() != PopupIndicator::Hidden,
            Bubble::StorageAccess => {
                self.storage_access_indicator() != StorageAccessIndicator::Hidden
            }
            Bubble::ExternalProtocol => !self.external_protocol_permissions().is_empty(),
        };
        if !has_icon {
            return;
        }
        self.close_popup(PopupMenuResult::Canceled { by_press: false });
        // A pending prompt is what its own bubble opens for.
        if bubble != Bubble::StorageAccess {
            self.dismiss_bubble();
        }
        self.chrome.blur_omnibox();
        // Sync UI and lay out before reading the indicator rect so a newly
        // appeared prompt icon is mounted and positioned first.
        self.sync_ui();
        self.chrome.tree.layout();
        let icon = self.indicator_rect(bubble);
        let window = SizeF::new(
            self.size.width as f32 / self.scale,
            self.size.height as f32 / self.scale,
        );
        let place = CardPlace::below(icon.unwrap_or_else(|| self.omnibox_rect()), window);
        self.bubble = Some((bubble, place));
    }

    /// State of the trailing Storage Access icon in the address field.
    pub fn storage_access_indicator(&self) -> StorageAccessIndicator {
        let active = self.tabs.active();
        if active.is_crashed() {
            return StorageAccessIndicator::Hidden;
        }
        if active.pending_storage_access_prompt().is_some() {
            StorageAccessIndicator::Prompting
        } else if !active.storage_access_entries_for_top_site().is_empty() {
            StorageAccessIndicator::Active
        } else {
            StorageAccessIndicator::Hidden
        }
    }

    /// Whether the Storage Access permission/management bubble is currently open.
    pub fn is_storage_access_bubble_open(&self) -> bool {
        self.bubble_place(Bubble::StorageAccess).is_some()
    }

    /// The trailing Storage Access button's rect in window CSS px, while shown.
    pub fn storage_access_indicator_rect(&self) -> Option<RectF> {
        self.chrome.storage_access_indicator_rect()
    }

    /// The open Storage Access bubble's visible card rect in window CSS px.
    pub fn storage_access_bubble_rect(&self) -> Option<RectF> {
        self.bubble_place(Bubble::StorageAccess)
            .and_then(|_| self.chrome.storage_access_bubble_card_rect())
    }

    /// What its bubble was about has gone.
    fn close_storage_access_bubble(&mut self) {
        if self.is_storage_access_bubble_open() {
            self.close_bubble();
        }
    }

    /// What the bubble of the active tab lists: a tab that crashed has no
    /// site to say it of.
    fn external_protocol_permissions(&self) -> Vec<ExternalProtocolPermission> {
        self.tabs.active().external_protocol_permissions()
    }

    /// Whether the bubble is open of what opens in other programs without
    /// asking.
    pub fn is_external_protocol_bubble_open(&self) -> bool {
        self.bubble_place(Bubble::ExternalProtocol).is_some()
    }

    /// Its icon in the address field, while it shows, in window CSS px.
    pub fn external_protocol_indicator_rect(&self) -> Option<RectF> {
        self.chrome.external_protocol_indicator_rect()
    }

    /// Its card, while it is open, in window CSS px.
    pub fn external_protocol_bubble_rect(&self) -> Option<RectF> {
        self.bubble_place(Bubble::ExternalProtocol)
            .and_then(|_| self.chrome.external_protocol_bubble_card_rect())
    }

    /// Overrides whether interactive Storage Access prompts are enabled across
    /// every tab in this window (existing and opened later).
    pub fn set_storage_access_prompts_override(&mut self, enabled: Option<bool>) {
        self.storage_access_prompts_override = enabled;
        if let Some(enabled) = enabled {
            for contents in self.tabs.iter_mut().chain(&mut self.others) {
                contents.set_storage_access_prompt_enabled(enabled);
            }
        }
    }

    /// Whether the tabs of this window, those open and those opened later,
    /// show the dialogs their pages open (`None`: as each was made).
    pub fn set_javascript_dialogs_override(&mut self, enabled: Option<bool>) {
        self.javascript_dialogs_override = enabled;
        if let Some(enabled) = enabled {
            for contents in self.tabs.iter_mut() {
                contents.set_javascript_dialogs_enabled(enabled);
            }
        }
    }

    /// What opens other programs' URLs for the tabs of this window, those
    /// open and those opened later.
    pub fn set_external_protocol_handler_override(&mut self, handler: ExternalProtocolHandler) {
        for contents in self.tabs.iter_mut() {
            contents.set_external_protocol_handler(handler.clone());
        }
        self.external_protocol_handler_override = Some(handler);
    }

    /// How soon after a dialog that has another program start is shown a
    /// click or a key may answer it: as long as the user may take for a
    /// double click, unless a program drives the window, which knows what it
    /// clicks.
    pub fn set_dialog_protection_interval(&mut self, interval: Duration) {
        self.dialog_protector.set_interval(interval);
    }

    /// The active tab's dialog, as it is shown.
    pub fn dialog(&self) -> Option<&DialogState> {
        self.chrome.state().dialog.as_ref()
    }

    /// Its card, CSS px of the window.
    pub fn dialog_rect(&self) -> Option<RectF> {
        self.chrome.dialog_card_rect()
    }

    /// Its button `name`d so ([`crate::dialog::OK`], or
    /// [`CANCEL`](crate::dialog::CANCEL)), CSS px of the window.
    pub fn dialog_button_rect(&self, name: &str) -> Option<RectF> {
        let button = self.chrome.dialog_button(name)?;
        self.chrome.tree.absolute_bounds(button)
    }

    /// Its checkbox, if it has one, CSS px of the window.
    pub fn dialog_checkbox_rect(&self) -> Option<RectF> {
        let checkbox = self.chrome.dialog_checkbox()?;
        self.chrome.tree.absolute_bounds(checkbox)
    }

    /// Revokes active Storage Access across every tab in this window matching
    /// `(embedded_site, top_level_site)`.
    pub fn revoke_storage_access_for_site(
        &mut self,
        embedded_site: &browser::Site,
        top_level_site: &browser::Site,
    ) {
        let hosts = &self.hosts;
        for contents in self.tabs.iter_mut().chain(&mut self.others) {
            contents.revoke_storage_access_for_site(hosts, embedded_site, top_level_site);
        }
    }

    /// What the user decided in the bubble about `embedded_site`, a site's
    /// serialization, under the site the active tab shows.
    fn decide_storage_access(&mut self, embedded_site: &str, decision: StorageAccessDecision) {
        let Some(top_level_site) = self.tabs.active().top_level_site() else {
            return;
        };
        let Ok(embedded_site) = url::Url::parse(embedded_site) else {
            return;
        };
        let embedded_site = browser::Site::of_url(&embedded_site);
        let _ = self.tabs.active().content_settings().set_storage_access(
            &embedded_site,
            &top_level_site,
            decision,
        );
        if decision != StorageAccessDecision::Allow {
            self.revoke_storage_access_for_site(&embedded_site, &top_level_site);
        }
        self.permission_changed(&PermissionChange::StorageAccess {
            embedded_site,
            top_level_site,
        });
    }

    /// Clears active Storage Access across every tab in this window.
    pub fn clear_all_storage_access(&mut self) {
        let hosts = &self.hosts;
        for contents in self.tabs.iter_mut().chain(&mut self.others) {
            contents.clear_all_storage_access_in_tab(hosts);
        }
        self.close_storage_access_bubble();
    }

    /// Tells every tab in this window of `change` to a permission.
    pub fn permission_changed(&self, change: &browser::PermissionChange) {
        for contents in self.tabs.iter().chain(&self.others) {
            contents.permission_changed(change);
        }
    }

    /// The menu a page's read of the clipboard is asked with, if one is open.
    pub fn paste_menu(&self) -> Option<&PasteMenu> {
        self.paste_menu.as_ref()
    }

    /// How long that is grey as it comes up: the system's double-click
    /// interval, unless told otherwise.
    pub fn set_paste_menu_interval(&mut self, interval: Duration) {
        self.paste_menu_interval = interval;
    }

    /// Answers `tab`'s page's `read` of the clipboard, or asks the user.
    fn read_clipboard_for(&mut self, tab: TabId, read: &browser::ClipboardRead) {
        let Some(contents) = self.contents(tab) else {
            return;
        };
        let source = contents.clipboard_source().clone();
        let answer = match self.chrome.clipboard() {
            None => Some(ClipboardReadAnswer::Denied),
            Some(clipboard) => {
                if clipboard.denies_reading() {
                    Some(ClipboardReadAnswer::DeniedBySystem)
                } else if read.granted {
                    let text = clipboard.read().unwrap_or_default();
                    Some(ClipboardReadAnswer::Text(text))
                } else {
                    let change_count = clipboard.change_count();
                    source
                        .read_if_own(&read.origin, change_count, || clipboard.read())
                        .map(ClipboardReadAnswer::Text)
                }
            }
        };
        // Beside what has the focus, for who got here by the keyboard.
        let anchor = match read.anchor {
            Some(focused) => self.web_view_to_window(tab, focused),
            None => Some(RectF::new(self.pointer.x, self.pointer.y, 0.0, 0.0)),
        };
        match (answer, anchor, self.web_view_bounds(tab)) {
            (None, Some(anchor), Some(web_view)) => {
                self.close_popup(PopupMenuResult::Canceled { by_press: false });
                self.dismiss_bubble();
                let label = self.chrome.strings().paste();
                self.paste_menu = Some(PasteMenu::new(
                    tab,
                    read.id,
                    label,
                    anchor,
                    web_view,
                    self.paste_menu_interval,
                    Instant::now(),
                    self.chrome.tree.text(),
                ));
                self.popup_dirty = true;
                self.update();
            }
            (answer, ..) => {
                if let Some(contents) = self.contents_mut(tab) {
                    contents.answer_clipboard_read(
                        read.id,
                        answer.unwrap_or(ClipboardReadAnswer::Denied),
                    );
                }
            }
        }
    }

    /// Closes the paste menu, if it is open, and gives its page the
    /// clipboard's text if the user `picked` that.
    fn close_paste_menu(&mut self, picked: bool) {
        let Some(menu) = self.paste_menu.take() else {
            return;
        };
        self.popup_dirty = true;
        self.pressed_in_popup = false;
        let answer = if picked {
            ClipboardReadAnswer::Text(self.chrome.read_clipboard().unwrap_or_default())
        } else {
            ClipboardReadAnswer::Denied
        };
        if let Some(contents) = self.contents_mut(menu.tab()) {
            contents.answer_clipboard_read(menu.read(), answer);
        }
    }

    /// Puts `text` on the clipboard, which a document of `origin` has from
    /// then on unasked. Whether it is there.
    fn write_clipboard_from(
        &mut self,
        tab: Option<TabId>,
        origin: Option<&url::Origin>,
        text: &str,
    ) -> bool {
        let Some(clipboard) = self.chrome.clipboard() else {
            return false;
        };
        if !clipboard.write(text) {
            return false;
        }
        let change_count = clipboard.change_count();
        if let Some(origin) = origin
            && let Some(contents) = tab.and_then(|tab| self.contents(tab))
        {
            contents
                .clipboard_source()
                .wrote(origin, text, change_count);
        }
        true
    }

    /// Closes the dropdown, if one is shown, and tells its renderer how
    /// (Chromium's `PopupMenuHelper`); and the paste menu, which that is no
    /// answer to.
    fn close_popup(&mut self, result: PopupMenuResult) {
        self.close_paste_menu(false);
        let Some(popup) = self.popup.take() else {
            return;
        };
        self.popup_dirty = true;
        self.pressed_in_popup = false;
        if let Some(contents) = self.contents_mut(popup.tab()) {
            contents.popup_menu_closed(result);
        }
    }

    /// Editing and shortcut keys as on macOS or not; the platform's by
    /// default.
    pub fn set_mac(&mut self, mac: bool) {
        self.mac = mac;
        for contents in self.tabs.iter_mut().chain(&mut self.others) {
            contents.set_mac(mac);
        }
        self.sync_ui();
    }

    /// Overrides popup blocking across every tab in this window (existing and
    /// opened later). `None` restores each tab's default (`!automation`).
    pub fn set_block_popups_override(&mut self, block: Option<bool>) {
        self.block_popups_override = block;
        for contents in self.tabs.iter_mut().chain(&mut self.others) {
            contents.set_block_popups_override(block);
        }
    }

    /// Where new tabs come from.
    pub fn set_tab_factory(&mut self, factory: Box<dyn TabFactory>) {
        self.factory = Some(factory);
        for contents in self.tabs.iter_mut() {
            contents.set_opens_windows(true);
        }
    }

    /// The active tab's.
    pub fn web_contents(&self) -> &WebContents {
        self.tabs.active()
    }

    /// The site of the page that `renderer` has in `local_root`, or of its shared workers', if
    /// there may be WebGL for it now: there is none for a page that it doesn't have.
    pub fn may_have_webgl(
        &mut self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
    ) -> Option<String> {
        let site = match local_root {
            Some(local_root) => {
                let tab = self.hosts.tab_of_local_root(renderer, local_root)?;
                self.contents(tab)?.webgl_site(local_root)
            }
            None => self.hosts.webgl_site_of_shared_workers(renderer)?,
        };
        let is_allowed = self.hosts.webgl_blocks().allows(&site, Instant::now());
        if !is_allowed {
            tracing::info!(site, "no WebGL for now: the GPU broke too often");
        }
        is_allowed.then_some(site)
    }

    /// The GPU broke under `sites`, which had WebGL.
    pub fn gpu_broke_with_webgl(&mut self, sites: BTreeSet<String>) {
        self.hosts.webgl_blocks().gpu_broke(sites, Instant::now());
    }

    /// The web contents of `tab`, a tab's or another web view's.
    pub fn contents(&self, tab: TabId) -> Option<&WebContents> {
        self.tabs
            .iter()
            .chain(&self.others)
            .find(|contents| contents.tab() == tab)
    }

    pub fn contents_mut(&mut self, tab: TabId) -> Option<&mut WebContents> {
        self.tabs
            .iter_mut()
            .chain(&mut self.others)
            .find(|contents| contents.tab() == tab)
    }

    /// Generates a WebDriver Reporting API test report in `tab`'s `frame`
    /// (the top-level frame if `None`), queuing it to `group` (default
    /// `"default"`) and delivering it to the frame's `ReportingObserver`s.
    pub fn generate_test_report(
        &mut self,
        tab: TabId,
        request_id: u64,
        frame: Option<&str>,
        message: String,
        group: Option<String>,
    ) -> Result<(), protocol::webdriver::WebDriverError> {
        let Some((contents, hosts)) = self.contents_and_hosts_mut(tab) else {
            return Err(protocol::webdriver::WebDriverError::new(
                protocol::webdriver::ErrorKind::NoSuchWindow,
                "no such tab",
            ));
        };
        contents.generate_test_report(hosts, request_id, frame, message, group)
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.count()
    }

    /// The tabs' web contents, in the tab strip's order.
    pub fn tabs(&self) -> impl Iterator<Item = &WebContents> {
        self.tabs.iter()
    }

    /// The renderer process table backing this view's web contents.
    pub fn hosts(&self) -> &RenderProcessHosts {
        &self.hosts
    }

    /// Mutable access to the renderer process table, for embedders and tests
    /// attaching additional non-tab web views (`add_web_view`).
    pub fn hosts_mut(&mut self) -> &mut RenderProcessHosts {
        &mut self.hosts
    }

    fn contents_and_hosts_mut(
        &mut self,
        tab: TabId,
    ) -> Option<(&mut WebContents, &mut RenderProcessHosts)> {
        let contents = self
            .tabs
            .iter_mut()
            .chain(&mut self.others)
            .find(|contents| contents.tab() == tab)?;
        Some((contents, &mut self.hosts))
    }

    /// `tab`'s contents with the other tabs of its browsing instance lent
    /// to it (the tab that opened it, the ones it opened): what a
    /// renderer's message or a navigation's step is handled with, as one
    /// of them may change renderer and the others' frames go on reaching
    /// it.
    fn contents_peers_and_hosts_mut(
        &mut self,
        tab: TabId,
    ) -> Option<(&mut WebContents, Peers<'_>, &mut RenderProcessHosts)> {
        let browsing_instance = self.contents(tab)?.browsing_instance();
        let mut found = None;
        let mut peers = Vec::new();
        for contents in self.tabs.iter_mut().chain(&mut self.others) {
            if contents.tab() == tab {
                found = Some(contents);
            } else if contents.browsing_instance() == browsing_instance {
                peers.push(contents);
            }
        }
        Some((found?, Peers::new(peers), &mut self.hosts))
    }

    /// Does `act` to the web contents of `tab` (any tab, not only the
    /// active one), then shows what changed, as the view's own commands
    /// do; `None` if there is no such tab.
    pub fn update_contents<R>(
        &mut self,
        tab: TabId,
        act: impl FnOnce(&mut WebContents, &mut RenderProcessHosts) -> R,
    ) -> Option<R> {
        let (contents, hosts) = self.contents_and_hosts_mut(tab)?;
        let result = act(contents, hosts);
        if tab == self.tabs.active().tab() && self.crashed(tab) {
            self.close_bubble();
        }
        self.sync_ui();
        // A debug URL may have changed what the tab shows (`about:crash`).
        self.update();
        Some(result)
    }

    pub fn active_tab_index(&self) -> usize {
        self.tabs.active_index()
    }

    /// The last tab was closed: the window should close (Chromium closes
    /// the window, which then closes its last tab).
    pub fn close_requested(&self) -> bool {
        self.close_requested
    }

    /// A tab id no web contents of the view has, nor had: a closed tab's
    /// renderer may still have messages on their way, which mustn't reach
    /// a new tab (ids only grow, as Chromium's).
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "one id per tab opened in the window: fewer than u32::MAX"
    )]
    fn next_tab_id(&mut self) -> TabId {
        let next = self.tabs.iter().chain(&self.others).map(|c| c.tab().0 + 1);
        let tab = TabId(next.max().unwrap_or(0).max(self.next_tab));
        self.next_tab = tab.0 + 1;
        tab
    }

    /// Every tab of this window is so, however it was opened.
    fn set_up(&self, contents: &mut WebContents) {
        contents.set_opens_windows(true);
        contents.set_block_popups_override(self.block_popups_override);
        if let Some(enabled) = self.storage_access_prompts_override {
            contents.set_storage_access_prompt_enabled(enabled);
        }
        if let Some(enabled) = self.javascript_dialogs_override {
            contents.set_javascript_dialogs_enabled(enabled);
        }
        if let Some(handler) = &self.external_protocol_handler_override {
            contents.set_external_protocol_handler(handler.clone());
        }
    }

    /// `chrome::NewTab`: `about:blank` after the other tabs, shown, the
    /// address field focused (Chrome opens its new tab page).
    fn new_tab(&mut self) {
        let tab = self.next_tab_id();
        let Some(factory) = &mut self.factory else {
            return;
        };
        let mut contents = match factory.create(&mut self.hosts, tab) {
            Ok(contents) => contents,
            Err(e) => {
                tracing::warn!("couldn't open a tab: {e}");
                return;
            }
        };
        self.set_up(&mut contents);
        contents.set_mac(self.mac);
        contents.set_hit_test_regions(Arc::clone(&self.hit_test_regions));
        contents.navigate(&mut self.hosts, "about:blank");
        let index = self.tabs.append(contents);
        self.activate_tab(index);
        self.chrome.focus_omnibox();
    }

    /// `TabStripModel::ActivateTabAt`: shows the tab at `index`, if there
    /// is one, and hides the one shown before.
    fn activate_tab(&mut self, index: usize) {
        let before = self.tabs.active_index();
        let before_tab = self.tabs.active().tab();
        if !self.tabs.activate(index) {
            return;
        }
        if self.tab_fullscreen == Some(before_tab) {
            self.tab_fullscreen = None;
            self.fullscreen_bubble_until = None;
        }
        if let Some(hidden) = self.tabs.iter_mut().nth(before) {
            if hidden.pending_storage_access_prompt().is_some() {
                hidden.dismiss_storage_access_prompt(&self.hosts);
            }
            hidden.was_hidden();
        }
        self.show_active_tab();
    }

    /// `BrowserView::OnActiveTabChanged`: the first web view shows the
    /// active tab, which has the keys; the address field follows it.
    fn show_active_tab(&mut self) {
        self.close_popup(PopupMenuResult::Canceled { by_press: false });
        self.close_bubble();
        let tab = self.tabs.active().tab();
        self.tabs.active_mut().was_shown();
        self.focused = tab;
        self.chrome.blur_omnibox();
        // The web view the UI lays out shows it now: the one shown before
        // is let go of (and its capture).
        self.relayout();
        self.update();
    }

    /// `Browser::OpenURLFromTab`: a link `opener` followed to a new tab.
    /// It goes right of the opener, after the tabs opened from it before
    /// (`TabStripModel::AddWebContents`); in front, or behind, hidden and
    /// as big as the tab shown.
    fn open_from(&mut self, opener: TabId, params: OpenUrlParams) {
        if self.tabs.position(|c| c.tab() == opener).is_none() {
            return;
        }
        let tab = self.next_tab_id();
        let Some(factory) = &mut self.factory else {
            return;
        };
        let mut contents = match factory.create(&mut self.hosts, tab) {
            Ok(contents) => contents,
            Err(e) => {
                tracing::warn!("couldn't open a tab: {e}");
                return;
            }
        };
        self.set_up(&mut contents);
        // A tab opened behind is hidden before it shows anything
        // (Chromium's `WebContents::CreateParams::initially_hidden`): its
        // first document starts hidden.
        let foreground = params.disposition == WindowOpenDisposition::NewForegroundTab;
        if !foreground {
            contents.was_hidden();
        }
        contents.navigate_opened(&mut self.hosts, &params);
        self.add_opened(opener, contents, foreground);
    }

    /// `Browser::AddNewContents`: a new window script in `opener` asked for
    /// (`WebContents::take_new_windows`). Always replies to `opener`'s
    /// renderer (`window_opened`, `window_ignored`, or `window_not_opened`),
    /// because the renderer waits synchronously for `NewWindowCreated`. A
    /// window whose answer didn't get there is closed: `window.open`
    /// returned `null`, and no page has it.
    fn open_window(&mut self, opener: TabId, params: NewWindowParams) {
        if self.tabs.position(|c| c.tab() == opener).is_none() || self.factory.is_none() {
            if let Some(opener) = self.contents(opener) {
                opener.window_not_opened(&params);
            }
            return;
        }
        let tab = self.next_tab_id();
        if params.noopener {
            let Some(factory) = &mut self.factory else {
                return;
            };
            let mut contents = match factory.create(&mut self.hosts, tab) {
                Ok(contents) => contents,
                Err(e) => {
                    tracing::warn!("couldn't open a tab: {e}");
                    if let Some(opener) = self.contents(opener) {
                        opener.window_not_opened(&params);
                    }
                    return;
                }
            };
            self.set_up(&mut contents);
            contents.navigate_opened(&mut self.hosts, &params.open_url_params());
            let answered = self
                .contents(opener)
                .map_or(Ok(()), |opener| opener.window_ignored(&params));
            self.add_or_close_opened(opener, contents, answered);
            return;
        }
        let created = {
            let Some(factory) = &mut self.factory else {
                return;
            };
            let Some(opener_contents) = self.tabs.iter().find(|c| c.tab() == opener) else {
                return;
            };
            factory.create_window(&mut self.hosts, tab, opener_contents, &params)
        };
        let (mut contents, initial_loader) = match created {
            Ok(pair) => pair,
            Err(e) => {
                tracing::warn!("couldn't open a window: {e}");
                if let Some(opener) = self.contents(opener) {
                    opener.window_not_opened(&params);
                }
                return;
            }
        };
        self.set_up(&mut contents);
        // Reply before `add_opened`: activating the new tab sends `Resize`,
        // `WasShown`, and `SetFocus` to its local root, which must arrive
        // after `NewWindowCreated` unblocks the renderer and creates the root.
        let answered = self.contents(opener).map_or(Ok(()), |opener| {
            opener.window_opened(&params, &contents, initial_loader)
        });
        self.add_or_close_opened(opener, contents, answered);
    }

    /// The window `opener`'s script opened, in the foreground, if its
    /// renderer was `answered`; else shut down, not shown.
    fn add_or_close_opened(
        &mut self,
        opener: TabId,
        mut contents: WebContents,
        answered: Result<(), SendError>,
    ) {
        if let Err(error) = answered {
            tracing::warn!(
                ?error,
                "a new window's answer didn't get to its opener; closed"
            );
            match &mut self.factory {
                Some(factory) => factory.destroy(&mut self.hosts, contents),
                None => {
                    contents.shutdown(&mut self.hosts);
                }
            }
            return;
        }
        self.add_opened(opener, contents, true);
    }

    /// Resolves a cross-tab `BeginNavigation` initiator (`InitiatedElsewhere`)
    /// across open tabs, enforcing same-renderer ownership
    /// (`RenderFrameHostImpl::FromFrameToken`).
    fn begin_initiated_elsewhere(&mut self, target: TabId, elsewhere: InitiatedElsewhere) {
        let sender_renderer = elsewhere.renderer();
        let found = self
            .tabs
            .iter()
            .chain(&self.others)
            .filter(|c| c.tab() != target)
            .find_map(|c| {
                let owner_renderer = c.renderer_of_local(elsewhere.initiator())?;
                Some((owner_renderer, c.initiator_state(elsewhere.initiator())?))
            });
        match found {
            Some((owner_renderer, state)) if owner_renderer == sender_renderer => {
                if let Some((contents, mut peers, hosts)) =
                    self.contents_peers_and_hosts_mut(target)
                {
                    contents.begin_initiated_elsewhere_with(
                        hosts,
                        &mut peers,
                        elsewhere,
                        Some(state),
                    );
                }
            }
            Some(_) => {
                let tabs = self.hosts.tabs_of(sender_renderer);
                self.bad_message_on(
                    tabs,
                    sender_renderer,
                    BadMessageReason::NavigationByUnknownFrame,
                );
            }
            None => {
                if let Some((contents, hosts)) = self.contents_and_hosts_mut(target) {
                    contents.begin_initiated_elsewhere(hosts, elsewhere, None);
                }
            }
        }
    }

    /// Inserts `contents`, opened from `opener`, into the tab strip right of
    /// `opener` and any tabs `opener` opened before
    /// (`TabStripModel::AddWebContents`), activating it if `foreground`.
    fn add_opened(&mut self, opener: TabId, mut contents: WebContents, foreground: bool) {
        let Some(opener_index) = self.tabs.position(|c| c.tab() == opener) else {
            return;
        };
        contents.set_mac(self.mac);
        contents.set_hit_test_regions(Arc::clone(&self.hit_test_regions));
        let tab = contents.tab();
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "index is a tab's at most, below a Vec's length"
        )]
        let index = {
            let mut index = opener_index + 1;
            while self
                .tabs
                .iter()
                .nth(index)
                .is_some_and(|c| self.openers.get(&c.tab()) == Some(&opener))
            {
                index += 1;
            }
            index
        };
        self.openers.insert(tab, opener);
        if foreground {
            let index = self.tabs.insert(index, contents);
            self.activate_tab(index);
        } else {
            self.insert_hidden(index, contents);
        }
    }

    /// Puts `contents`, hidden, in the tab strip at `index` behind the tab
    /// shown, as big as the tab shown.
    fn insert_hidden(&mut self, index: usize, mut contents: WebContents) {
        let shown = self.tabs.active().tab();
        let bounds = self
            .web_view(shown)
            .map(|view| view.bounds)
            .unwrap_or_default();
        if !bounds.is_empty() {
            contents.resize(bounds.size(), self.scale);
        }
        if let Some(rect) = self.window_screen_rect() {
            let view_rect = if bounds.is_empty() {
                rect
            } else {
                let scaled = bounds.to_f32().scale(1.0 / self.scale);
                RectF::new(
                    rect.x + scaled.x,
                    rect.y + scaled.y,
                    scaled.width,
                    scaled.height,
                )
            };
            contents.set_window_screen_rect(view_rect, rect, self.screen_info);
        }
        self.tabs.insert(index, contents);
    }

    /// A new tab after the others showing `url`, for what drives the
    /// browser (DevTools' `Target.createTarget`, which Chromium's
    /// `TargetHandler` opens with `chrome::AddTabAt`): shown, or behind the
    /// tab shown if `background`. `about:blank` is the initial entry, which
    /// the first navigation takes the place of, as on a new tab. `None` if
    /// no tab can be made.
    pub fn open_tab(&mut self, url: &str, background: bool) -> Option<TabId> {
        let tab = self.next_tab_id();
        let factory = self.factory.as_mut()?;
        let mut contents = match factory.create(&mut self.hosts, tab) {
            Ok(contents) => contents,
            Err(e) => {
                tracing::warn!("couldn't open a tab: {e}");
                return None;
            }
        };
        self.set_up(&mut contents);
        contents.set_mac(self.mac);
        contents.set_hit_test_regions(Arc::clone(&self.hit_test_regions));
        // Hidden before it shows anything, as `open_from`'s.
        if background {
            contents.was_hidden();
        }
        if url == "about:blank" {
            contents.navigate_initial(&mut self.hosts, url);
        } else {
            contents.navigate(&mut self.hosts, url);
        }
        if background {
            self.insert_hidden(self.tabs.count(), contents);
        } else {
            let index = self.tabs.append(contents);
            self.activate_tab(index);
        }
        self.sync_ui();
        self.update();
        Some(tab)
    }

    /// Closes `tab` as its close button does (`Target.closeTarget`): the
    /// last one closes the window. Whether there was such a tab.
    pub fn close(&mut self, tab: TabId) -> bool {
        let Some(index) = self.tabs.position(|contents| contents.tab() == tab) else {
            return false;
        };
        self.close_tab(index);
        self.sync_ui();
        self.update();
        true
    }

    /// Shows `tab` as clicking it in the tab strip does
    /// (`Target.activateTarget`). Whether there is such a tab.
    pub fn activate(&mut self, tab: TabId) -> bool {
        let Some(index) = self.tabs.position(|contents| contents.tab() == tab) else {
            return false;
        };
        self.activate_tab(index);
        self.sync_ui();
        self.update();
        true
    }

    /// `TabStripModel::CloseWebContentsAt`: the last tab closes the window
    /// instead.
    fn close_tab(&mut self, index: usize) {
        self.dismiss_bubble();
        if self.tabs.count() == 1 {
            self.close_requested = true;
            return;
        }
        let was_active = index == self.tabs.active_index();
        let Some(contents) = self.tabs.close(index) else {
            return;
        };
        let tab = contents.tab();
        let exited_fullscreen = if self.tab_fullscreen == Some(tab) {
            self.tab_fullscreen = None;
            self.fullscreen_bubble_until = None;
            true
        } else {
            false
        };
        if self.hovered_web_view == Some(tab) {
            self.hovered_web_view = None;
        }
        if self.wrap_next_take_focus == Some(tab) {
            self.wrap_next_take_focus = None;
        }
        // Back to the tab it was opened from, if it still is
        // (`DetermineNewSelectedIndex`); the tabs it opened forget it.
        let opener = self.openers.remove(&tab);
        self.openers.retain(|_, from| *from != tab);
        if was_active
            && let Some(opener) = opener
            && let Some(index) = self.tabs.position(|c| c.tab() == opener)
        {
            self.tabs.activate(index);
        }
        if self.captured == Some(Target::WebView(tab)) {
            self.captured = None;
        }
        match &mut self.factory {
            Some(factory) => factory.destroy(&mut self.hosts, contents),
            None => {
                let mut contents = contents;
                contents.shutdown(&mut self.hosts);
            }
        }
        if was_active {
            self.show_active_tab();
        } else if exited_fullscreen {
            self.relayout();
        }
    }

    /// Whether `tab`'s renderer has gone: its web view shows the sad tab,
    /// and no input goes to it.
    fn crashed(&self, tab: TabId) -> bool {
        self.contents(tab).is_some_and(WebContents::is_crashed)
    }

    /// Why, as far as its sad tab says.
    fn sad_tab_reason(&self, tab: TabId) -> sad_tab::Reason {
        let exit = self
            .contents(tab)
            .and_then(|contents| contents.renderer_exit(&self.hosts));
        sad_tab::Reason::of(exit)
    }

    /// `tab`'s sad tab, if its web view shows one.
    pub fn sad_tab_layout(&mut self, tab: TabId) -> Option<SadTabLayout> {
        if !self.crashed(tab) {
            return None;
        }
        let bounds = self.web_view(tab)?.bounds;
        let size = bounds.to_f32().scale(1.0 / self.scale).size();
        let reason = self.sad_tab_reason(tab);
        let (text, strings) = self.chrome.text_and_strings();
        Some(SadTabLayout::new(text, strings, size, reason))
    }

    fn web_view(&self, tab: TabId) -> Option<&WebView> {
        self.web_views.iter().find(|view| view.contents == tab)
    }

    /// The address field.
    pub fn omnibox(&self) -> &Omnibox {
        self.chrome.omnibox()
    }

    /// The address field's box, CSS px of the window.
    pub fn omnibox_rect(&self) -> RectF {
        self.chrome_rect(self.chrome.omnibox.any())
    }

    /// Where a view of the UI is, CSS px of the window.
    fn chrome_rect(&self, id: ui::AnyViewId) -> RectF {
        self.chrome.tree.absolute_bounds(id).unwrap_or_default()
    }

    /// Whether back and forward are enabled.
    pub fn history(&self) -> (bool, bool) {
        self.chrome.history()
    }

    /// What the UI's last frame changed, CSS px of the UI (`None`: all of
    /// it): only that is rastered again.
    pub fn chrome_invalidation_for_testing(&self) -> Option<&[RectF]> {
        self.chrome_invalidation.as_deref()
    }

    /// What of the UI is animated from now on: nothing, unless this says
    /// otherwise.
    pub fn set_animation_mode(&mut self, mode: ui::AnimationMode) {
        self.chrome.tree.set_animation_mode(mode);
    }

    pub fn animation_mode(&self) -> ui::AnimationMode {
        self.chrome.tree.animation_mode()
    }

    /// How many times the UI has been brought up to date, all told.
    pub fn ui_updates_for_testing(&self) -> u64 {
        self.ui_updates
    }

    /// How many buffers the UI's tiles have been drawn in, all told: few,
    /// as each comes back once Viz has its pixels.
    pub fn ui_buffers_made_for_testing(&self) -> usize {
        self.shared_images
            .upgrade()
            .map_or(0, |images| images.buffers_made())
    }

    /// The tab strip, in the horizontal layout.
    pub fn tab_strip(&self) -> &TabStrip {
        self.chrome
            .tab_strip()
            .expect("the horizontal layout has a tab strip")
    }

    /// Lays the window out with `layout` from now on, instead of in the
    /// horizontal or sidebar layout (`None`: in those again).
    pub fn set_layout(&mut self, layout: Option<CustomLayout>) {
        self.chrome.set_custom_layout(layout);
        self.relayout();
        self.update();
    }

    /// Lays the UI out `layout` from now on.
    pub fn set_ui_layout(&mut self, layout: UiLayout) {
        self.close_bubble();
        self.ui_layout = layout;
        self.relayout();
        self.update();
    }

    pub fn ui_layout(&self) -> UiLayout {
        self.ui_layout
    }

    /// The UI's language from now on (not the pages'): what is shown is said
    /// again in it, an open dialog and a sad tab too. An error page is a
    /// document: the next are in it.
    pub fn set_application_locale(&mut self, locale: &l10n::Locale) {
        self.chrome.set_application_locale(locale);
        self.hosts.set_application_locale(locale);
        self.update();
    }

    /// Paints the UI light or dark from now on (the pages are as they were).
    pub fn set_color_mode(&mut self, mode: ColorMode) {
        self.chrome.set_color_mode(mode);
        self.update();
    }

    pub fn color_mode(&self) -> ColorMode {
        self.chrome.color_mode()
    }

    /// Shows `web_contents` too, in a web view of its own after the others.
    /// Its frames go to Viz like the tab's: the caller has Viz send it
    /// `BeginFrame`s.
    pub fn add_web_view(&mut self, mut web_contents: WebContents) {
        web_contents.set_block_popups_override(self.block_popups_override);
        if let Some(enabled) = self.storage_access_prompts_override {
            web_contents.set_storage_access_prompt_enabled(enabled);
        }
        // The active tab's alone are shown: its script would wait for an
        // answer nobody is asked for.
        web_contents.set_javascript_dialogs_enabled(false);
        web_contents.set_external_protocol_handler(ExternalProtocolHandler::default());
        web_contents.set_mac(self.mac);
        web_contents.set_hit_test_regions(Arc::clone(&self.hit_test_regions));
        self.others.push(web_contents);
        self.relayout();
        self.update();
    }

    /// Stops showing `tab`, which isn't a tab but another web view's: its
    /// web contents, for the caller to shut down. The pointer's capture
    /// goes with it, and the focus goes back to the active tab.
    pub fn remove_web_view(&mut self, tab: TabId) -> Option<WebContents> {
        let index = self.others.iter().position(|c| c.tab() == tab)?;
        let contents = self.others.remove(index);
        if self.hovered_web_view == Some(tab) {
            self.hovered_web_view = None;
        }
        if self.wrap_next_take_focus == Some(tab) {
            self.wrap_next_take_focus = None;
        }
        if self.captured == Some(Target::WebView(tab)) {
            self.captured = None;
        }
        if self.focused == tab {
            self.focused = self.tabs.active().tab();
        }
        self.relayout();
        self.update();
        Some(contents)
    }

    /// In the active tab, as if typed in the address field: the field
    /// lets go of the keys and shows where the tab goes.
    pub fn navigate(&mut self, url: &str) {
        self.dismiss_bubble();
        self.tabs.active_mut().navigate(&mut self.hosts, url);
        self.chrome.blur_omnibox();
        self.sync_ui();
        // A debug URL may have changed what the tab shows (`about:crash`).
        self.update();
    }

    /// The window is `size` physical px at `scale`. Immediate path: clears any
    /// coalesced interactive resize and backpressure and submits a new frame
    /// right away (used for initial sizing, automation `SetBounds`, and window
    /// restore from empty size).
    pub fn resize(&mut self, size: Size, scale: f32) {
        self.pending_resize = None;
        let sidebar_changed = self.pending_sidebar_width.take().is_some_and(|width| {
            let width = self.sidebar_width_in_window(width);
            if width != self.sidebar_width {
                self.sidebar_width = width;
                true
            } else {
                false
            }
        });
        if (size, scale) == (self.size, self.scale) {
            if sidebar_changed {
                self.close_bubble();
                self.relayout();
                self.update();
            } else if !self.size.is_empty() {
                self.place_web_views(false);
                self.update();
            }
            self.update_ui_needs_begin_frame();
            return;
        }
        self.size = size;
        self.scale = scale;
        self.close_popup(PopupMenuResult::Canceled { by_press: false });
        self.close_bubble();
        self.relayout();
        let local_surface_id = self.local_surface_id_allocator.generate_id();
        self.compositor
            .set_viewport_rect_and_scale(size, scale, local_surface_id);
        self.update();
        self.update_ui_needs_begin_frame();
    }

    /// Schedules an interactive window resize (`size` physical px at `scale`)
    /// to flush on the next Viz `BeginFrame`, coalescing high-frequency OS
    /// resize and DPI-change events.
    ///
    /// Initial sizing from an empty (`0x0`) window bypasses coalescing so the
    /// first frame is submitted without waiting for a `BeginFrame`.
    pub fn schedule_resize(&mut self, size: Size, scale: f32) {
        if self.size.is_empty() {
            self.resize(size, scale);
            return;
        }
        if (size, scale) == (self.size, self.scale) {
            self.pending_resize = None;
            self.update_ui_needs_begin_frame();
            return;
        }
        if self.pending_resize == Some((size, scale)) {
            return;
        }
        self.pending_resize = Some((size, scale));
        self.update_ui_needs_begin_frame();
    }

    /// Whether an interactive window resize is coalesced and waiting for the
    /// next Viz `BeginFrame` before being flushed.
    pub fn has_pending_resize(&self) -> bool {
        self.pending_resize.is_some()
    }

    /// Handles a Viz `BeginFrame` for `BROWSER_FRAME_SINK`: ticks interactive
    /// resize backpressure deadlines, flushes coalesced window/sidebar resizes
    /// (and any deferred per-tab resize whose backpressure cleared), moves the
    /// UI's animations on, and always answers Viz with either a submitted
    /// `CompositorFrame` or `DidNotProduceFrame`.
    ///
    /// Returns `Some(new_size)` if the window output size changed on this
    /// frame so the caller can send `DisplayMsg::Resize(new_size)` on the same
    /// FIFO Viz channel immediately after the root frame.
    pub fn on_ui_begin_frame(&mut self, args: BeginFrameArgs) -> Option<Size> {
        for contents in self.tabs.iter_mut().chain(self.others.iter_mut()) {
            contents.tick_resize_backpressure();
        }

        let pending_resize = self.pending_resize.take();
        let pending_sidebar = self.pending_sidebar_width.take();

        let mut output_resized = None;
        let mut needs_update = false;

        if let Some((size, scale)) = pending_resize
            && (size, scale) != (self.size, self.scale)
        {
            if size != self.size {
                output_resized = Some(size);
            }
            self.size = size;
            self.scale = scale;
            self.close_popup(PopupMenuResult::Canceled { by_press: false });
            self.close_bubble();
            if let Some(width) = pending_sidebar {
                self.sidebar_width = self.sidebar_width_in_window(width);
            }
            self.relayout_interactive();
            let local_surface_id = self.local_surface_id_allocator.generate_id();
            self.compositor
                .set_viewport_rect_and_scale(size, scale, local_surface_id);
            needs_update = true;
        } else if let Some(width) = pending_sidebar {
            let width = self.sidebar_width_in_window(width);
            if width != self.sidebar_width {
                self.close_bubble();
                self.sidebar_width = width;
                self.relayout_interactive();
                needs_update = true;
            }
        }

        let mut flushed_deferred = false;
        for contents in self.tabs.iter_mut().chain(self.others.iter_mut()) {
            if contents.flush_deferred_resize() {
                flushed_deferred = true;
            }
        }
        if flushed_deferred {
            needs_update = true;
        }

        let animates = self.chrome.tree.wants_animation_frame();
        let _span = animates.then(|| trace_event::trace_event!("BrowserView::AnimateUi"));
        if animates {
            let moves = self.chrome.tree.is_moving();
            self.chrome
                .tree
                .animation_frame(args.frame_time, args.interval_ms);
            if moves {
                self.hover_ui_under_pointer();
            }
            self.end_web_view_fades();
        }

        let submitted = if needs_update {
            self.update()
        } else if animates {
            // What the UI shows of the tabs is as it was: only its tree
            // moved on.
            self.draw()
        } else {
            false
        };
        if !submitted {
            // Viz's `BeginFrameSource` marks this sink `pending` until it sees
            // either a submitted frame or `DidNotProduceFrame`.
            self.compositor.did_not_produce_frame();
        }
        self.update_ui_needs_begin_frame();
        output_resized
    }

    /// The pointer is still, and something of the UI may have come under it
    /// (aura's `WindowEventDispatcher::SynthesizeMouseMoveEvent`).
    fn hover_ui_under_pointer(&mut self) {
        if !self.pointer_in_window || self.captured.is_some() {
            return;
        }
        if let Some((Target::Chrome, position)) = self.hit_test(self.pointer) {
            self.leave_hovered_web_view(None);
            let modifiers = self.ui_modifiers();
            self.chrome.tree.pointer(ui::PointerEvent::Move {
                position,
                modifiers,
            });
            self.handle_ui_messages();
        }
    }

    fn wants_ui_begin_frame(&self) -> bool {
        self.pending_resize.is_some()
            || self.pending_sidebar_width.is_some()
            || self.chrome.tree.wants_animation_frame()
            || self
                .tabs
                .iter()
                .chain(self.others.iter())
                .any(WebContents::has_pending_resize_work)
    }

    fn update_ui_needs_begin_frame(&mut self) {
        let needs = self.wants_ui_begin_frame();
        self.compositor.set_needs_begin_frame(needs);
    }

    /// Lays the UI out again, puts the web views where it says, and tells
    /// each renderer its size (`RenderWidgetHostViewAura::SetBounds`). A new
    /// scale alone needs no new frame of the UI: its layer's tiles are
    /// rastered again at it.
    fn relayout(&mut self) {
        self.sync_ui();
        self.place_web_views(false);
        self.send_screen_rects();
    }

    /// Like [`Self::relayout`], using `WebContents::resize_interactive` so
    /// in-flight resize backpressure is preserved during continuous drags.
    fn relayout_interactive(&mut self) {
        self.sync_ui();
        self.place_web_views(true);
        self.send_screen_rects();
    }

    /// Like [`Self::relayout_interactive`], as the sidebar slides: each web
    /// view of another size now fades in at it over what it showed `before`,
    /// and its left edge stays beside the sidebar's.
    fn relayout_sliding(&mut self, before: Vec<(WebView, Vec<PlacedSurface>)>) {
        // Those that go on do so from how they are drawn now.
        let mut fades = std::mem::take(&mut self.web_view_fades);
        self.relayout_interactive();
        for (was, shown) in before {
            let tab = was.contents;
            let Some(&now) = self.web_view(tab) else {
                continue;
            };
            let Some(contents) = self.contents(tab) else {
                continue;
            };
            if now.bounds == was.bounds || now.bounds.is_empty() || contents.is_crashed() {
                continue;
            }
            fades.retain(|fade| fade.contents != tab);
            fades.push(WebViewFade::new(
                tab,
                now.bounds,
                contents.surface_id(),
                shown,
            ));
            let css = |x: i32| x as f32 / self.scale;
            let (from, to) = (css(was.bounds.x), css(now.bounds.x));
            self.chrome
                .update_web_view_slot(tab, |slot, ctx| slot.slide(from, to, ctx));
        }
        self.web_view_fades = fades;
        self.fade_in_web_views();
    }

    /// What each web view that shows a page shows now: its surface, over
    /// those of the sizes it was before, while it fades in.
    fn surfaces_by_web_view(&self) -> Vec<(WebView, Vec<PlacedSurface>)> {
        let shown = self.web_views.iter();
        shown
            .filter(|view| !view.bounds.is_empty() && !self.crashed(view.contents))
            .filter_map(|&view| {
                let tab = view.contents;
                let range = self.contents(tab)?.surface_range();
                let slot = self.chrome.web_view_slot(tab)?;
                let laid_out = view.bounds.x as f32;
                let left = slot.left().map_or(laid_out, |left| left * self.scale);
                let fade = self.web_view_fades.iter().find(|fade| fade.contents == tab);
                let before = fade.map_or(&[][..], WebViewFade::before).iter();
                let before = before.map(|&shown| PlacedSurface {
                    clip: right_of(shown.bounds, left),
                    ..shown
                });
                let current = PlacedSurface {
                    range,
                    bounds: view.bounds,
                    clip: right_of(view.bounds, left),
                    radius: view.radius,
                    opacity: slot.opacity(),
                    is_current: true,
                };
                Some((view, before.chain([current]).collect()))
            })
            .collect()
    }

    /// Has each web view that waits for a frame of its page at the size it is
    /// now fade it in, if Viz has it.
    fn fade_in_web_views(&mut self) {
        if self.web_view_fades.is_empty() {
            return;
        }
        for fade in &self.web_view_fades {
            let tab = fade.contents;
            let contents = self.tabs.iter().chain(&self.others);
            let mut contents = contents.filter(|contents| contents.tab() == tab);
            if contents.any(WebContents::has_frame_of_latest_size) {
                self.chrome
                    .update_web_view_slot(tab, |slot, ctx| slot.fade_in(ctx));
            }
        }
    }

    /// Forgets what the web views showed before that have faded in, or show
    /// something else by now.
    fn end_web_view_fades(&mut self) {
        let mut fades = std::mem::take(&mut self.web_view_fades);
        fades.retain_mut(|fade| {
            let tab = fade.contents;
            let goes_on = self.web_view(tab).is_some_and(|view| {
                self.contents(tab)
                    .is_some_and(|contents| fade.goes_on(view.bounds, contents.surface_id()))
            }) && self
                .chrome
                .web_view_slot(tab)
                .is_some_and(|slot| !slot.is_settled());
            if !goes_on {
                self.chrome
                    .update_web_view_slot(tab, |slot, _| slot.settle());
            }
            goes_on
        });
        self.web_view_fades = fades;
    }

    /// The web views where the UI lays them out now, each renderer told its
    /// size (`WebContents::resize` / `resize_interactive` skips the same one).
    /// A web view no more shown lets go of the pointer's capture.
    fn place_web_views(&mut self, interactive: bool) {
        let placed = self.chrome.web_views(self.scale);
        let scale = self.scale;
        self.web_views = placed
            .into_iter()
            .map(|(tab, bounds)| {
                if !bounds.is_empty()
                    && let Some(contents) = self.contents_mut(tab)
                {
                    if interactive {
                        contents.resize_interactive(bounds.size(), scale);
                    } else {
                        contents.resize(bounds.size(), scale);
                    }
                }
                WebView {
                    contents: tab,
                    bounds,
                    radius: self.chrome.web_view_radius(tab),
                }
            })
            .collect();
        self.end_web_view_fades();
        if let Some(Target::WebView(tab)) = self.captured
            && self.web_view(tab).is_none()
        {
            self.captured = None;
        }
        if let Some(tab) = self.hovered_web_view
            && self.web_view(tab).is_none()
        {
            self.leave_hovered_web_view(None);
        }
    }

    /// Updates the hosting monitor metrics supplied to each web contents via
    /// `UpdateScreenRects`.
    pub fn set_screen_info(&mut self, screen_info: Option<protocol::renderer::ScreenInfo>) {
        let screen_info = screen_info.map(protocol::renderer::ScreenInfo::sanitized);
        if self.screen_info == screen_info {
            return;
        }
        self.screen_info = screen_info;
        self.send_screen_rects();
    }

    /// The window moved (the platform's, or as what drives the browser
    /// asked): where it is on the screen now, CSS px.
    pub fn move_to(&mut self, origin: PointF) {
        self.origin = origin;
        self.send_screen_rects();
    }

    /// Where the window is on the screen, CSS px.
    pub fn origin(&self) -> PointF {
        self.origin
    }

    /// The window's rect on the screen, CSS px, once it has a size.
    fn window_screen_rect(&self) -> Option<RectF> {
        (!self.size.is_empty()).then(|| {
            RectF::new(
                self.origin.x,
                self.origin.y,
                self.size.width as f32 / self.scale,
                self.size.height as f32 / self.scale,
            )
        })
    }

    /// Tells every web contents' renderer where the web view and browser
    /// window sit on the screen and how big (`RenderWidgetHostViewAura::OnBoundsChanged`).
    fn send_screen_rects(&mut self) {
        let Some(window_rect) = self.window_screen_rect() else {
            return;
        };
        let screen_info = self.screen_info;
        let scale = self.scale;
        let to_view_rect = |bounds: gfx::Rect| {
            let scaled = bounds.to_f32().scale(1.0 / scale);
            if scaled.is_empty() {
                window_rect
            } else {
                RectF::new(
                    window_rect.x + scaled.x,
                    window_rect.y + scaled.y,
                    scaled.width,
                    scaled.height,
                )
            }
        };
        let fallback_view = self
            .web_view(self.tabs.active().tab())
            .map_or(window_rect, |view| to_view_rect(view.bounds));
        let view_rects: Vec<(TabId, RectF)> = self
            .web_views
            .iter()
            .map(|view| (view.contents, to_view_rect(view.bounds)))
            .collect();
        for contents in self.tabs.iter_mut().chain(&mut self.others) {
            let view_rect = view_rects
                .iter()
                .find(|(tab, _)| *tab == contents.tab())
                .map_or(fallback_view, |(_, rect)| *rect);
            contents.set_window_screen_rect(view_rect, window_rect, screen_info);
        }
    }

    /// What `point` (CSS px of the window) is over, and where it is in it:
    /// the web views from the top one down, then the UI (aura's
    /// `WindowTargeter`).
    fn hit_test(&self, point: PointF) -> Option<(Target, PointF)> {
        // Open chrome bubbles sit above both web views and the floating
        // sidebar, which is over the page too: each where it is drawn now.
        if self.chrome.is_over_page(point) {
            return Some((Target::Chrome, self.in_target(Target::Chrome, point)?));
        }
        // The page's dialog is over the page, under both.
        if self
            .dialog_rect()
            .is_some_and(|dialog| dialog.contains(point))
        {
            return Some((Target::Chrome, self.in_target(Target::Chrome, point)?));
        }
        let at = PointF::new(point.x * self.scale, point.y * self.scale);
        let target = self
            .web_views
            .iter()
            .rev()
            .find(|view| view.bounds.to_f32().contains(at))
            .map(|view| Target::WebView(view.contents))
            .or_else(|| {
                self.window_bounds()
                    .to_f32()
                    .contains(at)
                    .then_some(Target::Chrome)
            })?;
        Some((target, self.in_target(target, point)?))
    }

    /// The window, physical px: the UI's tree covers it, the web views
    /// over it.
    fn window_bounds(&self) -> Rect {
        Rect::new(0, 0, self.size.width, self.size.height)
    }

    /// The bounds of `target`, if it's still there.
    fn bounds_of(&self, target: Target) -> Option<Rect> {
        match target {
            Target::Chrome => Some(self.window_bounds()),
            Target::WebView(tab) => self.web_view(tab).map(|view| view.bounds),
        }
    }

    /// `point`, CSS px of the window, in `target`'s CSS px (aura's
    /// `ConvertLocationToTarget`): inside it or not, as for a captured one.
    fn in_target(&self, target: Target, point: PointF) -> Option<PointF> {
        let bounds = self.bounds_of(target)?;
        Some(PointF::new(
            (point.x * self.scale - bounds.x as f32) / self.scale,
            (point.y * self.scale - bounds.y as f32) / self.scale,
        ))
    }

    /// Where the pointer's events go: what has captured it, or else what
    /// it is over.
    fn pointer_target(&self) -> Option<(Target, PointF)> {
        match self.captured {
            Some(target) => Some((target, self.in_target(target, self.pointer)?)),
            None => self.hit_test(self.pointer),
        }
    }

    /// Where `tab`'s web view is, CSS px of the window.
    pub fn web_view_bounds(&self, tab: TabId) -> Option<RectF> {
        Some(self.web_view(tab)?.bounds.to_f32().scale(1.0 / self.scale))
    }

    /// `rect` in `tab`'s CSS px, in the window's: where its web view shows
    /// it (the other way from `in_target`).
    pub fn web_view_to_window(&self, tab: TabId, rect: RectF) -> Option<RectF> {
        let bounds = self.web_view_bounds(tab)?;
        Some(rect.offset(bounds.x, bounds.y))
    }

    /// Device pixels per CSS px.
    /// The window's size, physical px.
    pub fn size(&self) -> Size {
        self.size
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn set_modifiers(&mut self, modifiers: ModifiersState) {
        self.modifiers = modifiers;
    }

    /// The window became the active one, or stopped being it.
    pub fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
        if !focused {
            self.close_popup(PopupMenuResult::Canceled { by_press: false });
            // The user may look something up before they answer a prompt.
            if !self.is_storage_access_bubble_open() {
                self.close_bubble();
            }
        } else {
            self.dialog_protector.window_activated(Instant::now());
        }
        self.update();
    }

    /// Which page has the system's focus (Chromium's
    /// `RenderWidgetHostImpl::SetFocus`, which `WebContentsImpl` calls as
    /// views take and lose the focus): the web view that has the keys, if
    /// the window is active and neither the address field nor a dialog has
    /// them.
    fn sync_focus(&mut self) {
        let focused = (self.window_focused && !self.chrome.has_focus()).then_some(self.focused);
        for contents in self.tabs.iter_mut().chain(self.others.iter_mut()) {
            contents.set_focus(Some(contents.tab()) == focused);
        }
    }

    /// The pointer moved to `point`, CSS px of the window.
    pub fn pointer_moved(&mut self, point: PointF) {
        self.pointer = point;
        self.pointer_in_window = true;
        if let Some(popup) = &mut self.popup
            && (popup.contains(point) || self.pressed_in_popup)
        {
            if popup.mouse_move(point) {
                self.popup_dirty = true;
            }
            self.leave_hovered_web_view(None);
            self.update();
            return;
        }
        if let Some(menu) = &mut self.paste_menu {
            if menu.pointer_moved(point) {
                self.popup_dirty = true;
            }
            if menu.contains(point) || self.pressed_in_popup {
                self.leave_hovered_web_view(None);
                self.update();
                return;
            }
        }
        let target = self.pointer_target();
        if !matches!(target, Some((Target::Chrome, _))) {
            self.chrome.tree.pointer_left();
        }
        match target {
            Some((Target::Chrome, p)) => {
                self.leave_hovered_web_view(None);
                let modifiers = self.ui_modifiers();
                self.chrome.tree.pointer(ui::PointerEvent::Move {
                    position: p,
                    modifiers,
                });
                self.handle_ui_messages();
            }
            Some((Target::WebView(tab), p)) => {
                self.leave_hovered_web_view(Some(tab));
                self.hovered_web_view = Some(tab);
                let (buttons, modifiers) = (self.buttons, self.page_modifiers());
                if let Some(contents) = self.contents_mut(tab).filter(|c| !c.is_crashed()) {
                    contents.forward_input_event(InputEvent::MouseMove {
                        x: p.x,
                        y: p.y,
                        buttons,
                        modifiers,
                    });
                }
            }
            None => {
                self.leave_hovered_web_view(None);
            }
        }
        self.update();
    }

    /// A mouse button went down or up where the pointer is; a press the
    /// first of its series.
    pub fn mouse_input(&mut self, button: MouseButton, pressed: bool) {
        self.mouse_input_with_count(button, pressed, 1);
    }

    /// A mouse button went down or up where the pointer is. A press is the
    /// `click_count`th of its series (`mouse::ClickCounter`); a release
    /// has its press's.
    pub fn mouse_input_with_count(&mut self, button: MouseButton, pressed: bool, click_count: u32) {
        let index = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        };
        let click_count = if pressed {
            self.buttons |= button.buttons_bit();
            self.click_counts[index] = click_count;
            click_count
        } else {
            self.buttons &= !button.buttons_bit();
            self.click_counts[index]
        };
        // The dropdown takes the primary button over it, and its up after a
        // press in it; an up over it after a press elsewhere (on the select
        // that opened it) picks too. A press anywhere else closes it: on
        // the page by the renderer, which the press goes on to, and on the
        // browser's own parts here.
        if button == MouseButton::Left
            && let Some((popup_tab, inside)) = self
                .popup
                .as_ref()
                .map(|popup| (popup.tab(), popup.contains(self.pointer)))
        {
            let point = self.pointer;
            if pressed && inside {
                self.pressed_in_popup = true;
                if self
                    .popup
                    .as_mut()
                    .is_some_and(|popup| popup.mouse_move(point))
                {
                    self.popup_dirty = true;
                }
                self.update();
                return;
            }
            if !pressed && (self.pressed_in_popup || inside) {
                let in_popup = std::mem::take(&mut self.pressed_in_popup);
                if let Some(result) = self.popup.as_mut().and_then(|popup| popup.mouse_up(point)) {
                    self.close_popup(result);
                }
                if in_popup {
                    self.update();
                    return;
                }
            } else if pressed
                && !matches!(self.hit_test(point), Some((Target::WebView(tab), _)) if tab == popup_tab)
            {
                self.close_popup(PopupMenuResult::Canceled { by_press: true });
            }
        }
        // The paste menu takes every button that goes down on it, and its up.
        // One that goes down anywhere else closes it, and goes on.
        if let Some(menu) = &mut self.paste_menu {
            if pressed && menu.contains(self.pointer) {
                if button == MouseButton::Left {
                    menu.mouse_down(Instant::now(), self.pointer);
                    self.popup_dirty = true;
                }
                self.pressed_in_popup = true;
                self.update();
                return;
            }
            if pressed {
                self.close_paste_menu(false);
            } else if std::mem::take(&mut self.pressed_in_popup) {
                if button == MouseButton::Left && menu.mouse_up(self.pointer) {
                    self.close_paste_menu(true);
                }
                self.update();
                return;
            }
        }
        if pressed
            && let Some((bubble, _)) = self.bubble
            && !self.chrome.is_over_bubble(self.pointer)
        {
            let on_indicator = self
                .indicator_rect(bubble)
                .is_some_and(|icon| icon.contains(self.pointer));
            self.dismiss_bubble();
            self.sync_ui();
            if on_indicator {
                self.update();
                return;
            }
        }
        let hit = if self.captured.is_some() {
            self.pointer_target()
        } else {
            self.hit_test(self.pointer)
        };
        if pressed && self.captured.is_none() {
            self.captured = hit.map(|(target, _)| target);
        } else if !pressed && self.buttons == 0 {
            self.captured = None;
        }
        match hit {
            None => {}
            Some((Target::Chrome, position)) => {
                let (button, modifiers) = (ui_button(button), self.ui_modifiers());
                self.chrome.tree.pointer(if pressed {
                    ui::PointerEvent::Down {
                        position,
                        button,
                        click_count,
                        modifiers,
                    }
                } else {
                    ui::PointerEvent::Up {
                        position,
                        button,
                        click_count,
                        modifiers,
                    }
                });
                self.handle_ui_messages();
            }
            Some((Target::WebView(tab), p)) => {
                self.leave_hovered_web_view(Some(tab));
                self.hovered_web_view = Some(tab);
                // A press in a web view gives it the focus, from the
                // address field too.
                if pressed {
                    self.focused = tab;
                    self.chrome.blur_omnibox();
                }
                if self.crashed(tab) {
                    // Only its sad tab's button: the renderer has gone.
                    if button == MouseButton::Left
                        && let Some(layout) = self.sad_tab_layout(tab)
                    {
                        if pressed {
                            self.sad_tab.mouse_down(p, &layout);
                        } else if self.sad_tab.mouse_up(p, &layout) {
                            if let Some((contents, hosts)) = self.contents_and_hosts_mut(tab) {
                                contents.reload(hosts);
                            }
                            self.sync_ui();
                        }
                    }
                    self.update();
                    return;
                }
                let (x, y) = (p.x, p.y);
                let modifiers = self.page_modifiers();
                let buttons = self.buttons;
                if let Some(contents) = self.contents_mut(tab) {
                    contents.forward_input_event(if pressed {
                        InputEvent::MouseDown {
                            x,
                            y,
                            button,
                            buttons,
                            modifiers,
                            click_count,
                        }
                    } else {
                        InputEvent::MouseUp {
                            x,
                            y,
                            button,
                            buttons,
                            modifiers,
                            click_count,
                        }
                    });
                }
            }
        }
        if !pressed
            && self.buttons == 0
            && let Some(width) = self.pending_sidebar_width.take()
        {
            let width = self.sidebar_width_in_window(width);
            if width != self.sidebar_width {
                self.close_bubble();
                self.sidebar_width = width;
                self.relayout();
            }
        }
        self.update();
        self.update_ui_needs_begin_frame();
    }

    /// Schedules the sidebar `width` CSS px wide, as far as it may be in this
    /// window (`sidebar_width_in_window`), to flush on the next Viz
    /// `BeginFrame` (or immediately on mouse-up).
    fn resize_sidebar(&mut self, width: f32) {
        // What moves with the edge stays with the pointer.
        self.chrome.tree.finish_animations();
        let width = self.sidebar_width_in_window(width);
        if width == self.sidebar_width {
            self.pending_sidebar_width = None;
            self.update_ui_needs_begin_frame();
            return;
        }
        if self.pending_sidebar_width == Some(width) {
            return;
        }
        self.pending_sidebar_width = Some(width);
        self.update_ui_needs_begin_frame();
    }

    /// `width` as wide as the sidebar may be in this window: not narrower
    /// than the theme's least, not wider than its most nor half the window
    /// (in a window too narrow for both, half the window).
    fn sidebar_width_in_window(&self, width: f32) -> f32 {
        let theme = self.chrome.tree.theme();
        let least = theme.size(SizeToken::SidebarMinWidth);
        let most = theme
            .size(SizeToken::SidebarMaxWidth)
            .min(self.size.width as f32 / self.scale / 2.0);
        width.max(least).min(most)
    }

    /// The keys held, as the UI's events have them.
    fn ui_modifiers(&self) -> ui::Modifiers {
        let m = self.modifiers;
        ui::Modifiers {
            shift: m.shift_key(),
            ctrl: m.control_key(),
            alt: m.alt_key(),
            meta: m.super_key(),
        }
    }

    /// The user pressed OK (`accepts`) or Cancel on the active tab's dialog
    /// `id`.
    fn answer_dialog(&mut self, id: DialogId, accepts: bool) {
        let contents = self.tabs.active_mut();
        match id {
            DialogId::JavaScript(id) => {
                let reply = if accepts {
                    let typed = self.chrome.dialog_text().unwrap_or_default();
                    let user_input = protocol::bounded_dialog_text(typed);
                    JavaScriptDialogReply::Accepted { user_input }
                } else {
                    JavaScriptDialogReply::Canceled
                };
                contents.respond_javascript_dialog(id, reply);
            }
            DialogId::ExternalProtocol(id) => {
                let reply = if accepts {
                    ExternalProtocolReply::Open {
                        always: self.chrome.dialog_checked(),
                    }
                } else {
                    ExternalProtocolReply::Cancel
                };
                if !self.dialog_protector.is_possibly_unintended(Instant::now()) {
                    contents.respond_external_protocol_dialog(&self.hosts, id, reply);
                }
            }
        }
    }

    /// Does what the UI's views asked, in order.
    fn handle_ui_messages(&mut self) {
        for message in self.chrome.tree.take_messages() {
            match message {
                UiMessage::Command(command) => self.run(command),
                UiMessage::SelectTabById(tab) => {
                    if let Some(index) = self.tabs.position(|c| c.tab() == tab) {
                        self.run(Command::SelectTab(index));
                    }
                }
                UiMessage::CloseTabById(tab) => {
                    if let Some(index) = self.tabs.position(|c| c.tab() == tab) {
                        self.close_tab(index);
                        self.sync_ui();
                    }
                }
                UiMessage::ResizeSidebar(width) => self.resize_sidebar(width),
                UiMessage::Navigate(typed) => {
                    // When the omnibox displayed a 32 KiB prefix of a longer
                    // visible URL and the user pressed Enter without editing
                    // it, navigate to the full URL instead of the truncated
                    // prefix (matching Chromium's `OmniboxEditModel`).
                    let unmodified_truncated = self
                        .tabs
                        .active()
                        .visible_url()
                        .filter(|visible| {
                            let shown = crate::omnibox::display_url(visible);
                            shown.len() < visible.len() && typed == shown
                        })
                        .map(str::to_owned);
                    if let Some(url) = unmodified_truncated.or_else(|| fixup_url(&typed, &self.cwd))
                    {
                        self.chrome.blur_omnibox();
                        self.navigate(&url);
                    }
                }
                UiMessage::AcceptDialog(id) => self.answer_dialog(id, true),
                UiMessage::CancelDialog(id) => self.answer_dialog(id, false),
                UiMessage::OpenPopupBubble => self.open_bubble(Bubble::Popup),
                UiMessage::ClosePopupBubble => self.close_bubble(),
                UiMessage::SetPopupAllowed(allow) => {
                    self.tabs
                        .active_mut()
                        .set_popup_allowed_for_top_origin(allow);
                }
                UiMessage::OpenBlockedPopup(index) => {
                    self.close_bubble();
                    let opener = self.tabs.active().tab();
                    let popup = self
                        .tabs
                        .active_mut()
                        .take_blocked_popup(&self.hosts, index);
                    if let Some(params) = popup {
                        self.open_from(opener, params);
                    }
                }
                UiMessage::OpenStorageAccessBubble => self.open_bubble(Bubble::StorageAccess),
                UiMessage::CloseStorageAccessBubble => self.dismiss_bubble(),
                UiMessage::RespondStorageAccess(response) => {
                    self.close_bubble();
                    if let Some(change) = self
                        .tabs
                        .active_mut()
                        .respond_storage_access_prompt(&self.hosts, response)
                    {
                        self.permission_changed(&change);
                    }
                }
                UiMessage::SetStorageAccessAllowed {
                    embedded_site,
                    allowed,
                } => {
                    let decision = if allowed {
                        StorageAccessDecision::Allow
                    } else {
                        StorageAccessDecision::Deny
                    };
                    self.decide_storage_access(&embedded_site, decision);
                }
                UiMessage::OpenExternalProtocolBubble => {
                    self.open_bubble(Bubble::ExternalProtocol);
                }
                UiMessage::CloseExternalProtocolBubble => self.close_bubble(),
                UiMessage::DisallowExternalProtocol(permission) => {
                    let settings = self.tabs.active().content_settings();
                    settings.set_external_protocol_allowed(&permission, false);
                }
                UiMessage::ClearStorageAccessEntry(embedded_site) => {
                    self.decide_storage_access(&embedded_site, StorageAccessDecision::Prompt);
                    if self.storage_access_indicator() == StorageAccessIndicator::Hidden {
                        self.close_bubble();
                    }
                }
            }
        }
    }

    /// The keys held, as the page's events have them.
    fn page_modifiers(&self) -> Modifiers {
        let m = self.modifiers;
        Modifiers {
            shift: m.shift_key(),
            ctrl: m.control_key(),
            alt: m.alt_key(),
            meta: m.super_key(),
        }
    }

    /// A wheel or touchpad scroll where the pointer is: to what it is over,
    /// whatever has captured it.
    pub fn wheel(&mut self, delta: ScrollDelta) {
        self.wheel_with_phase(delta, protocol::input::WheelPhase::None);
    }

    /// A wheel or touchpad scroll with its OS gesture phase (`TouchPhase`).
    pub fn wheel_with_phase(&mut self, delta: ScrollDelta, phase: protocol::input::WheelPhase) {
        // Over the dropdown, it scrolls its rows; anywhere else it closes
        // it, and goes on.
        if let Some(popup) = &mut self.popup {
            if popup.contains(self.pointer) {
                let dy = match delta {
                    ScrollDelta::Pixels { y, .. } => y,
                    ScrollDelta::Lines { y, .. } => y * popup.row_height_px(),
                };
                if popup.wheel(dy) {
                    self.popup_dirty = true;
                    self.update();
                }
                return;
            }
            self.close_popup(PopupMenuResult::Canceled { by_press: false });
            self.update();
        }
        if let Some(menu) = &self.paste_menu {
            if menu.contains(self.pointer) {
                return;
            }
            self.close_paste_menu(false);
            self.update();
        }
        // Over the UI, to what scrolls there.
        if let Some((Target::Chrome, p)) = self.hit_test(self.pointer) {
            let modifiers = self.ui_modifiers();
            self.chrome.tree.pointer(ui::PointerEvent::Wheel {
                position: p,
                delta: compositor::wheel_scroll_delta(delta),
                modifiers,
            });
            self.handle_ui_messages();
            self.update();
            return;
        }
        let (buttons, modifiers) = (self.buttons, self.page_modifiers());
        if let Some((Target::WebView(tab), p)) = self.hit_test(self.pointer)
            && let Some(contents) = self.contents_mut(tab).filter(|c| !c.is_crashed())
        {
            contents.forward_input_event(InputEvent::MouseWheel {
                x: p.x,
                y: p.y,
                delta,
                phase,
                buttons,
                modifiers,
            });
        }
    }

    /// A key went down or up. The browser's shortcuts, and the address
    /// field or the page's dialog (while it has the keys), take what they
    /// want; any other key goes to the web view that has the keys (its
    /// key-up too, if its key-down went there). Tab in the address field
    /// moves into the page: to its first focusable element (its last with
    /// Shift+Tab), or to the dialog over it. The keys
    /// are listed for users in the crate's README.md ("鍵盤和滑鼠"); keep
    /// it in step.
    pub fn key(&mut self, input: &KeyInput) {
        // Every key that goes down goes to the dropdown while it is open
        // (one that went down in the page still goes up there).
        if input.pressed
            && let Some(popup) = &mut self.popup
        {
            let event = keyboard::keyboard_event(input, self.modifiers);
            match popup.key(&event.key, self.modifiers.alt_key()) {
                KeyOutcome::Open => self.popup_dirty = true,
                KeyOutcome::Closed(result) => self.close_popup(result),
            }
            self.update();
            return;
        }
        if input.pressed
            && let Some(menu) = &mut self.paste_menu
        {
            let event = keyboard::keyboard_event(input, self.modifiers);
            match menu.key(&event.key, Instant::now()) {
                PasteMenuKey::Open => self.popup_dirty = true,
                PasteMenuKey::Picked => self.close_paste_menu(true),
                PasteMenuKey::Closed => self.close_paste_menu(false),
            }
            self.update();
            return;
        }
        if input.pressed && self.bubble.is_some() && input.logical == Key::Named(NamedKey::Escape) {
            self.dismiss_bubble();
            self.sync_ui();
            self.update();
            return;
        }
        // Browser-level Escape unconditionally exits tab fullscreen before the
        // page can intercept or `preventDefault()` it (Chromium's
        // `ExclusiveAccessManager::HandleUserKeyEvent`). Auto-repeats are
        // ignored so only a fresh Escape press triggers exit.
        if input.pressed
            && self.tab_fullscreen.is_some()
            && input.logical == Key::Named(NamedKey::Escape)
        {
            if !input.repeat {
                self.exit_tab_fullscreen();
            }
            return;
        }
        if !input.pressed {
            let event = keyboard::keyboard_event(input, self.modifiers);
            if self.keys_down_in_page.remove(&input.physical)
                && let Some(contents) = self.contents_mut(self.focused).filter(|c| !c.is_crashed())
            {
                contents.forward_input_event(InputEvent::Key(event));
            }
            return;
        }
        let key = &input.logical;
        let omnibox_focused = self.chrome.omnibox_focused();
        let in_field = if self.chrome.has_focus() {
            omnibox_focused || self.chrome.dialog_field_focused()
        } else {
            self.contents(self.focused)
                .is_some_and(|c| !c.is_crashed() && c.text_input_state().editable)
        };
        if let Some(command) = command_for(key, self.modifiers, self.mac, in_field) {
            self.run(command);
            return;
        }
        if self.chrome.has_focus() {
            let m = self.modifiers;
            if omnibox_focused
                && *key == Key::Named(NamedKey::Tab)
                && !(m.super_key() || m.control_key() || m.alt_key())
            {
                // `BrowserView` hands the focus to the web contents, which
                // gives it to the page's first (or last) element
                // (`WebContentsImpl::FocusThroughTabTraversal`).
                self.chrome.blur_omnibox();
                self.update();
                if !self.chrome.has_focus()
                    && let Some(contents) =
                        self.contents_mut(self.focused).filter(|c| !c.is_crashed())
                {
                    contents.set_initial_focus(m.shift_key());
                }
                return;
            }
            // Every key goes to the field or the dialog that has them, used
            // or not.
            let event = keyboard::ui_key_event(input, self.modifiers);
            self.chrome.tree.key(&event);
            // Escape in the field of the floating sidebar puts it away too,
            // as Enter does.
            if self.sidebar_floating
                && event.pressed
                && event.key == ui::Key::Named(ui::NamedKey::Escape)
            {
                self.chrome.blur_omnibox();
            }
            self.handle_ui_messages();
            self.update();
            return;
        }
        let event = keyboard::keyboard_event(input, self.modifiers);
        let Some(contents) = self.contents_mut(self.focused).filter(|c| !c.is_crashed()) else {
            return;
        };
        contents.forward_input_event(InputEvent::Key(event));
        self.keys_down_in_page.insert(input.physical);
    }

    /// Marks `tab`'s next `TakeFocus` as originating from direct page key
    /// injection (`Input.dispatchKeyEvent` or WebDriver `ElementSendKeys`),
    /// which bypasses browser chrome, so sequential focus traversal wraps
    /// within the page instead of trapping focus in the address field.
    pub fn wrap_next_take_focus(&mut self, tab: TabId) {
        self.wrap_next_take_focus = Some(tab);
    }

    /// The page gave the focus back (`RendererHostMsg::TakeFocus`, Tab
    /// past its last or first focusable element): the address field takes
    /// it, as Chrome's toolbar does.
    fn take_focus(&mut self, tab: TabId) {
        if tab == self.focused {
            self.chrome.focus_omnibox();
        }
    }

    /// `Ime::Preedit`, routed to the address field or the page's dialog when
    /// focused or to the focused web view's active local root otherwise.
    pub fn ime_preedit(&mut self, text: &str, cursor: Option<(usize, usize)>) {
        if self.chrome.has_focus() {
            self.chrome.tree.ime(&ui::ImeEvent::Preedit {
                text: text.to_owned(),
                cursor,
            });
            self.update();
            return;
        }
        if let Some(contents) = self.contents_mut(self.focused).filter(|c| !c.is_crashed()) {
            let bounded = protocol::input::bounded_ime_text(text);
            let max_len = u32::try_from(bounded.len()).unwrap_or(u32::MAX);
            let cursor = cursor.map(|(start, end)| {
                let s = u32::try_from(start).unwrap_or(u32::MAX).min(max_len);
                let e = u32::try_from(end).unwrap_or(u32::MAX).min(max_len);
                (s.min(e), s.max(e))
            });
            contents.forward_input_event(InputEvent::ImePreedit {
                text: bounded,
                cursor,
            });
        }
    }

    /// `Ime::Commit`, routed to the address field or the page's dialog when
    /// focused or to the focused web view's active local root otherwise.
    pub fn ime_commit(&mut self, text: &str) {
        if self.chrome.has_focus() {
            self.chrome.tree.ime(&ui::ImeEvent::Commit(text.to_owned()));
            self.update();
            return;
        }
        if let Some(contents) = self.contents_mut(self.focused).filter(|c| !c.is_crashed()) {
            let bounded = protocol::input::bounded_ime_text(text);
            contents.forward_input_event(InputEvent::ImeCommit { text: bounded });
        }
    }

    pub fn run(&mut self, command: Command) {
        match command {
            Command::Back => {
                self.tabs.active_mut().go_back(&mut self.hosts);
            }
            Command::Forward => {
                self.tabs.active_mut().go_forward(&mut self.hosts);
            }
            Command::Reload => self.tabs.active_mut().reload(&mut self.hosts),
            Command::ReloadBypassingCache => self
                .tabs
                .active_mut()
                .reload_bypassing_cache(&mut self.hosts),
            Command::FocusLocation => {
                if self.tab_fullscreen.is_none() {
                    self.chrome.focus_omnibox();
                }
            }
            Command::NewTab => self.new_tab(),
            Command::CloseTab => self.close_tab(self.tabs.active_index()),
            Command::NextTab => self.activate_tab(self.tabs.next_index()),
            Command::PreviousTab => self.activate_tab(self.tabs.previous_index()),
            Command::SelectTab(index) => self.activate_tab(index),
            Command::SelectLastTab => self.activate_tab(self.tabs.last_index()),
            Command::ToggleSidebar => {
                self.close_bubble();
                self.ui_layout = match self.ui_layout {
                    UiLayout::Horizontal => UiLayout::Sidebar,
                    UiLayout::Sidebar => UiLayout::Horizontal,
                };
                self.relayout();
            }
            // Nothing to collapse across the top.
            Command::ToggleSidebarCollapsed if self.ui_layout == UiLayout::Sidebar => {
                self.close_bubble();
                let before = self.surfaces_by_web_view();
                self.sidebar_collapsed = !self.sidebar_collapsed;
                if self.animation_mode() == ui::AnimationMode::Off {
                    self.relayout();
                } else {
                    self.relayout_sliding(before);
                }
            }
            Command::ToggleSidebarCollapsed => {}
        }
        self.sync_ui();
        self.update();
    }

    /// An event from a renderer process or a tab's navigation, on the UI
    /// thread: routed to the owning tab(s), returning the renderer messages
    /// delivered to live renderers for automation observers. A renderer
    /// that wasn't responding may be again: what it hadn't answered may be
    /// in it.
    pub fn on_contents_event(
        &mut self,
        tab: Option<TabId>,
        event: ContentsEvent,
    ) -> Vec<(TabId, RendererHostMsg)> {
        let delivered = self.route_contents_event(tab, event);
        if self.hosts.any_unresponsive() {
            self.check_responsiveness(Instant::now());
        }
        delivered
    }

    fn route_contents_event(
        &mut self,
        tab: Option<TabId>,
        event: ContentsEvent,
    ) -> Vec<(TabId, RendererHostMsg)> {
        match event {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => {
                // A renderer's message the IO thread posted here.
                let _span = trace_event::trace_event!("Receive", message = %Named(&msg));
                match self.hosts.route(renderer, local_root, &msg) {
                    Route::LocalRoot {
                        tab,
                        local_root: routed_root,
                        ..
                    } => {
                        let is_main_root = self.contents(tab).is_some_and(|contents| {
                            contents.frame_tree().root_local_token() == routed_root
                        });
                        if self
                            .contents(tab)
                            .is_some_and(|contents| contents.has_renderer(renderer))
                        {
                            self.on_renderer_message_for_root(
                                tab,
                                renderer,
                                Some(routed_root),
                                &msg,
                            );
                            self.forget_replaced_renderer(tab);
                            // Forward main local-root messages plus frame commit
                            // updates (which carry explicit `LocalFrameToken`s);
                            // keep subframe local-root `DidFinishLoad` /
                            // `ReftestWaitEnded` from resolving tab-level load
                            // waits, and fold raw `VisualStateReady`,
                            // `InputEventAck`, `IdleFrameReady`, and internal
                            // `HitTestResult` replies into `WebContents`'s
                            // aggregated `ContentsEvent`s.
                            if matches!(
                                msg,
                                RendererHostMsg::VisualStateReady { .. }
                                    | RendererHostMsg::InputEventAck { .. }
                                    | RendererHostMsg::IdleFrameReady { .. }
                                    | RendererHostMsg::HitTestResult { .. }
                                    | RendererHostMsg::RequestClipboardPaste { .. }
                                    | RendererHostMsg::ClipboardPasteAck { .. }
                                    | RendererHostMsg::WriteClipboard { .. }
                                    | RendererHostMsg::UpdateTextInputState(_)
                                    | RendererHostMsg::SelectionFocusClaimed
                                    | RendererHostMsg::TakeFocus { .. }
                                    | RendererHostMsg::AdvanceFocusIntoRemote { .. }
                                    | RendererHostMsg::DidAdvanceFocus { .. }
                            ) || matches!(
                                &msg,
                                RendererHostMsg::DidFinishLoad { navigation_id, .. }
                                    | RendererHostMsg::ReftestWaitEnded { navigation_id, .. }
                                    if !self.contents(tab).is_some_and(|contents| {
                                        contents.is_verified_main_navigation(
                                            renderer,
                                            Some(routed_root),
                                            *navigation_id,
                                        )
                                    })
                            ) {
                                Vec::new()
                            } else if let RendererHostMsg::DevToolsMessage { session, .. } = &msg {
                                // Every local root (including the main root)
                                // must own `session` and not be replying to a
                                // browser-internal breakpoint replay.
                                let forward = self.contents_mut(tab).is_some_and(|contents| {
                                    !contents.take_last_devtools_message_swallowed()
                                        && contents.devtools_session_is_at(
                                            session,
                                            renderer,
                                            Some(routed_root),
                                        )
                                });
                                if forward {
                                    vec![(tab, msg)]
                                } else {
                                    Vec::new()
                                }
                            } else if is_main_root
                                || matches!(
                                    msg,
                                    RendererHostMsg::DidCommitNavigation { .. }
                                        | RendererHostMsg::DidCommitSameDocumentNavigation { .. }
                                )
                            {
                                vec![(tab, msg)]
                            } else {
                                Vec::new()
                            }
                        } else {
                            Vec::new()
                        }
                    }
                    Route::Renderer(tabs) => {
                        self.hosts.handle_process_message(renderer, &msg);
                        let mut delivered = Vec::new();
                        for tab in tabs {
                            if self
                                .contents(tab)
                                .is_some_and(|contents| contents.has_renderer(renderer))
                            {
                                self.on_renderer_message_from(tab, renderer, &msg);
                                self.forget_replaced_renderer(tab);
                                delivered.push((tab, msg.clone()));
                            }
                        }
                        delivered
                    }
                    Route::EveryTab => {
                        self.hosts.handle_process_message(renderer, &msg);
                        let tabs: Vec<TabId> = self
                            .tabs
                            .iter()
                            .chain(&self.others)
                            .map(WebContents::tab)
                            .collect();
                        let mut delivered = Vec::new();
                        for tab in tabs {
                            let hosted = self
                                .contents(tab)
                                .is_some_and(|contents| contents.has_renderer(renderer));
                            self.on_renderer_message_from(tab, renderer, &msg);
                            if !hosted {
                                continue;
                            }
                            self.forget_replaced_renderer(tab);
                            // Frame lifecycle and port retirement epoch acks are
                            // internal browser bookkeeping and not forwarded to
                            // automation observers.
                            if matches!(
                                msg,
                                RendererHostMsg::AckFrameLifecycleEpoch(_)
                                    | RendererHostMsg::AckPortEpoch(_)
                            ) {
                                continue;
                            }
                            // A child OOPIF renderer crashing leaves the main
                            // tab alive; only forward `RendererGone` to
                            // automation observers when the main frame crashed.
                            if !matches!(msg, RendererHostMsg::RendererGone) || self.crashed(tab) {
                                delivered.push((tab, msg.clone()));
                            }
                        }
                        delivered
                    }
                    Route::Bad(tabs, reason) => {
                        self.bad_message_on(tabs, renderer, reason);
                        Vec::new()
                    }
                    Route::Retired | Route::Gone => Vec::new(),
                }
            }
            ContentsEvent::BadMessage { renderer, reason } => {
                let tabs = self.hosts.tabs_of(renderer);
                self.bad_message_on(tabs, renderer, reason);
                Vec::new()
            }
            ContentsEvent::SharedWorkerScriptFetched {
                worker,
                result,
                body_pipe,
            } => {
                self.hosts
                    .on_shared_worker_script_fetched(worker, *result, body_pipe);
                Vec::new()
            }
            ContentsEvent::SharedWorkerScriptEnded { worker, status } => {
                self.hosts.on_shared_worker_script_ended(worker, status);
                Vec::new()
            }
            ContentsEvent::SharedWorkerScriptViolations { worker, violations } => {
                self.hosts
                    .on_shared_worker_script_violations(worker, &violations);
                Vec::new()
            }
            // For DevTools.
            ContentsEvent::NavigationStarted(_) => Vec::new(),
            // Aggregated visual state confirmed by Viz across all live
            // unthrottled local roots: deliver to automation observers.
            ContentsEvent::VisualStateReady {
                request_id,
                frame_token,
            } => tab
                .map(|tab| {
                    vec![(
                        tab,
                        RendererHostMsg::VisualStateReady {
                            request_id,
                            frame_token,
                        },
                    )]
                })
                .unwrap_or_default(),
            // Aggregated input acknowledgment across all local roots (including
            // coalesced moves, synthetic MouseLeave, and crash/detach drains).
            ContentsEvent::InputEventAck { frame_token, .. } => tab
                .map(|tab| {
                    vec![(
                        tab,
                        RendererHostMsg::InputEventAck {
                            frame_token,
                            wheel_outcome: None,
                            key_scroll: None,
                        },
                    )]
                })
                .unwrap_or_default(),
            // The automation's, which takes them as they come: only the
            // test harness asks for an idle frame.
            ContentsEvent::VisualStateFailed { .. }
            | ContentsEvent::TestReportDelivered { .. }
            | ContentsEvent::IdleFrameReady { .. }
            | ContentsEvent::IdleFrameFailed => Vec::new(),
            // The `GpuHost`'s, which `BrowserWindow` takes before the view, or
            // has answer with what the view knows.
            ContentsEvent::Gpu(_) | ContentsEvent::AsksForWebGl { .. } => Vec::new(),
            // Latest Viz aggregated hit-test snapshot for cross-process routing.
            ContentsEvent::HitTestRegions(regions) => {
                self.set_hit_test_regions(regions);
                Vec::new()
            }
            // Sequential focus traversal exited the entire tab's frame tree
            // (directly from main frame or bubbled out of an OOPIF).
            ContentsEvent::TakeFocus { reverse } => {
                if let Some(tab) = tab {
                    if self.wrap_next_take_focus == Some(tab) || self.tab_fullscreen.is_some() {
                        if self.wrap_next_take_focus == Some(tab) {
                            self.wrap_next_take_focus = None;
                        }
                        if let Some(contents) = self.contents_mut(tab) {
                            contents.set_initial_focus(reverse);
                        }
                        return vec![(tab, RendererHostMsg::TakeFocus { reverse })];
                    }
                    self.take_focus(tab);
                    self.sync_ui();
                    self.update();
                    return vec![(tab, RendererHostMsg::TakeFocus { reverse })];
                }
                Vec::new()
            }
            ContentsEvent::ReadClipboard { token } => {
                if let Some(tab) = tab {
                    let text = self.chrome.read_clipboard();
                    if let Some(contents) = self.contents_mut(tab) {
                        contents.deliver_clipboard_paste(token, text);
                    }
                }
                Vec::new()
            }
            ContentsEvent::WriteClipboard { text, origin } => {
                self.write_clipboard_from(tab, origin.as_ref(), &text);
                Vec::new()
            }
            ContentsEvent::WriteClipboardText {
                request,
                origin,
                text,
            } => {
                let written = self.write_clipboard_from(tab, Some(&origin), &text);
                if let Some(contents) = tab.and_then(|tab| self.contents(tab)) {
                    contents.clipboard_text_written(request, written);
                }
                Vec::new()
            }
            ContentsEvent::ReadClipboardText(read) => {
                if let Some(tab) = tab {
                    self.read_clipboard_for(tab, &read);
                }
                Vec::new()
            }
            ContentsEvent::ClipboardReadDismissed => {
                if self
                    .paste_menu
                    .as_ref()
                    .is_some_and(|menu| Some(menu.tab()) == tab)
                {
                    self.close_paste_menu(false);
                    self.update();
                }
                Vec::new()
            }
            ContentsEvent::TextInputStateChanged(_) => Vec::new(),
            ContentsEvent::FullscreenChanged(active) => {
                if let Some(tab) = tab {
                    if active {
                        if tab == self.tabs.active().tab() {
                            self.enter_tab_fullscreen(tab, Instant::now());
                        } else if let Some(contents) = self.contents_mut(tab) {
                            contents.exit_fullscreen();
                        }
                    } else if self.tab_fullscreen == Some(tab) {
                        self.exit_tab_fullscreen_ui();
                    }
                }
                Vec::new()
            }
            ContentsEvent::StorageAccessPrompt { .. } => {
                if tab == Some(self.tabs.active().tab()) {
                    self.open_bubble(Bubble::StorageAccess);
                }
                Vec::new()
            }
            ContentsEvent::StorageAccessPromptDismissed => {
                if tab == Some(self.tabs.active().tab()) {
                    self.close_storage_access_bubble();
                }
                Vec::new()
            }
            ContentsEvent::LeftEmpty => {
                // The last tab stays, as closing it closes the window. A page
                // may have gone somewhere in the tab since.
                if let Some(tab) = tab
                    && self.tabs.count() > 1
                    && self.contents(tab).is_some_and(WebContents::is_left_empty)
                {
                    self.close(tab);
                }
                Vec::new()
            }
            // A navigation's (or FirstFrame / FrameTokenChanged): its commit
            // may be in another renderer. A dialog's, which may let one go
            // on. That another program opened a URL.
            event => {
                let Some(tab) = tab else {
                    return Vec::new();
                };
                let is_shown_changed = matches!(
                    event,
                    ContentsEvent::JavaScriptDialogChanged
                        | ContentsEvent::ExternalProtocolStateChanged
                );
                let is_frame_token_changed = matches!(event, ContentsEvent::FrameTokenChanged(..));
                let was_resize_pending = self
                    .contents(tab)
                    .is_some_and(WebContents::is_resize_ack_pending);
                if let Some((contents, mut peers, hosts)) = self.contents_peers_and_hosts_mut(tab) {
                    contents.on_navigation_event_with(hosts, &mut peers, event);
                }
                if is_frame_token_changed {
                    self.fade_in_web_views();
                }
                let cleared_resize_ack = is_frame_token_changed
                    && was_resize_pending
                    && self
                        .contents(tab)
                        .is_some_and(|c| !c.is_resize_ack_pending());
                if is_shown_changed {
                    self.update();
                }
                if cleared_resize_ack
                    && self
                        .contents_mut(tab)
                        .is_some_and(WebContents::flush_deferred_resize)
                {
                    // Pipeline the next deferred resize to the renderer
                    // immediately when Viz activates the previous
                    // `LocalSurfaceId` (Chromium's
                    // `RenderWidgetHostImpl::OnRenderFrameMetadataChangedAfterActivation`
                    // calling `SynchronizeVisualProperties`), so it arrives
                    // before the next `BeginFrame` instead of waiting an extra
                    // UI tick and alternating odd/even frames.
                    self.update();
                }
                self.forget_replaced_renderer(tab);
                self.update_ui_needs_begin_frame();
                Vec::new()
            }
        }
    }

    /// Ends `renderer` for every tab in `tabs` that still uses it after a bad
    /// message, clearing UI state owned by that renderer.
    fn bad_message_on(&mut self, tabs: Vec<TabId>, renderer: RendererId, reason: BadMessageReason) {
        self.hosts.kill_renderer(renderer, reason);
        let mut any = false;
        for tab in tabs {
            if let Some((contents, hosts)) = self.contents_and_hosts_mut(tab)
                && contents.has_renderer(renderer)
            {
                contents.received_bad_message_from(hosts, renderer, reason);
                if contents.is_crashed() {
                    if self.captured == Some(Target::WebView(tab)) {
                        self.captured = None;
                    }
                    if self.hovered_web_view == Some(tab) {
                        self.hovered_web_view = None;
                    }
                    if tab == self.tabs.active().tab() {
                        self.close_bubble();
                    }
                    if self.tab_fullscreen == Some(tab) {
                        self.tab_fullscreen = None;
                        self.fullscreen_bubble_until = None;
                        self.relayout();
                    }
                }
                any = true;
            }
        }
        if any {
            self.sync_ui();
            self.update();
        }
    }

    /// What the UI keeps of `tab`'s renderer goes if another has taken its
    /// place (a navigation to another site): its cursor, the pointer's
    /// capture, and its dropdown, which closes without an answer (the
    /// renderer that asked for it is no more).
    fn forget_replaced_renderer(&mut self, tab: TabId) {
        if !self
            .contents_mut(tab)
            .is_some_and(WebContents::take_renderer_replaced)
        {
            return;
        }
        if self.captured == Some(Target::WebView(tab)) {
            self.captured = None;
        }
        if self.popup.as_ref().is_some_and(|popup| popup.tab() == tab) {
            self.popup = None;
            self.pressed_in_popup = false;
            self.popup_dirty = true;
        }
        self.sync_ui();
        self.update();
    }

    /// A message from `tab`'s main renderer, on the UI thread. A tab whose
    /// renderer has gone is closed (Chrome shows its sad tab instead).
    pub fn on_renderer_message(&mut self, tab: TabId, msg: &RendererHostMsg) {
        let Some(renderer) = self.contents(tab).map(WebContents::renderer_id) else {
            return;
        };
        let main_root = self
            .contents(tab)
            .map(|contents| contents.frame_tree().root_local_token());
        self.on_renderer_message_for_root(tab, renderer, main_root, msg);
    }

    /// A message from `renderer` belonging to `tab`, on the UI thread.
    pub fn on_renderer_message_from(
        &mut self,
        tab: TabId,
        renderer: RendererId,
        msg: &RendererHostMsg,
    ) {
        self.on_renderer_message_for_root(tab, renderer, None, msg);
    }

    /// A message from `renderer` scoped to `local_root` belonging to `tab`.
    pub fn on_renderer_message_for_root(
        &mut self,
        tab: TabId,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: &RendererHostMsg,
    ) {
        let Some((contents, mut peers, hosts)) = self.contents_peers_and_hosts_mut(tab) else {
            return;
        };
        contents.on_renderer_message_for_root_with(hosts, &mut peers, renderer, local_root, msg);
        drop(peers);
        let opened = contents.take_opened();
        let new_windows = contents.take_new_windows();
        let initiated_elsewhere = contents.take_initiated_elsewhere();
        let close_requested = contents.take_close_requested();
        let focus_requested =
            matches!(msg, RendererHostMsg::RequestFocus) && contents.take_focus_requested();
        for params in opened {
            self.open_from(tab, params);
        }
        for params in new_windows {
            self.open_window(tab, params);
        }
        for elsewhere in initiated_elsewhere {
            self.begin_initiated_elsewhere(tab, elsewhere);
        }
        // What its script asked of another tab's window (what opened it,
        // or one it opened): that tab closes, or comes to the front.
        if matches!(
            msg,
            RendererHostMsg::RouteCloseEvent { .. } | RendererHostMsg::FocusPage { .. }
        ) {
            let others: Vec<TabId> = self
                .tabs
                .iter()
                .map(WebContents::tab)
                .filter(|&other| other != tab)
                .collect();
            for other in others {
                let Some(contents) = self.contents_mut(other) else {
                    continue;
                };
                let (close, focus) = (
                    contents.take_close_requested(),
                    contents.take_focus_requested(),
                );
                if close {
                    self.close(other);
                } else if focus {
                    self.activate(other);
                }
            }
        }
        if close_requested {
            self.close(tab);
            return;
        }
        if focus_requested {
            self.activate(tab);
        }
        // A select's dropdown, whichever renderer its frame is in: the
        // contents placed its box in the tab's viewport. Hidden first: a
        // dropdown of another frame gives way to the one asked for now.
        let (hidden, menu) = self.contents_mut(tab).map_or((false, None), |contents| {
            (
                contents.take_popup_menu_hidden(),
                contents.take_popup_menu(),
            )
        });
        if hidden && self.popup.as_ref().is_some_and(|p| p.tab() == tab) {
            self.popup = None;
            self.pressed_in_popup = false;
            self.popup_dirty = true;
        }
        if let Some(menu) = menu {
            // Only the tab shown has one, bounded strictly to its web view so
            // renderer-supplied menu bounds cannot draw over browser chrome.
            let web_view = self.web_view_bounds(tab);
            let anchor = self.web_view_to_window(tab, menu.bounds);
            if let (Some(web_view), Some(anchor)) =
                (web_view, anchor.filter(|_| tab == self.tabs.active().tab()))
            {
                self.close_paste_menu(false);
                self.dismiss_bubble();
                self.popup = Some(PopupMenu::new(
                    tab,
                    menu,
                    anchor,
                    web_view,
                    self.chrome.tree.text(),
                ));
                self.pressed_in_popup = false;
                self.popup_dirty = true;
            } else if let Some(contents) = self.contents_mut(tab) {
                contents.popup_menu_closed(PopupMenuResult::Canceled { by_press: false });
            }
        }
        match msg {
            RendererHostMsg::DidCommitNavigation { frame, .. }
                if tab == self.tabs.active().tab()
                    && self
                        .contents(tab)
                        .is_some_and(|c| c.frame_tree().root_local_token() == *frame) =>
            {
                self.close_bubble();
            }
            // The tab stays, with its sad tab (only if its main renderer went),
            // until a navigation launches another renderer.
            RendererHostMsg::RendererGone if self.crashed(tab) => {
                if self.captured == Some(Target::WebView(tab)) {
                    self.captured = None;
                }
                if self.hovered_web_view == Some(tab) {
                    self.hovered_web_view = None;
                }
                if tab == self.tabs.active().tab() {
                    self.close_bubble();
                }
                if self.tab_fullscreen == Some(tab) {
                    self.tab_fullscreen = None;
                    self.fullscreen_bubble_until = None;
                    self.relayout();
                }
            }
            _ => {}
        }
        // A window's message is only handed on: nothing the UI shows
        // changes with it, unless the tab's renderer was ended for a bad
        // one. A page may post thousands at once, and bringing the UI up to
        // date after each would keep this thread behind them, as they wait
        // in the browser (Chromium's `RenderFrameProxyHost::RouteMessageEvent`
        // tells the tab's delegate nothing: the UI hears of state that
        // changed, by `NavigationStateChanged`).
        if matches!(msg, RendererHostMsg::RouteMessageEvent { .. }) && !self.crashed(tab) {
            return;
        }
        self.sync_ui();
        self.update();
    }

    /// What the UI shows of the browser now: every tab's title, the active
    /// tab's URL and history, the window's width; but for the dialog, whose
    /// words are made with the UI's ([`Self::dialog_state`]).
    fn ui_state(&self) -> UiState {
        let active = self.tabs.active();
        let controller = active.controller();
        let popup_indicator = self.popup_indicator();
        let popup_bubble = self.bubble_place(Bubble::Popup).map(|place| {
            let blocked = active.blocked_popups();
            let shown_count = u32::try_from(blocked.len()).unwrap_or(u32::MAX);
            PopupBubbleState {
                origin: active.top_popup_permission_origin(),
                allowed: active.is_popup_allowed_for_top_origin(),
                urls: blocked.iter().map(|p| p.display_url.clone()).collect(),
                extra_blocked: active.blocked_popup_total().saturating_sub(shown_count),
                place,
            }
        });
        let storage_access_indicator = self.storage_access_indicator();
        let storage_access_bubble = self.bubble_place(Bubble::StorageAccess).and_then(|place| {
            let pending = active
                .pending_storage_access_prompt()
                .map(|(embedded, _)| embedded);
            let top_level_site = active
                .pending_storage_access_prompt()
                .map(|(_, top)| top)
                .or_else(|| active.top_level_site().map(|s| s.serialize()))?;
            let entries: Vec<StorageAccessGrantEntry> = active
                .storage_access_entries_for_top_site()
                .into_iter()
                .map(|entry| StorageAccessGrantEntry {
                    embedded_site: entry.embedded_site,
                    allowed: entry.decision == StorageAccessDecision::Allow,
                })
                .collect();
            if pending.is_none() && entries.is_empty() {
                return None;
            }
            Some(StorageAccessBubbleState {
                top_level_site,
                pending,
                entries,
                place,
            })
        });
        let permissions = self.external_protocol_permissions();
        let external_protocol_indicator = !permissions.is_empty();
        let external_protocol_bubble = self.bubble_place(Bubble::ExternalProtocol);
        let external_protocol_bubble = external_protocol_bubble
            .map(|place| ExternalProtocolBubbleState { permissions, place });
        UiState {
            titles: self.tabs.iter().map(tab_title).collect(),
            active: self.tabs.active_index(),
            url: crate::omnibox::display_url(active.visible_url().unwrap_or_default()).to_owned(),
            can_go_back: controller.can_go_back(),
            can_go_forward: controller.can_go_forward(),
            mac: self.mac,
            width: self.size.width as f32 / self.scale,
            height: self.size.height as f32 / self.scale,
            scale: self.scale,
            strip_height: tab_strip_height(self.scale) as f32 / self.scale,
            // As dragged, or the theme's at first, within this window: a
            // window made wider again gives it back.
            sidebar_width: self.sidebar_width_in_window(self.sidebar_width),
            sidebar_collapsed: self.sidebar_collapsed,
            sidebar_floating: self.sidebar_floats(),
            popup_indicator,
            popup_bubble,
            storage_access_indicator,
            storage_access_bubble,
            external_protocol_indicator,
            external_protocol_bubble,
            dialog: None,
            fullscreen: self.tab_fullscreen.is_some(),
            fullscreen_bubble: self.is_fullscreen_bubble_visible(),
            layout: self.ui_layout,
            tabs: self.tabs.iter().map(WebContents::tab).collect(),
            shown: std::iter::once(active.tab())
                .chain(self.others.iter().map(WebContents::tab))
                .collect(),
        }
    }

    /// The dialog the active tab shows. The page's own first: its script waits
    /// in it.
    fn dialog_state(&mut self) -> Option<DialogState> {
        let active = self.tabs.active();
        let strings = self.chrome.strings();
        if let Some(dialog) = active.javascript_dialog() {
            return Some(javascript_dialog::dialog_state(
                active.tab(),
                dialog,
                strings,
            ));
        }
        let dialog = active.external_protocol_dialog()?;
        Some(external_protocol_dialog::dialog_state(
            active.tab(),
            dialog,
            strings,
        ))
    }

    /// The UI follows the browser: described again if what it shows
    /// changed.
    fn sync_ui(&mut self) {
        if self.is_external_protocol_bubble_open()
            && self.external_protocol_permissions().is_empty()
        {
            // The last of them was taken back.
            self.close_bubble();
        }
        let state = UiState {
            dialog: self.dialog_state(),
            ..self.ui_state()
        };
        self.sidebar_floating = state.sidebar_floating;
        let dialog = self.chrome.open_dialog();
        self.chrome.update(state);
        let shown = self.chrome.open_dialog();
        if shown.is_some() && shown != dialog {
            self.dialog_protector.shown(Instant::now());
        }
    }

    /// Whether the collapsed sidebar floats over the page now (Zen's
    /// compact mode): the pointer at the window's left edge brings it, and
    /// over it keeps it; the address field having the keys (Cmd+L) keeps
    /// it, and so does a press in it until the button comes up.
    fn sidebar_floats(&self) -> bool {
        if self.tab_fullscreen.is_some()
            || !(self.sidebar_collapsed && self.ui_layout == UiLayout::Sidebar)
        {
            return false;
        }
        let p = self.pointer;
        let in_window = self.pointer_in_window;
        let edge = self.chrome.tree.theme().size(SizeToken::SidebarEdgeWidth);
        let over = self.sidebar_floating && p.x < self.sidebar_width_in_window(self.sidebar_width);
        (in_window && (p.x < edge || over))
            || self.chrome.omnibox_focused()
            || self.bubble.is_some()
            || (self.sidebar_floating && self.chrome.tree.captured().is_some())
    }

    /// Propagates a fresh Viz aggregated hit-test snapshot to every live tab.
    pub fn set_hit_test_regions(&mut self, regions: Arc<[AggregatedHitTestRegion]>) {
        self.hit_test_regions = Arc::clone(&regions);
        for contents in self.tabs.iter_mut() {
            contents.set_hit_test_regions(Arc::clone(&regions));
        }
        for contents in &mut self.others {
            contents.set_hit_test_regions(Arc::clone(&regions));
        }
    }

    /// Expires any overdue interactive `ASK` hit-test round-trips across all tabs.
    pub fn tick_input_routers(&mut self) {
        for contents in self.tabs.iter_mut() {
            contents.tick_input_router();
        }
        for contents in &mut self.others {
            contents.tick_input_router();
        }
    }

    /// Earliest active `ASK` timeout deadline across all tabs, if any.
    pub fn next_ask_deadline(&self) -> Option<Instant> {
        self.tabs
            .iter()
            .chain(self.others.iter())
            .filter_map(WebContents::next_ask_deadline)
            .min()
    }

    /// Works out, at `now`, which renderers have left what a tab waits for
    /// of them past its deadline: they don't respond till they answer.
    /// Whether that changed why one isn't responding.
    pub fn check_responsiveness(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for contents in self.tabs.iter().chain(self.others.iter()) {
            changed |= contents.check_responsiveness(&mut self.hosts, now);
        }
        changed
    }

    /// When the event loop is to wake next, if it is to: an `ASK`'s or a
    /// paste's timeout, the fullscreen exit hint bubble, the paste menu's
    /// item that can be picked, a cross-site swap fallback surface timeout, or
    /// a renderer's deadline.
    pub fn next_deadline(&self) -> Option<Instant> {
        let hangs = self
            .tabs
            .iter()
            .chain(self.others.iter())
            .filter_map(|contents| contents.next_hang_deadline(&self.hosts));
        let fallbacks = self
            .tabs
            .iter()
            .chain(self.others.iter())
            .filter_map(WebContents::next_fallback_deadline);
        self.next_ask_deadline()
            .into_iter()
            .chain(self.fullscreen_bubble_until)
            .chain(self.paste_menu.as_ref().and_then(PasteMenu::enabled_at))
            .chain(hangs)
            .chain(fallbacks)
            .min()
    }

    /// What is due at `now`: the fullscreen exit hint bubble, the paste menu,
    /// expired cross-site swap fallback surfaces, an `ASK` or paste that timed out,
    /// and the renderers that haven't answered in time. Whether why a renderer
    /// isn't responding changed, for automation to tell.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.tick_fullscreen_bubble(now);
        if let Some(menu) = &mut self.paste_menu
            && menu.tick(now, self.pointer)
        {
            self.popup_dirty = true;
            self.update();
        }
        let mut fallback_cleared = false;
        for contents in self.tabs.iter_mut().chain(self.others.iter_mut()) {
            fallback_cleared |= contents.tick_fallback_sink(now);
        }
        if fallback_cleared {
            self.update();
        }
        self.tick_input_routers();
        self.check_responsiveness(now)
    }

    /// Why a renderer `tab` has a frame in isn't responding, if one isn't.
    pub fn unresponsive(&self, tab: TabId) -> Option<browser::Overdue> {
        self.hosts.unresponsive_for(tab)
    }

    /// How long the tabs wait for their renderers' answers before one
    /// counts as not responding: tests make them shorter.
    pub fn set_hang_timeouts(&mut self, timeouts: browser::HangTimeouts) {
        self.hosts.set_hang_timeouts(timeouts);
    }

    fn leave_hovered_web_view(&mut self, except: Option<TabId>) {
        if let Some(old) = self.hovered_web_view
            && Some(old) != except
        {
            self.hovered_web_view = None;
            if let Some(contents) = self.contents_mut(old).filter(|c| !c.is_crashed()) {
                contents.pointer_left();
            }
        }
    }

    /// The pointer left the window: nothing in it is under the pointer,
    /// and the floating sidebar goes (unless its field has the keys).
    pub fn pointer_left_window(&mut self) {
        self.pointer_in_window = false;
        self.chrome.tree.pointer_left();
        self.leave_hovered_web_view(None);
        self.update();
    }

    /// What the pointer should look like where it is: over a page, what
    /// its active local root last asked for (`CursorManager` inside
    /// `WebContents`); over the address field, the I-beam.
    pub fn cursor(&self) -> CursorType {
        match self.pointer_target() {
            Some((Target::Chrome, p)) => match self.chrome.tree.cursor(p) {
                ui::Cursor::Text => CursorType::IBeam,
                ui::Cursor::ResizeHorizontal => CursorType::EastWestResize,
                ui::Cursor::Default => CursorType::Pointer,
            },
            Some((Target::WebView(tab), _)) => self
                .contents(tab)
                .map(WebContents::cursor)
                .unwrap_or(CursorType::Pointer),
            None => CursorType::Pointer,
        }
    }

    /// The window's title: the active tab's.
    pub fn title(&self) -> String {
        tab_title(self.tabs.active())
    }

    /// While the address field, a dialog's field or a web text control (other
    /// than password) has focus, where the IME's candidate window should avoid (CSS px of the
    /// window); `None` turns the IME off, so keys go to the page as they are.
    pub fn ime_area(&mut self) -> Option<RectF> {
        if self.chrome.omnibox_focused() {
            // In the field's text: the field's padding in.
            let field = self.omnibox_rect();
            let padding = self.chrome.tree.theme().size(SizeToken::FieldPadding);
            let chrome = &mut self.chrome;
            let area = chrome.tree.update(chrome.omnibox, |omnibox, ctx| {
                omnibox.ime_cursor_area(ctx.text())
            })?;
            let top = field.y + (field.height - area.height) / 2.0;
            return Some(RectF::new(
                field.x + padding + area.x,
                top,
                area.width,
                area.height,
            ));
        }
        if self.chrome.has_focus() {
            return self.chrome.dialog_ime_area();
        }
        let state = self
            .contents(self.focused)
            .filter(|c| !c.is_crashed())?
            .text_input_state();
        if !state.ime_enabled {
            return None;
        }
        let scale = if self.scale > 0.0 && self.scale.is_finite() {
            self.scale
        } else {
            1.0
        };
        let slot = self
            .web_view(self.focused)
            .map(|view| view.bounds.to_f32().scale(1.0 / scale))
            .unwrap_or_default();
        let caret = state
            .caret_rect
            .unwrap_or_else(|| RectF::new(0.0, 0.0, 1.0, 16.0));
        Some(clamp_caret_to_slot(slot, caret))
    }

    /// Returns the live `WebContents` whose main frame sink is `sink`, if any.
    fn contents_for_sink(&self, sink: FrameSinkId) -> Option<&WebContents> {
        self.tabs
            .iter()
            .chain(self.others.iter())
            .find(|contents| contents.frame_sink_id() == sink)
    }

    /// Brings the UI up to date with the tabs, and draws it.
    fn update(&mut self) -> bool {
        // One a call: never near `u64::MAX`.
        self.ui_updates = self.ui_updates.saturating_add(1);
        self.sync_ui();
        self.place_web_views(true);
        self.sync_focus();
        self.draw()
    }

    /// Composites a frame if anything changed since the last one: the page
    /// or the toolbar, the window's size, or a web view's surface. Returns
    /// `true` if a `CompositorFrame` was submitted to Viz.
    fn draw(&mut self) -> bool {
        if self.size.is_empty() {
            self.update_ui_needs_begin_frame();
            return false;
        }
        let scale = self.scale;
        let css = move |rect: Rect| rect.to_f32().scale(1.0 / scale);
        // The web views whose renderer has gone show their sad tab instead
        // (Chromium's `SadTabView`, over the contents).
        let sad: Vec<(Rect, f32, sad_tab::Reason)> = self
            .web_views
            .iter()
            .filter(|view| !view.bounds.is_empty() && self.crashed(view.contents))
            .map(|view| (view.bounds, view.radius, self.sad_tab_reason(view.contents)))
            .collect();
        let surfaces = self.surfaces_by_web_view().into_iter();
        let surfaces: Vec<PlacedSurface> = surfaces.flat_map(|(_, shown)| shown).collect();
        self.sync_surface_hierarchy(&surfaces);
        let popup_dirty = std::mem::take(&mut self.popup_dirty);
        // The UI's tree, painted where it changed (`None`: nothing did).
        let chrome_changed = match self.chrome.tree.paint() {
            Some(frame) => {
                self.chrome_invalidation = frame.layers[0].invalidation.clone();
                self.chrome_layers = frame.layers;
                true
            }
            None => false,
        };
        if chrome_changed || sad != self.sad_drawn || surfaces != self.surfaces_drawn || popup_dirty
        {
            let mut trees = PropertyTrees::default();
            let layers_now = &self.chrome_layers;
            self.chrome_layer_ids
                .retain(|owner, _| layers_now.iter().any(|layer| layer.owner == Some(*owner)));
            let mut layers: Vec<Layer> = Vec::new();
            // The sidebar's layers, the page's dialog and the bubbles go
            // after the web views in paint order.
            let mut beside_layers: Vec<Layer> = Vec::new();
            let mut dialog_layers: Vec<Layer> = Vec::new();
            let mut floating_layers: Vec<Layer> = Vec::new();
            let mut bubble_layers: Vec<Layer> = Vec::new();
            // The nodes of what is on its way in or out.
            let mut effects: HashMap<ui::AnyViewId, (TransformNodeId, EffectNodeId)> =
                HashMap::new();
            for layer in &self.chrome_layers {
                // Each list is read again only when it is a new one: the
                // same one keeps its tiles.
                let (display_list, invalidation) =
                    (layer.display_list.clone(), layer.invalidation.clone());
                match layer.owner {
                    // The window: the web views are drawn over it where the
                    // UI lays them out, and where no op draws its tiles
                    // aren't rastered.
                    None => layers.push(Layer::Picture(PictureLayer {
                        id: LayerId(1),
                        bounds: layer.size,
                        display_list,
                        contents_opaque: true,
                        background_color: Color::WHITE,
                        invalidation,
                        properties: LayerProperties::default(),
                    })),
                    // A view's scrolled children (`views::ScrollView`'s
                    // contents layer), moved by the offset and cut to the
                    // view; or a view painted to a layer of its own.
                    Some(owner) => {
                        let next = &mut self.next_chrome_layer_id;
                        let (id, stack) = self
                            .chrome_layer_ids
                            .entry(owner)
                            .or_insert_with(|| (LayerId(next.get_next()), UiStack::Window));
                        if !layer.leaving {
                            *stack = self.chrome.stack_of(owner);
                        }
                        let (transform, effect) = match layer.effect {
                            Some(now) => *effects
                                .entry(now.view)
                                .or_insert_with(|| push_ui_effect(&mut trees, now)),
                            None => (TransformNodeId(0), EffectNodeId(0)),
                        };
                        let clip = ClipNodeId(trees.clip.len());
                        trees.clip.push(ClipNode {
                            parent: Some(ClipNodeId(0)),
                            transform,
                            rect: layer.clip,
                            radii: Default::default(),
                            paths: None,
                        });
                        let target = match stack {
                            UiStack::BesidePage => &mut beside_layers,
                            UiStack::Bubble => &mut bubble_layers,
                            UiStack::Sidebar => &mut floating_layers,
                            UiStack::Dialog => &mut dialog_layers,
                            UiStack::Window => &mut layers,
                        };
                        target.push(Layer::Picture(PictureLayer {
                            id: *id,
                            bounds: layer.size,
                            display_list,
                            contents_opaque: false,
                            background_color: Color::TRANSPARENT,
                            invalidation,
                            properties: LayerProperties {
                                transform,
                                clip,
                                effect,
                                origin: layer.origin,
                                ..Default::default()
                            },
                        }));
                    }
                }
            }
            for (&(bounds, radius, reason), id) in sad.iter().zip(100..) {
                let at = css(bounds);
                // A card's corners, as its web view's.
                let clip = ClipNodeId(trees.clip.len());
                trees.clip.push(ClipNode {
                    parent: Some(ClipNodeId(0)),
                    transform: TransformNodeId(0),
                    rect: Some(at),
                    radii: [SizeF::new(radius, radius); 4],
                    paths: None,
                });
                let (text, strings) = self.chrome.text_and_strings();
                let layout = SadTabLayout::new(text, strings, at.size(), reason);
                layers.push(Layer::Picture(PictureLayer {
                    id: LayerId(id),
                    bounds: at.size(),
                    display_list: Arc::new(layout.paint()),
                    contents_opaque: true,
                    background_color: sad_tab::BACKGROUND,
                    invalidation: None,
                    properties: LayerProperties {
                        origin: PointF::new(at.x, at.y),
                        clip,
                        ..Default::default()
                    },
                }));
            }
            // In the web views' order: a later one is drawn over an earlier
            // one, as it is hit first. The compositor rounds them back to the
            // bounds' whole pixels.
            let (mut current_ids, mut before_ids) = (2.., 60..);
            for placed in &surfaces {
                let PlacedSurface {
                    range: surface_range,
                    bounds,
                    radius,
                    is_current,
                    ..
                } = *placed;
                let ids = if is_current {
                    &mut current_ids
                } else {
                    &mut before_ids
                };
                let id = ids.next().expect("few web views");
                let at = css(bounds);
                let clip = if radius > 0.0 || placed.clip != bounds {
                    let clip = ClipNodeId(trees.clip.len());
                    trees.clip.push(ClipNode {
                        parent: Some(ClipNodeId(0)),
                        transform: TransformNodeId(0),
                        rect: Some(css(placed.clip)),
                        radii: [SizeF::new(radius, radius); 4],
                        paths: None,
                    });
                    clip
                } else {
                    ClipNodeId(0)
                };
                let effect = if placed.opacity < 1.0 {
                    push_opacity(&mut trees, placed.opacity, None)
                } else {
                    EffectNodeId(0)
                };
                // Request Viz's 4-frame activation sync when an already-embedded
                // surface advances its sequence number (window/sidebar resize or
                // DSF change), or when its embedded bounds/scale changed while
                // interactive resize backpressure is still awaiting Viz
                // activation of the in-flight `LocalSurfaceId` (avoiding a
                // deadline-0 frame that would cancel the pending sync wait).
                // Pure chrome redraws (typing in the omnibox) and cross-site
                // swaps keep `None` so slow pages never stall UI.
                // Nor does one that is to fade in: the compositor embeds nothing
                // that is transparent, and Viz has the ones under it.
                let resized = self.surfaces_drawn.iter().any(|prev| {
                    let end = prev.range.end;
                    end.frame_sink_id == surface_range.end.frame_sink_id
                        && (end
                            .local_surface_id
                            .is_older_than(&surface_range.end.local_surface_id)
                            || ((prev.bounds != bounds || scale != self.scale_drawn)
                                && self
                                    .contents_for_sink(surface_range.end.frame_sink_id)
                                    .is_some_and(WebContents::is_resize_ack_pending)))
                });
                layers.push(Layer::Surface(SurfaceLayer {
                    id: LayerId(id),
                    bounds: at.size(),
                    surface_range,
                    deadline_in_frames: resized.then_some(DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES),
                    background_color: Color::WHITE,
                    properties: LayerProperties {
                        origin: PointF::new(at.x, at.y),
                        clip,
                        effect,
                        ..Default::default()
                    },
                    hit_testable: is_current,
                    hit_test_ask: false,
                }));
            }
            // The sidebar beside the page, over it as it slides.
            layers.extend(beside_layers);
            layers.extend(dialog_layers);
            // The sidebar floated over the page, and what scrolls in it.
            layers.extend(floating_layers);
            // The popup blocker bubble and its scrolled list, above web views
            // and any floating sidebar.
            layers.extend(bubble_layers);
            // The dropdown or the paste menu, over the web views and floating
            // sidebar too.
            let text = self.chrome.tree.text();
            let dropdown = match (&mut self.popup, &mut self.paste_menu) {
                (Some(popup), _) => Some((popup.rect(), popup.paint(text))),
                (None, Some(menu)) => Some((menu.rect(), menu.paint(text))),
                (None, None) => None,
            };
            if let Some((at, display_list)) = dropdown {
                layers.push(Layer::Picture(PictureLayer {
                    id: LayerId(50),
                    bounds: at.size(),
                    display_list: Arc::new(display_list),
                    contents_opaque: true,
                    background_color: Color::WHITE,
                    invalidation: None,
                    properties: LayerProperties {
                        origin: PointF::new(at.x, at.y),
                        ..Default::default()
                    },
                }));
            }
            self.compositor.set_layers(layers, trees);
            self.sad_drawn = sad;
            self.surfaces_drawn = surfaces;
            self.scale_drawn = scale;
        }
        let submitted = if self.compositor.needs_commit() {
            self.compositor.composite().is_some()
        } else {
            false
        };
        self.update_ui_needs_begin_frame();
        submitted
    }

    /// Keeps Viz's `FrameSinkHierarchy` for `BROWSER_FRAME_SINK` in sync with
    /// the primary and fallback surfaces embedded by live web views.
    fn sync_surface_hierarchy(&mut self, surfaces: &[PlacedSurface]) {
        let mut want = HashSet::new();
        for placed in surfaces {
            for sid in placed.range.surface_ids() {
                want.insert(sid.frame_sink_id);
            }
        }
        for &child in want.difference(&self.registered_hierarchy) {
            let _ = self.viz.send(VizMsg::RegisterFrameSinkHierarchy {
                parent: BROWSER_FRAME_SINK,
                child,
            });
        }
        for &child in self.registered_hierarchy.difference(&want) {
            let _ = self.viz.send(VizMsg::UnregisterFrameSinkHierarchy {
                parent: BROWSER_FRAME_SINK,
                child,
            });
        }
        self.registered_hierarchy = want;
    }

    /// A GPU process is started in place of one gone (Chromium's
    /// `HostFrameSinkManager::OnConnectionLost`): it is told again, on the
    /// UI thread before anything else, what the one gone was told and
    /// kept, in order. The window's own sink and what it embeds; each
    /// web view's sinks and what they embed; each renderer process's
    /// grants, and the renderers' channels to it, as they come, or what
    /// they draw all again. Then the window draws all again, as its context
    /// is lost: the new one has none of its shared images.
    pub fn gpu_process_started_again(&mut self) {
        if let Err(error) = self.viz.send(VizMsg::RegisterFrameSinkId(
            BROWSER_FRAME_SINK,
            ChildProcessId::BROWSER,
            self.ui_frame_sink_client.clone(),
        )) {
            tracing::debug!(?error, "the window's sink for a GPU process gone again");
        }
        for &child in &self.registered_hierarchy {
            if let Err(error) = self.viz.send(VizMsg::RegisterFrameSinkHierarchy {
                parent: BROWSER_FRAME_SINK,
                child,
            }) {
                tracing::debug!(
                    ?error,
                    "the window's hierarchy for a GPU process gone again"
                );
            }
        }
        for contents in self.tabs.iter().chain(&self.others) {
            contents.gpu_process_started_again();
        }
        self.hosts.gpu_process_started_again();
        self.did_lose_context();
    }

    /// The toolbar's shared images are gone (Viz took a new GPU device, or
    /// had no memory for one of them, or is in a GPU process started
    /// again): its tiles go on again, and it says again whether it wants
    /// `BeginFrame`s. (The renderers hear of it by their own sinks' ends.)
    pub fn did_lose_context(&mut self) {
        // What the web views showed before is gone too.
        let fades = std::mem::take(&mut self.web_view_fades);
        for fade in &fades {
            self.chrome
                .update_web_view_slot(fade.contents, |slot, _| slot.settle());
        }
        self.compositor.did_lose_layer_tree_frame_sink();
        self.update_ui_needs_begin_frame();
        if !fades.is_empty() {
            self.draw();
        } else if !self.size.is_empty() {
            self.compositor.composite();
        }
    }

    /// machopo is ending: every tab's renderer is asked to exit, then
    /// waited for until one deadline, [`browser::shutdown::LIMIT`] after
    /// the asking; those that haven't exited by then are killed. Hung
    /// renderers take that long however many they are.
    pub fn shutdown(&mut self) {
        let asked = std::time::Instant::now();
        for contents in self.tabs.iter_mut().chain(&mut self.others) {
            contents.ask_to_shut_down();
        }
        self.hosts.ask_all_to_shut_down();
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "seconds from now: within any clock's range"
        )]
        let deadline = asked + browser::shutdown::LIMIT;
        for contents in self.tabs.iter_mut().chain(&mut self.others) {
            let _ = contents.wait_for_shutdown(&mut self.hosts, asked, deadline);
        }
        let _ = self.hosts.wait_for_remaining_shutdown(asked, deadline);
    }
}

/// Maximum number of UTF-16 code units shown in a tab title (Chromium's
/// `content::kMaxTitleChars`).
pub(crate) const MAX_TITLE_DISPLAY_CHARS: usize = 4096;

/// The nodes that draw the layers of a view on its way in or out as `now`
/// says: moved and scaled, and faded as one. (One only moved is drawn on
/// whole physical px, as the compositor does with all of them.)
fn push_ui_effect(
    trees: &mut PropertyTrees,
    now: ui::LayerEffect,
) -> (TransformNodeId, EffectNodeId) {
    let about = now.scale_origin;
    let size = f64::from(now.scale);
    let transform = TransformNodeId(trees.transform.len());
    trees.transform.push(TransformNode {
        parent: Some(TransformNodeId(0)),
        matrix: Transform::translate(f64::from(now.x) + f64::from(about.x), f64::from(about.y))
            .then(&Transform::scale(size, size))
            .then(&Transform::translate(
                -f64::from(about.x),
                -f64::from(about.y),
            )),
        will_change_transform: true,
        ..TransformNode::default()
    });
    let as_one = Some(RenderSurfaceReason::Opacity);
    (transform, push_opacity(trees, now.opacity, as_one))
}

/// The node of what is `opacity` opaque; of more than one layer, as one with
/// a reason for a surface of its own.
fn push_opacity(
    trees: &mut PropertyTrees,
    opacity: f32,
    render_surface_reason: Option<RenderSurfaceReason>,
) -> EffectNodeId {
    let effect = EffectNodeId(trees.effect.len());
    trees.effect.push(EffectNode {
        parent: Some(EffectNodeId(0)),
        transform: TransformNodeId(0),
        clip: ClipNodeId(0),
        opacity,
        filter: None,
        backdrop_filter: None,
        backdrop_filter_bounds: None,
        blend_mode: protocol::viz::BlendMode::SrcOver,
        render_surface_reason,
    });
    effect
}

/// What a tab is called: its page's title, or its URL while it has none:
/// the page shown's (`GetNavigationEntryForTitle` keeps the old page's
/// till the new one commits), the one it loads while it has shown none.
/// Truncated to [`MAX_TITLE_DISPLAY_CHARS`] UTF-16 code units so the tab strip
/// never shapes multi-megabyte fallback URLs.
fn tab_title(contents: &WebContents) -> String {
    let raw = match contents.title() {
        "" => contents
            .last_committed_url()
            .or(contents.visible_url())
            .unwrap_or("machopo"),
        title => title,
    };
    protocol::truncate_utf16_units(raw, MAX_TITLE_DISPLAY_CHARS).to_owned()
}

/// A mouse button as the UI's events have it.
fn ui_button(button: MouseButton) -> ui::PointerButton {
    match button {
        MouseButton::Left => ui::PointerButton::Primary,
        MouseButton::Middle => ui::PointerButton::Middle,
        MouseButton::Right => ui::PointerButton::Secondary,
    }
}

/// Clamps a page-space IME caret rect inside the tab's web-view `slot` in
/// window CSS coordinates so a compromised renderer (or stale caret during a
/// shrink resize) cannot position the OS IME candidate window over chrome.
fn clamp_caret_to_slot(slot: RectF, caret: RectF) -> RectF {
    let slot_w = slot.width.max(0.0);
    let slot_h = slot.height.max(0.0);
    let cx = if caret.x.is_finite() {
        caret.x.clamp(0.0, slot_w)
    } else {
        0.0
    };
    let cy = if caret.y.is_finite() {
        caret.y.clamp(0.0, slot_h)
    } else {
        0.0
    };
    let cw = if caret.width.is_finite() {
        caret.width.clamp(1.0, (slot_w - cx).max(1.0))
    } else {
        1.0
    };
    let ch = if caret.height.is_finite() {
        caret.height.clamp(1.0, (slot_h - cy).max(1.0))
    } else {
        1.0
    };
    RectF::new(slot.x + cx, slot.y + cy, cw, ch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_per_platform() {
        let cmd = ModifiersState::SUPER;
        let (ctrl, alt) = (ModifiersState::CONTROL, ModifiersState::ALT);
        let char = |c: &str| Key::Character(c.into());
        let left = Key::Named(NamedKey::ArrowLeft);
        let right = Key::Named(NamedKey::ArrowRight);
        let on = |key: &Key, modifiers, mac| command_for(key, modifiers, mac, false);
        // macOS.
        assert_eq!(on(&char("["), cmd, true), Some(Command::Back));
        assert_eq!(on(&char("]"), cmd, true), Some(Command::Forward));
        assert_eq!(on(&left, cmd, true), Some(Command::Back));
        assert_eq!(on(&right, cmd, true), Some(Command::Forward));
        assert_eq!(on(&char("R"), cmd, true), Some(Command::Reload));
        assert_eq!(
            on(&char("R"), cmd | ModifiersState::SHIFT, true),
            Some(Command::ReloadBypassingCache)
        );
        assert_eq!(on(&char("l"), cmd, true), Some(Command::FocusLocation));
        assert_eq!(on(&left, alt, true), None);
        assert_eq!(on(&char("r"), ctrl, true), None);
        assert_eq!(on(&char("d"), alt, true), None);
        // In the address field, Cmd+arrows move the caret; Cmd+[ still
        // goes back.
        assert_eq!(command_for(&left, cmd, true, true), None);
        assert_eq!(
            command_for(&char("["), cmd, true, true),
            Some(Command::Back)
        );
        // Elsewhere.
        assert_eq!(on(&left, alt, false), Some(Command::Back));
        assert_eq!(on(&right, alt, false), Some(Command::Forward));
        assert_eq!(command_for(&left, alt, false, true), Some(Command::Back));
        assert_eq!(on(&char("r"), ctrl, false), Some(Command::Reload));
        assert_eq!(
            on(&char("R"), ctrl | ModifiersState::SHIFT, false),
            Some(Command::ReloadBypassingCache)
        );
        assert_eq!(on(&char("l"), ctrl, false), Some(Command::FocusLocation));
        assert_eq!(on(&char("d"), alt, false), Some(Command::FocusLocation));
        assert_eq!(on(&char("["), ctrl, false), None);
        assert_eq!(on(&left, cmd, false), None);
        // F5 and F6 anywhere; plain keys aren't shortcuts.
        let none = ModifiersState::empty();
        assert_eq!(
            on(&Key::Named(NamedKey::F5), none, false),
            Some(Command::Reload)
        );
        for bypass in [ModifiersState::SHIFT, ctrl] {
            assert_eq!(
                on(&Key::Named(NamedKey::F5), bypass, false),
                Some(Command::ReloadBypassingCache)
            );
        }
        assert_eq!(
            on(&Key::Named(NamedKey::F6), none, true),
            Some(Command::FocusLocation)
        );
        assert_eq!(on(&left, none, true), None);
        assert_eq!(on(&char("r"), none, false), None);
    }

    #[test]
    fn tab_shortcuts_per_platform() {
        let cmd = ModifiersState::SUPER;
        let ctrl = ModifiersState::CONTROL;
        let shift = ModifiersState::SHIFT;
        let char = |c: &str| Key::Character(c.into());
        let named = Key::Named;
        let on = |key: &Key, modifiers, mac| command_for(key, modifiers, mac, false);
        for (mac, primary) in [(true, cmd), (false, ctrl)] {
            assert_eq!(on(&char("t"), primary, mac), Some(Command::NewTab));
            assert_eq!(on(&char("W"), primary, mac), Some(Command::CloseTab));
            assert_eq!(on(&char("1"), primary, mac), Some(Command::SelectTab(0)));
            assert_eq!(on(&char("8"), primary, mac), Some(Command::SelectTab(7)));
            assert_eq!(on(&char("9"), primary, mac), Some(Command::SelectLastTab));
            assert_eq!(on(&char("0"), primary, mac), None);
            assert_eq!(on(&char("t"), ModifiersState::empty(), mac), None);
            // Ctrl+Tab on both, in the address field too.
            let tab = named(NamedKey::Tab);
            assert_eq!(on(&tab, ctrl, mac), Some(Command::NextTab));
            assert_eq!(on(&tab, ctrl | shift, mac), Some(Command::PreviousTab));
            assert_eq!(command_for(&tab, ctrl, mac, true), Some(Command::NextTab));
            assert_eq!(on(&tab, ModifiersState::empty(), mac), None);
        }
        assert_eq!(on(&char("t"), ctrl, true), None, "Ctrl isn't macOS's");
        assert_eq!(on(&char("t"), cmd, false), None);
        // macOS: Cmd+Option+arrows, Cmd+Shift+[ ]; Cmd+[ stays back.
        let opt = cmd | ModifiersState::ALT;
        let left = named(NamedKey::ArrowLeft);
        let right = named(NamedKey::ArrowRight);
        assert_eq!(on(&right, opt, true), Some(Command::NextTab));
        assert_eq!(on(&left, opt, true), Some(Command::PreviousTab));
        assert_eq!(on(&char("}"), cmd | shift, true), Some(Command::NextTab));
        assert_eq!(
            on(&char("{"), cmd | shift, true),
            Some(Command::PreviousTab)
        );
        assert_eq!(on(&char("]"), cmd | shift, true), Some(Command::NextTab));
        assert_eq!(
            on(&char("["), cmd | shift, true),
            Some(Command::PreviousTab)
        );
        assert_eq!(on(&char("["), cmd, true), Some(Command::Back));
        // Elsewhere: Ctrl+PageDown / PageUp.
        let down = named(NamedKey::PageDown);
        let up = named(NamedKey::PageUp);
        assert_eq!(on(&down, ctrl, false), Some(Command::NextTab));
        assert_eq!(on(&up, ctrl, false), Some(Command::PreviousTab));
        assert_eq!(on(&down, ctrl, true), None);
        assert_eq!(on(&down, ModifiersState::empty(), false), None);
    }

    #[test]
    fn clamp_caret_to_slot_keeps_ime_inside_web_view() {
        let slot = RectF::new(40.0, 80.0, 760.0, 520.0);
        // Negative / chrome-overlapping caret is clamped to the slot's origin.
        let neg = clamp_caret_to_slot(slot, RectF::new(-50.0, -70.0, 5000.0, 5000.0));
        assert_eq!(neg, RectF::new(40.0, 80.0, 760.0, 520.0));
        // Non-finite caret degrades safely inside the slot.
        let nan = clamp_caret_to_slot(slot, RectF::new(f32::NAN, f32::INFINITY, f32::NAN, 16.0));
        assert_eq!(nan, RectF::new(40.0, 80.0, 1.0, 16.0));
        // In-bounds caret is translated verbatim into window coordinates.
        let ok = clamp_caret_to_slot(slot, RectF::new(10.0, 20.0, 2.0, 18.0));
        assert_eq!(ok, RectF::new(50.0, 100.0, 2.0, 18.0));
    }
}

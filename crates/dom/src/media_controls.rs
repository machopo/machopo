//! The controls an `<audio controls>` or `<video controls>` shows (Blink's
//! `MediaControlsImpl` and its `MediaControlElementsHelper`): its UA shadow
//! tree (`ua_shadow`), made of a page's own controls, two `<button>`s, two
//! ranges and a `<select>` whose menu is the speeds. An `<audio>`'s are in a
//! row; a `<video>`'s are over its pictures, the timeline below the others,
//! with what turns while it waits for more of its file. The parts pages style
//! in Chrome have Chrome's shadow pseudo ids.
//!
//! The tree follows the element: a step of the element's that changes
//! something it shows has it brought up to date (`Media::fire`, as Blink's
//! controls listen to the element's events), and so does its size, which the
//! document's observer of these elements tells (`resize`): what there is no
//! room for is hidden, a `<video>`'s button in the menu then. What the user
//! does with the parts is `dom_api`'s.

use l10n::UiStrings;

use crate::{Cx, MediaNetworkState, MediaReadyState, NodeRef, QualName, names};

/// The shadow pseudo ids, in the tree's order.
pub(crate) const CONTROLS: &str = "-webkit-media-controls";
const LOADING: &str = "-internal-media-controls-loading-panel";
const SPINNER: &str = "-internal-media-controls-loading-panel-spinner";
const ENCLOSURE: &str = "-webkit-media-controls-enclosure";
const PANEL: &str = "-webkit-media-controls-panel";
const BUTTONS: &str = "-internal-media-controls-button-panel";
const PLAY: &str = "-webkit-media-controls-play-button";
const CURRENT_TIME: &str = "-webkit-media-controls-current-time-display";
const DURATION: &str = "-webkit-media-controls-time-remaining-display";
const SPACER: &str = "-internal-media-controls-button-spacer";
const TIMELINE: &str = "-webkit-media-controls-timeline";
const VOLUME_CONTAINER: &str = "-webkit-media-controls-volume-control-container";
const VOLUME: &str = "-webkit-media-controls-volume-slider";
const MUTE: &str = "-webkit-media-controls-mute-button";
const FULLSCREEN: &str = "-webkit-media-controls-fullscreen-button";
const MENU: &str = "-internal-media-controls-overflow-button";
const ICON: &str = "-internal-media-controls-icon";

/// The icons, in a square of 24.
const PLAY_ICON: &str = "M8 5l11 7-11 7z";
const PAUSE_ICON: &str = "M6 5h4v14H6zM14 5h4v14h-4z";
/// A speaker, and the sound that comes from it.
const SOUND_ICON: &str = "M3 9h4l5-5v16l-5-5H3z\
    M14 8a4.5 4.5 0 0 1 0 8z\
    M14 3.2a9 9 0 0 1 0 17.6v-2.1a7 7 0 0 0 0-13.4z";
/// A speaker, and a cross.
const MUTED_ICON: &str = "M3 9h4l5-5v16l-5-5H3z\
    M15 9.2l1.2-1.2 2.8 2.8 2.8-2.8 1.2 1.2-2.8 2.8 2.8 2.8-1.2 1.2-2.8-2.8-2.8 2.8-1.2-1.2 2.8-2.8z";

/// The corners of a square: around it, and within.
const FULLSCREEN_ICON: &str =
    "M5 5h5v2H7v3H5zM14 5h5v5h-2V7h-3zM5 14h2v3h3v2H5zM17 14h2v5h-5v-2h3z";
const EXIT_FULLSCREEN_ICON: &str =
    "M8 5h2v5H5V8h3zM14 5h2v3h3v2h-5zM5 14h5v5H8v-3H5zM14 14h5v2h-3v3h-2z";

/// The speeds to choose from, as Chrome has them.
const SPEEDS: [f64; 8] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// The values of the menu's options that are buttons.
const FULLSCREEN_VALUE: &str = "fullscreen";
const MUTE_VALUE: &str = "mute";

/// How large the controls are, in px, as the UA stylesheet has them.
#[derive(Debug, Clone, Copy)]
struct Sizes {
    /// What is beside the buttons and the times in their row.
    padding: f64,
    /// A button's sides, and how high a `<video>`'s row is.
    button: f64,
    has_fullscreen: bool,
}

const AUDIO_SIZES: Sizes = Sizes {
    padding: 20.0,
    button: 32.0,
    has_fullscreen: false,
};
const VIDEO_SIZES: Sizes = Sizes {
    padding: 26.0,
    button: 48.0,
    has_fullscreen: true,
};
/// A `<video>`'s that is as wide as `LARGE_WIDTH` (Blink's `sizing-large`).
const LARGE_VIDEO_SIZES: Sizes = Sizes {
    padding: 26.0,
    button: 64.0,
    has_fullscreen: true,
};
const LARGE_WIDTH: f64 = 1441.0;
/// How high a `<video>`'s timeline is, with what is below it.
const TIMELINE_HEIGHT: f64 = 24.0;

/// A control of a media element's that the user works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaControl {
    Play,
    Timeline,
    Volume,
    Mute,
    Fullscreen,
    Menu,
}

/// What the menu of the controls has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MediaMenuItem {
    /// How fast it plays.
    Speed(f64),
    /// The buttons for which there was no room.
    Fullscreen,
    Mute,
}

impl MediaMenuItem {
    /// It does something, and isn't what stays chosen.
    fn is_button(self) -> bool {
        !matches!(self, Self::Speed(_))
    }
}

/// What the controls show of their element.
pub(crate) struct Shown {
    pub(crate) network: MediaNetworkState,
    pub(crate) ready: MediaReadyState,
    pub(crate) paused: bool,
    pub(crate) ended: bool,
    pub(crate) time: f64,
    pub(crate) duration: f64,
    pub(crate) buffered: Vec<(f64, f64)>,
    pub(crate) has_sound: bool,
    pub(crate) has_pictures: bool,
    /// 0 while it is muted.
    pub(crate) volume: f64,
    pub(crate) playback_rate: f64,
    /// The size of the element's content box.
    pub(crate) width: f64,
    pub(crate) height: f64,
    /// A `<video>`'s aren't to be seen for now.
    pub(crate) hides: bool,
}

impl Shown {
    /// Its file comes, and there isn't enough of it to say what it is, or to
    /// go on playing (Blink's `IsInLoadingState`).
    fn waits(&self) -> bool {
        self.network == MediaNetworkState::Loading
            && (self.ready == MediaReadyState::Nothing
                || (!self.paused && self.ready < MediaReadyState::FutureData))
    }
}

/// Which parts there is room for in the row of buttons.
#[derive(Debug, PartialEq, Eq)]
struct Fits {
    play: bool,
    mute: bool,
    fullscreen: bool,
    current_time: bool,
    duration: bool,
    menu: bool,
}

/// Which buttons go into the menu without room of their own.
#[derive(Debug, Clone, Copy)]
struct InMenu {
    mute: bool,
    fullscreen: bool,
}

/// What fits in `width`, in the order Chrome keeps them. The menu takes the place
/// of the last that would: it is there for the `speed`s, or if one of `in_menu`
/// goes there (Blink's `UpdateOverflowMenuWanted`).
fn what_fits(
    sizes: Sizes,
    width: f64,
    current_time: &str,
    duration: Option<&str>,
    speed: bool,
    in_menu: InMenu,
) -> Fits {
    let parts = [
        Some(sizes.button),
        Some(sizes.button),
        sizes.has_fullscreen.then_some(sizes.button),
        Some(text_width(current_time)),
        duration.map(text_width),
    ];
    let mut room = width - sizes.padding;
    let mut fits = [false; 5];
    for (part, fits) in parts.into_iter().zip(&mut fits) {
        let Some(part) = part else {
            continue;
        };
        if part > room {
            break;
        }
        room -= part;
        *fits = true;
    }
    let [_, mute, fullscreen, ..] = fits;
    let menu = speed || (in_menu.mute && !mute) || (in_menu.fullscreen && !fullscreen);
    if menu
        && room < sizes.button
        && let Some(last) = fits.iter_mut().rfind(|fits| **fits)
    {
        *last = false;
    }
    let [play, mute, fullscreen, current_time, duration] = fits;
    Fits {
        play,
        mute,
        fullscreen,
        current_time,
        duration,
        menu,
    }
}

/// About how wide a time is in the controls' font of 14px, whichever that
/// is: Blink's estimate, so that nothing needs to be laid out to be hidden.
fn text_width(text: &str) -> f64 {
    text.chars()
        .map(|c| match c {
            '0'..='9' => 8.0,
            ':' => 3.0,
            '/' => 5.0,
            _ => 4.0,
        })
        .sum()
}

/// `seconds` as the controls show it: `1:02`, `1:02:03` (Blink's
/// `MediaControlsSharedHelpers::FormatTime`).
fn format_time(seconds: f64) -> String {
    // A duration may be any number: NaN is 0.
    let seconds = base::numerics::clamp_floor::<u64>(seconds);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// How much of the timeline's track is before the thumb's middle, and how
/// much of the file is there from its start on, as the sizes of the track's
/// two backgrounds.
fn timeline_segments(shown: &Shown) -> String {
    let &Shown { time, duration, .. } = shown;
    if !duration.is_finite() || duration <= 0.0 {
        return "0 100%, 0 100%".to_owned();
    }
    // From half of the 12px thumb in to half of it before the end, but at
    // the very ends.
    let at = |fraction: f64| {
        if fraction == 0.0 || shown.ended {
            format!("{}%", fraction * 100.0)
        } else {
            format!("calc(6px + (100% - 12px) * {fraction})")
        }
    };
    let played = at((time / duration).clamp(0.0, 1.0));
    let there = shown
        .buffered
        .iter()
        .find(|(from, to)| (*from..=*to).contains(&time))
        .map_or_else(
            || "0".to_owned(),
            |(_, to)| format!("max({played}, {}%)", (to / duration).min(1.0) * 100.0),
        );
    format!("{played} 100%, {there} 100%")
}

impl<'gc> Cx<'_, 'gc> {
    /// Whether `element` is a media element with controls to work (Blink's
    /// `ShouldShowControls`): a `<video>` that fills the screen has them
    /// anyway, since nothing else of its page is there to work it.
    pub fn has_media_controls(&self, element: NodeRef<'gc>) -> bool {
        self.is_media(element)
            && (self
                .attribute_value_by_id(element, names::local::CONTROLS)
                .is_some()
                || (self.is_fullscreen(element) && self.is_video(element)))
    }

    /// Which control of which media element `node` is, if it is one.
    pub fn media_control(&self, node: NodeRef<'gc>) -> Option<(NodeRef<'gc>, MediaControl)> {
        let id = self.shadow_pseudo_id(node)?;
        let control = match &*id.to_str() {
            PLAY => MediaControl::Play,
            TIMELINE => MediaControl::Timeline,
            VOLUME => MediaControl::Volume,
            MUTE => MediaControl::Mute,
            FULLSCREEN => MediaControl::Fullscreen,
            MENU => MediaControl::Menu,
            _ => return None,
        };
        // No other element's UA shadow tree has parts of these names.
        let element = self.shadow_host(self.containing_shadow_root(node)?)?;
        Some((element, control))
    }

    /// `element`'s `control`, if it has controls and they are made.
    pub fn media_control_of(
        &self,
        element: NodeRef<'gc>,
        control: MediaControl,
    ) -> Option<NodeRef<'gc>> {
        if !self.has_media_controls(element) {
            return None;
        }
        let parts = self.media_controls_parts(element)?;
        Some(match control {
            MediaControl::Play => parts.play,
            MediaControl::Timeline => parts.timeline,
            MediaControl::Volume => parts.volume,
            MediaControl::Mute => parts.mute,
            MediaControl::Fullscreen => parts.over_video?.fullscreen,
            MediaControl::Menu => parts.menu,
        })
    }

    /// The media element that `node` is, or whose controls it is one of.
    pub(crate) fn media_controls_around(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let element = if self.is_media(node) {
            node
        } else {
            self.shadow_host(self.containing_shadow_root(node)?)?
        };
        self.is_media(element).then_some(element)
    }

    /// The `<video>` whose pictures are below `node`, the part of its controls
    /// that has none of them there.
    pub fn video_below(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let id = self.shadow_pseudo_id(node)?;
        if !matches!(&*id.to_str(), CONTROLS | ENCLOSURE | PANEL) {
            return None;
        }
        self.media_controls_around(node)
            .filter(|&element| self.is_video(element))
    }

    /// Whether `element`'s controls are used, so that they have to be seen: the
    /// pointer is on one, the menu is open, or the focus is there; for `long`
    /// only one that is shown (`:focus-visible`).
    pub(crate) fn media_controls_in_use(&self, element: NodeRef<'gc>, long: bool) -> bool {
        let Some(parts) = self.media_controls_parts(element) else {
            return false;
        };
        // Or it left with one held.
        let has_pointer = |part| self.is_hovered(part) || self.is_active(part);
        let is_pointed_at = parts
            .over_video
            .is_some_and(|video| has_pointer(video.row) || has_pointer(video.timeline));
        let has_focus = self
            .focused_element(self.document_of(element))
            .filter(|_| self.has_focus_within(element))
            .is_some_and(|focused| !long || self.is_focus_visible(focused));
        is_pointed_at || self.select_popup_open(parts.menu) || has_focus
    }

    /// Whether `node` is what an `<audio>`'s panel has on it, or the row of a
    /// `<video>`'s with its buttons, or its timeline.
    pub fn is_on_media_panel(&self, node: NodeRef<'gc>) -> bool {
        self.parent(node)
            .is_some_and(|panel| self.is_part(panel, PANEL))
    }

    /// What is chosen in `menu`, a media element's `Menu` control.
    pub fn media_menu_choice(&self, menu: NodeRef<'gc>) -> Option<MediaMenuItem> {
        self.media_menu_item(self.first_selected_option(menu)?)
    }

    /// Whether `option` of `menu` is a button of a media element's controls,
    /// not something to choose.
    pub fn is_media_menu_button(&self, menu: NodeRef<'gc>, option: NodeRef<'gc>) -> bool {
        self.media_control(menu)
            .is_some_and(|(_, control)| control == MediaControl::Menu)
            && self
                .media_menu_item(option)
                .is_some_and(MediaMenuItem::is_button)
    }

    fn media_menu_item(&self, option: NodeRef<'gc>) -> Option<MediaMenuItem> {
        let value = self.attribute_value_by_id(option, names::local::VALUE)?;
        let value = value.borrow();
        match &*value.to_str() {
            FULLSCREEN_VALUE => Some(MediaMenuItem::Fullscreen),
            MUTE_VALUE => Some(MediaMenuItem::Mute),
            rate => rate.parse().ok().map(MediaMenuItem::Speed),
        }
    }

    /// Makes the controls in `root`, a media element's UA shadow root with
    /// nothing in it.
    pub(crate) fn build_media_controls(&self, root: NodeRef<'gc>) {
        let document = self.document_of(root);
        let is_video = self
            .shadow_host(root)
            .is_some_and(|host| self.is_video(host));
        let element = |name: &str, id: &str| {
            let element = self.create_element(document, QualName::html(name));
            self.set_attribute(element, "pseudo", id);
            element
        };
        let append = |parent, child| {
            self.insert(parent, child, None);
        };
        let button = |id: &str| {
            let button = element("button", id);
            self.set_attribute(button, "type", "button");
            let svg = |name: &str| {
                let name = QualName {
                    namespace: Some("http://www.w3.org/2000/svg"),
                    prefix: None,
                    local: name,
                };
                self.create_element(document, name)
            };
            let icon = svg("svg");
            self.set_attribute(icon, "pseudo", ICON);
            self.set_attribute(icon, "viewBox", "0 0 24 24");
            append(icon, svg("path"));
            append(button, icon);
            button
        };
        let slider = |id: &str, max: &str| {
            let range = element("input", id);
            self.set_attribute(range, "type", "range");
            self.set_attribute(range, "step", "any");
            self.set_attribute(range, "max", max);
            // Its track shows more than it does by itself.
            self.ensure_shadow_tree(range);
            range
        };
        let text = |id: &str| {
            let text = element("div", id);
            append(text, self.create_text(document, ""));
            text
        };

        let panel = element("div", PANEL);
        let timeline = slider(TIMELINE, "0");
        // Where the buttons are.
        let row = if is_video {
            let row = element("div", BUTTONS);
            append(panel, row);
            self.set_attribute(timeline, "class", "over-video");
            append(panel, timeline);
            row
        } else {
            panel
        };
        append(row, button(PLAY));
        append(row, text(CURRENT_TIME));
        append(row, text(DURATION));
        append(
            row,
            if is_video {
                element("div", SPACER)
            } else {
                timeline
            },
        );
        let volume = element("div", VOLUME_CONTAINER);
        append(volume, slider(VOLUME, "1"));
        append(volume, button(MUTE));
        append(row, volume);
        if is_video {
            append(row, button(FULLSCREEN));
        }
        append(row, element("select", MENU));

        let enclosure = element("div", ENCLOSURE);
        append(enclosure, panel);
        let controls = element("div", CONTROLS);
        append(controls, enclosure);
        if is_video {
            let loading = element("div", LOADING);
            append(loading, element("div", SPINNER));
            append(controls, loading);
        }
        append(root, controls);
    }

    /// The parts of `element`'s controls, if they are made.
    fn media_controls_parts(&self, element: NodeRef<'gc>) -> Option<Parts<'gc>> {
        // As `build_media_controls` made them: no script gets at them.
        let controls = self.first_child(self.user_agent_shadow_root(element)?)?;
        let enclosure = self.first_child(controls)?;
        let panel = self.first_child(enclosure)?;
        let over_video = if self.is_video(element) {
            let row = self.first_child(panel)?;
            Some(OverVideo {
                loading: self.next_sibling(enclosure)?,
                row,
                timeline: self.next_sibling(row)?,
                fullscreen: self.previous_sibling(self.last_child(row)?)?,
            })
        } else {
            None
        };
        let row = over_video.as_ref().map_or(panel, |video| video.row);
        let mut parts =
            std::iter::successors(self.first_child(row), |&part| self.next_sibling(part));
        let play = parts.next()?;
        let current_time = parts.next()?;
        let duration = parts.next()?;
        // Or what is there instead.
        let timeline = parts.next()?;
        let volume_container = parts.next()?;
        let menu = parts.last()?;
        let volume = self.first_child(volume_container)?;
        Some(Parts {
            controls,
            play,
            current_time,
            duration,
            timeline: over_video.as_ref().map_or(timeline, |video| video.timeline),
            volume_container,
            volume,
            mute: self.next_sibling(volume)?,
            menu,
            over_video,
        })
    }

    /// Makes `element`'s controls show what it is now, if it has any.
    pub fn sync_media_controls(&self, element: NodeRef<'gc>) {
        let Some(parts) = self.media_controls_parts(element) else {
            return;
        };
        let flag = |part, name, on: bool| {
            self.set_attribute_if_changed(part, name, on.then_some(""));
        };
        let shows = self.has_media_controls(element);
        flag(parts.controls, "hidden", !shows);
        if !shows {
            return;
        }
        let shown = self.media_shown(element);
        let empty = matches!(
            shown.network,
            MediaNetworkState::Empty | MediaNetworkState::NoSource
        );
        let nothing = shown.ready == MediaReadyState::Nothing;
        let idle = shown.network == MediaNetworkState::Idle;
        let live = shown.duration.is_infinite();

        flag(parts.play, "disabled", empty);
        flag(parts.timeline, "disabled", empty || (idle && nothing));
        flag(parts.mute, "disabled", !shown.has_sound);
        flag(parts.menu, "disabled", empty && parts.over_video.is_some());

        let current_time = format_time(shown.time);
        let without_file = empty && parts.over_video.is_none();
        let duration = (without_file || shown.duration.is_finite())
            .then(|| format!("/ {}", format_time(shown.duration)));
        let speed = !live && !self.media_controls_list_has(element, "noplaybackrate");
        let sizes = match &parts.over_video {
            None => AUDIO_SIZES,
            Some(video) => self.sync_over_video(element, video, parts.controls, &shown),
        };
        let is_fullscreen = self.is_fullscreen(element);
        let may_fill_screen =
            parts.over_video.is_some() && (is_fullscreen || self.may_fill_screen(element, &shown));
        let fits = what_fits(
            sizes,
            shown.width,
            &current_time,
            duration.as_deref(),
            speed,
            InMenu {
                mute: parts.over_video.is_some() && shown.has_sound,
                fullscreen: may_fill_screen,
            },
        );
        flag(parts.play, "hidden", !fits.play);
        flag(parts.current_time, "hidden", !fits.current_time);
        flag(
            parts.duration,
            "hidden",
            duration.is_none() || !fits.duration,
        );
        let has_timeline = parts
            .over_video
            .as_ref()
            .is_none_or(|_| has_room_for_timeline(sizes, shown.height));
        flag(parts.timeline, "hidden", live || !has_timeline);
        flag(parts.volume_container, "hidden", !fits.mute);
        flag(parts.volume, "hidden", !shown.has_sound);
        flag(parts.menu, "hidden", !fits.menu);
        if let Some(video) = &parts.over_video {
            flag(video.fullscreen, "disabled", !may_fill_screen);
            flag(video.fullscreen, "hidden", !fits.fullscreen);
            self.set_icon(
                video.fullscreen,
                if is_fullscreen {
                    EXIT_FULLSCREEN_ICON
                } else {
                    FULLSCREEN_ICON
                },
            );
        }

        self.set_icon(
            parts.play,
            if shown.paused { PLAY_ICON } else { PAUSE_ICON },
        );
        self.set_icon(
            parts.mute,
            if shown.volume == 0.0 {
                MUTED_ICON
            } else {
                SOUND_ICON
            },
        );
        for (part, text) in [
            (parts.current_time, Some(current_time)),
            (parts.duration, duration),
        ] {
            if let (Some(node), Some(text)) = (self.first_child(part), text) {
                self.set_data_if_changed(node, &text);
            }
        }

        let length = if shown.duration.is_finite() {
            shown.duration
        } else {
            0.0
        };
        self.set_attribute_if_changed(
            parts.timeline,
            "max",
            Some(&crate::number_to_string(length)),
        );
        self.set_slider(parts.timeline, shown.time, &timeline_segments(&shown));
        let volume = shown.volume * 100.0;
        self.set_slider(
            parts.volume,
            shown.volume,
            &format!("0 100%, {volume}% 100%"),
        );

        let fullscreen = || {
            self.ua_text(if is_fullscreen {
                UiStrings::media_exit_fullscreen
            } else {
                UiStrings::media_fullscreen
            })
        };
        let mute = || {
            self.ua_text(if shown.volume == 0.0 {
                UiStrings::media_unmute
            } else {
                UiStrings::media_mute
            })
        };
        let has_mute = parts.over_video.is_some() && shown.has_sound && !fits.mute;
        let buttons = [
            (may_fill_screen && !fits.fullscreen).then(|| (FULLSCREEN_VALUE, fullscreen())),
            has_mute.then(|| (MUTE_VALUE, mute())),
        ];
        self.sync_media_menu(parts.menu, &buttons, speed, shown.playback_rate);
    }

    /// Whether the `<video>` `element` has something to fill the screen with, and
    /// is let (Blink's `ShouldShowFullscreenButton`).
    fn may_fill_screen(&self, element: NodeRef<'gc>, shown: &Shown) -> bool {
        shown.has_pictures
            && self.document_allows_feature(
                self.document_of(element),
                site::PermissionsPolicyFeature::Fullscreen,
            )
            && !self.media_controls_list_has(element, "nofullscreen")
    }

    /// What a `<video>`'s controls have besides an `<audio>`'s. How large they are.
    fn sync_over_video(
        &self,
        element: NodeRef<'gc>,
        video: &OverVideo<'gc>,
        controls: NodeRef<'gc>,
        shown: &Shown,
    ) -> Sizes {
        let is_large = shown.width >= LARGE_WIDTH;
        let sizes = if is_large {
            LARGE_VIDEO_SIZES
        } else {
            VIDEO_SIZES
        };
        // Nothing else is there to be seen.
        let is_blank = shown.ready == MediaReadyState::Nothing && self.image_src(element).is_none();
        // Blink's names for them.
        let classes: Vec<&str> = [
            (is_large, "sizing-large"),
            (is_blank, "use-default-poster"),
            (shown.hides, "transparent"),
        ]
        .into_iter()
        .filter_map(|(is_so, class)| is_so.then_some(class))
        .collect();
        let class = (!classes.is_empty()).then(|| classes.join(" "));
        self.set_attribute_if_changed(controls, "class", class.as_deref());
        for (part, is_hidden) in [
            (video.loading, !shown.waits()),
            (video.row, shown.height < sizes.button),
        ] {
            self.set_attribute_if_changed(part, "hidden", is_hidden.then_some(""));
        }
        sizes
    }

    /// `menu` has `buttons`, each its value and its label, and the `speed`s if they
    /// are to choose from; that it plays at `rate` is what is chosen.
    fn sync_media_menu(
        &self,
        menu: NodeRef<'gc>,
        buttons: &[Option<(&str, String)>; 2],
        speed: bool,
        rate: f64,
    ) {
        let document = self.document_of(menu);
        let items = || std::iter::successors(self.first_child(menu), |&at| self.next_sibling(at));
        let item_of = |value: &str| {
            items().find(|&item| {
                self.attribute_value_by_id(item, names::local::VALUE)
                    .is_some_and(|is| &*is.borrow().to_str() == value)
            })
        };
        let buttons = || buttons.iter().flatten();
        // What it is made of, but for the labels of those that have two.
        let is_so = [FULLSCREEN_VALUE, MUTE_VALUE]
            .iter()
            .all(|value| item_of(value).is_some() == buttons().any(|(button, _)| button == value));
        let has_speed = self
            .last_child(menu)
            .and_then(|last| self.media_menu_item(last))
            .is_some_and(|last| !last.is_button());
        // The user chooses from it by where things are.
        let is_open = self.select_popup_open(menu);
        if !is_open && !(is_so && has_speed == speed) {
            while let Some(item) = self.first_child(menu) {
                self.remove(item);
            }
            let add = |name: &str, value: Option<&str>, label: &str| {
                let item = self.create_element(document, QualName::html(name));
                if let Some(value) = value {
                    self.set_attribute(item, "value", value);
                    self.insert(item, self.create_text(document, label), None);
                }
                self.insert(menu, item, None);
            };
            for (value, label) in buttons() {
                add("option", Some(value), label);
            }
            if speed {
                if self.first_child(menu).is_some() {
                    add("hr", None, "");
                }
                for rate in SPEEDS {
                    let value = rate.to_string();
                    let label = if rate == 1.0 {
                        self.ua_text(UiStrings::media_normal_speed)
                    } else {
                        value.clone()
                    };
                    add("option", Some(&value), &label);
                }
            }
        }
        for (value, label) in buttons() {
            if let Some(text) = item_of(value).and_then(|item| self.first_child(item)) {
                self.set_data_if_changed(text, label);
            }
        }
        if self.media_menu_choice(menu) != Some(MediaMenuItem::Speed(rate)) {
            let speed = MediaMenuItem::Speed(rate);
            let option = items().find(|item| self.media_menu_item(*item) == Some(speed));
            self.select_only(menu, option);
        }
    }

    fn set_icon(&self, button: NodeRef<'gc>, icon: &str) {
        let path = self
            .first_child(button)
            .and_then(|svg| self.first_child(svg));
        if let Some(path) = path {
            self.set_attribute_if_changed(path, "d", Some(icon));
        }
    }

    /// `slider`'s value, and its track's segments.
    fn set_slider(&self, slider: NodeRef<'gc>, value: f64, segments: &str) {
        let value = crate::number_to_string(value);
        if *self.input_value(slider).to_str() != *value {
            // A range takes any.
            let _ = self.set_input_value(slider, &value);
        }
        if let Some(track) = self
            .slider_thumb(slider)
            .and_then(|thumb| self.parent(thumb))
        {
            let style = format!("background-size: {segments}");
            self.set_attribute_if_changed(track, "style", Some(&style));
        }
    }

    /// Whether `element`'s `controlslist` has `token`.
    fn media_controls_list_has(&self, element: NodeRef<'gc>, token: &str) -> bool {
        self.attribute_value_by_id(element, names::local::CONTROLSLIST)
            .is_some_and(|list| {
                list.borrow()
                    .to_str()
                    .split_ascii_whitespace()
                    .any(|has| has.eq_ignore_ascii_case(token))
            })
    }
}

/// Whether a `<video>` of `height` has room for its timeline below its row of
/// buttons, or without that if there is none for it.
fn has_room_for_timeline(sizes: Sizes, height: f64) -> bool {
    let row = if height < sizes.button {
        0.0
    } else {
        sizes.button
    };
    height - row >= TIMELINE_HEIGHT
}

struct Parts<'gc> {
    controls: NodeRef<'gc>,
    play: NodeRef<'gc>,
    current_time: NodeRef<'gc>,
    duration: NodeRef<'gc>,
    timeline: NodeRef<'gc>,
    volume_container: NodeRef<'gc>,
    volume: NodeRef<'gc>,
    mute: NodeRef<'gc>,
    menu: NodeRef<'gc>,
    over_video: Option<OverVideo<'gc>>,
}

/// What a `<video>`'s controls have besides an `<audio>`'s.
struct OverVideo<'gc> {
    loading: NodeRef<'gc>,
    /// The buttons and the times.
    row: NodeRef<'gc>,
    timeline: NodeRef<'gc>,
    fullscreen: NodeRef<'gc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_shown_as_in_chrome() {
        for (seconds, shown) in [
            (0.0, "0:00"),
            (9.99, "0:09"),
            (62.0, "1:02"),
            (3599.9, "59:59"),
            (3600.0, "1:00:00"),
            (36_061.0, "10:01:01"),
            (f64::NAN, "0:00"),
        ] {
            assert_eq!(format_time(seconds), shown);
        }
    }

    /// What Chrome hides of `0:00 / 10:00` at each width.
    #[test]
    fn what_there_is_no_room_for_is_hidden() {
        let shown = |width, speed| {
            let duration = Some("/ 10:00");
            let in_menu = InMenu {
                mute: false,
                fullscreen: false,
            };
            let fits = what_fits(AUDIO_SIZES, width, "0:00", duration, speed, in_menu);
            assert_eq!((fits.menu, fits.fullscreen), (speed, false));
            [fits.play, fits.mute, fits.current_time, fits.duration]
        };
        // 20, then 32, 32, 27 and 44, and 32 for the speeds.
        for (width, fits) in [
            (187.0, [true; 4]),
            (186.0, [true, true, true, false]),
            (143.0, [true, true, true, false]),
            (142.0, [true, true, false, false]),
            // The speeds take the time's place, till there is none for it
            // either.
            (111.0, [true, true, false, false]),
            (110.0, [true, false, false, false]),
            (84.0, [true, false, false, false]),
            (83.0, [false; 4]),
            (0.0, [false; 4]),
        ] {
            assert_eq!(shown(width, true), fits, "{width}");
        }
        assert_eq!(shown(155.0, false), [true; 4]);
        assert_eq!(shown(154.0, false), [true, true, true, false]);
        assert_eq!(shown(52.0, false), [true, false, false, false]);
        assert_eq!(shown(51.0, false), [false; 4]);
    }

    /// The menu is there for the buttons too, once they have no room.
    #[test]
    fn the_buttons_bring_the_menu() {
        let of = |mute, fullscreen, width, speed| {
            let in_menu = InMenu { mute, fullscreen };
            let fits = what_fits(VIDEO_SIZES, width, "0:00", None, speed, in_menu);
            let buttons = [fits.play, fits.mute, fits.fullscreen];
            (buttons, fits.current_time, fits.menu)
        };
        let shown = |width, speed| of(true, true, width, speed);
        // 26, then three of 48 and 27, and 48 for the menu.
        for (width, buttons, time, menu) in [
            (197.0, [true; 3], true, false),
            (196.0, [true; 3], false, false),
            (170.0, [true; 3], false, false),
            (169.0, [true, false, false], false, true),
            (122.0, [true, false, false], false, true),
            (121.0, [false; 3], false, true),
        ] {
            assert_eq!(shown(width, false), (buttons, time, menu), "{width}");
        }
        for (width, buttons, time) in [
            (245.0, [true; 3], true),
            (244.0, [true; 3], false),
            (197.0, [true; 3], false),
            (196.0, [true, true, false], false),
            (170.0, [true, true, false], false),
            (169.0, [true, false, false], false),
            (122.0, [true, false, false], false),
            (121.0, [false; 3], false),
        ] {
            assert_eq!(shown(width, true), (buttons, time, true), "{width}");
        }
        // One that can't be pressed isn't there either, nor is the menu for it.
        let two = ([true, true, false], false, false);
        assert_eq!(of(true, false, 169.0, false), two);
        assert_eq!(of(false, false, 169.0, false), two);
        let one = ([true, false, false], false, false);
        assert_eq!(of(false, false, 121.0, false), one);
        assert_eq!(of(false, true, 121.0, false), ([false; 3], false, true));
        assert_eq!(of(true, false, 121.0, false), ([false; 3], false, true));
    }

    #[test]
    fn the_track_shows_what_was_played_and_what_is_there() {
        let shown = |time, ended, buffered: &[(f64, f64)]| {
            timeline_segments(&Shown {
                network: MediaNetworkState::Idle,
                ready: MediaReadyState::EnoughData,
                paused: true,
                ended,
                time,
                duration: 8.0,
                buffered: buffered.to_vec(),
                has_sound: true,
                has_pictures: false,
                volume: 1.0,
                playback_rate: 1.0,
                width: 300.0,
                height: 54.0,
                hides: false,
            })
        };
        assert_eq!(shown(0.0, false, &[]), "0% 100%, 0 100%");
        assert_eq!(
            shown(0.0, false, &[(0.0, 4.0)]),
            "0% 100%, max(0%, 50%) 100%"
        );
        // The part that is there around the time, no other.
        assert_eq!(
            shown(2.0, false, &[(0.0, 1.0), (1.5, 6.0)]),
            "calc(6px + (100% - 12px) * 0.25) 100%, \
             max(calc(6px + (100% - 12px) * 0.25), 75%) 100%"
        );
        assert_eq!(
            shown(2.0, false, &[(3.0, 8.0)]),
            "calc(6px + (100% - 12px) * 0.25) 100%, 0 100%"
        );
        assert_eq!(
            shown(8.0, true, &[(0.0, 9.0)]),
            "100% 100%, max(100%, 100%) 100%"
        );
    }
}

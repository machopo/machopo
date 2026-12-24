//! The controls an `<audio controls>` shows (Blink's `MediaControlsImpl`
//! and its `MediaControlElementsHelper`): its UA shadow tree
//! (`ua_shadow`), made of a page's own controls, two `<button>`s, two
//! ranges and a `<select>` whose menu is the speeds. The parts pages style in
//! Chrome have Chrome's shadow pseudo ids.
//!
//! The tree follows the element: a step of the element's that changes
//! something it shows has it brought up to date (`Media::fire`, as Blink's
//! controls listen to the element's events), and so does its width, which the
//! document's observer of these elements tells (`resize`): what there is no
//! room for is hidden. What the user does with the parts is `dom_api`'s.

use crate::{Cx, MediaNetworkState, MediaReadyState, NodeRef, QualName, names};

/// The shadow pseudo ids, in the tree's order.
pub(crate) const CONTROLS: &str = "-webkit-media-controls";
const ENCLOSURE: &str = "-webkit-media-controls-enclosure";
const PANEL: &str = "-webkit-media-controls-panel";
const PLAY: &str = "-webkit-media-controls-play-button";
const CURRENT_TIME: &str = "-webkit-media-controls-current-time-display";
const DURATION: &str = "-webkit-media-controls-time-remaining-display";
const TIMELINE: &str = "-webkit-media-controls-timeline";
const VOLUME_CONTAINER: &str = "-webkit-media-controls-volume-control-container";
const VOLUME: &str = "-webkit-media-controls-volume-slider";
const MUTE: &str = "-webkit-media-controls-mute-button";
const SPEED: &str = "-internal-media-controls-overflow-button";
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

/// The speeds to choose from, as Chrome has them.
const SPEEDS: [(f64, &str); 8] = [
    (0.25, "0.25"),
    (0.5, "0.5"),
    (0.75, "0.75"),
    (1.0, "Normal"),
    (1.25, "1.25"),
    (1.5, "1.5"),
    (1.75, "1.75"),
    (2.0, "2"),
];

/// How wide the panel's padding and a button are, in px, as the UA stylesheet
/// has them.
const PANEL_PADDING: f64 = 20.0;
const BUTTON_WIDTH: f64 = 32.0;

/// A control of a media element's that the user works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaControl {
    Play,
    Timeline,
    Volume,
    Mute,
    Speed,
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
    /// 0 while it is muted.
    pub(crate) volume: f64,
    pub(crate) playback_rate: f64,
    /// The width of the element's content box.
    pub(crate) width: f64,
}

/// Which parts there is room for.
#[derive(Debug, PartialEq, Eq)]
struct Fits {
    play: bool,
    mute: bool,
    current_time: bool,
    duration: bool,
}

/// What fits in `width`, in the order Chrome keeps them; the button of the
/// speeds, if it is wanted, takes the place of the last that would.
fn what_fits(width: f64, current_time: &str, duration: Option<&str>, speed: bool) -> Fits {
    let mut room = width - PANEL_PADDING;
    let mut fit = 0_u8;
    for part in [
        BUTTON_WIDTH,
        BUTTON_WIDTH,
        text_width(current_time),
        text_width(duration.unwrap_or_default()),
    ] {
        if part > room {
            break;
        }
        room -= part;
        fit = fit.saturating_add(1);
    }
    if speed && room < BUTTON_WIDTH {
        fit = fit.saturating_sub(1);
    }
    Fits {
        play: fit > 0,
        mute: fit > 1,
        current_time: fit > 2,
        duration: fit > 3,
    }
}

/// About how wide a time is in the controls' font of 14px, whichever that
/// is: Blink's estimate, so that nothing needs to be laid out to be hidden.
fn text_width(text: &str) -> f64 {
    text.chars()
        .map(|c| if c.is_ascii_digit() { 8.0 } else { 4.0 })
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
    /// Whether `element` is a media element with controls to work: a `<video>` has
    /// none yet.
    pub fn has_media_controls(&self, element: NodeRef<'gc>) -> bool {
        self.is_audio(element)
            && self
                .attribute_value_by_id(element, names::local::CONTROLS)
                .is_some()
    }

    /// Which control of which media element `node` is, if it is one.
    pub fn media_control(&self, node: NodeRef<'gc>) -> Option<(NodeRef<'gc>, MediaControl)> {
        let id = self.shadow_pseudo_id(node)?;
        let control = match &*id.to_str() {
            PLAY => MediaControl::Play,
            TIMELINE => MediaControl::Timeline,
            VOLUME => MediaControl::Volume,
            MUTE => MediaControl::Mute,
            SPEED => MediaControl::Speed,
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
            MediaControl::Speed => parts.speed,
        })
    }

    /// Whether `node` is one of the things on a media element's panel.
    pub fn is_on_media_panel(&self, node: NodeRef<'gc>) -> bool {
        self.parent(node)
            .is_some_and(|panel| self.is_part(panel, PANEL))
    }

    /// The speed chosen of `speeds`, a media element's `Speed` control.
    pub fn media_speed_chosen(&self, speeds: NodeRef<'gc>) -> Option<f64> {
        let chosen = self.first_selected_option(speeds)?;
        let value = self.attribute_value_by_id(chosen, names::local::VALUE)?;
        value.borrow().to_str().parse().ok()
    }

    /// Makes the controls in `root`, a media element's UA shadow root with
    /// nothing in it.
    pub(crate) fn build_media_controls(&self, root: NodeRef<'gc>) {
        let document = self.document_of(root);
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
        append(panel, button(PLAY));
        append(panel, text(CURRENT_TIME));
        append(panel, text(DURATION));
        append(panel, slider(TIMELINE, "0"));
        let volume = element("div", VOLUME_CONTAINER);
        append(volume, slider(VOLUME, "1"));
        append(volume, button(MUTE));
        append(panel, volume);
        let speeds = element("select", SPEED);
        for (rate, label) in SPEEDS {
            let option = self.create_element(document, QualName::html("option"));
            self.set_attribute(option, "value", &rate.to_string());
            append(option, self.create_text(document, label));
            append(speeds, option);
        }
        append(panel, speeds);

        let enclosure = element("div", ENCLOSURE);
        append(enclosure, panel);
        let controls = element("div", CONTROLS);
        append(controls, enclosure);
        append(root, controls);
    }

    /// The parts of `element`'s controls, if they are made.
    fn media_controls_parts(&self, element: NodeRef<'gc>) -> Option<Parts<'gc>> {
        let root = self.user_agent_shadow_root(element)?;
        let panel = self.first_child(self.first_child(self.first_child(root)?)?)?;
        // As `build_media_controls` made them: no script gets at them.
        let mut parts =
            std::iter::successors(self.first_child(panel), |&part| self.next_sibling(part));
        let play = parts.next()?;
        let current_time = parts.next()?;
        let duration = parts.next()?;
        let timeline = parts.next()?;
        let volume_container = parts.next()?;
        let speed = parts.next()?;
        let volume = self.first_child(volume_container)?;
        Some(Parts {
            play,
            current_time,
            duration,
            timeline,
            volume_container,
            volume,
            mute: self.next_sibling(volume)?,
            speed,
        })
    }

    /// Makes `element`'s controls show what it is now.
    pub(crate) fn sync_media_controls(&self, element: NodeRef<'gc>) {
        if !self.has_media_controls(element) {
            return;
        }
        let Some(parts) = self.media_controls_parts(element) else {
            return;
        };
        let shown = self.media_shown(element);
        let empty = matches!(
            shown.network,
            MediaNetworkState::Empty | MediaNetworkState::NoSource
        );
        let nothing = shown.ready == MediaReadyState::Nothing;
        let idle = shown.network == MediaNetworkState::Idle;
        let live = shown.duration.is_infinite();

        let flag = |part, name, on: bool| {
            self.set_attribute_if_changed(part, name, on.then_some(""));
        };
        flag(parts.play, "disabled", empty);
        flag(parts.timeline, "disabled", empty || (idle && nothing));
        flag(parts.mute, "disabled", nothing);

        let current_time = format_time(shown.time);
        let duration = (empty || shown.duration.is_finite())
            .then(|| format!("/ {}", format_time(shown.duration)));
        let speed = !live && !self.media_controls_list_has(element, "noplaybackrate");
        let fits = what_fits(shown.width, &current_time, duration.as_deref(), speed);
        flag(parts.play, "hidden", !fits.play);
        flag(parts.current_time, "hidden", !fits.current_time);
        flag(
            parts.duration,
            "hidden",
            duration.is_none() || !fits.duration,
        );
        flag(parts.timeline, "hidden", live);
        flag(parts.volume_container, "hidden", !fits.mute);
        flag(parts.volume, "hidden", nothing);
        flag(parts.speed, "hidden", !speed);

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

        if self.media_speed_chosen(parts.speed) != Some(shown.playback_rate) {
            let option = SPEEDS
                .iter()
                .position(|(rate, _)| *rate == shown.playback_rate)
                .and_then(|at| {
                    std::iter::successors(self.first_child(parts.speed), |&option| {
                        self.next_sibling(option)
                    })
                    .nth(at)
                });
            self.select_only(parts.speed, option);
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

struct Parts<'gc> {
    play: NodeRef<'gc>,
    current_time: NodeRef<'gc>,
    duration: NodeRef<'gc>,
    timeline: NodeRef<'gc>,
    volume_container: NodeRef<'gc>,
    volume: NodeRef<'gc>,
    mute: NodeRef<'gc>,
    speed: NodeRef<'gc>,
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
            let fits = what_fits(width, "0:00", Some("/ 10:00"), speed);
            [fits.play, fits.mute, fits.current_time, fits.duration]
        };
        // 20, then 32, 32, 28 and 44, and 32 for the speeds.
        for (width, fits) in [
            (188.0, [true; 4]),
            (187.0, [true, true, true, false]),
            (144.0, [true, true, true, false]),
            (143.0, [true, true, false, false]),
            // The speeds take the time's place, till there is none for it
            // either.
            (112.0, [true, true, false, false]),
            (111.0, [true, false, false, false]),
            (84.0, [true, false, false, false]),
            (83.0, [false; 4]),
            (0.0, [false; 4]),
        ] {
            assert_eq!(shown(width, true), fits, "{width}");
        }
        assert_eq!(shown(156.0, false), [true; 4]);
        assert_eq!(shown(155.0, false), [true, true, true, false]);
        assert_eq!(shown(52.0, false), [true, false, false, false]);
        assert_eq!(shown(51.0, false), [false; 4]);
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
                volume: 1.0,
                playback_rate: 1.0,
                width: 300.0,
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

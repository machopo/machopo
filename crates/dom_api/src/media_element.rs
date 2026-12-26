//! HTML's media elements (https://html.spec.whatwg.org/#media-elements):
//! the members of `HTMLMediaElement`, `HTMLAudioElement`, `HTMLVideoElement`,
//! `MediaError` and `TimeRanges`, and what the DOM leaves to the engine of the elements'
//! steps (Blink's `HTMLMediaElement`): their microtask
//! (`run_media_updates`), their tasks (`run_media_task`) and the promises
//! `play()` gave. The DOM keeps the elements' states (`dom`'s `media`).

use css::media::MediaQueryList;
use dom::{
    DueMediaTask, MediaDecoders, MediaError, MediaSupport, NodeRef, NodeRoot, PlayError,
    SettledPlays, TargetRoot, TimeRanges, VideoPlaybackQuality, names,
};
use elise::Gc;
use media::Decoders;
use media::mime::{CanPlay, can_play_type as can_play};

use crate::exception::DomException;
use crate::typed::{PromiseOf, ScriptHost};
use crate::{ApiCx, ApiError, DomStr, ExceptionName};

/// What HTML has the media elements do once script is done, for each whose
/// microtask is due: what to load chosen, and the players for it made.
pub fn run_media_updates<H: ScriptHost>(host: &mut H) {
    host.mutate(|cx| {
        let support = MediaSupport {
            matches: &|element, query| {
                MediaQueryList::parse(query).matches(&crate::image::environment(cx, element))
            },
            plays: &|of_type| may_play(cx, of_type),
        };
        for element in cx.take_media_updates() {
            cx.run_media_update(element, &support);
        }
    });
    host.send_media_loads();
}

/// Task `task` of `element`'s: its event fires, or its promises settle.
pub(crate) fn run_media_task<H: ScriptHost>(host: &mut H, element: &NodeRoot, task: u64) {
    enum Due {
        Fire(NodeRoot, dom::NameId),
        Settle(SettledPlays),
    }
    let due = host.mutate(|cx| {
        let task = cx.take_media_task(element.get(cx.gc), task)?;
        Some(match task {
            DueMediaTask::Fire(target, event) => Due::Fire(cx.root(target), event),
            DueMediaTask::Settle(plays) => Due::Settle(plays),
        })
    });
    match due {
        Some(Due::Fire(target, event)) => {
            crate::fire_event(host, &TargetRoot::Node(target), event, false, false);
        }
        Some(Due::Settle(plays)) => settle(host, &plays),
        None => {}
    }
}

/// The promises an operation settled (`load()`), before it returns.
pub fn settle_plays<H: ScriptHost>(host: &mut H) {
    for plays in host.mutate(|cx| cx.take_settled_plays()) {
        settle(host, &plays);
    }
}

fn settle<H: ScriptHost>(host: &mut H, plays: &SettledPlays) {
    host.settle_promises(&plays.promises, plays.error.map(play_error));
}

/// Why `play()` failed, as Chrome says it.
fn play_error(error: PlayError) -> ApiError {
    let (name, message) = match error {
        PlayError::NotAllowed => (
            ExceptionName::NotAllowed,
            "play() failed because the user didn't interact with the document first. \
             https://goo.gl/xX8pDD",
        ),
        PlayError::Load => (
            ExceptionName::Abort,
            "The play() request was interrupted by a new load request. https://goo.gl/LdLk22",
        ),
        PlayError::Pause => (
            ExceptionName::Abort,
            "The play() request was interrupted by a call to pause(). https://goo.gl/LdLk22",
        ),
        PlayError::End => (
            ExceptionName::Abort,
            "The play() request was interrupted by end of playback. https://goo.gl/LdLk22",
        ),
        PlayError::Removed => (
            ExceptionName::Abort,
            "The play() request was interrupted because the media was removed from the document. \
             https://goo.gl/LdLk22",
        ),
        PlayError::Hidden => (
            ExceptionName::Abort,
            "The play() request was interrupted because video-only background media was paused \
             to save power. https://goo.gl/LdLk22",
        ),
        PlayError::NoSource => (
            ExceptionName::NotSupported,
            "Failed to load because no supported source was found.",
        ),
        PlayError::NotSupported => (
            ExceptionName::NotSupported,
            "The element has no supported sources.",
        ),
    };
    ApiError::Dom(DomException {
        name,
        message: message.to_owned(),
    })
}

/// Whether a file a `<source>` (or a `data:` URL) says is of type `of_type`
/// may be played: it is loaded to see for `application/octet-stream`, which
/// says nothing.
fn may_play(cx: &ApiCx<'_, '_>, of_type: &str) -> bool {
    site::mime::parse_mime_type(of_type).is_some_and(|parsed| {
        let codecs = parsed.param("codecs");
        (parsed.essence == "application/octet-stream" && codecs.is_none())
            || can_play(&parsed.essence, codecs.unwrap_or_default(), decoders(cx)) != CanPlay::No
    })
}

// --- HTMLAudioElement ---------------------------------------------------------

/// `new Audio(src)`: an `<audio>` of the current window's document that is
/// to load all of its file, `src` if given.
pub(crate) fn construct_audio<'gc>(
    cx: &ApiCx<'_, 'gc>,
    window: Option<Gc<'gc, dom::Window>>,
    src: Option<&str>,
) -> Result<NodeRef<'gc>, ApiError> {
    let window = window.ok_or_else(|| ApiError::type_error("Illegal constructor"))?;
    let document = cx.window_document(window);
    let audio = cx.create_element(document, dom::QualName::html("audio"));
    cx.set_attribute(audio, "preload", "auto");
    if let Some(src) = src {
        cx.set_attribute(audio, "src", src);
    }
    Ok(audio)
}

// --- HTMLVideoElement ---------------------------------------------------------

/// `videoWidth`: 0 while it isn't known.
pub(crate) fn video_width<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u32, ApiError> {
    Ok(cx.video_size(this).map_or(0, |size| size.width))
}

pub(crate) fn video_height<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u32, ApiError> {
    Ok(cx.video_size(this).map_or(0, |size| size.height))
}

// --- HTMLMediaElement -----------------------------------------------------------

pub(crate) fn error<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<Gc<'gc, MediaError>>, ApiError> {
    Ok(cx.media_error(this))
}

pub(crate) fn current_src<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.media_current_src(this)))
}

pub(crate) fn network_state<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u16, ApiError> {
    Ok(cx.media_network_state(this) as u16)
}

pub(crate) fn ready_state<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u16, ApiError> {
    Ok(cx.media_ready_state(this) as u16)
}

/// `preload`: `metadata` without one, as HTML suggests; the empty string is
/// `auto`.
pub(crate) fn preload<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    let empty = cx
        .attribute_value_by_id(this, names::local::PRELOAD)
        .is_some_and(|value| value.borrow().to_str().is_empty());
    if empty {
        return Ok(DomStr::fresh("auto"));
    }
    Ok(crate::reflect::enumerated(
        cx,
        this,
        names::local::PRELOAD,
        &["none", "metadata", "auto"],
        Some("metadata"),
        "metadata",
    ))
}

pub(crate) fn buffered<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, TimeRanges>, ApiError> {
    Ok(cx.new_time_ranges(cx.media_buffered(this)))
}

pub(crate) fn played<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, TimeRanges>, ApiError> {
    Ok(cx.new_time_ranges(cx.media_played(this)))
}

pub(crate) fn seekable<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, TimeRanges>, ApiError> {
    Ok(cx.new_time_ranges(cx.media_seekable(this)))
}

pub(crate) fn seeking<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<bool, ApiError> {
    Ok(cx.media_seeking(this))
}

pub(crate) fn load<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<(), ApiError> {
    cx.load_media(this);
    Ok(())
}

/// What there is to decode with, for whoever asks whether a type can be played: what the
/// engine's host says, or, if there is none that does, what this process has.
pub(crate) fn decoders(cx: &ApiCx<'_, '_>) -> Decoders {
    match cx.media_decoders() {
        Some(MediaDecoders { aac, h264 }) => Decoders { aac, h264 },
        None => Decoders::of_this_process(),
    }
}

/// `canPlayType()`: "" for no.
pub(crate) fn can_play_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    _: NodeRef<'gc>,
    of_type: &str,
) -> Result<DomStr<'gc>, ApiError> {
    let answer = site::mime::parse_mime_type(of_type).map_or(CanPlay::No, |parsed| {
        let codecs = parsed.param("codecs").unwrap_or_default();
        can_play(&parsed.essence, codecs, decoders(cx))
    });
    Ok(DomStr::fresh(match answer {
        CanPlay::No => "",
        CanPlay::Maybe => "maybe",
        CanPlay::Probably => "probably",
    }))
}

pub(crate) fn current_time<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<f64, ApiError> {
    Ok(cx.media_current_time(this))
}

pub(crate) fn set_current_time<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    time: f64,
) -> Result<(), ApiError> {
    cx.set_media_current_time(this, time);
    Ok(())
}

pub(crate) fn fast_seek<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    time: f64,
) -> Result<(), ApiError> {
    cx.fast_seek_media(this, time);
    Ok(())
}

pub(crate) fn duration<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<f64, ApiError> {
    Ok(cx.media_duration(this))
}

pub(crate) fn paused<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<bool, ApiError> {
    Ok(cx.media_paused(this))
}

pub(crate) fn ended<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<bool, ApiError> {
    Ok(cx.media_ended(this))
}

/// `play()`: resolved as it plays, rejected if it doesn't come to.
pub(crate) fn play<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<PromiseOf<'gc>, ApiError> {
    let promise = cx.new_promise_number();
    cx.play_media(this, promise).map_err(play_error)?;
    Ok(PromiseOf::Pending(promise))
}

pub(crate) fn pause<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<(), ApiError> {
    cx.pause_media(this);
    Ok(())
}

/// The least and the most a player does (Blink's `kMinPlaybackRate` and
/// `kMaxPlaybackRate`).
const PLAYBACK_RATES: std::ops::RangeInclusive<f64> = 0.0625..=16.0;

fn is_playback_rate(rate: f64) -> bool {
    rate == 0.0 || PLAYBACK_RATES.contains(&rate)
}

pub(crate) fn playback_rate<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<f64, ApiError> {
    Ok(cx.media_playback_rate(this))
}

pub(crate) fn set_playback_rate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    rate: f64,
) -> Result<(), ApiError> {
    if !is_playback_rate(rate) {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::NotSupported,
            message: format!(
                "The provided playback rate ({rate}) is not in the supported playback range."
            ),
        }));
    }
    cx.set_media_playback_rate(this, rate);
    Ok(())
}

pub(crate) fn default_playback_rate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<f64, ApiError> {
    Ok(cx.media_default_playback_rate(this))
}

/// `defaultPlaybackRate = rate`: nothing for one that no player does, as in
/// Blink (HTML takes any, and says of none what `load()` does with it).
pub(crate) fn set_default_playback_rate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    rate: f64,
) -> Result<(), ApiError> {
    if is_playback_rate(rate) {
        cx.set_media_default_playback_rate(this, rate);
    }
    Ok(())
}

pub(crate) fn preserves_pitch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<bool, ApiError> {
    Ok(cx.media_preserves_pitch(this))
}

pub(crate) fn set_preserves_pitch<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    preserves_pitch: bool,
) -> Result<(), ApiError> {
    cx.set_media_preserves_pitch(this, preserves_pitch);
    Ok(())
}

pub(crate) fn volume<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<f64, ApiError> {
    Ok(cx.media_volume(this))
}

pub(crate) fn set_volume<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    volume: f64,
) -> Result<(), ApiError> {
    if !(0.0..=1.0).contains(&volume) {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::IndexSize,
            message: format!("The volume provided ({volume}) is outside the range [0, 1]."),
        }));
    }
    cx.set_media_volume(this, volume);
    Ok(())
}

pub(crate) fn muted<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<bool, ApiError> {
    Ok(cx.media_muted(this))
}

pub(crate) fn set_muted<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    muted: bool,
) -> Result<(), ApiError> {
    cx.set_media_muted(this, muted);
    Ok(())
}

// --- VideoPlaybackQuality ---------------------------------------------------------

/// `getVideoPlaybackQuality()`.
pub(crate) fn playback_quality<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, VideoPlaybackQuality>, ApiError> {
    // There is no time where there is no window.
    let context = cx
        .window_of(cx.document_of(this))
        .map(|window| cx.window_context(window));
    let created = context.map_or(0.0, |context| crate::performance::context_now(cx, context));
    Ok(cx.new_playback_quality(this, created))
}

pub(crate) fn quality_created<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, VideoPlaybackQuality>,
) -> Result<f64, ApiError> {
    Ok(cx.playback_quality(this).0)
}

pub(crate) fn total_video_frames<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, VideoPlaybackQuality>,
) -> Result<u32, ApiError> {
    Ok(cx.playback_quality(this).1.total)
}

pub(crate) fn dropped_video_frames<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, VideoPlaybackQuality>,
) -> Result<u32, ApiError> {
    Ok(cx.playback_quality(this).1.dropped)
}

/// `corruptedVideoFrames`: a decoder doesn't say so of its pictures, and the attribute is
/// deprecated.
pub(crate) fn corrupted_video_frames<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, VideoPlaybackQuality>,
) -> Result<u32, ApiError> {
    Ok(0)
}

// --- MediaError -------------------------------------------------------------------

pub(crate) fn error_code<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MediaError>,
) -> Result<u16, ApiError> {
    Ok(cx.media_error_code(this))
}

pub(crate) fn error_message<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MediaError>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.media_error_message(this).to_owned()))
}

// --- TimeRanges -------------------------------------------------------------------

pub(crate) fn ranges_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, TimeRanges>,
) -> Result<u32, ApiError> {
    Ok(u32::try_from(cx.time_ranges(this).len()).unwrap_or(u32::MAX))
}

fn range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, TimeRanges>,
    index: u32,
) -> Result<(f64, f64), ApiError> {
    let ranges = cx.time_ranges(this);
    usize::try_from(index)
        .ok()
        .and_then(|index| ranges.get(index))
        .copied()
        .ok_or_else(|| {
            ApiError::Dom(DomException {
                name: ExceptionName::IndexSize,
                message: format!(
                    "The index provided ({index}) is greater than or equal to the maximum bound \
                     ({}).",
                    ranges.len()
                ),
            })
        })
}

pub(crate) fn range_start<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, TimeRanges>,
    index: u32,
) -> Result<f64, ApiError> {
    Ok(range(cx, this, index)?.0)
}

pub(crate) fn range_end<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, TimeRanges>,
    index: u32,
) -> Result<f64, ApiError> {
    Ok(range(cx, this, index)?.1)
}

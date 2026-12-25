//! HTML's text tracks (https://html.spec.whatwg.org/#text-track-api): the members of
//! `HTMLTrackElement`, `TextTrack`, `TextTrackList`, `TextTrackCueList` and `TrackEvent`,
//! those of `HTMLMediaElement` that are about them, and their tasks. The DOM has the tracks
//! (`dom`'s `text_track`).
//!
//! There is no `TextTrackCue`, no `VTTCue`, and no `addCue()` and `removeCue()`: players look
//! for these to know whether the browser shows subtitles, which it doesn't, and one of them
//! without the others is taken for all.

use dom::{
    DomString, DueTextTrackTask, Event, EventFlags, EventTargetImpl, NameId, NodeRef, NodeRoot,
    TargetRef, TargetRoot, TextTrackCueList, TextTrackKind, TextTrackMode, names,
};
use elise::{Gc, Persistent};

use crate::event_target::dispatch;
use crate::interfaces::TrackEventInit;
use crate::typed::{OpFront, ScriptHost};
use crate::{ApiCx, ApiError, DomStr};

/// The task with `event` of `element`'s, and of `track`'s if it is one's.
pub(crate) fn run_text_track_task<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    track: Option<&Persistent<EventTargetImpl>>,
    event: NameId,
) {
    let due = host.mutate(|cx| {
        let of_track = track.map(|track| track.get(cx.gc));
        let task = cx.take_text_track_task(element.get(cx.gc), of_track, event)?;
        Some(match task {
            DueTextTrackTask::AtElement(element) => (TargetRoot::Node(cx.root(element)), None),
            DueTextTrackTask::AtList(list, track) => {
                let event = track.map(|track| {
                    let event = cx.create_event(
                        event,
                        EventFlags {
                            trusted: true,
                            ..EventFlags::default()
                        },
                        cx.window_of(cx.document_of(element.get(cx.gc)))
                            .map(|window| cx.window_context(window)),
                    );
                    cx.set_track_event_data(event, Some(track));
                    Persistent::new(cx.gc, event)
                });
                let list = TargetRoot::EventTarget(Persistent::new(cx.gc, list));
                (list, event)
            }
        })
    });
    match due {
        Some((target, Some(event))) => {
            dispatch(host, &target, &event);
        }
        Some((target, None)) => {
            crate::fire_event(host, &target, event, false, false);
        }
        None => {}
    }
}

// --- HTMLMediaElement ----------------------------------------------------------------

pub(crate) fn text_tracks<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.text_tracks(this))
}

pub(crate) fn add_text_track<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    kind: &str,
    label: Option<&str>,
    language: Option<&str>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let kind = TextTrackKind::from_keyword(kind).ok_or_else(|| {
        ApiError::type_error(format!(
            "Failed to execute 'addTextTrack' on 'HTMLMediaElement': The provided value '{kind}' \
             is not a valid enum value of type TextTrackKind."
        ))
    })?;
    let or_empty = |text: Option<&str>| DomString::new(text.unwrap_or_default());
    Ok(cx.add_text_track(this, kind, or_empty(label), or_empty(language)))
}

// --- HTMLTrackElement ----------------------------------------------------------------

pub(crate) fn element_kind<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.track_element_kind(this).keyword()))
}

pub(crate) fn ready_state<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<u16, ApiError> {
    // `ERROR` and `NONE`.
    Ok(if cx.track_has_failed(this) { 3 } else { 0 })
}

pub(crate) fn element_track<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.track_of_element(this))
}

// --- TextTrack -----------------------------------------------------------------------

type Track<'gc> = Gc<'gc, EventTargetImpl>;

pub(crate) fn kind<'gc>(cx: &ApiCx<'_, 'gc>, this: Track<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.text_track_kind(this).keyword()))
}

pub(crate) fn label<'gc>(cx: &ApiCx<'_, 'gc>, this: Track<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(cx.text_track_label(this).into())
}

pub(crate) fn language<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Track<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(cx.text_track_language(this).into())
}

pub(crate) fn id<'gc>(cx: &ApiCx<'_, 'gc>, this: Track<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(cx.text_track_id(this).into())
}

/// `inBandMetadataTrackDispatchType`: no track is a file's own.
pub(crate) fn dispatch_type<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Track<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(""))
}

pub(crate) fn mode<'gc>(cx: &ApiCx<'_, 'gc>, this: Track<'gc>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(match cx.text_track_mode(this) {
        TextTrackMode::Disabled => "disabled",
        TextTrackMode::Hidden => "hidden",
        TextTrackMode::Showing => "showing",
    }))
}

/// What is no mode is ignored, as WebIDL has it for an enum's attribute.
pub(crate) fn set_mode<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Track<'gc>,
    mode: &str,
) -> Result<(), ApiError> {
    let mode = match mode {
        "disabled" => TextTrackMode::Disabled,
        "hidden" => TextTrackMode::Hidden,
        "showing" => TextTrackMode::Showing,
        _ => return Ok(()),
    };
    cx.set_text_track_mode(this, mode);
    Ok(())
}

pub(crate) fn cues<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Track<'gc>,
) -> Result<Option<Gc<'gc, TextTrackCueList>>, ApiError> {
    Ok(cx.text_track_cues(this, false))
}

pub(crate) fn active_cues<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Track<'gc>,
) -> Result<Option<Gc<'gc, TextTrackCueList>>, ApiError> {
    Ok(cx.text_track_cues(this, true))
}

// --- TextTrackCueList ----------------------------------------------------------------

pub(crate) fn cues_length<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, TextTrackCueList>,
) -> Result<u32, ApiError> {
    Ok(0)
}

pub(crate) fn cue_at<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, TextTrackCueList>,
    _: u32,
) -> Result<Option<TargetRef<'gc>>, ApiError> {
    Ok(None)
}

pub(crate) fn cue_by_id<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, TextTrackCueList>,
    _: &str,
) -> Result<Option<TargetRef<'gc>>, ApiError> {
    Ok(None)
}

// --- TextTrackList -------------------------------------------------------------------

pub(crate) fn list_length<'gc>(cx: &ApiCx<'_, 'gc>, this: Track<'gc>) -> Result<u32, ApiError> {
    Ok(u32::try_from(cx.tracks_in(this).len()).unwrap_or(u32::MAX))
}

pub(crate) fn list_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Track<'gc>,
    index: u32,
) -> Result<Option<Track<'gc>>, ApiError> {
    let index = usize::try_from(index).ok();
    Ok(index.and_then(|index| cx.tracks_in(this).get(index).copied()))
}

pub(crate) fn track_by_id<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Track<'gc>,
    id: &str,
) -> Result<Option<Track<'gc>>, ApiError> {
    let mut tracks = cx.tracks_in(this).into_iter();
    Ok(tracks.find(|track| cx.text_track_id(*track).to_str() == id))
}

// --- TrackEvent ----------------------------------------------------------------------

/// `new TrackEvent(type, eventInitDict)`.
pub(crate) fn construct_track_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &TrackEventInit<O::Node>,
) -> Result<Gc<'gc, Event>, ApiError> {
    let track = match &init.track {
        Some(track) => {
            let track = op.object::<EventTargetImpl>(cx, &track.0);
            if !cx.is_text_track(track) {
                return Err(ApiError::type_error(
                    "Failed to construct 'TrackEvent': Failed to read the 'track' property from \
                     'TrackEventInit': Failed to convert value to 'TextTrack'.",
                ));
            }
            Some(track)
        }
        None => None,
    };
    let event = cx.create_event(
        names::intern(event_type),
        EventFlags {
            bubbles: init.bubbles,
            cancelable: init.cancelable,
            composed: init.composed,
            trusted: false,
        },
        op.current_context(cx),
    );
    cx.set_track_event_data(event, track);
    Ok(event)
}

pub(crate) fn event_track<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<Option<Track<'gc>>, ApiError> {
    Ok(cx.track_event_data(this).flatten())
}

//! An `<audio>`'s controls: its UA shadow tree, with and without
//! `controls`; what its parts show as it is loaded, played, sent elsewhere,
//! muted and at another speed, none of it by a mere read; what there is no
//! room for; which part is which control; what tells how much room there
//! is; and the user's playing and pausing.

use dom::{
    Cx, MediaControl, MediaPlayerEvent, MediaReadyState, NativeResizeObserver, NodeRef, QualName,
};

use crate::media::{Page, failure, in_document, log, page, page_with};

const PARTS: [&str; 8] = [
    "-webkit-media-controls-play-button",
    "-webkit-media-controls-current-time-display",
    "-webkit-media-controls-time-remaining-display",
    "-webkit-media-controls-timeline",
    "-webkit-media-controls-volume-control-container",
    "-webkit-media-controls-volume-slider",
    "-webkit-media-controls-mute-button",
    "-internal-media-controls-overflow-button",
];

/// A page whose `<audio>`, with `attributes` too, has controls.
fn shown(attributes: &[(&str, &str)]) -> Page {
    let mut page = page(&[&[("controls", "")], attributes].concat());
    in_document(&mut page);
    page.dom.mutate(|cx| cx.create_scheduled_shadow_trees());
    page
}

/// A `<video>` has none yet, whatever it asks for.
#[test]
fn a_video_has_no_controls() {
    for (name, has_any) in [("audio", true), ("video", false)] {
        let mut page = page_with(name, &[("controls", "")]);
        in_document(&mut page);
        page.dom.mutate(|cx| cx.create_scheduled_shadow_trees());
        page.on(|cx, element| {
            assert_eq!(
                cx.user_agent_shadow_root(element).is_some(),
                has_any,
                "{name}"
            );
            assert_eq!(cx.has_media_controls(element), has_any, "{name}");
        });
    }
}

/// `shown`, with a file 8 seconds long that is all there.
fn loaded(attributes: &[(&str, &str)]) -> (Page, u64, std::rc::Rc<crate::media::Told>) {
    let mut page = shown(&[&[("src", "a.wav")], attributes].concat());
    let (player, told) = page.player();
    page.all_there(player, 8.0);
    page.tasks();
    (page, player, told)
}

/// `element`'s part with the pseudo id `id`.
fn part<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>, id: &str) -> NodeRef<'gc> {
    fn find<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>, id: &str) -> Option<NodeRef<'gc>> {
        std::iter::successors(cx.first_child(node), |&child| cx.next_sibling(child)).find_map(
            |child| {
                if cx
                    .shadow_pseudo_id(child)
                    .is_some_and(|is| &*is.to_str() == id)
                {
                    return Some(child);
                }
                find(cx, child, id)
            },
        )
    }
    let root = cx.user_agent_shadow_root(element).expect("a shadow tree");
    find(cx, root, id).unwrap_or_else(|| panic!("{id}"))
}

/// The parts that aren't hidden, by the ends of their ids, those disabled
/// in parentheses.
fn parts(page: &mut Page) -> String {
    page.on(|cx, element| {
        let has = |part, name| cx.attribute_value(part, name).is_some();
        PARTS
            .iter()
            .map(|id| (part(cx, element, id), id))
            .filter(|&(part, _)| !has(part, "hidden"))
            .map(|(part, id)| {
                let name = id
                    .trim_start_matches("-webkit-media-controls-")
                    .trim_start_matches("-internal-media-controls-")
                    .trim_end_matches("-button")
                    .trim_end_matches("-display")
                    .trim_end_matches("-control-container");
                if has(part, "disabled") {
                    format!("({name})")
                } else {
                    name.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    })
}

const ALL: &str = "play current-time time-remaining timeline volume volume-slider mute overflow";

/// The times shown.
fn times(page: &mut Page) -> String {
    page.on(|cx, element| {
        [PARTS[1], PARTS[2]].map(|id| {
            let text = cx.first_child(part(cx, element, id)).unwrap();
            cx.data(text).unwrap().to_str().into_owned()
        })
    })
    .join(" ")
}

/// Which way the icons are: whether it is to play, and whether it is muted.
fn icons(page: &mut Page) -> (bool, bool) {
    let mut icon = |id| {
        page.on(|cx, element| {
            let svg = cx.first_child(part(cx, element, id)).unwrap();
            let path = cx.first_child(svg).unwrap();
            let d = cx.attribute_value(path, "d").unwrap();
            d.borrow().to_str().into_owned()
        })
    };
    let (play, mute) = (icon(PARTS[0]), icon(PARTS[6]));
    assert!(play == PLAY || play == PAUSE, "{play}");
    (play == PLAY, mute.ends_with(CROSS))
}

const PLAY: &str = "M8 5l11 7-11 7z";
const PAUSE: &str = "M6 5h4v14H6zM14 5h4v14h-4z";
const CROSS: &str = "1.2-1.2 2.8-2.8z";

/// A slider's value and its track's segments.
fn slider(page: &mut Page, id: &str) -> (String, String) {
    page.on(|cx, element| {
        let slider = part(cx, element, id);
        let track = cx.parent(cx.slider_thumb(slider).unwrap()).unwrap();
        let style = cx.attribute_value(track, "style").unwrap();
        let style = style.borrow().to_str().into_owned();
        (
            cx.input_value(slider).to_str().into_owned(),
            style
                .strip_prefix("background-size: ")
                .expect("only that")
                .to_owned(),
        )
    })
}

fn timeline(page: &mut Page) -> String {
    slider(page, PARTS[3]).0
}

fn volume(page: &mut Page) -> (String, String) {
    slider(page, PARTS[5])
}

/// The timer of `timeupdate` is due, whichever it is.
fn time_goes_on(page: &mut Page) {
    page.on(|cx, element| {
        for timer in 1..10 {
            cx.media_timer_due(element, dom::NativeAction::MediaTimeUpdate, timer, 0.0);
        }
    });
}

/// The speed that is chosen.
fn speed(page: &mut Page) -> Option<String> {
    page.on(|cx, element| {
        let speeds = part(cx, element, PARTS[7]);
        cx.first_selected_option(speeds)
            .map(|option| cx.option_text(option))
    })
}

#[test]
fn the_tree() {
    let mut page = page(&[]);
    page.dom.mutate(|cx| cx.create_scheduled_shadow_trees());
    let content = |page: &mut Page| {
        page.on(|cx, element| {
            cx.user_agent_shadow_root(element)
                .map(|root| cx.first_child(root).is_some())
        })
    };
    assert_eq!(content(&mut page), None, "in no document");
    in_document(&mut page);
    page.dom.mutate(|cx| cx.create_scheduled_shadow_trees());
    assert_eq!(content(&mut page), Some(false), "without controls");
    page.on(|cx, element| cx.set_attribute(element, "controls", ""));
    assert_eq!(content(&mut page), Some(true));
    page.on(|cx, element| {
        for id in [
            "-webkit-media-controls",
            "-webkit-media-controls-enclosure",
            "-webkit-media-controls-panel",
        ]
        .iter()
        .chain(&PARTS)
        {
            part(cx, element, id);
        }
        // The controls' own trees are made with it, or by the next style.
        cx.create_scheduled_shadow_trees();
        for id in [PARTS[3], PARTS[5], PARTS[7]] {
            assert!(
                cx.user_agent_shadow_root(part(cx, element, id)).is_some(),
                "{id}"
            );
        }
    });
    page.on(|cx, element| {
        // Only a media element has any.
        let body = cx.parent(element).unwrap();
        cx.set_attribute(body, "controls", "");
        assert!(cx.has_media_controls(element) && !cx.has_media_controls(body));
    });
    // They are the same ones when it has them again.
    let play = page.on(|cx, element| cx.node_id(part(cx, element, PARTS[0])));
    page.on(|cx, element| {
        cx.remove_attribute(element, "controls");
        assert!(!cx.has_media_controls(element));
        cx.set_attribute(element, "controls", "");
        assert_eq!(cx.node_id(part(cx, element, PARTS[0])), play);
    });
}

/// The trees of the controls in it are scheduled while its own is made.
#[test]
fn the_tree_has_no_tree_left_to_make() {
    let mut page = shown(&[]);
    page.on(|cx, element| {
        let speeds = part(cx, element, PARTS[7]);
        for option in cx.list_of_options(speeds) {
            assert!(cx.user_agent_shadow_root(option).is_some());
        }
    });
}

#[test]
fn from_nothing_to_enough() {
    let mut page = shown(&[]);
    assert_eq!(
        parts(&mut page),
        "(play) current-time time-remaining (timeline) volume (mute) overflow"
    );
    assert_eq!(times(&mut page), "0:00 / 0:00");
    assert_eq!(icons(&mut page), (true, false));
    // It may be played from the time on that it has something to load.
    page.on(|cx, element| cx.set_attribute(element, "src", "a.wav"));
    let (player, _) = page.player();
    assert_eq!(
        parts(&mut page),
        "play current-time timeline volume (mute) overflow"
    );
    page.all_there(player, 8.0);
    assert_eq!(parts(&mut page), ALL);
    assert_eq!(times(&mut page), "0:00 / 0:08");
    assert_eq!(timeline(&mut page), "0");
    let max = page.on(|cx, element| {
        let max = cx.attribute_value(part(cx, element, PARTS[3]), "max");
        max.unwrap().borrow().to_str().into_owned()
    });
    assert_eq!(max, "8");
}

#[test]
fn nothing_to_play() {
    let nothing = "(play) current-time time-remaining (timeline) volume (mute) overflow";
    // The file can't be played.
    let mut page = shown(&[("src", "a.wav")]);
    let (player, _) = page.player();
    page.tell(player, failure(false, "no"));
    page.tasks();
    assert_eq!(parts(&mut page), nothing);
    // Nor any `<source>`, of which another may come.
    let mut page = shown(&[]);
    page.on(|cx, element| {
        let source = cx.create_element(cx.document_of(element), QualName::html("source"));
        cx.set_attribute(source, "src", "a.wav");
        cx.set_attribute(source, "type", "no");
        cx.append_child(element, source).unwrap();
    });
    page.update();
    assert_eq!(parts(&mut page), nothing);
    // The one there was a file of was tried first.
    let mut page = shown(&[]);
    page.on(|cx, element| {
        let source = cx.create_element(cx.document_of(element), QualName::html("source"));
        cx.set_attribute(source, "src", "a.wav");
        cx.append_child(element, source).unwrap();
    });
    let (player, _) = page.player();
    assert!(parts(&mut page).starts_with("play "));
    page.tell(player, failure(false, "no"));
    page.update();
    assert_eq!(parts(&mut page), nothing);
}

/// With `preload=none` it is idle, with nothing: it can be played, not sent
/// anywhere.
#[test]
fn not_loaded_before_it_plays() {
    let mut page = shown(&[("src", "a.wav"), ("preload", "none")]);
    assert!(page.update().is_empty());
    page.tasks();
    assert_eq!(
        parts(&mut page),
        "play current-time (timeline) volume (mute) overflow"
    );
}

#[test]
fn as_it_plays() {
    let (mut page, _, told) = loaded(&[]);
    page.play(1).unwrap();
    assert_eq!(icons(&mut page), (false, false));
    page.update();
    told.position.set(1.0);
    // Reading the time shows nothing yet; the time that goes on does.
    page.on(|cx, element| cx.media_current_time(element));
    assert_eq!(times(&mut page), "0:00 / 0:08");
    told.position.set(2.0);
    // Script is done, for which the time stood still.
    page.update();
    time_goes_on(&mut page);
    assert_eq!(times(&mut page), "0:02 / 0:08");
    assert_eq!(
        slider(&mut page, PARTS[3]),
        (
            "2".to_owned(),
            "calc(6px + (100% - 12px) * 0.25) 100%, \
             max(calc(6px + (100% - 12px) * 0.25), 50%) 100%"
                .to_owned()
        )
    );
    // Showing it didn't settle the time that script reads.
    told.position.set(2.5);
    assert_eq!(page.on(|cx, element| cx.media_current_time(element)), 2.5);
    page.on(|cx, element| cx.pause_media(element));
    assert_eq!(icons(&mut page), (true, false));
}

/// Where it was sent is shown at once, also while there is nothing to send.
#[test]
fn it_goes_elsewhere() {
    let (mut page, ..) = loaded(&[]);
    page.on(|cx, element| cx.set_media_current_time(element, 3.0));
    assert_eq!(times(&mut page), "0:03 / 0:08");
    assert_eq!(timeline(&mut page), "3");
    let mut page = shown(&[("src", "a.wav")]);
    page.on(|cx, element| cx.set_media_current_time(element, 3.0));
    let (player, _) = page.player();
    assert_eq!(times(&mut page), "0:03 / 0:00");
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 8.0,
            video: None,
            has_sound: true,
        },
    );
    assert_eq!(times(&mut page), "0:03 / 0:08");
}

#[test]
fn how_loud() {
    let (mut page, ..) = loaded(&[]);
    assert_eq!(volume(&mut page), ("1".into(), "0 100%, 100% 100%".into()));
    page.on(|cx, element| cx.set_media_volume(element, 0.25));
    assert_eq!(
        volume(&mut page),
        ("0.25".into(), "0 100%, 25% 100%".into())
    );
    assert!(!icons(&mut page).1);
    page.on(|cx, element| cx.set_media_muted(element, true));
    assert_eq!(volume(&mut page), ("0".into(), "0 100%, 0% 100%".into()));
    assert!(icons(&mut page).1);
    page.on(|cx, element| cx.set_media_muted(element, false));
    assert_eq!(volume(&mut page).0, "0.25");
    page.on(|cx, element| cx.set_media_volume(element, 0.0));
    assert!(icons(&mut page).1, "nothing to hear either");
    // The attribute alone says nothing to script's events.
    let (mut page, ..) = loaded(&[]);
    page.on(|cx, element| cx.set_attribute(element, "muted", ""));
    assert!(icons(&mut page).1);
}

#[test]
fn how_fast() {
    let (mut page, ..) = loaded(&[]);
    assert_eq!(speed(&mut page).as_deref(), Some("Normal"));
    for (rate, shown) in [
        (0.25, Some("0.25")),
        (1.75, Some("1.75")),
        (1.1, None),
        (3.0, None),
        (2.0, Some("2")),
        (1.0, Some("Normal")),
    ] {
        page.on(|cx, element| cx.set_media_playback_rate(element, rate));
        assert_eq!(speed(&mut page).as_deref(), shown, "{rate}");
    }
    page.on(|cx, element| {
        let speeds = part(cx, element, PARTS[7]);
        let options = cx.list_of_options(speeds);
        let chosen: Vec<_> = options
            .into_iter()
            .map(|option| {
                cx.select_only(speeds, Some(option));
                cx.media_speed_chosen(speeds).unwrap()
            })
            .collect();
        assert_eq!(chosen, [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0]);
        cx.select_only(speeds, None);
        assert_eq!(cx.media_speed_chosen(speeds), None);
    });
    // The page may say that it isn't for the user to choose.
    for (list, wanted) in [
        ("nodownload  NoPlaybackRate", false),
        ("noplaybackrates", true),
    ] {
        page.on(|cx, element| cx.set_attribute(element, "controlslist", list));
        assert_eq!(parts(&mut page) == ALL, wanted, "{list}");
    }
}

/// No end: nowhere to go to, and no other speed.
#[test]
fn without_an_end() {
    let mut page = shown(&[("src", "a.wav")]);
    let (player, _) = page.player();
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: f64::INFINITY,
            video: None,
            has_sound: true,
        },
    );
    page.ready(player, MediaReadyState::EnoughData);
    assert_eq!(
        parts(&mut page),
        "play current-time volume volume-slider mute"
    );
}

#[test]
fn what_there_is_no_room_for() {
    let (mut page, ..) = loaded(&[]);
    for (width, shown) in [
        (300.0, ALL),
        (180.0, ALL),
        (
            179.0,
            "play current-time timeline volume volume-slider mute overflow",
        ),
        (120.0, "play timeline volume volume-slider mute overflow"),
        (90.0, "play timeline volume-slider mute overflow"),
        (60.0, "timeline volume-slider mute overflow"),
    ] {
        page.on(|cx, element| cx.set_media_controls_width(element, width));
        assert_eq!(parts(&mut page), shown, "{width}");
    }
}

#[test]
fn which_control_a_part_is() {
    let mut page = shown(&[]);
    page.on(|cx, element| {
        let controls = [
            MediaControl::Play,
            MediaControl::Timeline,
            MediaControl::Volume,
            MediaControl::Mute,
            MediaControl::Speed,
        ];
        let ids = [PARTS[0], PARTS[3], PARTS[5], PARTS[6], PARTS[7]];
        for (control, id) in controls.into_iter().zip(ids) {
            let node = part(cx, element, id);
            let (of, is) = cx.media_control(node).expect(id);
            assert!(elise::Gc::ptr_eq(of, element));
            assert_eq!(is, control);
            let found = cx.media_control_of(element, control).unwrap();
            assert!(elise::Gc::ptr_eq(found, node), "{id}");
        }
        let text = part(cx, element, PARTS[1]);
        assert!(cx.media_control(text).is_none());
        assert!(cx.is_on_media_panel(text));
        let panel = part(cx, element, "-webkit-media-controls-panel");
        assert!(!cx.is_on_media_panel(panel));
        assert!(!cx.is_on_media_panel(cx.first_child(text).unwrap()));
        // A page's own that calls itself one isn't.
        let body = cx.parent(element).unwrap();
        let button = cx.create_element(cx.document_of(body), QualName::html("button"));
        cx.set_attribute(button, "pseudo", PARTS[0]);
        cx.append_child(body, button).unwrap();
        assert!(cx.media_control(button).is_none());
        // Nor are there any without `controls`.
        cx.remove_attribute(element, "controls");
        assert!(cx.media_control_of(element, MediaControl::Play).is_none());
    });
}

/// Its document's observer tells it its width, wherever it goes.
#[test]
fn what_tells_how_wide_it_is() {
    fn observed<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> usize {
        let window = cx.window_of(document).unwrap();
        cx.window_resize_observers(window)
            .into_iter()
            .filter(|&observer| {
                cx.native_resize_observer_of(observer) == Some(NativeResizeObserver::MediaControls)
            })
            .map(|observer| cx.resize_observations(observer).len())
            .sum()
    }
    let mut page = page(&[("controls", "")]);
    // The observer of images as wide as they say is another.
    page.on(|cx, element| cx.observe_auto_sizes(element, true));
    in_document(&mut page);
    page.dom.mutate(|cx| cx.create_scheduled_shadow_trees());
    page.on(|cx, element| {
        let document = cx.document_of(element);
        cx.observe_auto_sizes(element, false);
        assert_eq!(observed(cx, document), 1);
        // Once, whatever is done to it.
        let version = cx.resize_version();
        cx.remove_attribute(element, "controls");
        cx.set_attribute(element, "controls", "");
        assert_eq!(observed(cx, document), 1);
        assert_eq!(cx.resize_version(), version, "nothing new");
        let other = cx.create_document(true);
        cx.create_window(other);
        let html = cx.create_element(other, QualName::html("html"));
        cx.append_child(other, html).unwrap();
        cx.append_child(html, element).unwrap();
        cx.create_scheduled_shadow_trees();
        assert_eq!((observed(cx, document), observed(cx, other)), (0, 1));
    });
}

#[test]
fn the_user_plays_and_pauses() {
    let (mut page, _, told) = loaded(&[]);
    page.update();
    log(&told);
    page.on(|cx, element| cx.toggle_media(element));
    assert!(!page.on(|cx, element| cx.media_paused(element)));
    page.update();
    assert_eq!(log(&told).last().unwrap(), "play");
    page.on(|cx, element| cx.toggle_media(element));
    assert!(page.on(|cx, element| cx.media_paused(element)));
    page.update();
    assert_eq!(log(&told).last().unwrap(), "pause");
}

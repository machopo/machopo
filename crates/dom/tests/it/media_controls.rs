//! A media element's controls: its UA shadow tree, with and without
//! `controls`; what its parts show as it is loaded, played, sent elsewhere,
//! muted and at another speed, none of it by a mere read; what there is no
//! room for; which part is which control; what tells how much room there
//! is; and the user's playing and pausing. A `<video>`'s: over its pictures in
//! two rows, what turns while it waits, and the menu that has the buttons there
//! is no room for.

use std::time::{Duration, Instant};

use dom::{
    Cx, MediaControl, MediaMenuItem, MediaPlayerEvent, MediaReadyState, NativeResizeObserver,
    NodeRef, QualName,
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
        let (menu, others) = PARTS.split_last().unwrap();
        let fullscreen = cx.is_video(element).then_some(&FULLSCREEN);
        others
            .iter()
            .chain(fullscreen)
            .chain([menu])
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
const ALL_OVER_VIDEO: &str =
    "play current-time time-remaining timeline volume volume-slider mute fullscreen overflow";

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
    due(page, dom::NativeAction::MediaTimeUpdate, 0.0);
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
                cx.media_menu_choice(speeds).unwrap()
            })
            .collect();
        assert_eq!(
            chosen,
            [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0].map(MediaMenuItem::Speed)
        );
        cx.select_only(speeds, None);
        assert_eq!(cx.media_menu_choice(speeds), None);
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
        (179.0, ALL),
        (
            178.0,
            "play current-time timeline volume volume-slider mute overflow",
        ),
        (120.0, "play timeline volume volume-slider mute overflow"),
        (90.0, "play timeline volume-slider mute overflow"),
        (60.0, "timeline volume-slider mute overflow"),
    ] {
        page.on(|cx, element| cx.set_media_controls_size(element, width, 54.0));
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
            MediaControl::Menu,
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

/// A page whose `<video>`, with `attributes` too, has controls.
fn video(attributes: &[(&str, &str)]) -> Page {
    let mut page = page_with("video", &[&[("controls", "")], attributes].concat());
    in_document(&mut page);
    page.dom.mutate(|cx| cx.create_scheduled_shadow_trees());
    page
}

/// `video`, with a file 8 seconds long that is all there.
fn loaded_video(has_sound: bool) -> (Page, u64) {
    let mut page = video(&[("src", "a.mp4")]);
    let (player, _) = page.player();
    known(&mut page, player, has_sound);
    page.ready(player, MediaReadyState::EnoughData);
    page.tasks();
    (page, player)
}

fn known(page: &mut Page, player: u64, has_sound: bool) {
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 8.0,
            video: Some(gfx::Size::new(2, 2)),
            has_sound,
        },
    );
}

fn resize(page: &mut Page, width: f64, height: f64) {
    page.on(|cx, element| cx.set_media_controls_size(element, width, height));
}

const CONTROLS: &str = "-webkit-media-controls";
const PANEL: &str = "-webkit-media-controls-panel";
const ROW: &str = "-internal-media-controls-button-panel";
const LOADING: &str = "-internal-media-controls-loading-panel";
const TIMELINE: &str = PARTS[3];
const MUTE: &str = PARTS[6];
const FULLSCREEN: &str = "-webkit-media-controls-fullscreen-button";
const MENU: &str = PARTS[7];

/// Whether the part `id` has the attribute `name`.
fn has(page: &mut Page, id: &str, name: &str) -> bool {
    page.on(|cx, element| cx.attribute_value(part(cx, element, id), name).is_some())
}

/// What the menu has, what is chosen in parentheses, a line for one across it.
fn menu(page: &mut Page) -> String {
    page.on(|cx, element| {
        let menu = part(cx, element, MENU);
        let chosen = cx.first_selected_option(menu);
        std::iter::successors(cx.first_child(menu), |&item| cx.next_sibling(item))
            .map(|item| {
                if !cx.is_option(item) {
                    "|".to_owned()
                } else if chosen.is_some_and(|chosen| elise::Gc::ptr_eq(chosen, item)) {
                    format!("({})", cx.option_text(item))
                } else {
                    cx.option_text(item)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    })
}

const SPEEDS: &str = "0.25 0.5 0.75 (Normal) 1.25 1.5 1.75 2";

/// The buttons are in a row, the timeline below that, and what turns over all.
#[test]
fn a_videos_tree() {
    let mut page = video(&[]);
    let of = |page: &mut Page, id: &str| {
        page.on(|cx, element| {
            let around = cx.parent(part(cx, element, id)).unwrap();
            cx.shadow_pseudo_id(around)
                .map(|id| id.to_str().into_owned())
        })
    };
    for id in [PARTS[0], PARTS[1], PARTS[2], PARTS[4], FULLSCREEN, MENU] {
        assert_eq!(of(&mut page, id).as_deref(), Some(ROW), "{id}");
    }
    for id in [ROW, TIMELINE] {
        assert_eq!(of(&mut page, id).as_deref(), Some(PANEL), "{id}");
    }
    assert_eq!(of(&mut page, LOADING).as_deref(), Some(CONTROLS));
    // What the UA stylesheet tells it by from an `<audio>`'s.
    assert!(has(&mut page, TIMELINE, "class"));
    assert!(!has(&mut shown(&[]), TIMELINE, "class"));
    page.on(|cx, element| {
        assert!(cx.has_media_controls(element));
        for (control, id) in [
            (MediaControl::Play, PARTS[0]),
            (MediaControl::Timeline, TIMELINE),
            (MediaControl::Volume, PARTS[5]),
            (MediaControl::Mute, MUTE),
            (MediaControl::Fullscreen, FULLSCREEN),
            (MediaControl::Menu, MENU),
        ] {
            let node = part(cx, element, id);
            assert_eq!(cx.media_control(node).unwrap().1, control);
            let found = cx.media_control_of(element, control).unwrap();
            assert!(elise::Gc::ptr_eq(found, node), "{id}");
        }
        assert!(cx.is_on_media_panel(part(cx, element, ROW)));
        assert!(cx.is_on_media_panel(part(cx, element, TIMELINE)));
        assert!(!cx.is_on_media_panel(part(cx, element, PANEL)));
        assert!(!cx.is_on_media_panel(part(cx, element, LOADING)));
    });
}

/// Without `controls` it is there to be seen itself: they are hidden, and show what it is
/// when they are back.
#[test]
fn a_videos_controls_come_and_go() {
    let (mut page, _) = loaded_video(true);
    assert!(!has(&mut page, CONTROLS, "hidden"));
    page.on(|cx, element| cx.remove_attribute(element, "controls"));
    assert!(has(&mut page, CONTROLS, "hidden"));
    page.on(|cx, element| {
        assert!(!cx.has_media_controls(element));
        cx.set_media_muted(element, true);
    });
    assert!(!icons(&mut page).1, "nobody looks");
    page.on(|cx, element| cx.set_attribute(element, "controls", ""));
    assert!(!has(&mut page, CONTROLS, "hidden"));
    assert!(icons(&mut page).1);
}

#[test]
fn a_video_from_nothing_to_enough() {
    let mut page = video(&[]);
    resize(&mut page, 400.0, 200.0);
    let class = |page: &mut Page| {
        page.on(|cx, element| {
            let class = cx.attribute_value(part(cx, element, CONTROLS), "class")?;
            Some(class.borrow().to_str().into_owned())
        })
    };
    assert_eq!(
        parts(&mut page),
        "(play) current-time (timeline) volume (mute) (fullscreen) (overflow)"
    );
    assert_eq!(class(&mut page).as_deref(), Some("use-default-poster"));
    // Its poster is to be seen, not the controls' background.
    page.on(|cx, element| cx.set_attribute(element, "poster", "a.png"));
    assert_eq!(class(&mut page), None);
    page.on(|cx, element| cx.set_attribute(element, "poster", ""));
    assert_eq!(class(&mut page).as_deref(), Some("use-default-poster"));
    resize(&mut page, 1441.0, 200.0);
    assert_eq!(
        class(&mut page).as_deref(),
        Some("sizing-large use-default-poster")
    );
    page.on(|cx, element| cx.set_attribute(element, "src", "a.mp4"));
    let (player, _) = page.player();
    assert_eq!(
        parts(&mut page),
        "play current-time timeline volume (mute) (fullscreen) overflow"
    );
    known(&mut page, player, true);
    assert_eq!(parts(&mut page), ALL_OVER_VIDEO);
    assert_eq!(class(&mut page).as_deref(), Some("sizing-large"));
    resize(&mut page, 1440.0, 200.0);
    assert_eq!(class(&mut page), None);
    // Whether another file has a sound isn't known yet.
    page.on(|cx, element| cx.set_attribute(element, "src", "b.mp4"));
    page.player();
    assert_eq!(
        parts(&mut page),
        "play current-time timeline volume (mute) (fullscreen) overflow"
    );
}

/// One without any sound has nothing to turn off or down.
#[test]
fn a_silent_video() {
    let (mut page, _) = loaded_video(false);
    assert_eq!(
        parts(&mut page),
        "play current-time time-remaining timeline volume (mute) fullscreen overflow"
    );
    resize(&mut page, 130.0, 200.0);
    assert_eq!(parts(&mut page), "play timeline (mute) overflow");
    assert_eq!(menu(&mut page), format!("Fullscreen | {SPEEDS}"));
    // Nor is there a menu for that.
    page.on(|cx, element| {
        cx.set_attribute(element, "controlslist", "noplaybackrate nofullscreen");
    });
    resize(&mut page, 121.0, 200.0);
    assert!(!parts(&mut page).contains("overflow"));
}

/// What turns does so till it is known what is loaded, and while it can't go on.
#[test]
fn what_turns_while_a_video_waits() {
    let turns = |page: &mut Page| !has(page, LOADING, "hidden");
    let mut page = video(&[]);
    assert!(!turns(&mut page), "there is nothing to wait for");
    page.on(|cx, element| cx.set_attribute(element, "src", "a.mp4"));
    let (player, _) = page.player();
    assert!(turns(&mut page));
    known(&mut page, player, true);
    assert!(!turns(&mut page), "it needn't go on");
    page.play(1).unwrap();
    assert!(turns(&mut page));
    page.ready(player, MediaReadyState::EnoughData);
    assert!(!turns(&mut page));
    page.ready(player, MediaReadyState::CurrentData);
    assert!(turns(&mut page));
    page.on(|cx, element| cx.pause_media(element));
    assert!(!turns(&mut page));
    page.play(2).unwrap();
    assert!(turns(&mut page));
    page.tell(player, failure(true, "gone"));
    assert!(!turns(&mut page), "nothing comes any more");
    // Nothing was asked for.
    let mut page = video(&[("src", "a.mp4"), ("preload", "none")]);
    page.update();
    page.tasks();
    assert!(!turns(&mut page));
}

#[test]
fn what_there_is_no_room_for_over_a_video() {
    let (mut page, _) = loaded_video(true);
    for (width, first, last) in [
        (
            281.0,
            "play current-time time-remaining timeline volume",
            " fullscreen",
        ),
        (280.0, "play current-time timeline volume", " fullscreen"),
        (233.0, "play current-time timeline volume", " fullscreen"),
        (232.0, "play timeline volume", " fullscreen"),
        (197.0, "play timeline volume", " fullscreen"),
        (196.0, "play timeline volume", ""),
        (170.0, "play timeline volume", ""),
        (169.0, "play timeline", ""),
        (122.0, "play timeline", ""),
        (121.0, "timeline", ""),
    ] {
        resize(&mut page, width, 200.0);
        let shown = format!("{first} volume-slider mute{last} overflow");
        assert_eq!(parts(&mut page), shown, "{width}");
    }
    // The row of buttons goes before the timeline, which may be there alone.
    for (width, height, row, timeline) in [
        (300.0, 72.0, true, true),
        (300.0, 71.0, true, false),
        (300.0, 48.0, true, false),
        (300.0, 47.0, false, true),
        (300.0, 24.0, false, true),
        (300.0, 23.0, false, false),
        (1500.0, 88.0, true, true),
        (1500.0, 87.0, true, false),
        (1500.0, 63.0, false, true),
    ] {
        resize(&mut page, width, height);
        let there = [ROW, TIMELINE].map(|id| !has(&mut page, id, "hidden"));
        assert_eq!(there, [row, timeline], "{width} {height}");
    }
}

/// The button of the sound is in the menu while there is no room for it beside.
#[test]
fn the_menu_of_a_narrow_video() {
    let (mut page, _) = loaded_video(true);
    assert_eq!(menu(&mut page), SPEEDS);
    resize(&mut page, 190.0, 200.0);
    assert_eq!(menu(&mut page), format!("Fullscreen | {SPEEDS}"));
    resize(&mut page, 140.0, 200.0);
    assert_eq!(menu(&mut page), format!("Fullscreen Mute | {SPEEDS}"));
    page.on(|cx, element| {
        let menu = part(cx, element, MENU);
        let first = cx.first_child(menu).unwrap();
        assert!(cx.is_media_menu_button(menu, first));
        cx.select_only(menu, Some(first));
        assert_eq!(cx.media_menu_choice(menu), Some(MediaMenuItem::Fullscreen));
        cx.sync_media_controls(element);
    });
    assert_eq!(menu(&mut page), format!("Fullscreen Mute | {SPEEDS}"));
    page.on(|cx, element| cx.set_attribute(element, "controlslist", "nofullscreen"));
    assert_eq!(menu(&mut page), format!("Mute | {SPEEDS}"));
    // With another label, but the same as it was.
    page.on(|cx, element| {
        let first = cx.first_child(part(cx, element, MENU)).unwrap();
        cx.set_media_muted(element, true);
        let still = cx.first_child(part(cx, element, MENU)).unwrap();
        assert!(elise::Gc::ptr_eq(first, still));
    });
    assert_eq!(menu(&mut page), format!("Unmute | {SPEEDS}"));
    page.on(|cx, element| {
        let menu = part(cx, element, MENU);
        let mute = cx.first_child(menu).unwrap();
        assert!(cx.is_media_menu_button(menu, mute));
        assert!(!cx.is_media_menu_button(menu, cx.last_child(menu).unwrap()));
        // It was chosen: that does something, and isn't what stays chosen.
        cx.select_only(menu, Some(mute));
        assert_eq!(cx.media_menu_choice(menu), Some(MediaMenuItem::Mute));
        cx.set_media_muted(element, false);
        // A page's own isn't one.
        let select = cx.create_element(cx.document_of(element), QualName::html("select"));
        let option = cx.create_element(cx.document_of(element), QualName::html("option"));
        cx.set_attribute(option, "value", "mute");
        cx.append_child(select, option).unwrap();
        assert!(!cx.is_media_menu_button(select, option));
    });
    assert_eq!(menu(&mut page), format!("Mute | {SPEEDS}"));
    page.on(|cx, element| cx.set_media_playback_rate(element, 2.0));
    let twice = "0.25 0.5 0.75 Normal 1.25 1.5 1.75 (2)";
    assert_eq!(menu(&mut page), format!("Mute | {twice}"));
    // Without speeds there is room for it here, where the menu was; narrower,
    // it is all that the menu has.
    page.on(|cx, element| {
        cx.set_attribute(element, "controlslist", "noplaybackrate nofullscreen");
    });
    assert_eq!(menu(&mut page), "");
    assert_eq!(parts(&mut page), "play timeline volume volume-slider mute");
    resize(&mut page, 121.0, 200.0);
    assert_eq!(menu(&mut page), "Mute");
    assert_eq!(parts(&mut page), "timeline volume-slider mute overflow");
    page.on(|cx, element| cx.remove_attribute(element, "controlslist"));
    assert_eq!(menu(&mut page), format!("Fullscreen Mute | {twice}"));
    page.on(|cx, element| cx.set_attribute(element, "controlslist", "noplaybackrate"));
    assert_eq!(menu(&mut page), "Fullscreen Mute");
    page.on(|cx, element| cx.remove_attribute(element, "controlslist"));
    assert_eq!(menu(&mut page), format!("Fullscreen Mute | {twice}"));
    // It is there for the one button that has no room.
    page.on(|cx, element| {
        cx.set_attribute(element, "controlslist", "noplaybackrate");
        cx.set_media_muted(element, true);
    });
    resize(&mut page, 169.0, 200.0);
    assert_eq!(menu(&mut page), "Fullscreen Unmute");
    assert_eq!(
        parts(&mut page),
        "play timeline volume-slider mute overflow"
    );
}

/// What the user chooses from stays where it is till it is chosen.
#[test]
fn an_open_menu_keeps_what_it_has() {
    let (mut page, _) = loaded_video(true);
    let open = |page: &mut Page, open| {
        page.on(|cx, element| cx.set_select_popup_open(part(cx, element, MENU), open));
    };
    open(&mut page, true);
    resize(&mut page, 140.0, 200.0);
    assert_eq!(menu(&mut page), SPEEDS);
    open(&mut page, false);
    resize(&mut page, 140.0, 200.0);
    assert_eq!(menu(&mut page), format!("Fullscreen Mute | {SPEEDS}"));
}

/// Whether its button is there to be pressed, and is to leave.
fn fullscreen(page: &mut Page) -> (bool, bool) {
    let leaves = page.on(|cx, element| {
        let icon = cx.first_child(part(cx, element, FULLSCREEN)).unwrap();
        let path = cx.attribute_value(cx.first_child(icon).unwrap(), "d");
        path.unwrap().borrow().to_str().starts_with("M8 5h2v5")
    });
    (!has(page, FULLSCREEN, "disabled"), leaves)
}

fn fill_screen(page: &mut Page, fills: bool) {
    page.on(|cx, element| {
        let document = cx.document_of(element);
        if fills {
            assert!(cx.enter_fullscreen_element(document, element));
        } else {
            assert!(cx.exit_fullscreen_element(document, element));
        }
    });
}

/// It needs pictures, and to be let: by the page around, and by `controlslist`.
#[test]
fn what_a_video_fills_the_screen_with() {
    let (may, may_not) = ((true, false), (false, false));
    let (mut page, _) = loaded_video(true);
    assert_eq!(fullscreen(&mut page), may);
    page.on(|cx, element| cx.set_attribute(element, "controlslist", "nodownload NoFullscreen"));
    assert_eq!(fullscreen(&mut page), may_not);
    // It is to leave with, however it came there.
    fill_screen(&mut page, true);
    assert_eq!(fullscreen(&mut page), (true, true));
    fill_screen(&mut page, false);
    assert_eq!(fullscreen(&mut page), may_not);
    page.on(|cx, element| cx.remove_attribute(element, "controlslist"));
    assert_eq!(fullscreen(&mut page), may);
    // Another file: not known yet, and then nothing but sound.
    page.on(|cx, element| cx.set_attribute(element, "src", "b.mp4"));
    let (player, _) = page.player();
    assert_eq!(fullscreen(&mut page), may_not);
    page.all_there(player, 8.0);
    assert_eq!(fullscreen(&mut page), may_not);

    let mut page = video(&[("src", "a.mp4")]);
    page.on(|cx, element| {
        let origin = url::Url::parse("https://example.test/").unwrap().origin();
        let policy = site::PermissionsPolicy::create_from_parent(
            None,
            &[],
            site::permissions_policy::parse_header_value("fullscreen=()", &origin),
            origin,
        );
        cx.set_document_permissions_policy(cx.document_of(element), policy);
    });
    let (player, _) = page.player();
    known(&mut page, player, true);
    assert_eq!(fullscreen(&mut page), may_not);
}

/// As narrow as that it says so in the menu.
#[test]
fn the_menu_of_a_narrow_screen() {
    let (mut page, _) = loaded_video(true);
    resize(&mut page, 190.0, 200.0);
    fill_screen(&mut page, true);
    assert_eq!(menu(&mut page), format!("Exit fullscreen | {SPEEDS}"));
    fill_screen(&mut page, false);
    assert_eq!(menu(&mut page), format!("Fullscreen | {SPEEDS}"));
}

/// Without `controls` it has them only while it fills the screen, but for an `<audio>`.
#[test]
fn a_video_that_fills_the_screen_has_controls() {
    let mut page = page_with("video", &[("src", "a.mp4")]);
    in_document(&mut page);
    let has_them = |page: &mut Page| {
        page.dom.mutate(|cx| cx.create_scheduled_shadow_trees());
        page.on(|cx, element| {
            let made = cx
                .user_agent_shadow_root(element)
                .and_then(|root| cx.first_child(root));
            let shown = made.is_some_and(|made| cx.attribute_value(made, "hidden").is_none());
            assert_eq!(cx.has_media_controls(element), shown);
            shown
        })
    };
    let (player, _) = page.player();
    known(&mut page, player, true);
    assert!(!has_them(&mut page));
    fill_screen(&mut page, true);
    assert!(has_them(&mut page));
    assert_eq!(fullscreen(&mut page), (true, true));
    fill_screen(&mut page, false);
    assert!(!has_them(&mut page));
    // What it shows is as it is now, not as it was then.
    page.on(|cx, element| cx.set_media_muted(element, true));
    fill_screen(&mut page, true);
    assert!(has_them(&mut page));
    assert!(icons(&mut page).1);
    // Taken out it leaves too.
    page.on(|cx, element| cx.remove(element));
    assert!(!has_them(&mut page));

    let mut page = crate::media::page(&[]);
    in_document(&mut page);
    fill_screen(&mut page, true);
    assert!(!page.on(|cx, element| cx.has_media_controls(element)));
}

/// They wait from there on, whether the user moved or not.
#[test]
fn the_controls_of_a_video_that_fills_the_screen_hide() {
    let mut page = page_with("video", &[("src", "a.mp4")]);
    in_document(&mut page);
    let (player, _) = page.player();
    known(&mut page, player, true);
    page.ready(player, MediaReadyState::EnoughData);
    page.on(|cx, element| cx.toggle_media(element));
    page.tasks();
    let started = timers(&mut page);
    fill_screen(&mut page, true);
    page.dom.mutate(|cx| cx.create_scheduled_shadow_trees());
    assert!(!hidden(&mut page));
    assert_eq!(started.take().len(), 1);
    let later = now(&mut page) + 2500.0;
    due(&mut page, dom::NativeAction::MediaIdle, later);
    assert!(hidden(&mut page));
}

/// An `<audio>`'s has no more room in its menu than beside it.
#[test]
fn the_menu_of_a_narrow_audio() {
    let (mut page, ..) = loaded(&[]);
    resize(&mut page, 60.0, 54.0);
    assert_eq!(menu(&mut page), SPEEDS);
    page.on(|cx, element| cx.set_attribute(element, "controlslist", "noplaybackrate"));
    assert!(!parts(&mut page).contains("overflow"));
    // Nor is it anything to fill a screen with, though its page may have it do so.
    page.on(|cx, element| {
        cx.remove_attribute(element, "controlslist");
        cx.enter_fullscreen_element(cx.document_of(element), element);
        cx.sync_media_controls(element);
        assert!(
            cx.media_control_of(element, MediaControl::Fullscreen)
                .is_none()
        );
        let buttons = |around| {
            std::iter::successors(cx.first_child(around), |&at| cx.next_sibling(at))
                .filter(|&at| {
                    cx.shadow_pseudo_id(at)
                        .is_some_and(|id| id.to_str().ends_with("button"))
                })
                .count()
        };
        assert_eq!(
            buttons(part(cx, element, PANEL)),
            2,
            "to play, and the menu"
        );
    });
    assert_eq!(menu(&mut page), SPEEDS);
}

/// Whether its controls are out of sight.
fn hidden(page: &mut Page) -> bool {
    page.on(|cx, element| {
        cx.attribute_value(part(cx, element, CONTROLS), "class")
            .is_some_and(|class| {
                let class = class.borrow();
                class
                    .to_str()
                    .split(' ')
                    .any(|class| class == "transparent")
            })
    })
}

fn now(page: &mut Page) -> f64 {
    page.on(|cx, element| cx.now_since(cx.window_of(cx.document_of(element))))
}

/// The timers that do `action` and are due by `now` are, whichever it is.
fn due(page: &mut Page, action: dom::NativeAction, now: f64) {
    page.on(|cx, element| {
        // One that starts again has a higher number.
        for timer in (1..40).rev() {
            cx.media_timer_due(element, action, timer, now);
        }
    });
}

/// A video that plays, whose controls were to be seen as long as that was new.
fn playing_video() -> (Page, u64, std::rc::Rc<crate::media::Told>) {
    let mut page = video(&[("src", "a.mp4")]);
    let (player, told) = page.player();
    known(&mut page, player, true);
    page.ready(player, MediaReadyState::EnoughData);
    // Its page has the focus.
    page.on(|cx, element| {
        let frame = cx.create_frame(Some(cx.create_page(None, true, false)));
        cx.set_frame_document(frame, cx.document_of(element));
        cx.toggle_media(element);
    });
    page.tasks();
    assert!(!hidden(&mut page));
    let later = now(&mut page) + 2500.0;
    due(&mut page, dom::NativeAction::MediaIdle, later);
    assert!(hidden(&mut page));
    (page, player, told)
}

/// Nothing is done with them for 2.5 seconds: they go. They are there again as the
/// pointer moves, for as long.
#[test]
fn a_videos_controls_hide_while_it_plays() {
    let (mut page, _, told) = playing_video();
    let before = now(&mut page);
    page.on(|cx, element| cx.media_pointed_at(element));
    assert!(!hidden(&mut page));
    let after = now(&mut page);
    due(&mut page, dom::NativeAction::MediaIdle, before + 2499.0);
    assert!(!hidden(&mut page));
    // It is as long since the last time.
    std::thread::sleep(std::time::Duration::from_millis(5));
    page.on(|cx, element| cx.media_pointed_at(element));
    due(&mut page, dom::NativeAction::MediaIdle, after + 2500.0);
    assert!(!hidden(&mut page));
    // That it goes on playing doesn't hide them while the pointer is there.
    told.position.set(1.0);
    page.update();
    time_goes_on(&mut page);
    assert!(!hidden(&mut page));
    let after = now(&mut page);
    due(&mut page, dom::NativeAction::MediaIdle, after + 2500.0);
    assert!(hidden(&mut page));
    // It leaves: at once.
    page.on(|cx, element| {
        cx.media_pointed_at(element);
        cx.media_pointer_left(element);
    });
    assert!(hidden(&mut page));
}

/// When the timers are due that `page` starts from now on.
fn timers(page: &mut Page) -> std::rc::Rc<std::cell::RefCell<Vec<Instant>>> {
    let timers = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let told = timers.clone();
    page.dom
        .set_task_waker(Box::new(move |_, at| told.borrow_mut().extend(at)));
    timers
}

/// They wait once, however often something is done with them, from the last time on; and not
/// for nothing.
#[test]
fn the_wait_of_a_videos_controls() {
    let wait = Duration::from_millis(2500);
    let pointed_at = |page: &mut Page| page.on(|cx, element| cx.media_pointed_at(element));
    let (mut page, ..) = playing_video();
    let started = timers(&mut page);
    for _ in 0..3 {
        pointed_at(&mut page);
    }
    assert_eq!(started.take().len(), 1);
    std::thread::sleep(Duration::from_millis(5));
    let (since, before) = (now(&mut page), Instant::now());
    pointed_at(&mut page);
    let after = Instant::now();
    std::thread::sleep(Duration::from_millis(5));
    due(&mut page, dom::NativeAction::MediaIdle, since + 2499.0);
    let again = started.take();
    let [at] = again[..] else {
        panic!("{again:?}");
    };
    // The DOM's clock is a little coarser.
    let about = Duration::from_millis(1);
    assert!((before + wait - about..=after + wait + about).contains(&at));
    // Another once that is over.
    let later = now(&mut page) + 9000.0;
    due(&mut page, dom::NativeAction::MediaIdle, later);
    assert!(hidden(&mut page));
    assert_eq!(started.take().len(), 0);
    pointed_at(&mut page);
    assert_eq!(started.take().len(), 1);
    // Its file is loaded again, so that it is paused: what was waited for is nothing now.
    page.on(|cx, element| cx.load_media(element));
    started.take();
    due(&mut page, dom::NativeAction::MediaIdle, 0.0);
    pointed_at(&mut page);
    assert_eq!(started.take().len(), 0);

    let (mut page, ..) = playing_video();
    page.on(|cx, element| cx.remove_attribute(element, "controls"));
    let started = timers(&mut page);
    pointed_at(&mut page);
    assert_eq!(started.take().len(), 0, "without any");

    let (mut page, player, _) = loaded(&[]);
    let started = timers(&mut page);
    page.on(|cx, element| cx.toggle_media(element));
    assert_eq!(
        started.take().len(),
        1,
        "for the time alone: an `<audio>`'s don't hide"
    );
    page.on(|cx, element| cx.set_media_current_time(element, 1.0));
    page.ready(player, MediaReadyState::EnoughData);
    assert_eq!(started.take().len(), 0);
}

/// The pointer that left while it was paused isn't there when it plays; the focus of what was
/// clicked on doesn't keep them as the pointer leaves, nor does one elsewhere on the page.
#[test]
fn what_does_not_keep_a_videos_controls() {
    let goes_on = |page: &mut Page, told: &crate::media::Told, time: f64| {
        told.position.set(time);
        page.update();
        time_goes_on(page);
    };
    let (mut page, _, told) = playing_video();
    page.on(|cx, element| {
        cx.media_pointed_at(element);
        cx.pause_media(element);
        cx.media_pointer_left(element);
        cx.toggle_media(element);
    });
    page.tasks();
    assert!(!hidden(&mut page));
    goes_on(&mut page, &told, 1.0);
    assert!(hidden(&mut page));

    let (mut page, ..) = playing_video();
    page.on(|cx, element| {
        cx.media_pointed_at(element);
        let play = part(cx, element, PARTS[0]);
        cx.set_focused_element(cx.document_of(element), Some(play), false);
        cx.media_pointer_left(element);
    });
    assert!(hidden(&mut page));

    let (mut page, player, told) = playing_video();
    page.on(|cx, element| {
        let document = cx.document_of(element);
        let other = cx.create_element(document, dom::QualName::html("input"));
        cx.insert(cx.parent(element).unwrap(), other, None);
        cx.set_focused_element(document, Some(other), true);
        cx.set_media_current_time(element, 3.0);
    });
    assert!(!hidden(&mut page));
    page.on(|cx, element| cx.media_pointer_left(element));
    page.ready(player, MediaReadyState::EnoughData);
    goes_on(&mut page, &told, 3.5);
    assert!(hidden(&mut page));
}

/// Loaded again it is paused, though nobody paused it.
#[test]
fn a_video_loaded_again_shows_its_controls() {
    let (mut page, ..) = playing_video();
    page.on(|cx, element| cx.load_media(element));
    assert!(!hidden(&mut page));
}

/// One that has the focus shows the controls it is given.
#[test]
fn a_video_given_controls_with_the_focus() {
    let (mut page, ..) = playing_video();
    page.on(|cx, element| {
        cx.remove_attribute(element, "controls");
        cx.set_focused_element(cx.document_of(element), Some(element), false);
        cx.set_attribute(element, "controls", "");
    });
    assert!(!hidden(&mut page));
}

/// Its page has it play, and nobody is there: they needn't wait.
#[test]
fn a_videos_controls_hide_as_it_goes_on() {
    let mut page = video(&[("src", "a.mp4")]);
    let (player, told) = page.player();
    known(&mut page, player, true);
    page.ready(player, MediaReadyState::EnoughData);
    page.play(1).unwrap();
    page.tasks();
    time_goes_on(&mut page);
    assert!(!hidden(&mut page));
    told.position.set(0.25);
    page.update();
    time_goes_on(&mut page);
    assert!(hidden(&mut page));
}

/// Paused, sent elsewhere or without any pictures, it shows them.
#[test]
fn what_brings_a_videos_controls_back() {
    let (mut page, ..) = playing_video();
    page.on(|cx, element| cx.pause_media(element));
    assert!(!hidden(&mut page));
    let later = now(&mut page) + 9000.0;
    due(&mut page, dom::NativeAction::MediaIdle, later);
    page.on(|cx, element| cx.media_pointer_left(element));
    assert!(!hidden(&mut page), "paused");

    let (mut page, player, _) = playing_video();
    page.on(|cx, element| cx.set_media_current_time(element, 3.0));
    assert!(!hidden(&mut page));
    page.on(|cx, element| cx.media_pointer_left(element));
    assert!(!hidden(&mut page), "on its way");
    page.ready(player, MediaReadyState::EnoughData);
    assert!(hidden(&mut page), "there");
    // Its pointer still there, they wait again.
    page.on(|cx, element| {
        cx.media_pointed_at(element);
        cx.set_media_current_time(element, 5.0);
    });
    let later = now(&mut page) + 9000.0;
    due(&mut page, dom::NativeAction::MediaIdle, later);
    page.ready(player, MediaReadyState::EnoughData);
    assert!(!hidden(&mut page));
    let later = now(&mut page) + 2500.0;
    due(&mut page, dom::NativeAction::MediaIdle, later);
    assert!(hidden(&mut page));

    let mut page = video(&[("src", "a.mp4")]);
    let (player, _) = page.player();
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 8.0,
            video: None,
            has_sound: true,
        },
    );
    page.ready(player, MediaReadyState::EnoughData);
    page.on(|cx, element| {
        cx.toggle_media(element);
        cx.media_pointer_left(element);
    });
    assert!(!hidden(&mut page), "without pictures");
}

/// Its `loop` has it start again by itself: no reason to show them.
#[test]
fn a_video_that_loops_keeps_its_controls_hidden() {
    let (mut page, player, _) = playing_video();
    page.on(|cx, element| cx.set_attribute(element, "loop", ""));
    page.tell(player, MediaPlayerEvent::StartedAgain);
    assert!(hidden(&mut page));
    page.on(|cx, element| cx.media_pointed_at(element));
    let moved = now(&mut page);
    std::thread::sleep(std::time::Duration::from_millis(5));
    page.tell(player, MediaPlayerEvent::StartedAgain);
    due(&mut page, dom::NativeAction::MediaIdle, moved + 2500.0);
    assert!(hidden(&mut page), "nobody did anything since");
    // Though the pointer is there.
    page.tell(player, MediaPlayerEvent::StartedAgain);
    assert!(hidden(&mut page));
}

/// The user goes to the start, or elsewhere in one with `loop`: that shows them.
#[test]
fn a_video_sent_elsewhere_shows_its_controls() {
    for (has_loop, to) in [(false, 0.0), (true, 3.0)] {
        let (mut page, player, _) = playing_video();
        page.on(|cx, element| {
            if has_loop {
                cx.set_attribute(element, "loop", "");
            }
            cx.media_pointed_at(element);
        });
        let later = now(&mut page) + 9000.0;
        due(&mut page, dom::NativeAction::MediaIdle, later);
        assert!(hidden(&mut page));
        page.on(|cx, element| cx.set_media_current_time(element, to));
        assert!(!hidden(&mut page), "{to}");
        page.ready(player, MediaReadyState::EnoughData);
        assert!(!hidden(&mut page), "{to}");
    }
}

/// The pointer on one, an open menu and a focus that is shown keep them.
#[test]
fn what_keeps_a_videos_controls() {
    let keeps = |with: &dyn for<'gc> Fn(&Cx<'_, 'gc>, NodeRef<'gc>, bool)| {
        let (mut page, ..) = playing_video();
        page.on(|cx, element| {
            cx.media_pointed_at(element);
            with(cx, element, true);
        });
        let mut later = now(&mut page) + 2500.0;
        due(&mut page, dom::NativeAction::MediaIdle, later);
        let kept = !hidden(&mut page);
        page.on(|cx, element| with(cx, element, false));
        if kept {
            page.on(|cx, element| cx.media_pointed_at(element));
            later = now(&mut page) + 2500.0;
            due(&mut page, dom::NativeAction::MediaIdle, later);
            assert!(hidden(&mut page));
        }
        kept
    };
    fn hover<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>, id: &str, on: bool) {
        let over = on.then(|| part(cx, element, id));
        cx.set_hover_element(cx.document_of(element), over);
    }
    fn focus<'gc>(cx: &Cx<'_, 'gc>, at: NodeRef<'gc>, on: bool, ring: bool) {
        cx.set_focused_element(cx.document_of(at), on.then_some(at), ring);
    }
    assert!(keeps(&|cx, element, on| hover(cx, element, PARTS[0], on)));
    assert!(keeps(&|cx, element, on| hover(cx, element, TIMELINE, on)));
    assert!(!keeps(&|cx, element, on| hover(cx, element, PANEL, on)));
    assert!(keeps(&|cx, element, on| {
        let over = on.then(|| part(cx, element, PARTS[5]));
        cx.set_active_element(cx.document_of(element), over);
    }));
    assert!(keeps(&|cx, element, on| {
        cx.set_select_popup_open(part(cx, element, MENU), on);
    }));
    assert!(keeps(&|cx, element, on| {
        focus(cx, part(cx, element, PARTS[0]), on, true);
    }));
    assert!(keeps(&|cx, element, on| {
        focus(cx, element, on, true);
    }));
    // By a click.
    assert!(!keeps(&|cx, element, on| {
        focus(cx, element, on, false);
    }));
}

/// The focus that comes shows them, wherever it is.
#[test]
fn the_focus_brings_a_videos_controls() {
    let (mut page, _, told) = playing_video();
    for (id, time) in [(None, 1.0), (Some(MUTE), 2.0)] {
        page.on(|cx, element| {
            let document = cx.document_of(element);
            let at = id.map_or(element, |id| part(cx, element, id));
            cx.set_focused_element(document, Some(at), false);
        });
        assert!(!hidden(&mut page));
        told.position.set(time);
        page.update();
        time_goes_on(&mut page);
        assert!(!hidden(&mut page), "it is there");
        let later = now(&mut page) + 2500.0;
        due(&mut page, dom::NativeAction::MediaIdle, later);
        assert!(hidden(&mut page), "not shown");
    }
}

/// A click on the pictures pauses at once, and plays once it is known to be the only one;
/// two leave it as it was.
#[test]
fn a_click_on_the_pictures() {
    let (mut page, _) = loaded_video(true);
    let click_is_second =
        |page: &mut Page| page.on(|cx, element| cx.media_pictures_clicked(element));
    let click = |page: &mut Page| assert!(!click_is_second(page));
    let wait = |page: &mut Page| due(page, dom::NativeAction::MediaClick, 0.0);
    let paused = |page: &mut Page| page.on(|cx, element| cx.media_paused(element));
    click(&mut page);
    assert!(paused(&mut page));
    wait(&mut page);
    assert!(!paused(&mut page));
    wait(&mut page);
    assert!(!paused(&mut page));
    click(&mut page);
    assert!(paused(&mut page));
    wait(&mut page);
    assert!(paused(&mut page));
    // Two while it is paused, and two while it plays.
    click(&mut page);
    assert!(click_is_second(&mut page));
    wait(&mut page);
    assert!(paused(&mut page));
    page.on(|cx, element| cx.toggle_media(element));
    click(&mut page);
    assert!(paused(&mut page));
    assert!(click_is_second(&mut page));
    assert!(!paused(&mut page));
    wait(&mut page);
    assert!(!paused(&mut page));
}

/// Where the pictures are to be clicked on: not where the buttons are.
#[test]
fn what_is_above_a_videos_pictures() {
    let mut page = video(&[]);
    page.on(|cx, element| {
        let is_above = |id| {
            cx.video_below(part(cx, element, id))
                .is_some_and(|video| elise::Gc::ptr_eq(video, element))
        };
        for id in [CONTROLS, "-webkit-media-controls-enclosure", PANEL] {
            assert!(is_above(id), "{id}");
        }
        for id in [ROW, TIMELINE, PARTS[0]] {
            assert!(!is_above(id), "{id}");
        }
        assert!(cx.video_below(element).is_none());
    });
    let mut page = shown(&[]);
    page.on(|cx, element| assert!(cx.video_below(part(cx, element, CONTROLS)).is_none()));
}

#[test]
fn the_menu_is_in_the_users_language() {
    let (mut page, _) = loaded_video(true);
    crate::user_reads(&mut page.dom, "zh-TW");
    // Built again, and with all it can have.
    resize(&mut page, 140.0, 200.0);
    let speeds = SPEEDS.replace("Normal", "一般");
    assert_eq!(menu(&mut page), format!("全螢幕 靜音 | {speeds}"));
    page.on(|cx, element| cx.set_media_muted(element, true));
    assert_eq!(menu(&mut page), format!("全螢幕 取消靜音 | {speeds}"));
    fill_screen(&mut page, true);
    let menu = menu(&mut page);
    assert_eq!(menu, format!("結束全螢幕 取消靜音 | {speeds}"));
    assert!(crate::english_in(&menu).is_empty());
}

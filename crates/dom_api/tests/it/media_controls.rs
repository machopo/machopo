//! What the user does with a media element's controls, through the user's
//! input (`EventHandler`): the buttons clicked, the timeline and the volume
//! moved with the mouse, the speed chosen from its menu, the keys with the
//! focus on a control and on the element itself; which of the events the
//! page sees; and what a label and `tabindex` make of the element.

use std::rc::Rc;

use dom::{MediaControl, MediaPlayerEvent, NodeRoot, QualName};
use dom_api::{EventHandler, KeyInput, MouseAction, MouseButton, MouseInput};
use gfx::{NodeId, PointF, RectF};

use crate::geometry::{block, block_box, fake, id};
use crate::media::{Page as MediaPage, page_of};
use crate::{Arg, Ret, get, method, with_host};

/// `media_page`, whose element has controls and a file 4 seconds long that
/// is all there; the input goes in at the document.
struct Page {
    handler: EventHandler,
    document: Rc<NodeRoot>,
    /// After its nodes: a root goes before its heap.
    media: MediaPage,
}

const PRESS: MouseAction = MouseAction::Down {
    button: MouseButton::Primary,
    click_count: 1,
};
const RELEASE: MouseAction = MouseAction::Up {
    button: MouseButton::Primary,
    click_count: 1,
};

/// What the user's input fires.
const INPUT_EVENTS: [&str; 13] = [
    "pointermove",
    "pointerdown",
    "pointerup",
    "mousemove",
    "mousedown",
    "mouseup",
    "click",
    "dblclick",
    "keydown",
    "keypress",
    "keyup",
    "input",
    "change",
];

fn controls_page() -> Page {
    controls_page_of("audio")
}

fn controls_page_of(name: &'static str) -> Page {
    let mut media = page_of(name);
    media.attribute("controls", "");
    media.attribute("src", "a.wav");
    media.update();
    media.all_there();
    let document = media.dom.mutate(|cx| {
        let audio = media.audio.get(cx.gc);
        let window = media.window.get(cx.gc);
        cx.set_page_focused(window, true);
        cx.create_scheduled_shadow_trees();
        Rc::new(cx.root(cx.document_of(audio)))
    });
    let mut page = Page {
        handler: EventHandler::default(),
        document,
        media,
    };
    let audio = id(&page.media.dom, &page.media.audio);
    fake(&page.media.dom, |fake| {
        fake.boxes.insert(audio, block_box(audio));
    });
    let of_video = (name == "video").then_some(MediaControl::Fullscreen);
    for control in [
        MediaControl::Play,
        MediaControl::Mute,
        MediaControl::Menu,
        MediaControl::Timeline,
        MediaControl::Volume,
    ]
    .into_iter()
    .chain(of_video)
    {
        let node = page.id(control);
        fake(&page.media.dom, |fake| {
            fake.boxes.insert(node, block_box(node));
        });
    }
    // Both sliders' tracks are 104px long, with a thumb of 4: 25px a second.
    for control in [MediaControl::Timeline, MediaControl::Volume] {
        let (track, thumb) = page.track(control);
        fake(&page.media.dom, |fake| {
            let size = |width: f32| block(0.0, 0.0, width, 4.0, [0.0; 4]);
            fake.boxes.insert(track, size(104.0));
            fake.boxes.insert(thumb, size(4.0));
            fake.rects
                .insert(track, vec![RectF::new(0.0, 0.0, 104.0, 4.0)]);
        });
    }
    page.media.run(0.0);
    for event in INPUT_EVENTS {
        let document = page.document.clone();
        let listener = [Arg::Str(event), Arg::Callback(9), Arg::Undefined];
        method(
            &mut page.media.dom,
            &document,
            "EventTarget",
            "addEventListener",
            &listener,
        )
        .unwrap();
    }
    page
}

impl Page {
    fn id(&self, control: MediaControl) -> NodeId {
        self.media.dom.read(|cx| {
            let audio = self.media.audio.get(cx.gc);
            cx.node_id(cx.media_control_of(audio, control).unwrap())
        })
    }

    /// A slider's track and thumb.
    fn track(&self, control: MediaControl) -> (NodeId, NodeId) {
        self.media.dom.read(|cx| {
            let audio = self.media.audio.get(cx.gc);
            let slider = cx.media_control_of(audio, control).unwrap();
            let thumb = cx.slider_thumb(slider).unwrap();
            (cx.node_id(cx.parent(thumb).unwrap()), cx.node_id(thumb))
        })
    }

    fn mouse(&mut self, action: MouseAction, over: NodeId, x: f32) {
        fake(&self.media.dom, |fake| fake.at = Some(over));
        let input = MouseInput {
            action,
            point: PointF::new(x, 2.0),
            buttons: u16::from(!matches!(action, MouseAction::Up { .. })),
            modifiers: 0,
        };
        let handler = &mut self.handler;
        with_host(&self.media.dom, |host| {
            handler.handle_mouse(host, &self.document, &input)
        });
    }

    fn click(&mut self, over: NodeId) {
        self.mouse(PRESS, over, 2.0);
        self.mouse(RELEASE, over, 2.0);
    }

    fn key(&mut self, name: &str) {
        for down in [true, false] {
            let text = match name {
                "Enter" => "\r",
                " " => " ",
                _ => "",
            };
            let input = KeyInput {
                down,
                key: name.to_owned(),
                code: name.to_owned(),
                key_code: 0,
                text: if down { text } else { "" }.to_owned(),
                location: 0,
                repeat: false,
                modifiers: 0,
                clipboard_token: None,
                mac: cfg!(target_os = "macos"),
            };
            let handler = &mut self.handler;
            with_host(&self.media.dom, |host| {
                handler.handle_key(host, &self.document, &input)
            });
        }
    }

    /// The focus on `control`, or on the element itself.
    fn focus(&mut self, control: Option<MediaControl>) {
        let node = self.media.dom.mutate(|cx| {
            let audio = self.media.audio.get(cx.gc);
            Rc::new(cx.root(match control {
                Some(control) => cx.media_control_of(audio, control).unwrap(),
                None => audio,
            }))
        });
        method(
            &mut self.media.dom,
            &node,
            "HTMLElement",
            "focus",
            &[Arg::Dict(vec![])],
        )
        .unwrap();
    }

    /// The input events the page saw, and at what.
    fn seen(&mut self) -> Vec<String> {
        let mut log = self.media.dom.1.log.borrow_mut();
        log.drain(..)
            .filter(|call| INPUT_EVENTS.contains(&&*call.event_type))
            .map(|call| {
                assert!(matches!(&*call.event_target, "AUDIO" | "VIDEO"));
                call.event_type
            })
            .collect()
    }

    /// Whether it is paused, where it is, how loud, whether muted and how
    /// fast.
    fn state(&mut self) -> (bool, f64, f64, bool, f64) {
        self.media.dom.mutate(|cx| {
            let audio = self.media.audio.get(cx.gc);
            (
                cx.media_paused(audio),
                cx.media_current_time(audio),
                cx.media_volume(audio),
                cx.media_muted(audio),
                cx.media_playback_rate(audio),
            )
        })
    }

    fn paused(&mut self) -> bool {
        self.state().0
    }
}

#[test]
fn the_buttons() {
    let mut page = controls_page();
    let play = page.id(MediaControl::Play);
    page.click(play);
    assert!(!page.paused());
    // Its icon was clicked.
    let icon = page.media.dom.read(|cx| {
        let button = cx.node_by_id(play).unwrap();
        cx.node_id(cx.first_child(button).unwrap())
    });
    page.click(icon);
    assert!(page.paused());
    let mute = page.id(MediaControl::Mute);
    page.click(mute);
    assert_eq!(page.state(), (true, 0.0, 1.0, true, 1.0));
    page.click(mute);
    assert!(!page.state().3);
    // None of it is the page's.
    assert!(page.seen().is_empty());
}

/// What is not on the panel is the page's, and so is what the pointer moves
/// over.
#[test]
fn the_page_sees_the_rest() {
    let mut page = controls_page();
    let play = page.id(MediaControl::Play);
    page.mouse(MouseAction::Move, play, 2.0);
    assert_eq!(page.seen(), ["pointermove", "mousemove"]);
    let panel = page.media.dom.read(|cx| {
        let play = cx.node_by_id(play).unwrap();
        cx.node_id(cx.parent(play).unwrap())
    });
    page.click(panel);
    let pressed = ["pointerdown", "mousedown", "pointerup", "mouseup", "click"];
    assert_eq!(page.seen(), pressed);
    assert!(page.paused());
    // The times are on the panel, though there is nothing to press.
    let times = page.media.dom.read(|cx| {
        let play = cx.node_by_id(play).unwrap();
        cx.node_id(cx.next_sibling(play).unwrap())
    });
    page.click(times);
    assert!(page.seen().is_empty());
}

/// Over a video the row of the buttons and the timeline are the controls': the page sees
/// what is done above them.
#[test]
fn the_page_sees_what_is_above_a_videos_controls() {
    let mut page = controls_page_of("video");
    let play = page.id(MediaControl::Play);
    let (row, panel) = page.media.dom.read(|cx| {
        let row = cx.parent(cx.node_by_id(play).unwrap()).unwrap();
        (cx.node_id(row), cx.node_id(cx.parent(row).unwrap()))
    });
    page.click(play);
    assert!(!page.paused());
    page.click(row);
    let (track, _) = page.track(MediaControl::Timeline);
    page.mouse(PRESS, track, 27.0);
    page.mouse(RELEASE, track, 27.0);
    assert_eq!(page.seen(), ["input"]);
    page.click(panel);
    let pressed = ["pointerdown", "mousedown", "pointerup", "mouseup", "click"];
    assert_eq!(page.seen(), pressed);
}

impl Page {
    /// The panel of the controls, and what the element is in.
    fn around(&self) -> (NodeId, NodeId) {
        self.media.dom.read(|cx| {
            let video = self.media.audio.get(cx.gc);
            let play = cx.media_control_of(video, MediaControl::Play).unwrap();
            let panel = cx.parent(cx.parent(play).unwrap()).unwrap();
            (cx.node_id(panel), cx.node_id(cx.parent(video).unwrap()))
        })
    }

    /// Whether a video's controls are out of sight.
    fn hidden(&self) -> bool {
        self.media.dom.read(|cx| {
            let video = self.media.audio.get(cx.gc);
            let controls = cx.first_child(cx.user_agent_shadow_root(video).unwrap());
            cx.attribute_value(controls.unwrap(), "class")
                .is_some_and(|class| class.borrow().to_str().contains("transparent"))
        })
    }

    /// What is due `ms` milliseconds later is.
    fn wait(&mut self, ms: f64) {
        self.media.dom.1.log.borrow_mut().clear();
        let now = self.media.now();
        self.media.run(now + ms);
    }
}

/// The pointer that comes or moves brings the controls of one that plays, and they are
/// gone as it leaves, or doesn't move for long.
#[test]
fn the_pointer_over_a_video() {
    let mut page = controls_page_of("video");
    let (panel, outside) = page.around();
    let play = page.id(MediaControl::Play);
    page.click(play);
    page.mouse(MouseAction::Move, outside, 0.0);
    assert!(page.hidden());
    page.mouse(MouseAction::Move, panel, 2.0);
    assert!(!page.hidden());
    page.wait(2600.0);
    assert!(page.hidden());
    // Within it.
    page.mouse(MouseAction::Move, panel, 3.0);
    assert!(!page.hidden());
    // The same, by what is laid out under it.
    fake(&page.media.dom, |fake| fake.at = Some(outside));
    let recompute = |page: &mut Page| {
        let handler = &mut page.handler;
        with_host(&page.media.dom, |host| {
            handler.recompute_under_mouse(host, &page.document)
        });
    };
    recompute(&mut page);
    assert!(page.hidden());
    fake(&page.media.dom, |fake| fake.at = Some(panel));
    recompute(&mut page);
    assert!(!page.hidden());
    // That it is where it was is no move.
    page.wait(2600.0);
    recompute(&mut page);
    assert!(page.hidden());
    page.mouse(MouseAction::Move, panel, 2.0);
    let handler = &mut page.handler;
    with_host(&page.media.dom, |host| {
        handler.mouse_leave(host, &page.document)
    });
    assert!(page.hidden(), "out of the window");
}

/// A key that moves a slider has them to be seen for as long again.
#[test]
fn a_key_on_a_videos_slider() {
    let mut page = controls_page_of("video");
    let (panel, _) = page.around();
    let play = page.id(MediaControl::Play);
    page.click(play);
    // It has the focus by that, without a ring.
    let (track, _) = page.track(MediaControl::Volume);
    page.click(track);
    page.mouse(MouseAction::Move, panel, 2.0);
    let moved = page.media.now();
    std::thread::sleep(std::time::Duration::from_millis(5));
    page.key("ArrowRight");
    page.seen();
    page.media.run(moved + 2502.0);
    assert!(!page.hidden());
    page.wait(2600.0);
    assert!(page.hidden());
}

/// One click on a video's pictures pauses at once; on one that is paused it is waited
/// for a second. What the page cancels is none.
#[test]
fn a_click_on_a_video() {
    let mut page = controls_page_of("video");
    let (panel, _) = page.around();
    page.click(panel);
    page.wait(200.0);
    assert!(page.paused());
    page.wait(310.0);
    assert!(!page.paused());
    page.click(panel);
    assert!(page.paused());
    page.wait(310.0);
    assert!(page.paused());
    let cancel = crate::Action::Cancel;
    page.media.dom.1.actions.borrow_mut().insert(9, cancel);
    page.click(panel);
    page.wait(310.0);
    assert!(page.paused());
}

impl Page {
    /// Whether it does once all that was asked for is done.
    fn fills_screen(&mut self) -> bool {
        self.wait(0.0);
        self.media.dom.read(|cx| {
            let video = self.media.audio.get(cx.gc);
            cx.is_fullscreen(video)
        })
    }
}

/// Its button has a video fill the screen, or leave it, and so do two clicks on its
/// pictures, which leave it playing or paused as it was; not one that may not.
#[test]
fn a_video_that_fills_the_screen() {
    let mut page = controls_page_of("video");
    let button = page.id(MediaControl::Fullscreen);
    let (panel, _) = page.around();
    for other in [MediaControl::Mute, MediaControl::Play, MediaControl::Play] {
        let other = page.id(other);
        page.click(other);
        assert!(!page.fills_screen());
    }
    page.click(button);
    assert!(page.seen().is_empty());
    assert!(page.fills_screen());
    page.click(button);
    assert!(!page.fills_screen());
    page.focus(Some(MediaControl::Fullscreen));
    page.key("Enter");
    assert!(page.fills_screen());
    page.key(" ");
    assert!(!page.fills_screen());

    for (plays, fills) in [(false, true), (true, false), (true, true), (false, false)] {
        if page.paused() == plays {
            let play = page.id(MediaControl::Play);
            page.click(play);
        }
        page.click(panel);
        page.click(panel);
        page.wait(310.0);
        assert_eq!((!page.paused(), page.fills_screen()), (plays, fills));
    }
    // One is only for playing.
    page.click(panel);
    page.wait(310.0);
    assert!(!page.paused() && !page.fills_screen());

    page.media.attribute("controlslist", "nofullscreen");
    page.click(button);
    assert!(!page.fills_screen());
    page.click(panel);
    page.click(panel);
    assert!(!page.paused() && !page.fills_screen());
}

/// One without `controls` that its page had fill the screen is worked as if it had them.
#[test]
fn a_video_without_controls_that_fills_the_screen() {
    let mut page = controls_page_of("video");
    page.media.dom.mutate(|cx| {
        let video = page.media.audio.get(cx.gc);
        cx.remove_attribute(video, "controls");
        cx.enter_fullscreen_element(cx.document_of(video), video);
    });
    page.focus(None);
    page.key(" ");
    assert!(!page.paused());
    let button = page.id(MediaControl::Fullscreen);
    page.click(button);
    assert!(!page.fills_screen());
    page.key(" ");
    assert!(!page.paused(), "it isn't there any more");
}

/// A narrow video's menu has the buttons too: chosen from it, one is pressed, and the
/// speed stays. The keys that go from one speed to the next don't come by.
#[test]
fn the_menu_of_a_narrow_video() {
    let mut page = controls_page_of("video");
    let menu = page.media.dom.mutate(|cx| {
        let video = page.media.audio.get(cx.gc);
        cx.set_media_controls_size(video, 140.0, 200.0);
        let menu = cx.media_control_of(video, MediaControl::Menu).unwrap();
        let buttons = [0, 1].map(|index| cx.option_text(cx.list_of_options(menu)[index]));
        assert_eq!(buttons, ["Fullscreen", "Mute"]);
        Rc::new(cx.root(menu))
    });
    let choose = |page: &mut Page, index: u32| {
        page.focus(Some(MediaControl::Menu));
        page.key(" ");
        // It was open for so long that this doesn't count any more.
        page.media
            .dom
            .mutate(|cx| cx.consume_activation(page.media.window.get(cx.gc)));
        with_host(&page.media.dom, |host| {
            let chosen = dom_api::PopupResult::Accepted {
                index,
                by_keyboard: false,
            };
            dom_api::popup_menu_closed(host, &menu, chosen);
        });
    };
    choose(&mut page, 1);
    assert_eq!(page.state(), (true, 0.0, 1.0, true, 1.0));
    choose(&mut page, 1);
    assert_eq!(page.state(), (true, 0.0, 1.0, false, 1.0));
    for fills in [true, false] {
        choose(&mut page, 0);
        // To be chosen again if nothing comes of it.
        page.media.dom.read(|cx| {
            let choice = cx.media_menu_choice(menu.get(cx.gc));
            assert_eq!(choice, Some(dom::MediaMenuItem::Speed(1.0)));
        });
        assert_eq!(page.fills_screen(), fills);
        assert_eq!(page.state(), (true, 0.0, 1.0, false, 1.0));
    }
    // After the buttons and the line below them.
    choose(&mut page, 3);
    assert_eq!(page.state(), (true, 0.0, 1.0, false, 0.25));
    for (key, rate) in [
        ("ArrowUp", 0.25),
        ("ArrowDown", 0.5),
        ("Home", 0.25),
        ("PageDown", 1.0),
        ("PageUp", 0.25),
    ] {
        page.key(key);
        assert_eq!(page.state(), (true, 0.0, 1.0, false, rate), "{key}");
    }
}

#[test]
fn the_timeline() {
    let mut page = controls_page();
    let (track, _) = page.track(MediaControl::Timeline);
    page.mouse(PRESS, track, 27.0);
    assert_eq!(page.state().1, 1.0);
    assert_eq!(page.seen(), ["input"]);
    page.mouse(MouseAction::Move, track, 52.0);
    assert_eq!(page.state().1, 2.0);
    // Out of its reach it goes as near as it can.
    page.mouse(MouseAction::Move, track, -10.0);
    assert_eq!(page.state().1, 0.5);
    page.mouse(RELEASE, track, -10.0);
    assert!(page.paused(), "it was before");
    let events = page.seen();
    assert!(!events.iter().any(|event| event == "click"), "{events:?}");
}

/// What plays waits for the thumb to be let go of.
#[test]
fn the_timeline_while_it_plays() {
    let mut page = controls_page();
    let (track, _) = page.track(MediaControl::Timeline);
    let play = page.id(MediaControl::Play);
    page.click(play);
    page.mouse(PRESS, track, 27.0);
    assert!(page.paused());
    page.mouse(MouseAction::Move, track, 52.0);
    assert!(page.paused());
    page.mouse(RELEASE, track, 52.0);
    assert!(!page.paused());
    assert_eq!(page.state().1, 2.0);
    // Not one that was taken out meanwhile, nor is one that the page has
    // play already paused.
    page.mouse(PRESS, track, 27.0);
    page.media.play(1);
    page.mouse(RELEASE, track, 27.0);
    assert!(!page.paused());
    page.mouse(PRESS, track, 52.0);
    assert!(page.paused());
    let audio = page.media.audio.clone();
    page.media.dom.mutate(|cx| cx.remove(audio.get(cx.gc)));
    page.mouse(RELEASE, track, 52.0);
    assert!(page.paused());
}

/// The volume's slider has nothing wait, and what is muted is heard again.
#[test]
fn the_volume() {
    let mut page = controls_page();
    let (track, _) = page.track(MediaControl::Volume);
    let play = page.id(MediaControl::Play);
    page.click(play);
    let mute = page.id(MediaControl::Mute);
    page.click(mute);
    page.mouse(PRESS, track, 27.0);
    assert_eq!(page.state(), (false, 0.0, 0.25, false, 1.0));
    page.mouse(MouseAction::Move, track, 77.0);
    page.mouse(RELEASE, track, 77.0);
    assert_eq!(page.state(), (false, 0.0, 0.75, false, 1.0));
}

#[test]
fn the_speed() {
    let mut page = controls_page();
    page.focus(Some(MediaControl::Menu));
    page.key("ArrowDown");
    assert_eq!(page.state().4, 1.25);
    page.key("ArrowUp");
    page.key("ArrowUp");
    assert_eq!(page.state().4, 0.75);
    page.key("End");
    assert_eq!(page.state().4, 2.0);
    assert!(!page.seen().iter().any(|event| event.starts_with("key")));
}

#[test]
fn keys_on_the_controls() {
    let mut page = controls_page();
    page.focus(Some(MediaControl::Play));
    page.key(" ");
    assert!(!page.paused());
    page.key("Enter");
    assert!(page.paused());
    page.key("ArrowRight");
    assert_eq!(page.state().1, 0.0, "a button has no use for it");
    page.focus(Some(MediaControl::Volume));
    page.key("ArrowDown");
    assert_eq!(page.state().2, 0.99);
    page.focus(Some(MediaControl::Timeline));
    page.key("End");
    assert_eq!(page.state().1, 4.0);
    page.key(" ");
    assert!(page.paused(), "nor has a slider for that");
    assert_eq!(page.seen(), ["input", "input"]);
}

/// The element's own keys, which the page sees, and may have for itself.
#[test]
fn keys_on_the_element() {
    let mut page = controls_page();
    page.focus(None);
    page.key(" ");
    assert!(!page.paused());
    assert_eq!(page.seen(), ["keydown", "keypress", "keyup"]);
    page.key("Enter");
    assert!(page.paused());
    page.key("End");
    assert_eq!(page.state().1, 4.0);
    page.key("ArrowLeft");
    assert_eq!(page.state().1, 3.96);
    page.key("ArrowDown");
    assert_eq!(page.state().2, 0.95);
    page.key("ArrowUp");
    assert_eq!(page.state().2, 1.0);
    page.key("PageDown");
    assert_eq!(page.state().1, 3.96);
    // Nothing without controls.
    page.media.dom.mutate(|cx| {
        cx.remove_attribute(page.media.audio.get(cx.gc), "controls");
    });
    page.key("Home");
    page.key(" ");
    assert_eq!(page.state(), (true, 3.96, 1.0, false, 1.0));
}

/// Nothing happens to one whose play button is disabled.
#[test]
fn keys_on_an_element_with_nothing_to_play() {
    let mut page = controls_page();
    let failed = MediaPlayerEvent::Failed(dom::MediaFailure {
        network: false,
        message: "no".into(),
        opaque: false,
    });
    page.media.attribute("src", "b.wav");
    page.media.update();
    page.media.tell(&failed);
    page.focus(None);
    page.key(" ");
    page.key("Enter");
    assert!(page.paused());
}

/// What there is no room for goes in the resize observer steps, no script
/// called; without a box there is nothing to go by.
#[test]
fn how_wide_it_is() {
    let page = controls_page();
    let audio = id(&page.media.dom, &page.media.audio);
    let window = page.media.window.clone();
    let mute_shown = |width: Option<f32>| {
        fake(&page.media.dom, |fake| match width {
            Some(width) => {
                let size = block(0.0, 0.0, width, 54.0, [0.0; 4]);
                fake.boxes.insert(audio, size);
            }
            None => {
                fake.boxes.remove(&audio);
            }
        });
        with_host(&page.media.dom, |host| {
            dom_api::gather_and_broadcast(host, &window, 0)
        });
        page.media.dom.read(|cx| {
            let audio = page.media.audio.get(cx.gc);
            let mute = cx.media_control_of(audio, MediaControl::Mute).unwrap();
            let container = cx.parent(mute).unwrap();
            cx.attribute_value(container, "hidden").is_none()
        })
    };
    assert!(mute_shown(Some(300.0)));
    assert!(!mute_shown(Some(90.0)));
    assert!(!mute_shown(None), "as it was");
    assert!(mute_shown(Some(200.0)));
    assert!(mute_shown(None), "as it was");
    assert!(page.media.dom.1.resize_log.borrow().is_empty());
}

/// So does how high a video is.
#[test]
fn how_high_it_is() {
    let page = controls_page_of("video");
    let video = id(&page.media.dom, &page.media.audio);
    let timeline_shown = |height: f32| {
        fake(&page.media.dom, |fake| {
            let size = block(0.0, 0.0, 300.0, height, [0.0; 4]);
            fake.boxes.insert(video, size);
        });
        with_host(&page.media.dom, |host| {
            dom_api::gather_and_broadcast(host, &page.media.window, 0)
        });
        page.media.dom.read(|cx| {
            let video = page.media.audio.get(cx.gc);
            let timeline = cx.media_control_of(video, MediaControl::Timeline).unwrap();
            cx.attribute_value(timeline, "hidden").is_none()
        })
    };
    assert!(timeline_shown(100.0));
    assert!(!timeline_shown(60.0));
    assert!(timeline_shown(72.0));
}

/// `blur()` takes the focus from its controls too.
#[test]
fn it_loses_the_focus() {
    let mut page = controls_page();
    let focused = |page: &Page| {
        page.media
            .dom
            .read(|cx| cx.focused_element(page.document.get(cx.gc)).is_some())
    };
    for control in [Some(MediaControl::Mute), None] {
        page.focus(control);
        assert!(focused(&page));
        let audio = page.media.audio.clone();
        method(&mut page.media.dom, &audio, "HTMLElement", "blur", &[]).unwrap();
        assert!(!focused(&page), "{control:?}");
    }
}

/// It has the focus by itself, and a click on it in a label is its own.
#[test]
fn as_a_control_of_the_pages() {
    for name in ["audio", "video"] {
        is_a_control_of_the_pages(controls_page_of(name));
    }
}

fn is_a_control_of_the_pages(mut page: Page) {
    let audio = page.media.audio.clone();
    let tab_index =
        |page: &mut Page| match get(&mut page.media.dom, &audio, "HTMLElement", "tabIndex") {
            Ret::F64(index) => index,
            other => panic!("{other:?}"),
        };
    assert_eq!(tab_index(&mut page), 0.0);
    let (check_box, panel) = page.media.dom.mutate(|cx| {
        let audio = audio.get(cx.gc);
        let document = cx.document_of(audio);
        let label = cx.create_element(document, QualName::html("label"));
        let check_box = cx.create_element(document, QualName::html("input"));
        cx.set_attribute(check_box, "type", "checkbox");
        cx.append_child(cx.parent(audio).unwrap(), label).unwrap();
        cx.append_child(label, check_box).unwrap();
        cx.append_child(label, audio).unwrap();
        let play = cx.media_control_of(audio, MediaControl::Play).unwrap();
        // A video's buttons are in a row in it.
        let panel = std::iter::successors(Some(play), |&node| cx.parent(node))
            .find(|&node| {
                cx.shadow_pseudo_id(node)
                    .is_some_and(|id| &*id.to_str() == "-webkit-media-controls-panel")
            })
            .unwrap();
        (Rc::new(cx.root(check_box)), cx.node_id(panel))
    });
    page.click(panel);
    let checked = |page: &Page| {
        page.media
            .dom
            .read(|cx| cx.checkedness(check_box.get(cx.gc)))
    };
    assert!(!checked(&page));
    // Without controls it is like any other element.
    page.media
        .dom
        .mutate(|cx| cx.remove_attribute(audio.get(cx.gc), "controls"));
    assert_eq!(tab_index(&mut page), -1.0);
    let at = id(&page.media.dom, &audio);
    page.click(at);
    assert!(checked(&page));
}

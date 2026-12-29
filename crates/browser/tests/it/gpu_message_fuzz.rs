//! Whatever a GPU process sends, the browser takes or refuses, and goes
//! on: the checks the third fuzzer runs (`fuzz/fuzz_targets/gpu_message.rs`),
//! which are these, so what it finds is replayed here
//! (`fuzz/regressions/gpu_message/`).
//!
//! The GPU process has nothing at its end (`GpuLauncher::Detached`): an
//! input is the messages it "sends", each read as one off its channel is
//! and taken where a GPU process's are (what Viz tells the browser to the
//! tab whose sink it names, to the tab shown, or to the `GpuHost`; what it
//! tells a sink's client to the client's end), with what a browser does in
//! between: ask Viz for a copy of what it draws, route a click by the
//! hit-test regions Viz gave, lose the GPU process or the tab's renderer.
//! Its messages are made as their types say (`message_generator`), naming
//! what the browser told Viz (the tab's sinks, the copies it asked for)
//! most of the time, so they reach the tab's own; or are bytes as they
//! come, to whichever destination. The tab's sinks go to Viz's queue, not
//! to the GPU process, so what it tells a sink's client finds none: what a
//! client is told is the client's to take. What it says of the window's
//! buffers goes to what shows them, which here takes it all: the window's
//! checks are the platform's, with no window here.
//!
//! What it looks for is a panic: a GPU process that can end the browser
//! ends every tab with it. Viz's failure, or a message the channel
//! refuses, ends the GPU process and then machopo, which is right.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use browser::{
    BadMessageReason, ContentsEvent, GpuConnected, GpuHost, GpuHostEvent, GpuHostOutcome,
    GpuLauncher, GpuPresentation, NetworkContextParams, Profile, StoragePartition,
};
use crossbeam_channel::{Receiver, unbounded};
use ipc::codec::{self, NoRegions};
use ipc::core::frame::BadMessage;
use protocol::gpu_channel::{BufferId, PresentationMsg, ToClient, to_browser};
use protocol::input::{InputEvent, Modifiers, MouseButton};
use protocol::viz::{ChildProcessId, FrameSinkId, VizHostMsg, VizInit, VizMsg};
use protocol::webgl::WebGlAsk;
use protocol::{LocalFrameToken, TabId};
use serde::Serialize;

use crate::fake_renderer::{FakeRenderer, Given};
use crate::message_generator::{Context, generate};

/// What an input came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// How many of its messages the browser took.
    pub taken: usize,
    /// The one the browser refused, which ended the GPU process.
    pub refused: Option<BadMessage>,
    /// How many of the copies the browser asked for came with pixels.
    pub copies: usize,
    /// How many times a GPU process that ran and went was started again,
    /// and told again what the browser told the one gone.
    pub started_again: usize,
    /// Whether Viz failed (it said so, or its process went or was
    /// refused): machopo ends.
    pub failed: bool,
    /// What the tab's renderer was ended for, as Viz said.
    pub renderer_refused: Vec<BadMessageReason>,
    /// How many contexts for WebGL there may be.
    pub webgl: usize,
}

/// The storage every input shares: a network that reaches nothing, in
/// memory. Shared because starting one is most of what a run would cost.
fn partition() -> StoragePartition {
    static PARTITION: OnceLock<StoragePartition> = OnceLock::new();
    PARTITION
        .get_or_init(|| {
            let params = NetworkContextParams {
                host_resolver_rules: browser::HostMappingRules::parse("MAP * ^NOTFOUND")
                    .expect("the rule parses"),
                ..Default::default()
            };
            StoragePartition::new(&Profile::in_memory(), params).expect("the storage starts")
        })
        .clone()
}

/// What stands in for the window's buffers: takes all it is told.
struct Shows;

impl GpuPresentation for Shows {
    fn connect(&self, _: Box<dyn Fn(BufferId) + Send + Sync>) -> Result<GpuConnected, String> {
        Ok(GpuConnected {
            generation: 1,
            surfaces: None,
        })
    }

    fn take(&self, _: u64, _: PresentationMsg) -> Result<(), String> {
        Ok(())
    }

    fn hand_over(&self) {}

    fn close(&self) {}
}

/// The browser's own frame, which Viz draws.
const ROOT: FrameSinkId = FrameSinkId {
    client_id: 0,
    sink_id: 1,
};

/// The browser with a tab, and a GPU process with nothing at its end,
/// which the input speaks for.
struct Browser {
    tab: FakeRenderer,
    gpu: GpuHost,
    /// What the browser told Viz, which the GPU process names back.
    told_viz: Receiver<VizMsg>,
    given: Given,
    /// What Viz told the browser, as the UI thread is posted it.
    from_viz: Receiver<(Option<TabId>, ContentsEvent)>,
    /// Whether each copy the browser asked for came with pixels.
    copies: (crossbeam_channel::Sender<bool>, Receiver<bool>),
    outcome: Outcome,
}

impl Browser {
    fn new() -> Self {
        let (viz, told_viz) = unbounded();
        let (posted, from_viz) = unbounded();
        let gpu = GpuHost::launch(
            GpuLauncher::Detached {
                sent: viz.clone(),
                fall_back: None,
                presentation: Some(Arc::new(Shows)),
            },
            VizInit {
                root_frame_sink: ROOT,
                shared_image_limits: Default::default(),
            },
            Arc::new(move |msg| {
                if let Some(event) = browser::viz_host_event(msg) {
                    drop(posted.send(event));
                }
            }),
        )
        .expect("a GPU process with nothing at its end starts");
        let mut tab = FakeRenderer::with_viz(partition(), viz);
        // What the embedder does with a tab it shows: sizes it (its first
        // sink is registered with Viz as it is made).
        let contents = &mut tab.web_contents;
        contents.resize(gfx::Size::new(1000, 1000), 1.0);
        tab.settle();
        let mut browser = Self {
            tab,
            gpu,
            told_viz,
            given: Given::default(),
            from_viz,
            copies: unbounded(),
            outcome: Outcome::default(),
        };
        // It may ask for WebGL for the page there is.
        let page = browser.tab.web_contents.frame_tree();
        browser.given.hear(&page.root_local_token());
        browser.settle();
        browser
    }

    /// The GPU process sends `payload` to `destination`.
    fn deliver(&mut self, destination: u32, payload: &[u8]) {
        match self.gpu.deliver_from_gpu_process(destination, payload) {
            Some(Ok(())) => self.outcome.taken += 1,
            Some(Err(bad)) => self.outcome.refused = Some(bad),
            // The GPU process has gone: no one sent it.
            None => {}
        }
        self.settle();
    }

    /// The GPU process sends `msg`, made, to `destination`.
    fn send<T: Serialize>(&mut self, destination: u32, msg: &T) {
        let mut payload = Vec::new();
        if codec::encode(msg, &mut NoRegions, &mut payload).is_ok() {
            self.deliver(destination, &payload);
        }
    }

    /// Does with what Viz told the browser what the embedder does (as the
    /// UI thread is posted it), and keeps what the browser told Viz.
    fn settle(&mut self) {
        while let Ok((tab, event)) = self.from_viz.try_recv() {
            match (tab, event) {
                // A tab gone, or another's, is no one's to hear of it.
                (Some(tab), event) => {
                    if tab == self.tab.web_contents.tab() {
                        self.tab.take(event);
                    }
                }
                // The window's: for the tab it shows.
                (None, ContentsEvent::HitTestRegions(regions)) => {
                    self.tab.web_contents.set_hit_test_regions(regions);
                }
                (
                    None,
                    ContentsEvent::AsksForWebGl {
                        ask,
                        renderer,
                        local_root,
                    },
                ) => {
                    let FakeRenderer {
                        web_contents,
                        hosts,
                        ..
                    } = &mut self.tab;
                    let site = match local_root {
                        Some(local_root) => hosts
                            .tab_of_local_root(renderer, local_root)
                            .map(|_| web_contents.webgl_site(local_root)),
                        None => hosts.webgl_site_of_shared_workers(renderer),
                    };
                    let now = Instant::now();
                    let site = site.filter(|site| hosts.webgl_blocks().allows(site, now));
                    self.outcome.webgl += usize::from(site.is_some());
                    self.gpu.answer_webgl(ask, site);
                }
                (None, ContentsEvent::Gpu(event)) => match self.took(event) {
                    GpuHostOutcome::Nothing => {}
                    // What the embedder does: tells the new one again what
                    // the tab and its renderers told the one gone.
                    GpuHostOutcome::StartedAgain => {
                        self.outcome.started_again += 1;
                        self.tab.web_contents.gpu_process_started_again();
                        self.tab.hosts.gpu_process_started_again();
                    }
                    // None falls back here: what does is a GPU process's
                    // failing all the same.
                    GpuHostOutcome::FellBack | GpuHostOutcome::Failed(_) => {
                        self.outcome.failed = true;
                    }
                },
                // A renderer's bad message: the tab's, if it is the
                // tab's renderer (the embedder asks each tab it is in).
                (None, event @ ContentsEvent::BadMessage { .. }) => self.tab.take(event),
                (None, _) => {}
            }
        }
        while let Ok(msg) = self.told_viz.try_recv() {
            self.given.hear(&msg);
        }
        while let Ok(copy) = self.copies.1.try_recv() {
            self.outcome.copies += usize::from(copy);
        }
    }

    /// What there is to do after the GPU process said so.
    fn took(&mut self, event: GpuHostEvent) -> GpuHostOutcome {
        let outcome = self.gpu.on_event(event);
        let sites = self.gpu.take_broken_with_webgl();
        let blocks = self.tab.hosts.webgl_blocks();
        blocks.gpu_broke(sites, Instant::now());
        outcome
    }

    /// A click at the point `bytes` say, routed by Viz's hit-test regions.
    fn click(&mut self, bytes: &[u8]) {
        let mut point = [0_u8; 4];
        let n = bytes.len().min(point.len());
        point[..n].copy_from_slice(&bytes[..n]);
        // Within a window of some 1000 pixels a side, and just past it.
        let x = f32::from(u16::from_le_bytes([point[0], point[1]]) % 1100);
        let y = f32::from(u16::from_le_bytes([point[2], point[3]]) % 1100);
        let contents = &mut self.tab.web_contents;
        contents.forward_input_event(InputEvent::mouse_down(
            x,
            y,
            MouseButton::Left,
            Modifiers::NONE,
        ));
        contents.forward_input_event(InputEvent::mouse_up(
            x,
            y,
            MouseButton::Left,
            Modifiers::NONE,
        ));
        self.tab.settle();
    }

    fn end(mut self) -> Outcome {
        self.settle();
        self.outcome.renderer_refused = std::mem::take(&mut self.tab.refused);
        self.gpu.shutdown();
        self.tab.shutdown();
        self.outcome
    }
}

/// One input: steps of an operation, a length (two bytes) and that many
/// bytes, which a message is made from.
pub fn run(data: &[u8]) -> Outcome {
    let mut browser = Browser::new();
    let mut rest = data;
    while let [op, low, high, after @ ..] = rest {
        let len = usize::from(u16::from_le_bytes([*low, *high])).min(after.len());
        let (bytes, after) = after.split_at(len);
        rest = after;
        let context = Context {
            given: &browser.given,
            page: None,
        };
        match op % 16 {
            // What Viz tells the browser, made.
            0..=7 => {
                if let Some(msg) = generate::<VizHostMsg>(bytes, &context) {
                    browser.send(to_browser::HOST, &msg);
                }
            }
            // What Viz tells a sink's client, made.
            8 | 9 => {
                if let Some(msg) = generate::<ToClient>(bytes, &context) {
                    browser.send(to_browser::CLIENT, &msg);
                }
            }
            // Bytes as they come, to the destination the first is: one of
            // the browser's, or one it hasn't.
            10 | 11 => {
                let (destination, payload) = bytes
                    .split_first()
                    .map_or((to_browser::HOST, bytes), |(first, payload)| {
                        (u32::from(*first), payload)
                    });
                browser.deliver(destination, payload);
            }
            // The browser asks Viz for a copy of what it draws next.
            12 => {
                let copied = browser.copies.0.clone();
                browser.gpu.request_copy_of_output(move |copy| {
                    // The harness reads them as long as it asks for them.
                    copied.send(copy.is_some()).expect("the copies are read");
                });
                browser.settle();
            }
            13 => browser.click(bytes),
            // The GPU process goes, as one whose channel is over.
            14 => {
                browser.gpu.deliver_gpu_process_gone();
                browser.settle();
            }
            // The tab's renderer goes: its sinks are no longer its.
            _ => {
                browser.tab.gone();
                browser.settle();
            }
        }
    }
    browser.end()
}

/// An input of the GPU process's messages `msgs`, made as they are.
fn sends(msgs: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut input = Vec::new();
    for (destination, payload) in msgs {
        let destination = u8::try_from(*destination).unwrap();
        input.push(10);
        input.extend_from_slice(&u16::try_from(payload.len() + 1).unwrap().to_le_bytes());
        input.push(destination);
        input.extend_from_slice(payload);
    }
    input
}

fn encoded<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut payload = Vec::new();
    codec::encode(msg, &mut NoRegions, &mut payload).expect("the message serializes");
    payload
}

#[test]
fn an_inputs_steps_are_taken() {
    // Nothing sent: nothing taken, and Viz hasn't failed.
    assert_eq!(run(&[]), Outcome::default());
    // Viz's info, taken; then a copy asked for and answered with pixels
    // as many as its size says (the first copy asked for is number 1).
    let info = VizHostMsg::GpuInfo(protocol::viz::GpuInfo::default());
    let copy = VizHostMsg::CopyOutputResult(
        protocol::viz::CopyOutputRequestId(1),
        protocol::viz::CopyOutputResult::new(gfx::Size::new(1, 1), vec![0; 4]),
    );
    let mut input = sends(&[(to_browser::HOST, encoded(&info))]);
    input.extend_from_slice(&[12, 0, 0]);
    input.extend(sends(&[(to_browser::HOST, encoded(&copy))]));
    assert_eq!(
        run(&input),
        Outcome {
            taken: 2,
            copies: 1,
            ..Outcome::default()
        }
    );
    // Where it draws the window, any number: the window's to show (a
    // number that names no context shows nothing).
    let layer = VizHostMsg::CaLayerParams(protocol::viz::CaContextId(u32::MAX));
    assert_eq!(
        run(&sends(&[(to_browser::HOST, encoded(&layer))])),
        Outcome {
            taken: 1,
            ..Outcome::default()
        }
    );
    // Whether it wants the display's ticks, as often as it says it: the
    // display's to start or stop (none here, which ticks it).
    let ticks =
        [true, true, false].map(|on| (to_browser::HOST, encoded(&VizHostMsg::NeedsVSync(on))));
    assert_eq!(
        run(&sends(&ticks)),
        Outcome {
            taken: 3,
            ..Outcome::default()
        }
    );
    // And whether its GPU decodes videos, which is only kept.
    let decodes =
        [true, false, false].map(|on| (to_browser::HOST, encoded(&VizHostMsg::DecodesVideos(on))));
    assert_eq!(
        run(&sends(&decodes)),
        Outcome {
            taken: 3,
            ..Outcome::default()
        }
    );
    let opens =
        [true, false, false].map(|on| (to_browser::HOST, encoded(&VizHostMsg::OpensWebGl(on))));
    assert_eq!(
        run(&sends(&opens)),
        Outcome {
            taken: 3,
            ..Outcome::default()
        }
    );
    // Bytes that are no message: refused, which ends the GPU process, and
    // Viz with it; what it sends after is no one's.
    let outcome = run(&sends(&[
        (to_browser::HOST, vec![0xff; 3]),
        (to_browser::HOST, encoded(&info)),
    ]));
    assert!(
        outcome.refused.is_some() && outcome.failed && outcome.taken == 0,
        "{outcome:?}"
    );
    // A message for a destination the browser hasn't.
    assert_eq!(
        run(&sends(&[(2, encoded(&info))])),
        Outcome {
            refused: Some(BadMessage::Rejected),
            failed: true,
            ..Outcome::default()
        }
    );
    // Viz's failure, as it says it: the GPU process is ended, and what it
    // sends after is no one's.
    let failed = VizHostMsg::GpuFailed(protocol::viz::gpu_text("lost"));
    assert_eq!(
        run(&sends(&[
            (to_browser::HOST, encoded(&failed)),
            (to_browser::HOST, encoded(&info)),
        ])),
        Outcome {
            taken: 1,
            failed: true,
            ..Outcome::default()
        }
    );
    // What it tells a sink's client is taken, though the sink has none
    // here.
    let told = ToClient {
        frame_sink_id: ROOT,
        msg: protocol::viz::CompositorFrameSinkClientMsg::ContextLost,
    };
    assert_eq!(
        run(&sends(&[(to_browser::CLIENT, encoded(&told))])),
        Outcome {
            taken: 1,
            ..Outcome::default()
        }
    );
    // The GPU process gone: Viz has failed.
    assert_eq!(
        run(&[14, 0, 0]),
        Outcome {
            failed: true,
            ..Outcome::default()
        }
    );
    // A click with no regions, and the renderer gone: nothing of Viz's.
    assert_eq!(run(&[13, 4, 0, 10, 0, 10, 0, 15, 0, 0]), Outcome::default());
}

#[test]
fn made_messages_name_the_tabs_renderer() {
    // Viz's bad message of a renderer process, made from what the browser
    // told Viz: the tab's renderer's, most of the time, which is ended
    // for it.
    let variant = crate::message_generator::variants::<VizHostMsg>()
        .iter()
        .position(|variant| *variant == "BadMessage")
        .expect("a variant");
    let mut ended = 0;
    for seed in 0..100 {
        let mut input = vec![0, 16, 0];
        input.extend(crate::message_generator::bytes(seed, 16));
        input[3] = u8::try_from(variant).expect("fewer than 256 variants");
        if let [_] = run(&input).renderer_refused.as_slice() {
            ended += 1;
        }
    }
    // The process's number is the browser's three times in four: 75 of
    // these 100.
    assert!(ended >= 50, "{ended}");
}

#[test]
fn regressions_run() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/gpu_message");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "bin") {
            run(&std::fs::read(&path).unwrap());
        }
    }
}

/// There is WebGL for a page that there is, of the renderer that has it, till the GPU broke
/// under it twice: whatever the GPU process says of it.
#[test]
fn there_is_webgl_for_a_page_till_the_gpu_breaks() {
    let mut browser = Browser::new();
    let contents = &browser.tab.web_contents;
    let its = contents.renderer_id().child_process_id();
    let page = contents.frame_tree().root_local_token();
    let ask = |browser: &mut Browser, process, local_root| {
        let before = browser.outcome.webgl;
        let asks = VizHostMsg::AsksForWebGl {
            ask: WebGlAsk(1),
            process,
            local_root,
        };
        browser.send(to_browser::HOST, &asks);
        browser.outcome.webgl > before
    };
    let others = ChildProcessId(its.0 + 1);
    let none = LocalFrameToken([0; 16]);
    for (process, local_root) in [(its, None), (its, Some(none)), (others, Some(page))] {
        assert!(!ask(&mut browser, process, local_root));
    }
    for _ in 0..2 {
        assert!(ask(&mut browser, its, Some(page)));
        let broke = VizHostMsg::WebGlBroke(WebGlAsk(1));
        browser.send(to_browser::HOST, &broke);
        browser.send(to_browser::HOST, &VizHostMsg::WebGlGone(WebGlAsk(1)));
        // Not known any more.
        browser.send(to_browser::HOST, &broke);
    }
    assert!(!ask(&mut browser, its, Some(page)));
    let outcome = browser.end();
    assert_eq!(
        (outcome.taken, outcome.webgl, outcome.failed),
        (12, 2, false)
    );
}

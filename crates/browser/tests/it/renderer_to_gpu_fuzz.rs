//! A renderer process taken over, against the GPU process's side of its
//! channel there: the checks the fourth fuzzer runs
//! (`fuzz/fuzz_targets/renderer_to_gpu.rs`), which are these, so what it
//! finds is replayed here (`fuzz/regressions/renderer_to_gpu/`).
//!
//! The GPU process's IO thread is its own (`viz::serve_gpu_channel`), on a
//! platform within this process (`ipc::local`); the harness is what is
//! around it: the browser at the other end of its channel, two renderer
//! processes at the other ends of theirs, and Viz, which checks what the
//! IO thread posts it by what the browser let each process do
//! (`viz::SinkGrants`), as Viz's thread does, and draws nothing (what Viz
//! does with what it takes isn't what is fuzzed here). There is no GPU
//! either, so a decoder is lost as it is made (what one does with its packets
//! isn't fuzzed here), and so is a WebGL context (what one does with its commands
//! has a test of `viz`'s, `webgl::any_commands`). The first renderer is the one
//! taken over; the second only has sinks, which the first names.
//!
//! An input is steps, each settled before the next (what it sent has
//! reached Viz): the browser grants the first renderer something (made as
//! a grant's type says, naming what the browser gave either renderer most
//! of the time), tells it of a sink of its own before it grants Viz the
//! sink (as the browser does: the renderer is told first), grants that
//! sink, gives the second a sink, or lets go of the first; the first sends
//! its sinks what it likes (made as its type says, naming what it was told
//! most of the time), or its videos' decoders, its WebGL contexts, an
//! acknowledgement, or bytes as they come, to whichever destination.
//!
//! What it looks for: a panic, which would end the GPU process and every
//! tab's drawing with it; a message of the first renderer's that Viz takes
//! as a sink's it was never given, or a report that names any process but
//! the first; a message for a sink it was told of, sent before the
//! grant reached Viz (not waiting for the GPU process to say it has it),
//! that isn't reported; and a decoder or a context that it isn't told is lost.

use std::collections::{HashSet, VecDeque};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, Link, LoopHandle, Received};
use ipc::local::{self, Local};
use protocol::frame_sink_channel::{self, to_renderer};
use protocol::gpu_channel::{self, RendererChannel, ToGpu, to_browser, to_gpu};
use protocol::gpu_raster::{GpuRasterMsg, ToGpuRaster};
use protocol::video_decoder::{
    DecodedBy::Hardware, FromVideoDecoder, PictureSamples, ToVideoDecoder, VideoDecoderClientMsg,
    VideoDecoderConfig, VideoDecoderMsg,
};
use protocol::viz::{
    ChildProcessId, DecodedPictureId, FrameSinkBadMessage, FrameSinkId, SinkGrant, ToSink,
    VizHostMsg, VizMsg,
};
use protocol::webgl::{FromWebGl, ToWebGl, WebGlClientMsg, WebGlMsg};
use serde::Serialize;
use serde::ser::SerializeTuple;
use viz::{Checked, SinkGrants};

use crate::fake_renderer::Given;
use crate::message_generator::{Context, generate};

/// The renderer process taken over.
const TAKEN_OVER: ChildProcessId = ChildProcessId(2);

/// The other, which sends nothing.
const OTHER: ChildProcessId = ChildProcessId(3);

/// Longer than the GPU process's IO thread takes to read a message on a
/// machine as busy as it gets: past it, what it was to do it didn't do.
const WAIT: Duration = Duration::from_secs(30);

/// What an input came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// How many of the first renderer's messages Viz took, as its sinks'.
    pub taken: usize,
    /// How many of its messages of tiles for the GPU to draw Viz took.
    pub tiles_taken: usize,
    /// What the first renderer was reported for, in order: by the GPU
    /// process's IO thread, which ends its channel, or by Viz.
    pub refused: Vec<FrameSinkBadMessage>,
    /// How many grants the first renderer heard Viz had.
    pub granted: u64,
    /// How many decoders it heard it had lost.
    pub lost_decoders: usize,
    /// How many WebGL contexts it heard it had lost.
    pub lost_contexts: usize,
    /// How many times it was told that a picture isn't there to read.
    pub not_read: usize,
}

/// `bytes` as they are, with nothing around them: a tuple of bytes is
/// each of them, as the channel's codec writes it.
struct Raw<'a>(&'a [u8]);

impl Serialize for Raw<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(self.0.len())?;
        for byte in self.0 {
            tuple.serialize_element(byte)?;
        }
        tuple.end()
    }
}

/// The browser's end of the GPU process's channel: what the GPU process
/// tells the browser goes to the harness. One it can't read is the GPU
/// process's mistake, not the renderer's: the run fails.
struct Browser(Sender<VizHostMsg>);

impl Handler<Local> for Browser {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        match message.destination() {
            to_browser::HOST => {
                let told = message.decode::<VizHostMsg>()?;
                self.0.send(told).expect("the harness hears it");
            }
            // A sink's client the browser kept: none here.
            to_browser::CLIENT => {}
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        assert!(
            !matches!(gone, Gone::BadMessage(_)),
            "the GPU process sent the browser what it doesn't take"
        );
    }
}

/// A renderer's end of its channel to the GPU process: it reads what it
/// is told, and the counts of the grants Viz has go to the harness, and what
/// its decoders and its WebGL contexts say.
struct Renderer {
    granted: Sender<u64>,
    decoders: Sender<FromVideoDecoder>,
    contexts: Sender<FromWebGl>,
    samples: Sender<PictureSamples>,
}

/// Where what a [`Renderer`] is told comes.
struct RendererHeard {
    granted: Receiver<u64>,
    decoders: Receiver<FromVideoDecoder>,
    contexts: Receiver<FromWebGl>,
    samples: Receiver<PictureSamples>,
}

impl Handler<Local> for Renderer {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        match message.destination() {
            to_renderer::GRANTED => {
                let granted = message.decode::<u64>()?;
                self.granted.send(granted).expect("the harness hears it");
            }
            to_renderer::VIDEO_DECODER => {
                let told = message.decode::<FromVideoDecoder>()?;
                self.decoders.send(told).expect("the harness hears it");
            }
            to_renderer::WEBGL => {
                let told = message.decode::<FromWebGl>()?;
                self.contexts.send(told).expect("the harness hears it");
            }
            to_renderer::PICTURE_SAMPLES => {
                let samples = message.decode::<PictureSamples>()?;
                self.samples.send(samples).expect("the harness hears it");
            }
            _ => {}
        }
        Ok(())
    }

    fn gone(&mut self, _: Gone) {}
}

/// Asked for no decoder: there is no GPU.
struct NoDriver;

impl viz::PictureDecoderFactory for NoDriver {
    fn create(
        &self,
        _: viz::DecodingDevice,
        _: &VideoDecoderConfig,
    ) -> Result<Box<dyn viz::PictureDecoder>, viz::CantDecode> {
        panic!("a decoder on no GPU")
    }
}

/// The GPU process's IO thread, and what is around it.
struct Gpu {
    io: LoopHandle<Local>,
    io_thread: Option<JoinHandle<()>>,
    /// The browser's end of the GPU process's channel.
    browser: Link<Local>,
    /// What the GPU process tells the browser.
    told_browser: Receiver<VizHostMsg>,
    /// Viz's queue, and what Viz checks what comes by.
    viz: Receiver<VizMsg>,
    grants: SinkGrants,
    /// The first renderer's end of its channel; none once the GPU process
    /// ended it.
    taken_over: Option<Link<Local>>,
    /// What it heard.
    heard: RendererHeard,
    /// The other's end, which sends nothing, and what it heard.
    _other: (Link<Local>, RendererHeard),
    /// What the browser gave the renderers, which the first names.
    given: Given,
    /// The sinks the browser told the first of and hasn't granted Viz yet,
    /// first told first.
    told: VecDeque<FrameSinkId>,
    /// The sinks the first was ever granted, and those of them retired
    /// (what it sends for one Viz drops, not reports, till it says it
    /// heard).
    owned_ever: HashSet<FrameSinkId>,
    retired_ever: HashSet<FrameSinkId>,
    /// The number of the next sink the browser makes, for either.
    next_sink: u32,
    /// How many numbered grants of the first's the browser sent before it
    /// let go of it.
    numbered: u64,
    /// The browser let go of the first: it grants it nothing more.
    let_go: bool,
    outcome: Outcome,
}

impl Gpu {
    fn new() -> Self {
        let (io, handle) = IoLoop::<Local>::new().expect("an IO loop");
        let io_thread = std::thread::spawn(move || io.run());
        let (browser_end, gpu_end) = local::pair(None);
        let (browser, browser_endpoint) =
            endpoint::endpoint(browser_end, gpu_channel::config(true));
        let (gpu, gpu_endpoint) = endpoint::endpoint(gpu_end, gpu_channel::config(false));
        let (to_viz, viz) = unbounded();
        let images = viz::GpuSharedImages::new();
        let decoders = viz::VideoDecoders::new(images, Hardware, Box::new(NoDriver), |_| {
            panic!("something is decoded on no GPU")
        });
        let beside = viz::BesideViz {
            video_decoders: viz::AllVideoDecoders {
                hardware: Some(decoders),
                software: None,
            },
            ..viz::BesideViz::default()
        };
        viz::serve_gpu_channel(&handle, gpu_endpoint, gpu, to_viz, beside).open();
        let (told, told_browser) = unbounded();
        handle.serve(browser_endpoint, Browser(told));
        let connect = |process| {
            let renderer = local::Child::new(&handle, None);
            let ends = renderer
                .host()
                .direct_channel(&browser, frame_sink_channel::REGIONS)
                .expect("the browser makes the channel");
            browser
                .send(
                    to_gpu::RENDERER,
                    &RendererChannel {
                        process,
                        end: ends.reader,
                    },
                )
                .expect("the GPU process's channel takes it");
            let (link, endpoint) = renderer
                .given(ends.writer)
                .and_then(|end| end.into_endpoint(frame_sink_channel::config(false)))
                .expect("the renderer is given its end");
            let (granted, heard_granted) = unbounded();
            let (decoders, heard_decoders) = unbounded();
            let (contexts, heard_contexts) = unbounded();
            let (samples, heard_samples) = unbounded();
            let renderer = Renderer {
                granted,
                decoders,
                contexts,
                samples,
            };
            handle.serve(endpoint, renderer);
            let heard = RendererHeard {
                granted: heard_granted,
                decoders: heard_decoders,
                contexts: heard_contexts,
                samples: heard_samples,
            };
            (link, heard)
        };
        let (taken_over, heard) = connect(TAKEN_OVER);
        let other = connect(OTHER);
        Self {
            io: handle,
            io_thread: Some(io_thread),
            browser,
            told_browser,
            viz,
            grants: SinkGrants::default(),
            taken_over: Some(taken_over),
            heard,
            _other: other,
            given: Given::default(),
            told: VecDeque::new(),
            owned_ever: HashSet::new(),
            retired_ever: HashSet::new(),
            next_sink: 1,
            numbered: 0,
            let_go: false,
            outcome: Outcome::default(),
        }
    }

    /// The next message the IO thread posted Viz, but for who hears whether the
    /// GPU draws tiles, which comes as a channel does and as it goes.
    fn next_for_viz(&self) -> VizMsg {
        loop {
            let msg = self.viz.recv_timeout(WAIT);
            match msg.expect("the GPU process's IO thread posts Viz what it read") {
                VizMsg::GpuRasterClient(..) => {}
                msg => return msg,
            }
        }
    }

    /// Viz takes `msg`, checked as its thread checks it.
    fn viz_takes(&mut self, msg: VizMsg) {
        match self.grants.check(msg) {
            Checked::Take(VizMsg::FrameSink(sink, msg)) => {
                assert!(
                    self.owned_ever.contains(&sink),
                    "Viz took a message for a sink the renderer was never given: {sink:?} {msg:?}"
                );
                self.outcome.taken += 1;
            }
            Checked::Take(VizMsg::GpuRasterFrom(process, msg)) => {
                assert_eq!(process, TAKEN_OVER, "another's: {msg:?}");
                assert_eq!(msg.check(), Ok(()), "Viz took {msg:?}");
                if let GpuRasterMsg::Draw(batch) = &msg.msg {
                    assert!(
                        self.owned_ever.contains(&batch.sink),
                        "Viz took tiles for a sink the renderer was never given: {batch:?}"
                    );
                    self.outcome.tiles_taken += 1;
                }
                if let GpuRasterMsg::Read(read) = &msg.msg {
                    assert!(
                        self.owned_ever.contains(&read.sink),
                        "Viz reads a canvas of a sink the renderer was never given: {read:?}"
                    );
                }
            }
            Checked::Take(msg) => panic!("Viz took what no renderer's message is: {msg:?}"),
            Checked::Drop => {}
            Checked::Refuse(told) => self.reported(told),
        }
    }

    /// The browser is told `told` of a renderer: the first's bad message.
    fn reported(&mut self, told: VizHostMsg) {
        match told {
            VizHostMsg::BadMessage(process, bad) => {
                assert_eq!(process, TAKEN_OVER, "another process reported for {bad:?}");
                self.outcome.refused.push(bad);
            }
            told => panic!("not a renderer's bad message: {told:?}"),
        }
    }

    /// The browser grants `process` `grant`, and Viz has it.
    fn grant(&mut self, process: ChildProcessId, grant: SinkGrant) {
        self.browser
            .send(to_gpu::VIZ, &ToGpu::Grant(process, grant))
            .expect("the GPU process's channel takes it");
        match self.next_for_viz() {
            VizMsg::Grant(p, g) if p == process && g == grant => {
                self.viz_takes(VizMsg::Grant(p, g));
            }
            msg => panic!("Viz was posted {msg:?}, not the grant"),
        }
        if process == TAKEN_OVER {
            match grant {
                SinkGrant::Own(sink) => {
                    self.owned_ever.insert(sink);
                }
                SinkGrant::Retire { sink, .. } => {
                    self.retired_ever.insert(sink);
                }
                SinkGrant::HostGone => self.let_go = true,
                _ => {}
            }
            if grant.is_numbered() {
                // One a step: never near the end of a `u64`.
                self.numbered = self.numbered.saturating_add(1);
            }
        }
        self.given.hear(&grant);
    }

    /// A sink the browser makes for `process`.
    fn new_sink(&mut self, process: ChildProcessId) -> FrameSinkId {
        let sink = FrameSinkId {
            client_id: u32::try_from(process.0).expect("a small number"),
            sink_id: self.next_sink,
        };
        // One a step: never near the end of a `u32`.
        self.next_sink = self.next_sink.saturating_add(1);
        sink
    }

    /// The first renderer sends `msg` to `destination` on its channel, and
    /// what came of it is settled: Viz was posted it, or the GPU process
    /// ended the channel for it and told the browser why. Nothing is sent
    /// (false) once the channel is over, or if its own end refuses it (too
    /// long).
    fn send<T: Serialize + ?Sized>(&mut self, destination: u32, msg: &T) -> bool {
        let Some(link) = &self.taken_over else {
            return false;
        };
        if link.send(destination, msg).is_err() {
            return false;
        }
        // Viz is posted nothing of a decoder's or a WebGL context's: what comes
        // after it is, of nothing that was ever retired, unless the channel ended
        // before.
        if matches!(
            destination,
            frame_sink_channel::to_gpu::VIDEO_DECODER | frame_sink_channel::to_gpu::WEBGL
        ) {
            let _ = link.send(frame_sink_channel::to_gpu::ACK_RETIRED, &0_u64);
        }
        match self.next_for_viz() {
            VizMsg::Grant(process, SinkGrant::ChannelGone) => {
                assert_eq!(process, TAKEN_OVER, "another's channel ended");
                self.viz_takes(VizMsg::Grant(process, SinkGrant::ChannelGone));
                // It reads what it is told, and doesn't end its channel:
                // ended for what it sent, which the browser is told.
                let told = self
                    .told_browser
                    .recv_timeout(WAIT)
                    .expect("the GPU process tells the browser why it ended the channel");
                self.reported(told);
                self.taken_over = None;
            }
            msg @ (VizMsg::FrameSinkFrom(process, ..)
            | VizMsg::RetiredAckFrom(process, _)
            | VizMsg::GpuRasterFrom(process, _)) => {
                assert_eq!(process, TAKEN_OVER, "posted Viz as another's: {msg:?}");
                self.viz_takes(msg);
            }
            msg => panic!("Viz was posted {msg:?} for the renderer's message"),
        }
        true
    }

    /// The first has a decoder of its do `msg`: one that it makes is lost at
    /// once, a picture that it asks for isn't there, and of any other nothing is
    /// said.
    fn send_decoder(&mut self, msg: &ToVideoDecoder) {
        let sent = self.send(frame_sink_channel::to_gpu::VIDEO_DECODER, msg);
        assert!(
            !sent || self.taken_over.is_some(),
            "a decoder that is lost can't have too much to do: {msg:?}"
        );
        if sent && matches!(msg.msg, VideoDecoderMsg::Create(_)) {
            // It may be told of others first, which bytes as they come made.
            loop {
                let told = self.heard.decoders.recv_timeout(WAIT);
                let FromVideoDecoder { decoder, msg: told } =
                    told.expect("the renderer is told of its decoder");
                assert_eq!(told, VideoDecoderClientMsg::Lost);
                self.outcome.lost_decoders += 1;
                if decoder == msg.decoder {
                    break;
                }
            }
        }
        if let VideoDecoderMsg::Read { picture } = msg.msg
            && sent
        {
            let read = DecodedPictureId {
                decoder: msg.decoder,
                number: picture,
            };
            loop {
                let answer = self.heard.samples.recv_timeout(WAIT);
                let PictureSamples { picture, samples } =
                    answer.expect("the renderer is told of the picture");
                assert_eq!(samples, None);
                self.outcome.not_read += 1;
                if picture == read {
                    break;
                }
            }
        }
    }

    /// The first has a WebGL context of its do `msg`: one that it makes is lost at once,
    /// and of any other nothing is said. One that there is already, or isn't, or that has
    /// too much to do, is a bad message.
    fn send_webgl(&mut self, msg: &ToWebGl) {
        let sent = self.send(frame_sink_channel::to_gpu::WEBGL, msg);
        if !sent || !matches!(msg.msg, WebGlMsg::Create { .. }) {
            return;
        }
        if self.taken_over.is_none() {
            assert_eq!(
                self.outcome.refused.last(),
                Some(&FrameSinkBadMessage::WebGl),
                "{msg:?}"
            );
            return;
        }
        // It may be told of others first, which bytes as they come made.
        loop {
            let told = self.heard.contexts.recv_timeout(WAIT);
            let FromWebGl { context, msg: told } =
                told.expect("the renderer is told of its context");
            assert_eq!(told, WebGlClientMsg::Lost);
            self.outcome.lost_contexts += 1;
            if context == msg.context {
                break;
            }
        }
    }

    /// The end of an input: the first heard each grant Viz had, in order,
    /// as long as its channel was there.
    fn end(mut self) -> Outcome {
        let mut heard = Vec::new();
        if self.taken_over.is_some() {
            while u64::try_from(heard.len()).expect("a small number") < self.numbered {
                heard.push(
                    self.heard
                        .granted
                        .recv_timeout(WAIT)
                        .expect("the renderer is told each grant Viz has"),
                );
            }
        }
        heard.extend(self.heard.granted.try_iter());
        let counted: Vec<u64> = (1..=self.numbered).take(heard.len()).collect();
        assert_eq!(heard, counted, "the counts of the grants Viz has");
        self.outcome.granted = u64::try_from(heard.len()).expect("a small number");
        // Nothing more is read: what the GPU process was told is over.
        self.browser.close();
        self.io.stop();
        if let Some(io_thread) = self.io_thread.take() {
            io_thread
                .join()
                .expect("the GPU process's IO thread didn't panic");
        }
        assert!(
            self.told_browser.try_recv().is_err(),
            "the browser was told what the harness didn't hear"
        );
        self.outcome
    }
}

/// One input: steps of an operation, a length (two bytes) and that many
/// bytes, which a message is made from.
pub fn run(data: &[u8]) -> Outcome {
    let mut gpu = Gpu::new();
    let mut rest = data;
    while let [op, low, high, after @ ..] = rest {
        let len = usize::from(u16::from_le_bytes([*low, *high])).min(after.len());
        let (bytes, after) = after.split_at(len);
        rest = after;
        match op % 13 {
            // A grant, made: of the first's sinks, or naming what either
            // was given, as the browser grants a renderer (never another's
            // sink to own or embed into, never the ends of its grants,
            // which come of the process ending).
            0 | 1 => {
                let context = Context {
                    given: &gpu.given,
                    page: None,
                };
                let other = u32::try_from(OTHER.0).expect("a small number");
                let made = generate::<SinkGrant>(bytes, &context).filter(|grant| match grant {
                    SinkGrant::Own(sink) | SinkGrant::Retire { sink, .. } => {
                        sink.client_id != other
                    }
                    SinkGrant::Embed { parent, .. }
                    | SinkGrant::RevokeEmbed { parent, .. }
                    | SinkGrant::RevokeAllEmbeds { parent, .. }
                    | SinkGrant::Restored { parent, .. } => parent.client_id != other,
                    SinkGrant::HostGone | SinkGrant::ChannelGone => false,
                });
                if let Some(grant) = made
                    && !gpu.let_go
                {
                    gpu.grant(TAKEN_OVER, grant);
                }
            }
            // The browser tells the first of a sink of its own, which it
            // grants Viz after.
            2 => {
                let sink = gpu.new_sink(TAKEN_OVER);
                gpu.given.hear(&sink);
                gpu.told.push_back(sink);
            }
            // Viz is granted the sink the first was told of first.
            3 => {
                if !gpu.let_go
                    && let Some(sink) = gpu.told.pop_front()
                {
                    gpu.grant(TAKEN_OVER, SinkGrant::Own(sink));
                }
            }
            // The other is given a sink.
            4 => {
                let sink = gpu.new_sink(OTHER);
                gpu.grant(OTHER, SinkGrant::Own(sink));
            }
            // The first sends a sink what it likes, made: one it wasn't
            // given yet (it didn't wait for Viz to have it) is reported.
            5 | 6 => {
                let context = Context {
                    given: &gpu.given,
                    page: None,
                };
                if let Some(to_sink) = generate::<ToSink>(bytes, &context) {
                    let sink = to_sink.frame_sink_id;
                    let not_given =
                        !gpu.owned_ever.contains(&sink) && !gpu.retired_ever.contains(&sink);
                    let sent = gpu.send(frame_sink_channel::to_gpu::FRAME_SINK, &to_sink);
                    assert!(
                        !(sent && not_given) || !gpu.outcome.refused.is_empty(),
                        "a message for {sink:?}, which it wasn't given, not reported"
                    );
                }
            }
            // Its acknowledgement of the local roots it shut down, made.
            7 => {
                let context = Context {
                    given: &gpu.given,
                    page: None,
                };
                if let Some(epoch) = generate::<u64>(bytes, &context) {
                    gpu.send(frame_sink_channel::to_gpu::ACK_RETIRED, &epoch);
                }
            }
            // Bytes as they come, to the destination the first is: one of
            // the GPU process's, or one it hasn't.
            8 => {
                let (destination, payload) = bytes.split_first().map_or(
                    (frame_sink_channel::to_gpu::FRAME_SINK, bytes),
                    |(first, payload)| (u32::from(*first), payload),
                );
                gpu.send(destination, &Raw(payload));
            }
            // The browser lets go of the first.
            9 => {
                if !gpu.let_go {
                    gpu.grant(TAKEN_OVER, SinkGrant::HostGone);
                }
            }
            // The first has one of its decoders do what it likes, made.
            10 => {
                let context = Context {
                    given: &gpu.given,
                    page: None,
                };
                if let Some(msg) = generate::<ToVideoDecoder>(bytes, &context) {
                    gpu.send_decoder(&msg);
                }
            }
            // The first has one of its WebGL contexts do what it likes, made.
            11 => {
                let context = Context {
                    given: &gpu.given,
                    page: None,
                };
                if let Some(msg) = generate::<ToWebGl>(bytes, &context) {
                    gpu.send_webgl(&msg);
                }
            }
            // The first has the GPU draw what it likes, made: what can't be is
            // reported.
            _ => {
                let context = Context {
                    given: &gpu.given,
                    page: None,
                };
                if let Some(msg) = generate::<ToGpuRaster>(bytes, &context) {
                    let wrong = msg.check().is_err();
                    let sent = gpu.send(frame_sink_channel::to_gpu::GPU_RASTER, &msg);
                    if sent && wrong {
                        let why = gpu.outcome.refused.last();
                        assert_eq!(why, Some(&FrameSinkBadMessage::GpuRaster), "{msg:?}");
                    }
                }
            }
        }
    }
    gpu.end()
}

/// An operation's step: `op`, and `payload`'s length and bytes.
fn step(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut step = vec![op];
    step.extend_from_slice(
        &u16::try_from(payload.len())
            .expect("a short payload")
            .to_le_bytes(),
    );
    step.extend_from_slice(payload);
    step
}

/// The bytes the channel's codec writes `msg` as.
fn encoded<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut payload = Vec::new();
    ipc::codec::encode(msg, &mut ipc::codec::NoRegions, &mut payload).expect("it serializes");
    payload
}

#[test]
fn an_inputs_steps_are_taken() {
    // Nothing sent: nothing taken, nothing reported.
    assert_eq!(run(&[]), Outcome::default());
    // A sink told and granted, and a message for it, which Viz takes; the
    // renderer heard Viz has the one grant.
    let sink = FrameSinkId {
        client_id: 2,
        sink_id: 1,
    };
    let begin_frame = ToSink {
        frame_sink_id: sink,
        msg: protocol::viz::CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
    };
    let mut input = step(2, &[]);
    input.extend(step(3, &[]));
    input.extend(step(8, &[&[0][..], &encoded(&begin_frame)].concat()));
    assert_eq!(
        run(&input),
        Outcome {
            taken: 1,
            granted: 1,
            ..Outcome::default()
        }
    );
    // Sent once it was told, not once Viz has it: reported, and nothing
    // more of it is taken.
    let mut input = step(2, &[]);
    input.extend(step(8, &[&[0][..], &encoded(&begin_frame)].concat()));
    input.extend(step(3, &[]));
    input.extend(step(8, &[&[0][..], &encoded(&begin_frame)].concat()));
    assert_eq!(
        run(&input),
        Outcome {
            refused: vec![FrameSinkBadMessage::UnknownFrameSink],
            granted: 1,
            ..Outcome::default()
        }
    );
    // The other's sink, named: the first's bad message, not the other's.
    let others = ToSink {
        frame_sink_id: FrameSinkId {
            client_id: 3,
            sink_id: 1,
        },
        ..begin_frame.clone()
    };
    let mut input = step(4, &[]);
    input.extend(step(8, &[&[0][..], &encoded(&others)].concat()));
    assert_eq!(
        run(&input),
        Outcome {
            refused: vec![FrameSinkBadMessage::UnknownFrameSink],
            ..Outcome::default()
        }
    );
    // Bytes that are no message, and a destination there is none of: the
    // channel's, which ends it; what it sends after goes nowhere.
    for bytes in [vec![0, 0xff, 0xff, 0xff], vec![9, 1]] {
        let mut input = step(8, &bytes);
        input.extend(step(8, &[&[0][..], &encoded(&begin_frame)].concat()));
        assert_eq!(
            run(&input),
            Outcome {
                refused: vec![FrameSinkBadMessage::Channel],
                ..Outcome::default()
            },
            "{bytes:?}"
        );
    }
    // One of a decoder's: refused, not taken for another destination's.
    let input = step(8, &[2, 0xff, 0xff, 0xff]);
    assert_eq!(
        run(&input),
        Outcome {
            refused: vec![FrameSinkBadMessage::Channel],
            ..Outcome::default()
        }
    );
    // An acknowledgement, and the browser letting go: nothing taken.
    let mut input = step(8, &[&[1][..], &encoded(&5_u64)].concat());
    input.extend(step(9, &[]));
    input.extend(step(3, &[]));
    assert_eq!(run(&input), Outcome::default());
}

#[test]
fn made_messages_name_what_the_renderer_was_given() {
    // Messages made for a sink once one is granted: most name it, and Viz
    // takes some (the rest can't be right, or name the other's).
    let mut taken = 0;
    for seed in 0..50 {
        let mut input = step(2, &[]);
        input.extend(step(3, &[]));
        input.extend(step(4, &[]));
        for n in 0..4 {
            input.extend(step(5, &crate::message_generator::bytes(seed * 4 + n, 64)));
        }
        taken += run(&input).taken;
    }
    assert!(taken > 0, "{taken}");
}

#[test]
fn made_messages_have_decoders_made() {
    let [mut lost, mut not_read] = [0; 2];
    for seed in 0..50 {
        let mut input = Vec::new();
        for n in 0..8 {
            input.extend(step(10, &crate::message_generator::bytes(seed * 8 + n, 64)));
        }
        let outcome = run(&input);
        assert!(outcome.refused.is_empty(), "{outcome:?}");
        lost += outcome.lost_decoders;
        not_read += outcome.not_read;
    }
    assert!(lost > 0 && not_read > 0, "{lost}, {not_read}");
}

/// Some are taken, till one is what no renderer sends.
#[test]
fn made_messages_have_webgl_contexts_made() {
    let [mut lost, mut refused] = [0; 2];
    for seed in 0..50 {
        let mut input = Vec::new();
        for n in 0..8 {
            input.extend(step(11, &crate::message_generator::bytes(seed * 8 + n, 64)));
        }
        let outcome = run(&input);
        let not_webgls = |bad: &&FrameSinkBadMessage| **bad != FrameSinkBadMessage::WebGl;
        assert_eq!(outcome.refused.iter().find(not_webgls), None);
        lost += outcome.lost_contexts;
        refused += outcome.refused.len();
    }
    assert!(lost > 0 && refused > 0, "{lost}, {refused}");
}

/// Some are taken, some are what no renderer sends, or for a sink it wasn't given.
#[test]
fn made_messages_have_tiles_drawn() {
    let mut taken = 0;
    let mut refused = HashSet::new();
    // Few of so many parts are all right.
    for seed in 0..10_000 {
        let mut input = step(2, &[]);
        input.extend(step(3, &[]));
        for n in 0..4 {
            input.extend(step(12, &crate::message_generator::bytes(seed * 4 + n, 64)));
        }
        let outcome = run(&input);
        taken += outcome.tiles_taken;
        refused.extend(outcome.refused.iter().map(|bad| format!("{bad:?}")));
    }
    let mut refused: Vec<_> = refused.into_iter().collect();
    refused.sort();
    assert!(taken > 0, "{taken}");
    assert_eq!(refused, ["GpuRaster", "UnknownFrameSink"]);
}

#[test]
fn regressions_run() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/renderer_to_gpu");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "bin") {
            run(&std::fs::read(&path).unwrap());
        }
    }
}

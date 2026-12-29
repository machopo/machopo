//! WebGL's way from a renderer process to the GPU process and back, as both have it: the
//! contexts that a page's thread draws with (`renderer::webgl`), the channel between the
//! two on a platform within this process (`ipc::local`), and what draws there (`viz`),
//! with a GPU or on the CPU.

use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::Size;
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, Link, LoopHandle, Received};
use ipc::local::{self, Local};
use protocol::BoundedBigBuffer;
use protocol::frame_sink_channel::{self, VizChannel};
use protocol::gpu_channel::{self, RendererChannel, WebGlDrivers, to_browser, to_gpu};
use protocol::viz::{ChildProcessId, FrameSinkBadMessage, VizHostMsg};
use protocol::webgl::{
    Answer, BufferId, Command, Data, DrawingBufferAttributes, MAX_BYTES_ON_THE_WAY, MAX_DATA_BYTES,
    ProgramId, Question, ShaderId, ToWebGl, WebGlContextId, WebGlMsg, WebGlVersion, push,
};
use renderer::NewVizChannel;
use renderer::video_decoder::GpuVideoDecoders;
use renderer::webgl::{Loss, News, NoContext, Wanted, WebGlContext, WebGlContexts};
use viz::{GpuSharedImages, WebGl, WgpuRenderer};

/// Longer than anything here takes on a machine as busy as it gets.
const TIMEOUT: Duration = Duration::from_secs(30);

const PROCESS: ChildProcessId = ChildProcessId(7);

const SIZE: Size = Size::new(8, 4);

/// The browser's end of its channel to the GPU process: what is told it of a renderer.
struct Browser(Sender<VizHostMsg>);

impl Handler<Local> for Browser {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        assert_eq!(message.destination(), to_browser::HOST);
        self.0.send(message.decode()?).unwrap();
        Ok(())
    }

    fn gone(&mut self, _: Gone) {}
}

/// The two processes, and the browser that made the channel between them.
struct Processes {
    /// Each has its own IO thread.
    renderer_io: LoopHandle<Local>,
    gpu_io: LoopHandle<Local>,
    browser: Link<Local>,
    told_browser: Receiver<VizHostMsg>,
    viz: VizChannel<Local>,
    contexts: WebGlContexts,
}

impl Processes {
    fn new(webgl: Arc<WebGl>) -> Self {
        let io = || {
            let (io, handle) = IoLoop::<Local>::new().unwrap();
            std::thread::spawn(move || io.run());
            handle
        };
        let (renderer_io, gpu_io) = (io(), io());
        let (browser_end, gpu_end) = local::pair(None);
        let (browser, browser_endpoint) =
            endpoint::endpoint(browser_end, gpu_channel::config(true));
        let (link, gpu_endpoint) = endpoint::endpoint(gpu_end, gpu_channel::config(false));
        // Viz itself hears nothing here.
        let (to_viz, _) = unbounded();
        let beside = viz::BesideViz {
            webgl: Some(webgl),
            ..viz::BesideViz::default()
        };
        viz::serve_gpu_channel(&gpu_io, gpu_endpoint, link, to_viz, beside).open();
        let (told, told_browser) = unbounded();
        renderer_io.serve(browser_endpoint, Browser(told));
        let viz = VizChannel::new();
        let contexts = WebGlContexts::new(viz.clone());
        Self {
            renderer_io,
            gpu_io,
            browser,
            told_browser,
            viz,
            contexts,
        }
    }

    /// Gives each its end of a channel, and tells the renderer whether a driver draws
    /// WebGL there.
    fn connect(&self, webgl: bool) {
        let renderer = local::Child::new(&self.renderer_io, None);
        let ends = renderer
            .host()
            .direct_channel(&self.browser, frame_sink_channel::REGIONS)
            .unwrap();
        let end = RendererChannel {
            process: PROCESS,
            end: ends.reader,
        };
        self.browser.send(to_gpu::RENDERER, &end).unwrap();
        renderer::serve_viz_channel(
            &self.renderer_io,
            NewVizChannel {
                end: renderer.given(ends.writer).unwrap(),
                grants: 0,
                webgl,
            },
            &self.viz,
            &GpuVideoDecoders::new(self.viz.clone()),
            &self.contexts,
            compositor::channel().0,
        )
        .unwrap();
    }
}

impl Drop for Processes {
    fn drop(&mut self) {
        self.renderer_io.stop();
        self.gpu_io.stop();
    }
}

fn run(context: &WebGlContext, commands: &[Command<'_>]) {
    let mut batch = Vec::new();
    for command in commands {
        push(&mut batch, command).unwrap();
    }
    context.run(BoundedBigBuffer::try_new(batch).unwrap());
}

/// What the context says went wrong, if it isn't lost.
fn error(context: &WebGlContext) -> Option<u32> {
    match context.ask(Question::Error)? {
        Answer::Error(error) => Some(error),
        other => panic!("{other:?}"),
    }
}

/// One test, as a process opens ANGLE once.
#[test]
fn what_a_renderer_draws_the_gpu_process_does() {
    let images = GpuSharedImages::new();
    let _renderer = WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
    let webgl = WebGl::new(
        images,
        Arc::default(),
        viz::WatchedThread::default(),
        |_| {},
    );
    webgl.open(WebGlDrivers::Any);
    let processes = Processes::new(webgl);
    let wanted = |version| Wanted {
        version,
        size: SIZE,
        buffer: DrawingBufferAttributes::default(),
        may_take_place: true,
    };
    let (one, two) = (wanted(WebGlVersion::One), wanted(WebGlVersion::Two));
    let (tell, told) = unbounded();
    let news = |context: &'static str| -> News {
        let tell = tell.clone();
        Arc::new(move || tell.send(context).unwrap())
    };
    // Whoever is first waits for the channel.
    let of_first = processes.contexts.of_worker(news("first"));
    let first = std::thread::spawn(move || of_first.create(one));
    processes.connect(true);
    let (context, created) = first
        .join()
        .unwrap()
        .expect("there is a GPU, or a driver's CPU");
    assert!(created.limits.max_texture_size >= 2048, "{created:?}");
    assert!(created.is_antialiased);
    let of_other = processes.contexts.of_main_thread(news("other"));
    let (other, _) = of_other.create(two).unwrap();
    assert_eq!([error(&context), error(&other)], [Some(0); 2]);

    // `GL_VERTEX_SHADER` and `GL_FRAGMENT_SHADER`.
    let (program, vertex, fragment) = (ProgramId(1), ShaderId(1), ShaderId(2));
    let at = "attribute vec2 at; void main() { gl_Position = vec4(at, 0.0, 1.0); }";
    run(&context, &[Command::CreateProgram { program }]);
    for (shader, kind, source) in [(vertex, 0x8B31, at), (fragment, 0x8B30, "void main() {}")] {
        run(
            &context,
            &[
                Command::CreateShader { shader, kind },
                Command::ShaderSource { shader, source },
                Command::CompileShader { shader },
                Command::AttachShader { program, shader },
            ],
        );
        let compiled = context.ask(Question::Compiled(shader));
        assert!(
            matches!(&compiled, Some(Answer::Compiled(it)) if it.is_ok),
            "{compiled:?}"
        );
    }
    run(&context, &[Command::LinkProgram { program }]);
    let linked = match context.ask(Question::Linked(program)) {
        Some(Answer::Linked(linked)) if linked.is_ok => linked,
        other => panic!("{other:?}"),
    };
    assert_eq!(linked.attributes[0].name.as_str(), "at");
    // `GL_INVALID_VALUE`, which is this context's alone.
    run(&context, &[Command::Clear { mask: 1 }]);
    assert_eq!(error(&other), Some(0));
    assert_eq!(error(&context), Some(0x0501));
    // More than there is room for at once.
    let (buffer, target) = (BufferId(1), 0x8892);
    let bound = Command::BindBuffer {
        target,
        buffer: Some(buffer),
    };
    run(&context, &[Command::CreateBuffer { buffer }, bound]);
    let bytes = vec![0; MAX_DATA_BYTES];
    for _ in 0..3 * MAX_BYTES_ON_THE_WAY / bytes.len() {
        let data = Command::BufferDataFrom {
            target,
            data: Data(&bytes),
            usage: 0x88E4,
        };
        run(&context, &[data]);
    }
    assert_eq!(error(&context), Some(0));
    assert_eq!(context.loss(), None);

    // The browser is told of what is no command, and here goes on with the process.
    context.run(BoundedBigBuffer::try_new(vec![0x7F]).unwrap());
    assert_eq!(error(&context), None);
    assert_eq!((context.loss(), other.loss()), (Some(Loss::Gpu), None));
    assert_eq!(told.recv_timeout(TIMEOUT), Ok("first"));
    let browser_told = processes.told_browser.recv_timeout(TIMEOUT);
    let refused = VizHostMsg::BadMessage(PROCESS, FrameSinkBadMessage::WebGl);
    assert_eq!(browser_told.as_ref(), Ok(&refused));
    // The other goes with the channel, which is over for what is no context's.
    let channel = processes.viz.open_channel().unwrap();
    let close = ToWebGl {
        context: WebGlContextId(77),
        msg: WebGlMsg::Close,
    };
    processes.viz.send_webgl(channel, &close).unwrap();
    assert_eq!(error(&other), None);
    assert_eq!(other.loss(), Some(Loss::Gpu));
    assert_eq!(told.recv_timeout(TIMEOUT), Ok("other"));
    let browser_told = processes.told_browser.recv_timeout(TIMEOUT);
    assert_eq!(browser_told, Ok(refused));
    let of_next = processes.contexts.of_main_thread(news("next"));
    let next = || of_next.create(one);
    assert_eq!(next().err(), Some(NoContext::NoGpu));
    // There may be one by the next, if a driver is said to be there.
    processes.connect(false);
    assert_eq!(next().err(), Some(NoContext::NoGpu));
    processes.connect(true);
    let (next, _) = next().unwrap();
    assert_eq!(error(&next), Some(0));
    assert!(told.try_recv().is_err());
}

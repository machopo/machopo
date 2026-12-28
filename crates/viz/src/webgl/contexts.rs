//! A renderer process's WebGL contexts in the GPU process: the IO thread puts what
//! comes for each in line, and never waits, and the thread that draws does one message
//! of a context after another's, so that no page has all of it (Chromium's
//! `gpu::GpuChannel`, whose `CommandBufferStub`s have a sequence of its `Scheduler`'s
//! each).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use protocol::viz::ChildProcessId;
use protocol::webgl::{
    Answer, FromWebGl, MAX_BATCH_BYTES, MAX_BYTES_ON_THE_WAY, MAX_CONTEXTS, ToWebGl,
    WebGlClientMsg, WebGlContextId, WebGlMsg, on_the_way,
};

use super::context::{Context, Over};
use super::{Angle, Place, WebGl};
use crate::video_decoders::PastRoom;

/// How much a context is done with before its client hears that there is room for it: not
/// each time, as that wakes the client's process.
const TELL_AT: usize = MAX_BYTES_ON_THE_WAY / 4;

const _: () = assert!(
    TELL_AT.saturating_add(on_the_way(MAX_BATCH_BYTES)) <= MAX_BYTES_ON_THE_WAY,
    "there is room for any message without what its client has yet to hear of"
);

/// Whose the contexts are.
struct Client {
    process: ChildProcessId,
    tell: Box<dyn Fn(FromWebGl) + Send + Sync>,
    /// Has the browser end it: it sent what no renderer does.
    refuse: Box<dyn Fn() + Send + Sync>,
}

/// The contexts of one renderer process, as the IO thread has them: they are gone once
/// this is dropped.
pub struct ClientWebGl {
    client: Arc<Client>,
    /// None where there is none for any page.
    webgl: Option<Arc<WebGl>>,
    /// Those that it hasn't closed, though some may be lost.
    contexts: HashMap<WebGlContextId, Arc<Sequence>>,
}

impl ClientWebGl {
    /// Of `process`, which `tell` tells what they say. `refuse` is told once what it
    /// sent one of them can't be, as shows only on the thread that draws.
    pub fn new(
        process: ChildProcessId,
        webgl: Option<Arc<WebGl>>,
        tell: impl Fn(FromWebGl) + Send + Sync + 'static,
        refuse: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let client = Client {
            process,
            tell: Box::new(tell),
            refuse: Box::new(refuse),
        };
        Self {
            client: Arc::new(client),
            webgl,
            contexts: HashMap::new(),
        }
    }

    /// Has a context do what the renderer says, in its turn.
    pub fn received(&mut self, msg: ToWebGl) -> Result<(), PastRoom> {
        let ToWebGl { context: id, msg } = msg;
        if matches!(msg, WebGlMsg::Create { .. }) {
            if self.contexts.len() >= MAX_CONTEXTS || self.contexts.contains_key(&id) {
                return Err(PastRoom);
            }
            let sequence = Arc::new(Sequence::new(id, &self.client, self.webgl.as_ref()));
            self.contexts.insert(id, sequence);
        }
        if msg == WebGlMsg::Close {
            self.contexts.remove(&id).ok_or(PastRoom)?.close();
            return Ok(());
        }
        self.contexts.get(&id).ok_or(PastRoom)?.add(msg)
    }
}

impl Drop for ClientWebGl {
    fn drop(&mut self) {
        for sequence in self.contexts.values() {
            sequence.close();
        }
    }
}

/// What one context is to do.
struct Sequence {
    id: WebGlContextId,
    client: Arc<Client>,
    /// None if it can't be drawn: it is lost at once.
    webgl: Option<(Arc<WebGl>, Place)>,
    // Taken by the IO thread and the one that draws for a moment each. Nothing is done
    // or told while it is held.
    line: Mutex<Line>,
}

#[derive(Default)]
struct Line {
    waiting: VecDeque<WebGlMsg>,
    /// What the client sent and the context isn't done with.
    on_the_way: usize,
    /// What the context is done with, and the client has yet to hear.
    taken: usize,
    /// There is a question that isn't answered: it was asked to begin with.
    is_asked: bool,
    /// It has a [`Turn`].
    has_turn: bool,
    /// Its client closed it, or it is lost: it does nothing any more.
    is_over: bool,
}

impl Sequence {
    fn new(id: WebGlContextId, client: &Arc<Client>, webgl: Option<&Arc<WebGl>>) -> Self {
        let place = |webgl: &Arc<WebGl>| Some((Arc::clone(webgl), webgl.line()?.place()?));
        Self {
            id,
            client: Arc::clone(client),
            webgl: webgl.and_then(place),
            line: Mutex::default(),
        }
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `msg` is to be done after those before it, if there is room for it.
    fn add(self: &Arc<Self>, msg: WebGlMsg) -> Result<(), PastRoom> {
        let mut line = self.line();
        match &msg {
            WebGlMsg::Commands(batch) => {
                let sum = line.on_the_way.saturating_add(on_the_way(batch.len()));
                if sum > MAX_BYTES_ON_THE_WAY {
                    return Err(PastRoom);
                }
                line.on_the_way = sum;
            }
            _ if line.is_asked => return Err(PastRoom),
            _ => line.is_asked = true,
        }
        // What was sent before it was heard that it is lost does nothing.
        if !line.is_over {
            line.waiting.push_back(msg);
            self.needs_turn(line);
        }
        Ok(())
    }

    fn close(self: &Arc<Self>) {
        let mut line = self.line();
        line.waiting.clear();
        // What it drew goes with it, on the thread that has it.
        if !std::mem::replace(&mut line.is_over, true) {
            self.needs_turn(line);
        }
    }

    /// Lines up, if it isn't in line already.
    fn needs_turn(self: &Arc<Self>, mut line: MutexGuard<'_, Line>) {
        if std::mem::replace(&mut line.has_turn, true) {
            return;
        }
        drop(line);
        let turn = Turn(Some(Arc::clone(self)));
        // Not sent, it is dropped, and says so itself.
        if let Some((webgl, _)) = &self.webgl
            && let Some(line) = webgl.line()
        {
            line.send(super::Turn::Context(turn));
        }
    }

    fn tell(&self, msg: WebGlClientMsg) {
        (self.client.tell)(FromWebGl {
            context: self.id,
            msg,
        });
    }

    /// It does nothing any more, which its client hears: one that closed it doesn't mind.
    fn lose(&self) {
        let mut line = self.line();
        line.waiting.clear();
        line.is_over = true;
        drop(line);
        self.tell(WebGlClientMsg::Lost);
    }

    /// The context is done with so much of what was on the way.
    fn took(&self, bytes: usize) {
        let mut line = self.line();
        line.on_the_way = line.on_the_way.saturating_sub(bytes);
        line.taken = line.taken.saturating_add(bytes);
        if line.taken < TELL_AT {
            return;
        }
        let taken = std::mem::take(&mut line.taken);
        drop(line);
        // Never more than there is room for.
        let bytes = u32::try_from(taken).unwrap_or(u32::MAX);
        self.tell(WebGlClientMsg::Taken { bytes });
    }

    fn answers(&self, answer: Answer) {
        // Before its client hears, as that may ask again at once.
        self.line().is_asked = false;
        self.tell(WebGlClientMsg::Answer(answer));
    }

    /// Does `msg` with the context that is `angle`'s.
    fn do_next(&self, angle: &mut Angle, place: &Place, msg: &WebGlMsg) -> Result<(), Over> {
        let Angle { display, contexts } = angle;
        let none = || Over::Lost("there is none".into());
        match msg {
            WebGlMsg::Create { version, size } => {
                let (webgl, _) = self.webgl.as_ref().ok_or_else(none)?;
                let images = Arc::clone(&webgl.images);
                let (context, limits) = Context::new(display, images, *version, *size)?;
                contexts.insert(place.number, context);
                self.answers(Answer::Created(limits));
            }
            WebGlMsg::Commands(batch) => {
                let context = contexts.get_mut(&place.number).ok_or_else(none)?;
                context.run(display, batch)?;
                self.took(on_the_way(batch.len()));
            }
            WebGlMsg::Ask(question) => {
                let context = contexts.get_mut(&place.number).ok_or_else(none)?;
                self.answers(context.answer(display, *question)?);
            }
            // Never in line.
            WebGlMsg::Close => {}
        }
        Ok(())
    }
}

/// That a context is in line for the thread that draws. If nobody is left there to do
/// what it is to, this is dropped instead, and the context is lost.
pub(super) struct Turn(Option<Arc<Sequence>>);

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(sequence) = self.0.take() {
            sequence.lose();
        }
    }
}

impl Turn {
    /// Has the context do one message. It lines up again if there is another.
    pub(super) fn take(mut self, angle: &mut Angle) -> Option<Self> {
        let sequence = self.0.take()?;
        let (_, place) = sequence.webgl.as_ref()?;
        let next = sequence.line().waiting.pop_front();
        if let Some(msg) = next
            && let Err(over) = sequence.do_next(angle, place, &msg)
        {
            let Client {
                process, refuse, ..
            } = &*sequence.client;
            tracing::info!(?process, context = ?sequence.id, ?over, "viz: a WebGL context is lost");
            sequence.lose();
            if over == Over::Refused {
                refuse();
            }
        }
        let mut line = sequence.line();
        if line.is_over {
            drop(line);
            angle.contexts.remove(&place.number);
            return None;
        }
        line.has_turn = !line.waiting.is_empty();
        line.has_turn.then(|| {
            drop(line);
            Self(Some(Arc::clone(&sequence)))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
    use gfx::Size;
    use gl_angle::gl;
    use protocol::BoundedBigBuffer;
    use protocol::webgl::{Command, Question, WebGlVersion, push};

    use super::super::tests::{TIMEOUT, webgl_for};
    use super::super::{Line as ToThread, PLACES, lock};
    use super::*;
    use crate::wgpu_renderer::{GpuSharedImages, WgpuRenderer, drawing_tests};

    const ONE: WebGlContextId = WebGlContextId(1);
    const OTHER: WebGlContextId = WebGlContextId(2);
    const QUARTER: usize = MAX_BYTES_ON_THE_WAY / 4;

    /// A process's, whose GPU no other test has meanwhile.
    struct Process {
        contexts: ClientWebGl,
        said: Receiver<FromWebGl>,
        refused: Receiver<()>,
    }

    impl Process {
        fn new(webgl: Option<Arc<WebGl>>) -> Self {
            let ((tell, said), (refuse, refused)) = (unbounded(), unbounded());
            let contexts = ClientWebGl::new(
                ChildProcessId(7),
                webgl,
                move |msg| tell.send(msg).unwrap(),
                move || refuse.send(()).unwrap(),
            );
            Self {
                contexts,
                said,
                refused,
            }
        }

        fn send(&mut self, context: WebGlContextId, msg: WebGlMsg) -> Result<(), PastRoom> {
            self.contexts.received(ToWebGl { context, msg })
        }

        fn next(&self) -> (WebGlContextId, WebGlClientMsg) {
            let FromWebGl { context, msg } = self.said.recv_timeout(TIMEOUT).unwrap();
            (context, msg)
        }

        /// Makes one that there can be.
        fn create(&mut self, context: WebGlContextId) {
            self.send(context, create()).unwrap();
            let (of, made) = self.next();
            assert_eq!(of, context);
            let made = matches!(made, WebGlClientMsg::Answer(Answer::Created(_)));
            assert!(made, "{context:?}");
        }
    }

    fn create() -> WebGlMsg {
        WebGlMsg::Create {
            version: WebGlVersion::One,
            size: Size::new(8, 8),
        }
    }

    fn batch(commands: &[Command<'_>]) -> WebGlMsg {
        let mut batch = Vec::new();
        for command in commands {
            push(&mut batch, command).unwrap();
        }
        sent(batch)
    }

    fn sent(batch: Vec<u8>) -> WebGlMsg {
        WebGlMsg::Commands(BoundedBigBuffer::try_new(batch).unwrap())
    }

    /// Commands that count for `bytes` on the way.
    fn of_bytes(bytes: usize) -> WebGlMsg {
        let mut one = Vec::new();
        push(&mut one, &Command::Flush).unwrap();
        assert_eq!(one.len(), 1);
        sent(one.repeat(bytes - on_the_way(0)))
    }

    fn error(error: u32) -> WebGlClientMsg {
        WebGlClientMsg::Answer(Answer::Error(error))
    }

    /// WebGL for a Viz that draws on a device, with what is to be kept meanwhile.
    fn webgl() -> (Arc<WebGl>, impl Sized) {
        let alone = drawing_tests::gpu();
        let images = GpuSharedImages::new();
        let size = Size::new(4, 4);
        let renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        (webgl_for(images), (renderer, alone))
    }

    /// The thread that draws waits from now on, till what this gives is dropped.
    fn busy(webgl: &WebGl) -> Sender<()> {
        let ((go_on, wait), (begin, begun)) = (bounded(0), bounded(0));
        assert!(webgl.post(move |_| {
            begin.send(()).unwrap();
            assert!(wait.recv().is_err());
        }));
        begun.recv_timeout(TIMEOUT).unwrap();
        go_on
    }

    /// Till no context is left, neither in line nor drawing. Only the renderer has the
    /// images otherwise.
    fn none_is_left(webgl: &WebGl) {
        let deadline = Instant::now() + TIMEOUT;
        let places = &webgl.line().unwrap().places;
        while lock(places).taken > 0 || Arc::strong_count(&webgl.images) > 2 {
            assert!(Instant::now() < deadline, "a context is left");
            std::thread::yield_now();
        }
    }

    #[test]
    fn contexts_take_turns_and_each_does_its_own_in_order() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        process.create(OTHER);
        assert_eq!(Arc::strong_count(&webgl.images), 4);
        let go_on = busy(&webgl);
        // An error each, which only what comes after hears of.
        let wrong = batch(&[Command::Clear { mask: 1 }]);
        for _ in 0..3 {
            process.send(ONE, wrong.clone()).unwrap();
        }
        process.send(ONE, WebGlMsg::Ask(Question::Error)).unwrap();
        process.send(OTHER, WebGlMsg::Ask(Question::Error)).unwrap();
        drop(go_on);
        assert_eq!(process.next(), (OTHER, error(gl::GL_NO_ERROR)));
        assert_eq!(process.next(), (ONE, error(gl::GL_INVALID_VALUE)));
        // Once it was answered, there may be another question.
        process.send(ONE, WebGlMsg::Ask(Question::Error)).unwrap();
        assert_eq!(process.next(), (ONE, error(gl::GL_NO_ERROR)));
        // One that is closed says nothing of what it hadn't done.
        let go_on = busy(&webgl);
        process.send(ONE, WebGlMsg::Ask(Question::Error)).unwrap();
        process.send(ONE, WebGlMsg::Close).unwrap();
        process.send(OTHER, WebGlMsg::Ask(Question::Error)).unwrap();
        drop(go_on);
        assert_eq!(process.next(), (OTHER, error(gl::GL_NO_ERROR)));
        // The other goes with the process.
        drop(process.contexts);
        none_is_left(&webgl);
        assert!(process.said.try_recv().is_err());
        assert!(process.refused.try_recv().is_err());
    }

    /// Its renderer hears of the room before there is none, and not of each message.
    #[test]
    fn there_is_so_much_room_and_a_context_says_when_there_is_again() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        process.create(OTHER);
        let go_on = busy(&webgl);
        for _ in 0..3 {
            process.send(ONE, of_bytes(QUARTER)).unwrap();
        }
        process.send(ONE, of_bytes(QUARTER - 100)).unwrap();
        assert_eq!(process.send(ONE, of_bytes(101)), Err(PastRoom));
        process.send(ONE, of_bytes(100)).unwrap();
        assert_eq!(process.send(ONE, of_bytes(64)), Err(PastRoom));
        // A question needs none, nor does another context have less.
        process.send(ONE, WebGlMsg::Ask(Question::Error)).unwrap();
        process.send(OTHER, of_bytes(QUARTER)).unwrap();
        drop(go_on);
        let mut taken = HashMap::from([(ONE, Vec::new()), (OTHER, Vec::new())]);
        while taken.values().flatten().sum::<usize>() < 5 * QUARTER {
            match process.next() {
                (of, WebGlClientMsg::Taken { bytes }) => {
                    taken.get_mut(&of).unwrap().push(bytes as usize);
                }
                (of, msg) => panic!("{of:?}: {msg:?}"),
            }
        }
        assert_eq!(taken[&ONE], [QUARTER; 4]);
        assert_eq!(taken[&OTHER], [QUARTER]);
        assert_eq!(process.next(), (ONE, error(gl::GL_NO_ERROR)));
        // All of it is there again: what is less isn't told of yet.
        process.send(ONE, of_bytes(QUARTER - 1)).unwrap();
        process.send(ONE, WebGlMsg::Ask(Question::Error)).unwrap();
        assert_eq!(process.next(), (ONE, error(gl::GL_NO_ERROR)));
        process.send(ONE, of_bytes(65)).unwrap();
        let bytes = u32::try_from(QUARTER - 1 + 65).unwrap();
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Taken { bytes }));
    }

    #[test]
    fn what_no_renderer_sends() {
        let (webgl, _device) = webgl();
        let ask = || WebGlMsg::Ask(Question::Error);
        let none_yet: [fn() -> WebGlMsg; 3] = [
            || WebGlMsg::Close,
            || batch(&[]),
            || WebGlMsg::Ask(Question::Error),
        ];
        for msg in none_yet {
            let mut process = Process::new(Some(Arc::clone(&webgl)));
            assert_eq!(process.send(ONE, msg()), Err(PastRoom));
            process.create(ONE);
            assert_eq!(process.send(OTHER, msg()), Err(PastRoom));
            process.send(ONE, WebGlMsg::Close).unwrap();
            assert_eq!(process.send(ONE, msg()), Err(PastRoom));
        }
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        assert_eq!(process.send(ONE, create()), Err(PastRoom), "it is there");
        // Two questions at a time, of which to make it is one.
        let go_on = busy(&webgl);
        process.send(ONE, ask()).unwrap();
        assert_eq!(process.send(ONE, ask()), Err(PastRoom));
        process.send(OTHER, create()).unwrap();
        assert_eq!(process.send(OTHER, ask()), Err(PastRoom));
        drop(go_on);

        let mut process = Process::new(Some(Arc::clone(&webgl)));
        let ids = || (0..).map(WebGlContextId);
        for id in ids().take(MAX_CONTEXTS) {
            process.create(id);
        }
        let one_more = ids().nth(MAX_CONTEXTS).unwrap();
        assert_eq!(process.send(one_more, create()), Err(PastRoom));
        process.send(WebGlContextId(3), WebGlMsg::Close).unwrap();
        process.create(one_more);
    }

    #[test]
    fn one_that_is_sent_no_commands_is_lost_and_its_process_refused() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        process.create(OTHER);
        let go_on = busy(&webgl);
        process.send(ONE, sent(vec![0x7F])).unwrap();
        process.send(ONE, WebGlMsg::Ask(Question::Error)).unwrap();
        drop(go_on);
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
        process.refused.recv_timeout(TIMEOUT).unwrap();
        // What was sent before that was heard does nothing, nor is it wrong.
        process.send(ONE, of_bytes(QUARTER)).unwrap();
        // Nor is it kept.
        let lost = &process.contexts.contexts[&ONE];
        assert!(lost.line().waiting.is_empty());
        process.send(OTHER, WebGlMsg::Ask(Question::Error)).unwrap();
        assert_eq!(process.next(), (OTHER, error(gl::GL_NO_ERROR)));
        for id in [ONE, OTHER] {
            process.send(id, WebGlMsg::Close).unwrap();
        }
        none_is_left(&webgl);
        assert!(process.said.try_recv().is_err());
        assert!(process.refused.try_recv().is_err());

        // What it has none of only loses it, and so does a canvas that there can't be.
        process.create(ONE);
        let no_such = Command::LinkProgram {
            program: protocol::webgl::ProgramId(1),
        };
        process.send(ONE, batch(&[no_such])).unwrap();
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
        let size = Size::new(0, 8);
        let version = WebGlVersion::Two;
        process
            .send(OTHER, WebGlMsg::Create { version, size })
            .unwrap();
        assert_eq!(process.next(), (OTHER, WebGlClientMsg::Lost));
        process.send(ONE, WebGlMsg::Close).unwrap();
        process.create(ONE);
        assert!(process.refused.try_recv().is_err());
    }

    /// Where there is no WebGL, no room for one more context, or nobody to draw it (any
    /// more), there is none, which its page hears.
    #[test]
    fn a_context_that_nobody_draws_is_lost() {
        let lost = |process: &mut Process| {
            assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
            process
                .send(ONE, WebGlMsg::Ask(Question::Error))
                .unwrap_err();
            process.send(ONE, of_bytes(QUARTER)).unwrap();
            process.send(ONE, WebGlMsg::Close).unwrap();
            assert!(process.said.try_recv().is_err());
        };
        let mut process = Process::new(None);
        process.send(ONE, create()).unwrap();
        lost(&mut process);

        let (webgl, _device) = webgl();
        let line = webgl.line().unwrap();
        let places: Vec<_> = std::iter::from_fn(|| line.place()).collect();
        assert_eq!(places.len(), PLACES);
        assert!(!webgl.post(|_| panic!("there is no room for it")));
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.send(ONE, create()).unwrap();
        lost(&mut process);
        drop(places);
        process.create(ONE);

        let on_line = |line: ToThread| {
            let webgl = WebGl::new(GpuSharedImages::new(), Default::default(), |_| {});
            #[cfg(target_os = "macos")]
            webgl.drivers.set(super::super::WebGlDrivers::Any).unwrap();
            assert!(webgl.line.set(Some(line)).is_ok());
            Process::new(Some(webgl))
        };
        let (line, to_do) = ToThread::new();
        let mut process = on_line(line.clone());
        process.send(ONE, create()).unwrap();
        assert!(process.said.try_recv().is_err());
        drop(to_do);
        lost(&mut process);
        let mut process = on_line(line);
        process.send(ONE, create()).unwrap();
        lost(&mut process);
    }
}

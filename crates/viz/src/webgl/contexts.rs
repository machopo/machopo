//! A renderer process's WebGL contexts in the GPU process: the IO thread puts what
//! comes for each in line, and never waits, and the thread that draws does one message
//! of a context after another's, so that no page has all of it (Chromium's
//! `gpu::GpuChannel`, whose `CommandBufferStub`s have a sequence of its `Scheduler`'s
//! each).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use protocol::BoundedBigBuffer;
use protocol::viz::ChildProcessId;
use protocol::webgl::{
    Answer, FromWebGl, MAX_BATCH_BYTES, MAX_BYTES_ON_THE_WAY, MAX_CONTEXTS, MAX_READ_BYTES,
    PresentedRows, SHOWN_ON_THE_WAY, ToWebGl, WebGlClientMsg, WebGlContextId, WebGlMsg,
    WebGlPictureId, on_the_way,
};

use super::context::{Context, Over};
use super::{Angle, InAngle, Place, WebGl};
use crate::picture_reader::read_rows;
use crate::video_decoders::PastRoom;
use crate::webgl_images::{CantPromise, ContextOf, Promise, PromisedImage};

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
        if let Some(webgl) = &self.webgl {
            webgl.to_viz.process_gone(self.client.process);
        }
    }
}

/// What one context is to do.
pub(super) struct Sequence {
    id: WebGlContextId,
    client: Arc<Client>,
    /// None if it can't be drawn: it is lost at once.
    webgl: Option<(Arc<WebGl>, Place)>,
    // Taken by the IO thread and the one that draws for a moment each. Nothing is done
    // or told while it is held.
    line: Mutex<Line>,
}

/// What is to be done, with what was promised of it. Dropped before it is, what it was to
/// show never will be.
struct ToDo(WebGlMsg, Option<Promise>);

#[derive(Default)]
struct Line {
    waiting: VecDeque<ToDo>,
    /// What the client sent and the context isn't done with.
    on_the_way: usize,
    /// What the context is done with, and the client has yet to hear.
    taken: usize,
    /// There is a question that isn't answered: it was asked to begin with.
    is_asked: bool,
    /// What it presented is to be read, or being read.
    is_read: bool,
    /// It was sent the last that there is to draw.
    is_finished: bool,
    /// It has a [`Turn`].
    has_turn: bool,
    /// Its client closed it, or it is lost: it does nothing any more.
    is_over: bool,
}

impl Line {
    /// Whether there is room for `msg` now, which is in line then.
    fn takes(&mut self, msg: &WebGlMsg) -> Result<(), PastRoom> {
        let is_one_already = match msg {
            WebGlMsg::ReadPresented { .. } => std::mem::replace(&mut self.is_read, true),
            _ if self.is_finished => true,
            WebGlMsg::Finish => {
                self.is_finished = true;
                false
            }
            WebGlMsg::Create { .. } | WebGlMsg::Ask(_) => {
                std::mem::replace(&mut self.is_asked, true)
            }
            _ => {
                let sum = self.on_the_way.saturating_add(bytes_of(msg));
                if sum > MAX_BYTES_ON_THE_WAY {
                    return Err(PastRoom);
                }
                self.on_the_way = sum;
                false
            }
        };
        if is_one_already {
            Err(PastRoom)
        } else {
            Ok(())
        }
    }
}

/// A picture that a context presented, till this is dropped, as the GPU has drawn it: so
/// long it is on the way, for the client not to be ahead of the GPU by more than there is
/// room for.
struct ToBeDrawn(Weak<Sequence>);

impl Drop for ToBeDrawn {
    fn drop(&mut self) {
        if let Some(sequence) = self.0.upgrade() {
            sequence.took(SHOWN_ON_THE_WAY);
        }
    }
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
        let promise = match msg {
            WebGlMsg::Show(number) => self.promise(number)?,
            _ => None,
        };
        let to_do = ToDo(msg, promise);
        let mut line = self.line();
        line.takes(&to_do.0)?;
        if line.is_over {
            // It was sent before it was heard that the context is lost, and does nothing.
            drop(line);
            drop(to_do);
        } else {
            line.waiting.push_back(to_do);
            self.needs_turn(line);
        }
        Ok(())
    }

    /// Has Viz know of the picture of this number before a frame that shows it may come,
    /// if anything is drawn here.
    fn promise(&self, number: u64) -> Result<Option<Promise>, PastRoom> {
        let Some((webgl, _)) = &self.webgl else {
            return Ok(None);
        };
        let picture = WebGlPictureId {
            context: self.id,
            number,
        };
        let promise = webgl.to_viz.promise(self.client.process, picture);
        promise.map(Some).map_err(|CantPromise| PastRoom)
    }

    fn close(self: &Arc<Self>) {
        let mut line = self.line();
        let was_over = std::mem::replace(&mut line.is_over, true);
        let given_up = std::mem::take(&mut line.waiting);
        if was_over {
            drop(line);
        } else {
            // What it drew goes with it, on the thread that has it.
            self.needs_turn(line);
        }
        drop(given_up);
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
    pub(super) fn lose(&self) {
        let mut line = self.line();
        let given_up = std::mem::take(&mut line.waiting);
        line.is_over = true;
        drop(line);
        drop(given_up);
        self.withdraw();
        self.tell(WebGlClientMsg::Lost);
    }

    fn context(&self) -> ContextOf {
        (self.client.process, self.id)
    }

    /// Nothing that it presented is to be seen any more.
    fn withdraw(&self) {
        if let Some((webgl, _)) = &self.webgl {
            webgl.to_viz.present(self.context(), None);
        }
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

    /// Does what is `to_do` with the context that is `angle`'s.
    fn do_next(
        self: &Arc<Self>,
        angle: &mut Angle,
        place: &Place,
        to_do: ToDo,
    ) -> Result<(), Over> {
        let Angle {
            display,
            contexts,
            presented,
        } = angle;
        let (webgl, _) = self.webgl.as_ref().ok_or_else(there_is_none)?;
        let ToDo(msg, promise) = to_do;
        let bytes = bytes_of(&msg);
        match msg {
            WebGlMsg::Create {
                version,
                size,
                buffer,
            } => {
                let images = Arc::clone(&webgl.images);
                let room = self.room(webgl, contexts, place);
                let made = Context::new(display, images, version, size, buffer, room);
                let (context, created) = made?;
                let its = InAngle {
                    context: Some(context),
                    process: self.client.process,
                    sequence: Arc::downgrade(self),
                    read: None,
                };
                contexts.insert(place.number, its);
                self.answers(Answer::Created(Box::new(created)));
            }
            WebGlMsg::Commands(batch) => {
                let room = self.room(webgl, contexts, place);
                let context = at(contexts, place)?.context()?;
                context.has_room(room);
                context.run(display, &batch)?;
                self.took(bytes);
            }
            WebGlMsg::Show(_) => {
                let image = at(contexts, place)?.context()?.show(display)?;
                if let Some(promise) = promise {
                    promise.keep(image);
                }
                self.took(bytes);
            }
            WebGlMsg::Present => {
                let context = at(contexts, place)?.context()?;
                let size = context.size();
                let to_be_drawn = ToBeDrawn(Arc::downgrade(self));
                let image = context.show(display)?;
                // There is none for a device that is gone, and nothing to wait for.
                if let Some(gpu) = webgl.images.gpu().filter(|_| image.is_some()) {
                    presented.add(&gpu, to_be_drawn);
                }
                let image = image.map(|image| (image, size));
                webgl.to_viz.present(self.context(), image);
            }
            WebGlMsg::ReadPresented { from } => {
                let rows = self.read_presented(webgl, &mut at(contexts, place)?.read, from);
                // As with an answer.
                self.line().is_read = false;
                self.tell(WebGlClientMsg::Presented(rows));
            }
            WebGlMsg::Ask(question) => {
                self.answers(at(contexts, place)?.context()?.answer(display, question)?);
            }
            WebGlMsg::Finish => at(contexts, place)?.context = None,
            // Never in line.
            WebGlMsg::Close => {}
        }
        Ok(())
    }

    /// How much of the GPU's memory the one at `place` may have: what the others of its
    /// process leave of what they all may.
    fn room(&self, webgl: &WebGl, contexts: &HashMap<u64, InAngle>, place: &Place) -> u64 {
        let its = |(number, other): (&u64, &InAngle)| {
            let is_another = *number != place.number && other.process == self.client.process;
            let context = other.context.as_ref().filter(|_| is_another);
            context.map_or(0, Context::bytes)
        };
        let others = contexts.iter().map(its).fold(0, u64::saturating_add);
        webgl.memory_limit().saturating_sub(others)
    }

    /// The rows from this one on of what it presented last, or of the picture that is `read`
    /// already, which is kept for as long as there are more of it.
    fn read_presented(
        &self,
        webgl: &WebGl,
        read: &mut Option<Arc<PromisedImage>>,
        from: u32,
    ) -> Option<PresentedRows> {
        let picture = if from == 0 {
            webgl.to_viz.shown_by(self.context())
        } else {
            read.take()
        };
        *read = None;
        let picture = picture?;
        let rows = read_rows(&webgl.images.gpu()?, picture.image()?, from, MAX_READ_BYTES)?;
        if !rows.are_last {
            *read = Some(picture);
        }
        Some(PresentedRows {
            size: rows.size,
            is_premultiplied: rows.is_premultiplied,
            color_space: rows.color_space,
            bytes: BoundedBigBuffer::try_new(rows.bytes).ok()?,
        })
    }
}

fn there_is_none() -> Over {
    Over::Lost("there is none".into())
}

/// What is at `place` among the `contexts`.
fn at<'a>(contexts: &'a mut HashMap<u64, InAngle>, place: &Place) -> Result<&'a mut InAngle, Over> {
    contexts.get_mut(&place.number).ok_or_else(there_is_none)
}

impl InAngle {
    /// The context, if there is still something drawn with it.
    fn context(&mut self) -> Result<&mut Context, Over> {
        self.context.as_mut().ok_or_else(there_is_none)
    }
}

/// How much `msg` is while it is on the way.
fn bytes_of(msg: &WebGlMsg) -> usize {
    match msg {
        WebGlMsg::Commands(batch) => on_the_way(batch.len()),
        WebGlMsg::Show(_) | WebGlMsg::Present => SHOWN_ON_THE_WAY,
        _ => 0,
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
        if let Some(to_do) = next
            && let Err(over) = sequence.do_next(angle, place, to_do)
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
            sequence.withdraw();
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
    use std::collections::HashSet;
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
    use gfx::Size;
    use gl_angle::gl;
    use protocol::BoundedBigBuffer;
    use protocol::webgl::{
        BufferId, Command, DrawingBufferAttributes, Plain, Question, WebGlVersion, push,
    };

    #[cfg(target_os = "linux")]
    use viz_platform::linux::test_decoder::HeldQueue;
    #[cfg(target_os = "macos")]
    use viz_platform::macos::test_decoder::HeldQueue;
    #[cfg(windows)]
    use viz_platform::windows::test_decoder::HeldQueue;

    use super::super::tests::{TIMEOUT, webgl_for};
    use super::super::{Line as ToThread, PLACES, lock};
    use super::*;
    use crate::display::DirectRenderer;
    use crate::surface_aggregator::AggregatedFrame;
    use crate::webgl_images::PromisedImageLease;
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
            Self::of(ChildProcessId(7), webgl)
        }

        fn of(id: ChildProcessId, webgl: Option<Arc<WebGl>>) -> Self {
            let ((tell, said), (refuse, refused)) = (unbounded(), unbounded());
            // A test may be over before the thread, which is the others' as well, is done
            // with all that it was sent.
            let contexts = ClientWebGl::new(
                id,
                webgl,
                move |msg| {
                    tell.send(msg).ok();
                },
                move || {
                    refuse.send(()).ok();
                },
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
            // Others may say meanwhile what they are done with.
            let is_taken = |msg: &_| matches!(msg, WebGlClientMsg::Taken { .. });
            let said = std::iter::from_fn(|| Some(self.next()));
            let (of, made) = { said }.find(|(_, msg)| !is_taken(msg)).unwrap();
            assert_eq!(of, context);
            let made = matches!(made, WebGlClientMsg::Answer(Answer::Created(_)));
            assert!(made, "{context:?}");
        }
    }

    fn create() -> WebGlMsg {
        WebGlMsg::Create {
            version: WebGlVersion::One,
            size: Size::new(8, 8),
            buffer: DrawingBufferAttributes::default(),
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

    /// Viz's thread finds what a process was promised, and that it is drawn, or isn't to be.
    /// What one has there is no room for in the others of its process; another process has as
    /// much for itself.
    #[test]
    fn the_contexts_of_a_process_share_so_much_memory() {
        /// Three pictures, and of four samples a pixel a color and a depth.
        const CANVAS: u64 = 8 * 8 * 4 * (3 + 4 + 4);
        let (webgl, _device) = webgl();
        webgl.memory_limit.set(2 * CANVAS + 1000).unwrap();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        let mut another = Process::of(ChildProcessId(8), Some(Arc::clone(&webgl)));
        let array = gl::GL_ARRAY_BUFFER;
        let (full, right) = (gl::GL_OUT_OF_MEMORY, gl::GL_NO_ERROR);
        let has = |process: &mut Process, context, size, wrong| {
            let data = Command::BufferData {
                target: array,
                size,
                usage: gl::GL_STATIC_DRAW,
            };
            process.send(context, batch(&[data])).unwrap();
            let ask = WebGlMsg::Ask(Question::Error);
            process.send(context, ask).unwrap();
            assert_eq!(process.next(), (context, error(wrong)), "{size}");
        };
        let create = |process: &mut Process, context| {
            process.create(context);
            let buffer = BufferId(1);
            let bound = [
                Command::CreateBuffer { buffer },
                Command::BindBuffer {
                    target: array,
                    buffer: Some(buffer),
                },
            ];
            process.send(context, batch(&bound)).unwrap();
        };
        create(&mut process, ONE);
        create(&mut process, OTHER);
        has(&mut process, ONE, 600, right);
        has(&mut process, OTHER, 401, full);
        has(&mut process, OTHER, 400, right);
        has(&mut process, ONE, 601, full);
        create(&mut another, ONE);
        has(&mut another, ONE, (CANVAS + 1000).cast_signed(), right);

        // There is none for a third, till another is closed.
        let third = WebGlContextId(3);
        process.send(third, self::create()).unwrap();
        assert_eq!(process.next(), (third, WebGlClientMsg::Lost));
        process.send(OTHER, WebGlMsg::Close).unwrap();
        has(&mut process, ONE, (CANVAS + 1000).cast_signed(), right);
        let fourth = WebGlContextId(4);
        process.send(fourth, self::create()).unwrap();
        assert_eq!(process.next(), (fourth, WebGlClientMsg::Lost));
        has(&mut process, ONE, 1000, right);
        create(&mut process, WebGlContextId(5));
    }

    fn promised(webgl: &WebGl, context: WebGlContextId, number: u64) -> PromisedImageLease {
        let picture = WebGlPictureId { context, number };
        let image = webgl.to_viz.take(ChildProcessId(7), picture);
        PromisedImageLease::new(image.expect("it is promised"), Arc::new(drop))
    }

    /// It is known of before it is drawn, and its frame waits no longer than till it is, or
    /// is known never to be.
    #[test]
    fn a_picture_is_promised_as_it_is_asked_for() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        let settled = |webgl: &WebGl, image: &PromisedImageLease| {
            while !image.is_settled() {
                webgl.to_viz.any_news.recv_timeout(TIMEOUT).unwrap();
            }
            image.image().is_some()
        };
        process.create(ONE);
        process.create(OTHER);
        let go_on = busy(&webgl);
        process.send(ONE, WebGlMsg::Show(1)).unwrap();
        process.send(OTHER, WebGlMsg::Show(1)).unwrap();
        process.send(ONE, sent(vec![0x7F])).unwrap();
        process.send(ONE, WebGlMsg::Show(2)).unwrap();
        process.send(OTHER, WebGlMsg::Show(2)).unwrap();
        let [first, second] = [1, 2].map(|number| promised(&webgl, ONE, number));
        let [others, closed] = [1, 2].map(|number| promised(&webgl, OTHER, number));
        let images = [&first, &second, &others, &closed];
        assert!(images.iter().all(|image| !image.is_settled()));
        drop(go_on);
        assert!(settled(&webgl, &first));
        assert!(settled(&webgl, &others));
        assert!(settled(&webgl, &closed));
        assert!(!settled(&webgl, &second), "its context is lost");
        while process.next() != (ONE, WebGlClientMsg::Lost) {}
        // What was sent before that was heard.
        process.send(ONE, WebGlMsg::Show(3)).unwrap();
        assert!(!settled(&webgl, &promised(&webgl, ONE, 3)));
        // Its page closed it.
        let go_on = busy(&webgl);
        process.send(OTHER, WebGlMsg::Show(3)).unwrap();
        process.send(OTHER, WebGlMsg::Close).unwrap();
        assert!(!settled(&webgl, &promised(&webgl, OTHER, 3)));
        drop(go_on);
        // Those that no frame has shown yet go with the process.
        process.create(OTHER);
        process.send(OTHER, WebGlMsg::Show(4)).unwrap();
        drop(process.contexts);
        let picture = WebGlPictureId {
            context: OTHER,
            number: 4,
        };
        assert!(webgl.to_viz.take(ChildProcessId(7), picture).is_none());
    }

    /// Each counts for so much of the room, as drawing them takes long, and none is promised
    /// twice.
    #[test]
    fn so_many_pictures_are_asked_for_at_a_time() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        let go_on = busy(&webgl);
        for number in 0..4 {
            process.send(ONE, WebGlMsg::Show(number)).unwrap();
        }
        assert_eq!(process.send(ONE, of_bytes(64)), Err(PastRoom));
        assert_eq!(process.send(ONE, WebGlMsg::Show(4)), Err(PastRoom));
        drop(go_on);
        for _ in 0..4 {
            let bytes = u32::try_from(QUARTER).unwrap();
            assert_eq!(process.next(), (ONE, WebGlClientMsg::Taken { bytes }));
        }
        process.send(ONE, WebGlMsg::Show(5)).unwrap();
        assert_eq!(process.send(ONE, WebGlMsg::Show(5)), Err(PastRoom));
    }

    fn cleared(red: f32, blue: f32) -> WebGlMsg {
        batch(&[
            Command::Plain(Plain::ClearColor {
                red,
                green: 0.0,
                blue,
                alpha: 1.0,
            }),
            Command::Clear {
                mask: gl::GL_COLOR_BUFFER_BIT,
            },
        ])
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    /// Longer than any picture is drawn for that is held.
    const A_WHILE: std::time::Duration = std::time::Duration::from_millis(50);

    impl Process {
        /// `context` is told next that a picture isn't on the way any more, and maybe what was
        /// drawn to it.
        fn is_drawn(&self, context: WebGlContextId) {
            match self.next() {
                (of, WebGlClientMsg::Taken { bytes }) if of == context => {
                    assert!(bytes as usize >= SHOWN_ON_THE_WAY);
                }
                other => panic!("{other:?}"),
            }
        }

        /// What `context` is told of what it presented, from a row on.
        fn read(&mut self, context: WebGlContextId, from: u32) -> Option<PresentedRows> {
            self.send(context, WebGlMsg::ReadPresented { from })
                .unwrap();
            match self.next() {
                (of, WebGlClientMsg::Presented(rows)) if of == context => rows,
                other => panic!("{other:?}"),
            }
        }

        /// The one color that all of it has.
        fn color(&mut self, context: WebGlContextId) -> Option<[u8; 4]> {
            let rows = self.read(context, 0)?;
            assert_eq!(rows.size, Size::new(8, 8));
            assert!(rows.is_premultiplied);
            let (pixels, []) = rows.bytes.as_chunks::<4>() else {
                panic!("not pixels");
            };
            assert_eq!(pixels.len(), 64);
            assert!(pixels.iter().all(|pixel| *pixel == pixels[0]));
            Some(pixels[0])
        }
    }

    /// Viz finds it, and it can be read, till another is presented, also once nobody draws any
    /// more. It is gone with its context.
    #[test]
    fn what_is_presented_is_there_till_the_next_is() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        let is_shown = |webgl: &WebGl, context| {
            let shown = webgl.to_viz.shown_by((ChildProcessId(7), context));
            shown.is_some_and(|image| image.image().is_some())
        };
        process.create(ONE);
        process.create(OTHER);
        assert_eq!(process.color(ONE), None);
        assert!(!is_shown(&webgl, ONE));
        process.send(ONE, cleared(1.0, 0.0)).unwrap();
        assert_eq!(process.color(ONE), None, "it isn't presented");
        process.send(ONE, WebGlMsg::Present).unwrap();
        process.is_drawn(ONE);
        assert!(is_shown(&webgl, ONE) && !is_shown(&webgl, OTHER));
        process.send(ONE, cleared(0.0, 1.0)).unwrap();
        assert_eq!(process.color(ONE), Some(RED), "the next isn't yet");
        assert_eq!(process.color(OTHER), None);
        // What was sent before is done first.
        process.send(ONE, WebGlMsg::Present).unwrap();
        process
            .send(ONE, WebGlMsg::ReadPresented { from: 0 })
            .unwrap();
        process.is_drawn(ONE);
        let blue = |(of, msg)| match msg {
            WebGlClientMsg::Presented(Some(rows)) => (of, rows.bytes[..4] == BLUE) == (ONE, true),
            _ => false,
        };
        assert!(blue(process.next()));
        // Nor does it go with what draws it.
        let held = Arc::strong_count(&webgl.images);
        process.send(ONE, WebGlMsg::Finish).unwrap();
        assert_eq!(process.color(ONE), Some(BLUE));
        assert_eq!(Arc::strong_count(&webgl.images), held - 1, "that is gone");
        assert!(is_shown(&webgl, ONE));
        process.send(ONE, WebGlMsg::Close).unwrap();
        process.send(OTHER, WebGlMsg::Present).unwrap();
        while !is_shown(&webgl, OTHER) {
            webgl.to_viz.any_news.recv_timeout(TIMEOUT).unwrap();
        }
        assert!(!is_shown(&webgl, ONE), "it was closed before");
        // Lost, and with its process.
        process.send(OTHER, sent(vec![0x7F])).unwrap();
        process.refused.recv_timeout(TIMEOUT).unwrap();
        assert!(!is_shown(&webgl, OTHER));
        // What that one was told.
        process.said.try_iter().count();
        process.create(ONE);
        process.send(ONE, WebGlMsg::Present).unwrap();
        drop(process.contexts);
        none_is_left(&webgl);
        assert!(!is_shown(&webgl, ONE));
    }

    /// Its client is no further ahead of the GPU than there is room for: it hears that there
    /// is again once the GPU has drawn it, though nothing else is done meanwhile.
    #[test]
    fn what_is_presented_is_on_the_way_till_the_gpu_has_drawn_it() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        let go_on = busy(&webgl);
        for _ in 0..4 {
            process.send(ONE, WebGlMsg::Present).unwrap();
        }
        assert_eq!(process.send(ONE, WebGlMsg::Present), Err(PastRoom));
        drop(go_on);
        for _ in 0..4 {
            process.is_drawn(ONE);
        }
        process.send(ONE, WebGlMsg::Close).unwrap();
        process.create(ONE);

        let gpu = webgl.images.gpu().unwrap();
        gpu.finish();
        let held = HeldQueue::new(&gpu.queue).unwrap();
        process.send(ONE, WebGlMsg::Present).unwrap();
        // The thread is done with it.
        process.send(ONE, WebGlMsg::Ask(Question::Error)).unwrap();
        assert_eq!(process.next(), (ONE, error(gl::GL_NO_ERROR)));
        assert!(process.said.recv_timeout(A_WHILE).is_err());
        drop(held);
        process.is_drawn(ONE);
    }

    /// The whole of a large one in some pieces, though others are presented meanwhile.
    #[test]
    fn a_large_picture_is_read_in_pieces() {
        const SIZE: Size = Size::new(2048, 1500);
        const FIT: u32 = (MAX_READ_BYTES / (SIZE.width as usize * 4)) as u32;
        use gfx::PredefinedColorSpace::DisplayP3;
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        let create = WebGlMsg::Create {
            version: WebGlVersion::One,
            size: SIZE,
            buffer: DrawingBufferAttributes {
                premultiplied_alpha: false,
                ..Default::default()
            },
        };
        process.send(ONE, create).unwrap();
        process.next();
        // Its lowest row, and the one of the second piece that is the first.
        let row = |y: u32| {
            Command::Plain(Plain::Scissor {
                x: 0,
                y: (SIZE.height - 1 - y) as i32,
                width: SIZE.width as i32,
                height: 1,
            })
        };
        let enable = Command::Plain(Plain::Enable {
            capability: gl::GL_SCISSOR_TEST,
        });
        let color_space = Command::DrawingBufferColorSpace(DisplayP3);
        process.send(ONE, batch(&[color_space])).unwrap();
        process.send(ONE, cleared(1.0, 0.0)).unwrap();
        process.send(ONE, batch(&[enable, row(FIT)])).unwrap();
        process.send(ONE, cleared(0.0, 1.0)).unwrap();
        process.send(ONE, batch(&[row(SIZE.height - 1)])).unwrap();
        process.send(ONE, cleared(0.0, 1.0)).unwrap();
        process.send(ONE, WebGlMsg::Present).unwrap();
        process.is_drawn(ONE);
        let colors = |rows: &PresentedRows| -> Vec<[u8; 4]> {
            assert_eq!((rows.size, rows.color_space), (SIZE, DisplayP3));
            assert!(!rows.is_premultiplied);
            let rows = rows.bytes.chunks(SIZE.width as usize * 4);
            let color = |row: &[u8]| {
                let (pixels, _) = row.as_chunks::<4>();
                assert_eq!(pixels.len(), SIZE.width as usize);
                assert!(pixels.iter().all(|pixel| *pixel == pixels[0]));
                pixels[0]
            };
            rows.map(color).collect()
        };
        let first = process.read(ONE, 0).unwrap();
        assert_eq!(colors(&first), vec![RED; FIT as usize]);
        process.send(ONE, WebGlMsg::Present).unwrap();
        process.is_drawn(ONE);
        let second = process.read(ONE, FIT).unwrap();
        let mut expected = vec![RED; (SIZE.height - FIT) as usize];
        expected[0] = BLUE;
        *expected.last_mut().unwrap() = BLUE;
        assert_eq!(colors(&second), expected);
        // That was all of it.
        assert_eq!(process.read(ONE, FIT), None);
        // And of another there is no such row.
        process.read(ONE, 0).unwrap();
        assert_eq!(process.read(ONE, SIZE.height), None);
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
        // Once it said that nobody draws any more, all but to read what is there.
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        process.send(ONE, WebGlMsg::Finish).unwrap();
        let drawn: [fn() -> WebGlMsg; 5] = [
            || batch(&[]),
            || WebGlMsg::Show(1),
            || WebGlMsg::Present,
            || WebGlMsg::Ask(Question::Error),
            || WebGlMsg::Finish,
        ];
        for msg in drawn {
            assert_eq!(process.send(ONE, msg()), Err(PastRoom));
        }
        assert_eq!(process.read(ONE, 0), None);
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        assert_eq!(process.send(ONE, create()), Err(PastRoom), "it is there");
        // Two questions at a time, of which to make it is one.
        let go_on = busy(&webgl);
        process.send(ONE, ask()).unwrap();
        assert_eq!(process.send(ONE, ask()), Err(PastRoom));
        process.send(OTHER, create()).unwrap();
        assert_eq!(process.send(OTHER, ask()), Err(PastRoom));
        // Of reading there is one, whatever it is asked.
        let read = || WebGlMsg::ReadPresented { from: 0 };
        process.send(ONE, read()).unwrap();
        assert_eq!(process.send(ONE, read()), Err(PastRoom));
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

        // What it has none of only loses it.
        process.create(ONE);
        let no_such = Command::LinkProgram {
            program: protocol::webgl::ProgramId(1),
        };
        process.send(ONE, batch(&[no_such])).unwrap();
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
        process.send(ONE, WebGlMsg::Close).unwrap();
        process.create(ONE);
        assert!(process.refused.try_recv().is_err());
    }

    /// As Viz moves to another device, all contexts of all processes are lost, whatever they
    /// are at: for a page to draw its pictures again, which went with the other.
    #[test]
    fn all_are_lost_with_vizs_device() {
        let _alone = drawing_tests::gpu();
        let images = GpuSharedImages::new();
        let size = Size::new(4, 4);
        let mut renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        let webgl = webgl_for(images);
        let new = || Process::new(Some(Arc::clone(&webgl)));
        let (mut process, mut another) = (new(), new());
        process.create(ONE);
        process.create(OTHER);
        another.create(ONE);
        let go_on = busy(&webgl);
        // One before is drawn, and waits for its turn; one after isn't.
        process.send(ONE, WebGlMsg::Show(1)).unwrap();
        renderer.lose_context();
        let frame = drawing_tests::frame(size, Default::default(), Vec::new());
        let drawn = renderer.draw_frame_and_copy(&AggregatedFrame {
            render_pass_list: frame.render_pass_list,
            resources: HashMap::new(),
            images: HashMap::new(),
            videos: HashMap::new(),
            background_color: gfx::Color::WHITE,
            size_in_pixels: size,
            embedded: HashSet::new(),
        });
        assert!(drawn.is_ok());
        process.send(ONE, WebGlMsg::Show(2)).unwrap();
        // It has nothing to do with one that is made later.
        let new = WebGlContextId(3);
        another.send(new, create()).unwrap();
        drop(go_on);
        let (bytes, first) = (u32::try_from(QUARTER).unwrap(), process.next());
        assert_eq!(first, (ONE, WebGlClientMsg::Taken { bytes }));
        let mut lost = [process.next(), process.next()];
        lost.sort_by_key(|(context, _)| context.0);
        assert_eq!(lost, [ONE, OTHER].map(|id| (id, WebGlClientMsg::Lost)));
        assert_eq!(another.next(), (ONE, WebGlClientMsg::Lost));
        let made = another.next();
        assert!(matches!(
            made,
            (of, WebGlClientMsg::Answer(Answer::Created(_))) if of == new
        ));
        for number in [1, 2] {
            let image = promised(&webgl, ONE, number);
            assert!(image.is_settled());
        }
        // They are gone, and closed as ever.
        for id in [ONE, OTHER] {
            process.send(id, WebGlMsg::Show(3)).unwrap();
            process.send(id, WebGlMsg::Close).unwrap();
        }
        another.send(ONE, WebGlMsg::Close).unwrap();
        assert_eq!(Arc::strong_count(&webgl.images), 3);
        another.send(new, WebGlMsg::Ask(Question::Error)).unwrap();
        assert_eq!(another.next(), (new, error(gl::GL_NO_ERROR)));
        // Till there is yet another device.
        webgl.lose_all();
        assert_eq!(another.next(), (new, WebGlClientMsg::Lost));
        drop((process.contexts, another.contexts));
        none_is_left(&webgl);
        for said in [process.said, another.said] {
            assert!(said.try_recv().is_err());
        }
    }

    /// It has room in line when nobody else does, and is there once at a time.
    #[test]
    fn there_is_always_room_to_lose_all() {
        let (line, to_do) = ToThread::new();
        let fill = || {
            for _ in 0..PLACES {
                let task = super::super::Turn::Task(Box::new(|_| {}), line.place().unwrap());
                assert!(line.send(task));
            }
        };
        fill();
        line.lose_all();
        let mut in_line: Vec<_> = to_do.try_iter().collect();
        assert_eq!(in_line.len(), PLACES + 1);
        let Some(super::super::Turn::LoseAll(is_in_line)) = in_line.pop() else {
            panic!("it is the last");
        };
        assert!(is_in_line.swap(false, Ordering::Relaxed));
        drop(in_line);
        line.lose_all();
        line.lose_all();
        fill();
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
        // Those of the tests before.
        none_is_left(&webgl);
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
            let webgl = WebGl::new(
                GpuSharedImages::new(),
                Arc::default(),
                Default::default(),
                |_| {},
            );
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

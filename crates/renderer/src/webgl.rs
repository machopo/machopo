//! The WebGL contexts that this renderer process has in the GPU process (Chromium's
//! `gpu::CommandBufferProxyImpl`): whoever draws sends one what a page called, a batch at
//! a time, and waits only for room, or for the answer to what the page asked.
//!
//! One can be lost at any time: the GPU may be reset, or the GPU process go. Nobody waits
//! for it then, and what it is sent goes nowhere.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use base::{AtomicSequenceNumber, SequenceNumber};
use gfx::Size;
use ipc::endpoint::Platform;
use protocol::BoundedBigBuffer;
use protocol::control_channel::SendError;
use protocol::frame_sink_channel::VizChannel;
use protocol::webgl::{
    Answer, Compiled, DrawingBufferAttributes, FromWebGl, Limits, Linked, MAX_BATCH_BYTES,
    MAX_BYTES_ON_THE_WAY, MAX_CONTEXTS, ProgramId, Question, SHOWN_ON_THE_WAY, ShaderId, ToWebGl,
    WebGlClientMsg, WebGlContextId, WebGlMsg, WebGlPictureId, WebGlVersion, on_the_way,
};

/// The way to the contexts: a renderer process's to Viz ([`VizChannel`]), or a test's.
pub trait WebGlChannel: Send + Sync {
    /// The number of the channel, which is waited for if the first is yet to come. None
    /// if there is no GPU process, or no driver draws WebGL there.
    fn wait_for_webgl(&self) -> Option<u64>;
    /// Sends `msg` by channel `channel`: fails once that is over, though another may have
    /// come.
    fn send(&self, channel: u64, msg: &ToWebGl) -> Result<(), SendError>;
}

impl<P: Platform> WebGlChannel for VizChannel<P> {
    fn wait_for_webgl(&self) -> Option<u64> {
        VizChannel::wait_for_webgl(self)
    }

    fn send(&self, channel: u64, msg: &ToWebGl) -> Result<(), SendError> {
        self.send_webgl(channel, msg)
    }
}

/// The contexts of the process: it makes them, and tells each what is said to it.
// Shared by the threads that draw, a page's and its workers', and the IO thread.
#[derive(Clone)]
pub struct WebGlContexts(Arc<InProcess>);

struct InProcess {
    channel: Box<dyn WebGlChannel>,
    // Nothing is sent while it is held, and no context's state is locked.
    state: Mutex<ProcessState>,
}

#[derive(Default)]
struct ProcessState {
    // Never used again: what the GPU process says of one may come after it is closed.
    numbers: SequenceNumber<u64>,
    /// Those that the GPU process hasn't been told are closed.
    contexts: HashMap<WebGlContextId, Arc<Context>>,
}

impl WebGlContexts {
    pub fn new(channel: impl WebGlChannel + 'static) -> Self {
        Self(Arc::new(InProcess {
            channel: Box::new(channel),
            state: Mutex::default(),
        }))
    }

    /// One for a canvas of `size`, in pixels, and what its page is to know of it: once it
    /// is there. None if there can't be one. Not on the IO thread, which hears of it.
    pub fn create(
        &self,
        version: WebGlVersion,
        size: Size,
        buffer: DrawingBufferAttributes,
    ) -> Option<(WebGlContext, Limits)> {
        let Self(all) = self;
        let context = all.add(all.channel.wait_for_webgl()?)?;
        let create = WebGlMsg::Create {
            version,
            size,
            buffer,
        };
        let limits = context.ask(create, |answer| match answer {
            Answer::Created(limits) => Some(limits),
            _ => None,
        })?;
        Some((context, limits))
    }

    /// What the GPU process at the other end of channel `channel` says of a context.
    pub fn received(&self, channel: u64, msg: FromWebGl) {
        let Self(all) = self;
        let FromWebGl { context: id, msg } = msg;
        let is_its = |context: &&Arc<Context>| context.channel == channel;
        // Not one that was closed, which it had yet to hear.
        let context = all.state().contexts.get(&id).filter(is_its).cloned();
        if let Some(context) = context {
            context.received(msg);
        }
    }

    /// Channel `channel` is over, and the contexts at its other end with it.
    pub fn gone(&self, channel: u64) {
        let Self(all) = self;
        let contexts: Vec<_> = all.state().contexts.values().cloned().collect();
        for context in contexts {
            if context.channel == channel {
                context.received(WebGlClientMsg::Lost);
            }
        }
    }
}

impl InProcess {
    fn state(&self) -> MutexGuard<'_, ProcessState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Another one at the other end of channel `channel`, which has yet to be told; if
    /// there may be one more there.
    fn add(self: &Arc<Self>, channel: u64) -> Option<WebGlContext> {
        let mut state = self.state();
        let there = |context: &&Arc<Context>| context.channel == channel;
        if state.contexts.values().filter(there).count() >= MAX_CONTEXTS {
            return None;
        }
        let id = WebGlContextId(state.numbers.get_next());
        let context = Arc::new(Context {
            id,
            channel,
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        state.contexts.insert(id, Arc::clone(&context));
        Some(WebGlContext {
            all: Arc::clone(self),
            context,
            shown: AtomicSequenceNumber::default(),
        })
    }
}

/// What the IO thread tells whoever draws of a context.
struct Context {
    id: WebGlContextId,
    /// The one to the GPU process that it is in.
    channel: u64,
    state: Mutex<State>,
    /// There is more room, an answer, or it is lost.
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// What was sent that the GPU process hasn't said it is done with.
    on_the_way: usize,
    asked: Asked,
    is_lost: bool,
}

#[derive(Default)]
enum Asked {
    #[default]
    Nothing,
    /// Whoever draws waits for the answer.
    Waits,
    Answered(Answer),
}

impl Context {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn received(&self, msg: WebGlClientMsg) {
        let mut state = self.state();
        match msg {
            WebGlClientMsg::Taken { bytes } => {
                let bytes = usize::try_from(bytes).unwrap_or(usize::MAX);
                state.on_the_way = state.on_the_way.saturating_sub(bytes);
            }
            // One to nothing that was asked is forgotten with the next question.
            WebGlClientMsg::Answer(answer) => state.asked = Asked::Answered(answer),
            WebGlClientMsg::Lost => state.is_lost = true,
        }
        drop(state);
        // Only whoever draws waits: one thread.
        self.changed.notify_one();
    }

    /// Waits as long as `needs_more` says so of its state, or it is lost: none then.
    fn wait(&self, needs_more: impl Fn(&State) -> bool) -> Option<MutexGuard<'_, State>> {
        let state = self.state();
        let waits = |state: &mut State| !state.is_lost && needs_more(state);
        let waited = self.changed.wait_while(state, waits);
        let state = waited.unwrap_or_else(PoisonError::into_inner);
        (!state.is_lost).then_some(state)
    }
}

/// One of the contexts, for whoever draws with it. The GPU process has none any more once
/// this is dropped.
pub struct WebGlContext {
    all: Arc<InProcess>,
    context: Arc<Context>,
    /// Its pictures' numbers.
    shown: AtomicSequenceNumber<u64>,
}

impl WebGlContext {
    /// It draws nothing any more, and never will.
    pub fn is_lost(&self) -> bool {
        self.context.state().is_lost
    }

    /// Has it do what `batch` says ([`protocol::webgl::push`] writes it), after what it
    /// was sent before. If too much is on the way, this waits till there is room.
    pub fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
        if self.waits_for_room(on_the_way(batch.len())) {
            self.tell(WebGlMsg::Commands(batch));
        }
    }

    /// Has it give what it drew till now to Viz, to be shown by the number that this gives:
    /// it isn't waited for, but the pictures before it may be, if they are too many. None if
    /// the context is lost.
    pub fn show(&self) -> Option<WebGlPictureId> {
        if !self.waits_for_room(SHOWN_ON_THE_WAY) {
            return None;
        }
        let number = self.shown.get_next();
        self.tell(WebGlMsg::Show(number));
        Some(WebGlPictureId {
            context: self.context.id,
            number,
        })
    }

    /// Waits till `bytes` more may be on the way, and counts them. Not if it is lost.
    fn waits_for_room(&self, bytes: usize) -> bool {
        let has_no_room =
            |state: &State| state.on_the_way.saturating_add(bytes) > MAX_BYTES_ON_THE_WAY;
        let Some(mut state) = self.context.wait(has_no_room) else {
            return false;
        };
        state.on_the_way = state.on_the_way.saturating_add(bytes);
        true
    }

    /// One of OpenGL's errors since it was asked last, or `GL_NO_ERROR`. As for all that
    /// is asked: what it was sent before is done first, and there is none if it is lost.
    pub fn error(&self) -> Option<u32> {
        self.ask(WebGlMsg::Ask(Question::Error), |answer| match answer {
            Answer::Error(error) => Some(error),
            _ => None,
        })
    }

    /// How compiling `shader` went.
    pub fn compiled(&self, shader: ShaderId) -> Option<Compiled> {
        let question = Question::Compiled(shader);
        self.ask(WebGlMsg::Ask(question), |answer| match answer {
            Answer::Compiled(compiled) => Some(compiled),
            _ => None,
        })
    }

    /// How linking `program` went.
    pub fn linked(&self, program: ProgramId) -> Option<Linked> {
        let question = Question::Linked(program);
        self.ask(WebGlMsg::Ask(question), |answer| match answer {
            Answer::Linked(linked) => Some(linked),
            _ => None,
        })
    }

    /// Asks `question` and waits for the answer, of which `wanted` takes what it is. One
    /// that answers something else is of no more use than one that is lost.
    fn ask<T>(&self, question: WebGlMsg, wanted: impl FnOnce(Answer) -> Option<T>) -> Option<T> {
        self.context.state().asked = Asked::Waits;
        self.tell(question);
        let waits = |state: &State| matches!(state.asked, Asked::Waits);
        let mut state = self.context.wait(waits)?;
        let Asked::Answered(answer) = std::mem::take(&mut state.asked) else {
            return None;
        };
        let answer = wanted(answer);
        if answer.is_none() {
            tracing::warn!(context = ?self.context.id, "the answer to another question");
            state.is_lost = true;
        }
        answer
    }

    fn tell(&self, msg: WebGlMsg) {
        let Context { id, channel, .. } = *self.context;
        let msg = ToWebGl { context: id, msg };
        if let Err(error) = self.all.channel.send(channel, &msg) {
            // Nobody hears it, nor says anything.
            tracing::debug!(?id, ?error, "a WebGL context went with its GPU process");
            self.context.received(WebGlClientMsg::Lost);
        }
    }
}

impl webgl::Gpu for WebGlContext {
    fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
        Self::run(self, batch);
    }

    fn show(&self) -> Option<WebGlPictureId> {
        Self::show(self)
    }

    fn error(&self) -> Option<u32> {
        Self::error(self)
    }

    fn compiled(&self, shader: ShaderId) -> Option<Compiled> {
        Self::compiled(self, shader)
    }

    fn linked(&self, program: ProgramId) -> Option<Linked> {
        Self::linked(self, program)
    }

    fn is_lost(&self) -> bool {
        Self::is_lost(self)
    }
}

impl Drop for WebGlContext {
    fn drop(&mut self) {
        // Before there may be another in its place.
        self.tell(WebGlMsg::Close);
        self.all.state().contexts.remove(&self.context.id);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crossbeam_channel::{Receiver, Sender, unbounded};
    use protocol::webgl::Log;

    use super::*;

    /// Longer than anything here takes on a machine as busy as it gets.
    const BUFFER: DrawingBufferAttributes = DrawingBufferAttributes {
        alpha: false,
        premultiplied_alpha: true,
        is_preserved: true,
    };
    const TIMEOUT: Duration = Duration::from_secs(30);

    const SIZE: Size = Size::new(4, 3);
    const LIMITS: Limits = Limits {
        max_texture_size: 5,
        max_viewport_dims: [6, 7],
        max_vertex_attribs: 8,
    };

    /// To a GPU process that is the test, by one channel at a time.
    struct ToTest {
        channel: Arc<Mutex<Option<u64>>>,
        sent: Sender<ToWebGl>,
    }

    impl WebGlChannel for ToTest {
        fn wait_for_webgl(&self) -> Option<u64> {
            *self.channel.lock().unwrap()
        }

        fn send(&self, channel: u64, msg: &ToWebGl) -> Result<(), SendError> {
            if *self.channel.lock().unwrap() != Some(channel) {
                return Err(SendError::Gone);
            }
            self.sent.send(msg.clone()).unwrap();
            Ok(())
        }
    }

    struct Gpu {
        contexts: WebGlContexts,
        channel: Arc<Mutex<Option<u64>>>,
        sent: Receiver<ToWebGl>,
    }

    impl Gpu {
        fn new() -> Self {
            let (sender, sent) = unbounded();
            let channel = Arc::new(Mutex::new(Some(1)));
            let contexts = WebGlContexts::new(ToTest {
                channel: Arc::clone(&channel),
                sent: sender,
            });
            Self {
                contexts,
                channel,
                sent,
            }
        }

        fn next(&self) -> ToWebGl {
            self.sent.recv_timeout(TIMEOUT).unwrap()
        }

        fn says(&self, context: WebGlContextId, msg: WebGlClientMsg) {
            self.contexts.received(1, FromWebGl { context, msg });
        }

        fn answers(&self, context: WebGlContextId, answer: Answer) {
            self.says(context, WebGlClientMsg::Answer(answer));
        }

        /// What `asks` gives, on a thread of its own, once `says` said what it does to the
        /// message that comes.
        fn answering<T: Send>(
            &self,
            asks: impl FnOnce() -> T + Send,
            says: impl FnOnce(ToWebGl),
        ) -> T {
            std::thread::scope(|scope| {
                let asked = scope.spawn(asks);
                says(self.next());
                asked.join().unwrap()
            })
        }

        fn create(&self) -> WebGlContext {
            let create = || self.contexts.create(WebGlVersion::Two, SIZE, BUFFER);
            let made = self.answering(create, |asked| {
                let version = WebGlVersion::Two;
                assert_eq!(
                    asked.msg,
                    WebGlMsg::Create {
                        version,
                        size: SIZE,
                        buffer: BUFFER,
                    }
                );
                self.answers(asked.context, Answer::Created(LIMITS));
            });
            let (context, limits) = made.unwrap();
            assert_eq!(limits, LIMITS);
            assert!(!context.is_lost());
            context
        }
    }

    /// One that counts for `bytes` on the way.
    fn of_bytes(bytes: usize) -> BoundedBigBuffer<MAX_BATCH_BYTES> {
        BoundedBigBuffer::try_new(vec![0; bytes - on_the_way(0)]).unwrap()
    }

    #[test]
    fn a_context_is_asked_and_hears_its_own_answer() {
        let gpu = Gpu::new();
        let (one, other) = (gpu.create(), gpu.create());
        let [id, others] = [&one, &other].map(|context| context.context.id);
        assert_ne!(id, others);
        // What wasn't asked for is no answer to what is asked next.
        gpu.answers(id, Answer::Error(1));
        let error = gpu.answering(
            || one.error(),
            |asked| {
                assert_eq!(
                    (asked.context, asked.msg),
                    (id, WebGlMsg::Ask(Question::Error))
                );
                gpu.answers(others, Answer::Error(2));
                gpu.answers(id, Answer::Error(3));
            },
        );
        assert_eq!(error, Some(3));
        let compiled = Compiled {
            is_ok: false,
            log: Log::new("no"),
        };
        let shader = ShaderId(8);
        let answer = gpu.answering(
            || one.compiled(shader),
            |asked| {
                assert_eq!(asked.msg, WebGlMsg::Ask(Question::Compiled(shader)));
                gpu.answers(id, Answer::Compiled(compiled.clone()));
            },
        );
        assert_eq!(answer, Some(compiled));
        let linked = Linked {
            is_ok: true,
            log: Log::default(),
            attributes: Default::default(),
        };
        let program = ProgramId(8);
        let answer = gpu.answering(
            || one.linked(program),
            |asked| {
                assert_eq!(asked.msg, WebGlMsg::Ask(Question::Linked(program)));
                gpu.answers(id, Answer::Linked(linked.clone()));
            },
        );
        assert_eq!(answer, Some(linked));
        // It is closed once.
        drop(one);
        let closed = gpu.next();
        assert_eq!((closed.context, closed.msg), (id, WebGlMsg::Close));
        gpu.says(id, WebGlClientMsg::Lost);
        assert!(!other.is_lost());
        // One that answers what wasn't asked is of no use.
        let answer = gpu.answering(
            || other.error(),
            |asked| gpu.answers(asked.context, Answer::Created(LIMITS)),
        );
        assert_eq!(answer, None);
        assert!(other.is_lost());
        assert!(gpu.sent.try_recv().is_err());
    }

    #[test]
    fn who_sends_more_than_there_is_room_for_waits() {
        let gpu = Gpu::new();
        let context = gpu.create();
        let id = context.context.id;
        let half = MAX_BYTES_ON_THE_WAY / 2;
        let lengths = [half, half - 100, 100, 64];
        std::thread::scope(|scope| {
            let sends = scope.spawn(|| lengths.map(|bytes| context.run(of_bytes(bytes))));
            let next = || match gpu.next().msg {
                WebGlMsg::Commands(batch) => on_the_way(batch.len()),
                msg => panic!("{msg:?}"),
            };
            assert_eq!([next(), next(), next()], [half, half - 100, 100]);
            gpu.says(id, WebGlClientMsg::Taken { bytes: 63 });
            // Not enough yet, however long it is given.
            let none = gpu.sent.recv_timeout(Duration::from_millis(20));
            assert!(none.is_err() && !sends.is_finished());
            gpu.says(id, WebGlClientMsg::Taken { bytes: 1 });
            assert_eq!(next(), 64);
            sends.join().unwrap();
            // Nor does who waits when it is lost.
            let sends = scope.spawn(|| context.run(of_bytes(64)));
            gpu.says(id, WebGlClientMsg::Lost);
            sends.join().unwrap();
        });
        assert!(gpu.sent.try_recv().is_err());
        // Nothing more goes there but that it is closed.
        gpu.says(id, WebGlClientMsg::Taken { bytes: 1 << 20 });
        context.run(of_bytes(64));
        drop(context);
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
    }

    /// Each picture has a number of its own, and is on the way till it is drawn: a page that
    /// draws faster than that waits.
    #[test]
    fn pictures_are_shown_as_they_are_asked_for() {
        let gpu = Gpu::new();
        let context = gpu.create();
        let id = context.context.id;
        let shown = |number| {
            let picture = WebGlPictureId {
                context: id,
                number,
            };
            Some(picture)
        };
        let next = || match gpu.next().msg {
            WebGlMsg::Show(number) => number,
            msg => panic!("{msg:?}"),
        };
        let numbers: Vec<_> = (0..4).map(|_| (context.show().unwrap(), next())).collect();
        for (at, (picture, sent)) in numbers.iter().enumerate() {
            assert_eq!(Some(*picture), shown(*sent));
            assert!(numbers[..at].iter().all(|(other, _)| other != picture));
        }
        std::thread::scope(|scope| {
            let shows = scope.spawn(|| context.show());
            let none = gpu.sent.recv_timeout(Duration::from_millis(20));
            assert!(none.is_err() && !shows.is_finished());
            let bytes = u32::try_from(SHOWN_ON_THE_WAY).unwrap();
            gpu.says(id, WebGlClientMsg::Taken { bytes });
            let number = next();
            assert_eq!(shows.join().unwrap(), shown(number));
            // Nor does it wait any more once it is lost.
            let shows = scope.spawn(|| context.show());
            gpu.says(id, WebGlClientMsg::Lost);
            assert_eq!(shows.join().unwrap(), None);
        });
        assert_eq!(context.show(), None);
        assert!(gpu.sent.try_recv().is_err());
    }

    #[test]
    fn contexts_go_with_their_gpu_process() {
        let gpu = Gpu::new();
        let context = gpu.create();
        let error = gpu.answering(
            || context.error(),
            |_| {
                gpu.contexts.gone(2);
                assert!(!context.is_lost(), "another's is over");
                gpu.contexts.gone(1);
            },
        );
        assert_eq!(error, None);
        assert!(context.is_lost());
        // As it isn't heard of yet.
        *gpu.channel.lock().unwrap() = Some(1);
        let context = gpu.create();
        *gpu.channel.lock().unwrap() = Some(2);
        assert_eq!(context.error(), None);
        assert!(context.is_lost());
        // Of the next one's, it is none.
        let context = gpu.contexts.0.add(2).unwrap();
        gpu.says(context.context.id, WebGlClientMsg::Lost);
        assert!(!context.is_lost());
        *gpu.channel.lock().unwrap() = None;
        assert!(
            gpu.contexts
                .create(WebGlVersion::One, SIZE, BUFFER)
                .is_none()
        );
        assert!(gpu.sent.try_recv().is_err());
    }

    /// One that can't be is closed, too, and there are never more than the GPU process
    /// lets a renderer have.
    #[test]
    fn there_are_so_many_at_a_time() {
        let gpu = Gpu::new();
        let mut contexts: Vec<_> = (0..MAX_CONTEXTS).map(|_| gpu.create()).collect();
        assert!(
            gpu.contexts
                .create(WebGlVersion::One, SIZE, BUFFER)
                .is_none()
        );
        assert!(gpu.sent.try_recv().is_err(), "it isn't even asked for");
        contexts.pop();
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
        let made = gpu.answering(
            || {
                gpu.contexts
                    .create(WebGlVersion::One, SIZE, BUFFER)
                    .is_some()
            },
            |asked| gpu.says(asked.context, WebGlClientMsg::Lost),
        );
        assert!(!made);
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
        contexts.push(gpu.create());
        // Those of a GPU process that has gone don't count.
        *gpu.channel.lock().unwrap() = Some(2);
        assert!(gpu.contexts.0.add(2).is_some());
    }
}

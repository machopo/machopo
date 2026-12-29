//! The WebGL contexts that this renderer process has in the GPU process (Chromium's
//! `gpu::CommandBufferProxyImpl`): whoever draws sends one what a page called, a batch at
//! a time, and waits only for room, or for the answer to what the page asked.
//!
//! One can be lost at any time: the GPU may be reset, the GPU process go, or another take
//! its place, as there are only so many that draw at once. Nobody waits for it then, and what
//! it is sent goes nowhere.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use base::{AtomicSequenceNumber, SequenceNumber};
use ipc::endpoint::Platform;
use protocol::BoundedBigBuffer;
use protocol::control_channel::SendError;
use protocol::frame_sink_channel::VizChannel;
use protocol::webgl::{
    Answer, Created, FromWebGl, MAX_BATCH_BYTES, MAX_BYTES_ON_THE_WAY, MAX_CONTEXTS, Question,
    SHOWN_ON_THE_WAY, ToWebGl, WebGlClientMsg, WebGlContextId, WebGlMsg, WebGlPictureId,
    on_the_way,
};
pub use webgl::{Loss, NoContext, Wanted};

/// How many of the main thread draw at once: each has pictures and a state of its own, and
/// pages make more without letting go of those they had (Blink's `kMaxGLActiveContexts`, and
/// WebKit's).
const MAX_ACTIVE: usize = 16;

/// How many of a worker do (Blink's `kMaxGLActiveContextsOnWorker`, and WebKit's).
const MAX_ACTIVE_IN_WORKER: usize = 4;

const _: () = assert!(
    MAX_ACTIVE + MAX_ACTIVE_IN_WORKER < MAX_CONTEXTS,
    "there is room for a worker's, and for those just lost"
);

/// Has a thread hear that there is news of the contexts it draws with: one is lost, or there
/// may be one where there was no room. On any thread, and not to wait there.
pub type News = Arc<dyn Fn() + Send + Sync>;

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
    // Nothing is sent or told while it is held. A context's state may be locked meanwhile,
    // and this never while one of those is.
    state: Mutex<ProcessState>,
    /// The times at which contexts were used.
    used: AtomicSequenceNumber<u64>,
}

#[derive(Default)]
struct ProcessState {
    // Never used again: what the GPU process says of one may come after it is closed.
    numbers: SequenceNumber<u64>,
    /// Those that the GPU process hasn't been told are closed.
    contexts: HashMap<WebGlContextId, Arc<Context>>,
    /// Those that there was no room for one of, to hear once there may be.
    waiting: Vec<Arc<Thread>>,
}

/// A thread that draws. Its contexts take each other's place, and nobody else's.
struct Thread {
    /// How many of its contexts draw at once.
    most: usize,
    news: News,
    /// It waits for none of them any more, and has no more of them.
    is_ended: AtomicBool,
}

/// The contexts of one thread that draws.
pub struct WebGlOfThread {
    all: Arc<InProcess>,
    thread: Arc<Thread>,
}

impl WebGlContexts {
    pub fn new(channel: impl WebGlChannel + 'static) -> Self {
        Self(Arc::new(InProcess {
            channel: Box::new(channel),
            state: Mutex::default(),
            used: AtomicSequenceNumber::default(),
        }))
    }

    /// Those of the main thread, which hears `news` of them.
    pub fn of_main_thread(&self, news: News) -> WebGlOfThread {
        self.of_thread(MAX_ACTIVE, news)
    }

    /// Those of a worker, which hears `news` of them.
    pub fn of_worker(&self, news: News) -> WebGlOfThread {
        self.of_thread(MAX_ACTIVE_IN_WORKER, news)
    }

    fn of_thread(&self, most: usize, news: News) -> WebGlOfThread {
        let Self(all) = self;
        WebGlOfThread {
            all: Arc::clone(all),
            thread: Arc::new(Thread {
                most,
                news,
                is_ended: AtomicBool::new(false),
            }),
        }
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

impl WebGlOfThread {
    /// One as it is `wanted`, and what its page is to know of it: once it is there. Not on
    /// the IO thread, which hears of it.
    pub fn create(&self, wanted: Wanted) -> Result<(WebGlContext, Created), NoContext> {
        let Self { all, thread } = self;
        let channel = all.channel.wait_for_webgl().ok_or(NoContext::NoGpu)?;
        let context = all.add(channel, wanted.may_take_place, thread);
        let context = context.ok_or(NoContext::Failed)?;
        let create = WebGlMsg::Create {
            version: wanted.version,
            size: wanted.size,
            buffer: wanted.buffer,
        };
        match context.wait_for_answer(create) {
            Some(Answer::Created(created)) => Ok((context, *created)),
            other => {
                tracing::warn!(context = ?context.context.id, ?other, "it wasn't made");
                Err(NoContext::Failed)
            }
        }
    }

    /// What ends the thread's waits, for whoever ends the thread.
    pub fn waits(&self) -> Waits {
        Waits {
            all: Arc::clone(&self.all),
            thread: Arc::clone(&self.thread),
        }
    }
}

/// Those of a thread for the GPU process, which may take long.
pub struct Waits {
    all: Arc<InProcess>,
    thread: Arc<Thread>,
}

impl Waits {
    /// The thread waits no more, as all its contexts are lost.
    pub fn end(&self) {
        let state = self.all.state();
        self.thread.is_ended.store(true, Ordering::Relaxed);
        let its = |context: &&Arc<Context>| Arc::ptr_eq(&context.thread, &self.thread);
        let contexts: Vec<_> = state.contexts.values().filter(its).cloned().collect();
        drop(state);
        for context in contexts {
            context.lose(Loss::Gpu);
        }
    }
}

impl InProcess {
    fn state(&self) -> MutexGuard<'_, ProcessState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Another one of `thread` at the other end of channel `channel`, which has yet to be
    /// told; if there may be one more there. It `may_take_place` of the thread's that wasn't
    /// used for longest, which is lost at once. Else the thread has news once there may be
    /// room.
    fn add(
        self: &Arc<Self>,
        channel: u64,
        may_take_place: bool,
        thread: &Arc<Thread>,
    ) -> Option<WebGlContext> {
        let mut state = self.state();
        if thread.is_ended.load(Ordering::Relaxed) {
            return None;
        }
        let there = |context: &&Arc<Context>| context.channel == channel;
        let of_channel = state.contexts.values().filter(there);
        let count = of_channel.clone().count();
        let active: Vec<_> = of_channel
            .filter(|context| Arc::ptr_eq(&context.thread, thread))
            .filter(|context| context.state().loss.is_none())
            .collect();
        let gives_way = if active.len() < thread.most {
            None
        } else {
            let used_at = |context: &&&Arc<Context>| context.used_at.load(Ordering::Relaxed);
            active.iter().min_by_key(used_at).map(|last| last.id)
        };
        let has_room = match gives_way {
            Some(_) => may_take_place,
            None => count < MAX_CONTEXTS,
        };
        if !has_room {
            let is_it = |other: &Arc<Thread>| Arc::ptr_eq(other, thread);
            if !state.waiting.iter().any(is_it) {
                state.waiting.push(Arc::clone(thread));
            }
            return None;
        }
        let gives_way = gives_way.and_then(|id| state.contexts.remove(&id));
        let id = WebGlContextId(state.numbers.get_next());
        let context = Arc::new(Context {
            id,
            channel,
            used_at: AtomicU64::new(self.used.get_next()),
            state: Mutex::default(),
            changed: Condvar::new(),
            is_closed: Mutex::new(false),
            thread: Arc::clone(thread),
        });
        state.contexts.insert(id, Arc::clone(&context));
        drop(state);
        if let Some(context) = gives_way {
            tracing::info!(context = ?context.id, "too many WebGL contexts: it is lost");
            context.lose(Loss::TooMany);
            // Before there is another in its place, as the GPU process counts them.
            context.close(&*self.channel);
        }
        Some(WebGlContext {
            all: Arc::clone(self),
            context,
            shown: AtomicSequenceNumber::default(),
        })
    }
}

/// What the IO thread tells whoever draws of a context, and whoever takes its place.
struct Context {
    id: WebGlContextId,
    /// The one to the GPU process that it is in.
    channel: u64,
    /// When it was last sent something, or asked, by the process's `used`.
    used_at: AtomicU64,
    state: Mutex<State>,
    /// There is more room, an answer, or it is lost.
    changed: Condvar,
    /// Nothing is sent after that. Held while something is, so that there is nothing after
    /// that by another thread: by those that draw, never by the IO thread.
    is_closed: Mutex<bool>,
    /// Whoever draws.
    thread: Arc<Thread>,
}

#[derive(Default)]
struct State {
    /// What was sent that the GPU process hasn't said it is done with.
    on_the_way: usize,
    asked: Asked,
    loss: Option<Loss>,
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
            WebGlClientMsg::Lost => {
                drop(state);
                return self.lose(Loss::Gpu);
            }
        }
        drop(state);
        // Only whoever draws waits: one thread.
        self.changed.notify_one();
    }

    /// It draws nothing any more, which whoever draws hears, whether it waits or not.
    fn lose(&self, loss: Loss) {
        let mut state = self.state();
        if state.loss.is_some() {
            return;
        }
        state.loss = Some(loss);
        drop(state);
        self.changed.notify_one();
        (self.thread.news)();
    }

    /// The GPU process hears nothing of it any more.
    fn close(&self, channel: &dyn WebGlChannel) {
        self.send(channel, WebGlMsg::Close);
    }

    fn send(&self, channel: &dyn WebGlChannel, msg: WebGlMsg) {
        let mut is_closed = self
            .is_closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *is_closed {
            return;
        }
        *is_closed = msg == WebGlMsg::Close;
        let id = self.id;
        let sent = channel.send(self.channel, &ToWebGl { context: id, msg });
        drop(is_closed);
        if let Err(error) = sent {
            // Nobody hears it, nor says anything.
            tracing::debug!(?id, ?error, "a WebGL context went with its GPU process");
            self.lose(Loss::Gpu);
        }
    }

    /// Waits as long as `needs_more` says so of its state, or it is lost: none then.
    fn wait(&self, needs_more: impl Fn(&State) -> bool) -> Option<MutexGuard<'_, State>> {
        let state = self.state();
        let waits = |state: &mut State| state.loss.is_none() && needs_more(state);
        let waited = self.changed.wait_while(state, waits);
        let state = waited.unwrap_or_else(PoisonError::into_inner);
        state.loss.is_none().then_some(state)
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
    /// Why it draws nothing any more, and never will, once that is so.
    pub fn loss(&self) -> Option<Loss> {
        self.context.state().loss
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

    /// What it answers, once what it was sent before is done. None if it is lost.
    pub fn ask(&self, question: Question) -> Option<Answer> {
        self.wait_for_answer(WebGlMsg::Ask(question))
    }

    fn wait_for_answer(&self, question: WebGlMsg) -> Option<Answer> {
        self.context.state().asked = Asked::Waits;
        self.tell(question);
        let waits = |state: &State| matches!(state.asked, Asked::Waits);
        let mut state = self.context.wait(waits)?;
        match std::mem::take(&mut state.asked) {
            Asked::Answered(answer) => Some(answer),
            // It was waited for.
            Asked::Nothing | Asked::Waits => None,
        }
    }

    fn tell(&self, msg: WebGlMsg) {
        let time = self.all.used.get_next();
        self.context.used_at.store(time, Ordering::Relaxed);
        self.context.send(&*self.all.channel, msg);
    }
}

impl webgl::Gpu for WebGlContext {
    fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
        Self::run(self, batch);
    }

    fn show(&self) -> Option<WebGlPictureId> {
        Self::show(self)
    }

    fn ask(&self, question: Question) -> Option<Answer> {
        Self::ask(self, question)
    }

    fn loss(&self) -> Option<Loss> {
        Self::loss(self)
    }
}

impl Drop for WebGlContext {
    fn drop(&mut self) {
        // Before there may be another in its place.
        self.context.close(&*self.all.channel);
        let mut state = self.all.state();
        if state.contexts.remove(&self.context.id).is_none() {
            // Another has its place already.
            return;
        }
        let waiting = std::mem::take(&mut state.waiting);
        drop(state);
        for thread in waiting {
            (thread.news)();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crossbeam_channel::{Receiver, Sender, unbounded};
    use gfx::Size;
    use protocol::webgl::{
        Compiled, DrawingBufferAttributes, Limits, Log, ShaderId, WebGl2Limits, WebGlVersion,
    };

    use super::*;

    /// Longer than anything here takes on a machine as busy as it gets.
    const BUFFER: DrawingBufferAttributes = DrawingBufferAttributes {
        alpha: false,
        depth: true,
        stencil: true,
        antialias: false,
        premultiplied_alpha: true,
        is_preserved: true,
    };
    const TIMEOUT: Duration = Duration::from_secs(30);

    const SIZE: Size = Size::new(4, 3);
    const WANTED: Wanted = Wanted {
        version: WebGlVersion::Two,
        size: SIZE,
        buffer: BUFFER,
        may_take_place: true,
    };
    const CREATED: Created = Created {
        limits: Limits {
            max_texture_size: 5,
            ..Limits::LEAST
        },
        extensions: webgl::Extensions::NONE,
        webgl_2: Some(WebGl2Limits::LEAST),
        has_astc_hdr: false,
        has_coherent_planes: false,
        is_antialiased: true,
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
        /// Those of a main thread that hears no news.
        main: WebGlOfThread,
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
                main: contexts.of_main_thread(no_news()),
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
            self.create_of(&self.main)
        }

        fn create_of(&self, thread: &WebGlOfThread) -> WebGlContext {
            let made = self.answering(
                || thread.create(WANTED),
                |mut asked| {
                    if asked.msg == WebGlMsg::Close {
                        // Another gives way.
                        asked = self.next();
                    }
                    let version = WebGlVersion::Two;
                    assert_eq!(
                        asked.msg,
                        WebGlMsg::Create {
                            version,
                            size: SIZE,
                            buffer: BUFFER,
                        }
                    );
                    self.answers(asked.context, Answer::Created(Box::new(CREATED)));
                },
            );
            let (context, created) = made.unwrap();
            assert_eq!(created, CREATED);
            assert_eq!(context.loss(), None);
            context
        }
    }

    fn no_news() -> News {
        Arc::new(|| {})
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
            || one.ask(Question::Error),
            |asked| {
                assert_eq!(
                    (asked.context, asked.msg),
                    (id, WebGlMsg::Ask(Question::Error))
                );
                gpu.answers(others, Answer::Error(2));
                gpu.answers(id, Answer::Error(3));
            },
        );
        assert_eq!(error, Some(Answer::Error(3)));
        let (compiled, is_ok) = (ShaderId(8), true);
        let answer = gpu.answering(
            || one.ask(Question::Compiled(compiled)),
            |asked| {
                assert_eq!(asked.msg, WebGlMsg::Ask(Question::Compiled(compiled)));
                let log = Log::new("yes");
                gpu.answers(id, Answer::Compiled(Compiled { is_ok, log }));
            },
        );
        assert!(
            matches!(answer, Some(Answer::Compiled(compiled)) if compiled.log.as_str() == "yes")
        );
        // It is closed once.
        drop(one);
        let closed = gpu.next();
        assert_eq!((closed.context, closed.msg), (id, WebGlMsg::Close));
        gpu.says(id, WebGlClientMsg::Lost);
        assert_eq!(other.loss(), None);
        // One that says something else than that it was made is of no use.
        let made = gpu.answering(
            || gpu.main.create(WANTED),
            |asked| gpu.answers(asked.context, Answer::Error(0)),
        );
        assert_eq!(made.err(), Some(NoContext::Failed));
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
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
            || context.ask(Question::Error),
            |_| {
                gpu.contexts.gone(2);
                assert_eq!(context.loss(), None, "another's is over");
                gpu.contexts.gone(1);
            },
        );
        assert_eq!(error, None);
        assert_eq!(context.loss(), Some(Loss::Gpu));
        // As it isn't heard of yet.
        *gpu.channel.lock().unwrap() = Some(1);
        let context = gpu.create();
        *gpu.channel.lock().unwrap() = Some(2);
        assert_eq!(context.ask(Question::Error), None);
        assert_eq!(context.loss(), Some(Loss::Gpu));
        // Of the next one's, it is none.
        let context = gpu.contexts.0.add(2, true, &gpu.main.thread).unwrap();
        gpu.says(context.context.id, WebGlClientMsg::Lost);
        assert_eq!(context.loss(), None);
        *gpu.channel.lock().unwrap() = None;
        let none = gpu.main.create(WANTED);
        assert_eq!(none.err(), Some(NoContext::NoGpu));
        assert!(gpu.sent.try_recv().is_err());
    }

    /// A page that never lets go of its contexts can go on making them: the one that was
    /// used before all others is lost, and closed before there is another in its place.
    #[test]
    fn the_one_not_used_for_longest_gives_way() {
        let gpu = Gpu::new();
        let mut contexts: Vec<_> = (0..MAX_ACTIVE).map(|_| gpu.create()).collect();
        // Whatever it does counts.
        contexts[0].run(of_bytes(64));
        contexts[2].show();
        let ask = || contexts[1].ask(Question::Error);
        gpu.answering(ask, |_| {
            gpu.says(contexts[1].context.id, WebGlClientMsg::Lost);
        });
        assert_eq!(gpu.sent.try_iter().count(), 2);
        // One that is lost has no place.
        let another = gpu.create();
        assert!(contexts[2..].iter().all(|context| context.loss().is_none()));
        let made = gpu.answering(
            || gpu.main.create(WANTED).unwrap(),
            |closed| {
                let id = contexts[3].context.id;
                assert_eq!((closed.context, closed.msg), (id, WebGlMsg::Close));
                let asked = gpu.next();
                assert!(matches!(asked.msg, WebGlMsg::Create { .. }));
                gpu.answers(asked.context, Answer::Created(Box::new(CREATED)));
            },
        );
        let lost = contexts.iter().map(WebGlContext::loss);
        let expected = (0..MAX_ACTIVE).map(|at| match at {
            1 => Some(Loss::Gpu),
            3 => Some(Loss::TooMany),
            _ => None,
        });
        assert!(lost.eq(expected));
        // Nothing comes after that it is closed, nor that again.
        let lost = contexts.remove(3);
        lost.run(of_bytes(64));
        lost.context
            .send(&*gpu.contexts.0.channel, WebGlMsg::Show(0));
        assert_eq!((lost.show(), lost.ask(Question::Error)), (None, None));
        drop(lost);
        assert!(gpu.sent.try_recv().is_err());
        drop((another, made, contexts));
        assert!(gpu.contexts.0.state().contexts.is_empty());
    }

    /// A worker's take the place of none but its own, of which there are fewer.
    #[test]
    fn threads_leave_each_others_contexts_alone() {
        let gpu = Gpu::new();
        let workers = [(); 2].map(|()| gpu.contexts.of_worker(no_news()));
        let [first, second] = &workers;
        let of_main: Vec<_> = (0..MAX_ACTIVE).map(|_| gpu.create()).collect();
        let of = |worker| -> Vec<_> {
            let contexts = 0..MAX_ACTIVE_IN_WORKER;
            contexts.map(|_| gpu.create_of(worker)).collect()
        };
        let (of_first, of_second) = (of(first), of(second));
        let is_there = |context: &WebGlContext| context.loss().is_none();
        let all = of_main.iter().chain(&of_first).chain(&of_second);
        assert!(all.clone().all(is_there));
        let another = gpu.create_of(first);
        assert_eq!(of_first[0].loss(), Some(Loss::TooMany));
        assert_eq!(all.filter(|context| !is_there(context)).count(), 1);
        assert!(is_there(&another));
    }

    /// Whoever ends a worker needn't wait for the GPU process: what the worker waits for
    /// there is over, and it has nothing more of it.
    #[test]
    fn a_thread_that_ends_waits_no_more() {
        let gpu = Gpu::new();
        let worker = gpu.contexts.of_worker(no_news());
        let (context, of_main) = (gpu.create_of(&worker), gpu.create());
        let waits = worker.waits();
        let error = gpu.answering(|| context.ask(Question::Error), |_| waits.end());
        assert_eq!(error, None);
        assert_eq!((context.loss(), of_main.loss()), (Some(Loss::Gpu), None));
        assert_eq!(worker.create(WANTED).err(), Some(NoContext::Failed));
        assert!(gpu.sent.try_recv().is_err());
        // Also for one that has yet to be made.
        let worker = gpu.contexts.of_worker(no_news());
        let waits = worker.waits();
        let made = gpu.answering(|| worker.create(WANTED), |_| waits.end());
        assert_eq!(made.err(), Some(NoContext::Failed));
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
    }

    /// Who has a context hears once that it is lost, and who has none for want of room hears
    /// once that there may be some.
    #[test]
    fn who_draws_hears_the_news() {
        let gpu = Gpu::new();
        let (tell, told) = unbounded();
        let news = |name: &'static str| -> News {
            let tell = tell.clone();
            Arc::new(move || tell.send(name).unwrap())
        };
        let heard = || told.try_iter().collect::<Vec<_>>();
        let main = gpu.contexts.of_main_thread(news("main"));
        let worker = gpu.contexts.of_worker(news("worker"));
        let mut contexts: Vec<_> = (0..MAX_ACTIVE).map(|_| gpu.create_of(&main)).collect();
        let mut of_worker: Vec<_> = (0..MAX_ACTIVE_IN_WORKER)
            .map(|_| gpu.create_of(&worker))
            .collect();
        let polite = Wanted {
            may_take_place: false,
            ..WANTED
        };
        for thread in [&main, &worker, &worker] {
            let none = thread.create(polite);
            assert_eq!(none.err(), Some(NoContext::Failed));
        }
        assert!(heard().is_empty() && gpu.sent.try_recv().is_err());
        contexts.push(gpu.create_of(&main));
        assert_eq!(heard(), ["main"]);
        // What is lost is no room yet for who waits: its page may have another in its place.
        gpu.says(of_worker[1].context.id, WebGlClientMsg::Lost);
        gpu.says(of_worker[1].context.id, WebGlClientMsg::Lost);
        assert_eq!(heard(), ["worker"]);
        contexts.remove(0);
        assert!(heard().is_empty(), "another has its place");
        of_worker.remove(1);
        assert_eq!(heard(), ["main", "worker"]);
        contexts.pop();
        assert!(heard().is_empty(), "they were told");
    }

    /// One that can't be is closed, too, and there are never more than the GPU process
    /// lets a renderer have, however many of them are lost.
    #[test]
    fn there_are_so_many_at_a_time() {
        let gpu = Gpu::new();
        let lost = |_| {
            let context = gpu.create();
            gpu.says(context.context.id, WebGlClientMsg::Lost);
            context
        };
        let mut contexts: Vec<_> = (0..MAX_CONTEXTS).map(lost).collect();
        let (tell, told) = unbounded();
        let sent = gpu.sent.clone();
        let news = Arc::new(move || tell.send(sent.len()).unwrap());
        let none = gpu.contexts.of_worker(news).create(WANTED);
        assert_eq!(none.err(), Some(NoContext::Failed));
        assert!(gpu.sent.try_recv().is_err(), "it isn't even asked for");
        contexts.pop();
        // By then the GPU process has been told that there is room.
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [1]);
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
        let made = gpu.answering(
            || gpu.main.create(WANTED),
            |asked| gpu.says(asked.context, WebGlClientMsg::Lost),
        );
        assert_eq!(made.err(), Some(NoContext::Failed));
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
        contexts.push(gpu.create());
        // Those of a GPU process that has gone don't count.
        *gpu.channel.lock().unwrap() = Some(2);
        assert!(gpu.contexts.0.add(2, false, &gpu.main.thread).is_some());
    }
}

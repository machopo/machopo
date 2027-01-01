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
use compositor::{CanvasesOfWebGl, GpuCanvases};
use gfx::{ImageData, Size};
use ipc::endpoint::Platform;
use media::{LeftPixels, left_picture};
use protocol::control_channel::SendError;
use protocol::frame_sink_channel::VizChannel;
use protocol::webgl::{
    Answer, CanvasConversion, Created, FromWebGl, MAX_BATCH_BYTES, MAX_BYTES_ON_THE_WAY,
    MAX_CONTEXTS, PresentedRows, Question, SHOWN_ON_THE_WAY, TASK_ON_THE_WAY, ToWebGl,
    VideoConversion, WebGlClientMsg, WebGlContextId, WebGlMsg, WebGlPictureId, canvas_on_the_way,
    on_the_way,
};
use protocol::{BoundedBigBuffer, LocalFrameToken};
pub use webgl::{Loss, NoContext, Wanted};

use crate::video_decoder::TrackPicture;

/// How many of the main thread draw at once: each has pictures and a state of its own, and
/// pages make more without letting go of those they had (Blink's `kMaxGLActiveContexts`, and
/// WebKit's).
const MAX_ACTIVE: usize = 16;

/// How many of a worker do (Blink's `kMaxGLActiveContextsOnWorker`, and WebKit's).
const MAX_ACTIVE_IN_WORKER: usize = 4;

/// So much is on the way at least while two pictures are that were presented: who draws skips a
/// frame then, as Chromium's `CanvasResourceDispatcher` does (`kMaxPendingCompositorFrames`).
const IS_BEHIND: usize = 2 * SHOWN_ON_THE_WAY;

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
    /// One as it is `wanted`, and what its page is to know of it: once it is there. It is for
    /// the page in `local_root`, or for a shared worker, which is in none. Not on the IO
    /// thread, which hears of it.
    pub fn create(
        &self,
        wanted: Wanted,
        local_root: Option<LocalFrameToken>,
    ) -> Result<(WebGlContext, Created), NoContext> {
        let Self { all, thread } = self;
        let channel = all.channel.wait_for_webgl().ok_or(NoContext::NoGpu)?;
        let context = all.add(channel, wanted.may_take_place, thread);
        let context = context.ok_or(NoContext::Failed)?;
        let create = WebGlMsg::Create {
            version: wanted.version,
            size: wanted.size,
            buffer: wanted.buffer,
            local_root,
        };
        match context.wait_for_answer(create) {
            Some(Answer::Created(created)) => Ok((context, *created)),
            None if context.is_blocked() => Err(NoContext::Blocked),
            other => {
                tracing::warn!(context = ?context.opened, ?other, "it wasn't made");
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
    /// The thread waits no more, and its contexts do nothing more for it: as if they were
    /// lost, though what they presented stays.
    pub fn end(&self) {
        let state = self.all.state();
        self.thread.is_ended.store(true, Ordering::Relaxed);
        let its = |context: &&Arc<Context>| Arc::ptr_eq(&context.thread, &self.thread);
        let contexts: Vec<_> = state.contexts.values().filter(its).cloned().collect();
        drop(state);
        for context in contexts {
            context.state().is_ended = true;
            context.changed.notify_all();
        }
    }
}

impl InProcess {
    fn state(&self) -> MutexGuard<'_, ProcessState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Another one of `thread` at the other end of channel `channel`, which has yet to be
    /// told; if there may be one more there. It `may_take_place` of the thread's that wasn't
    /// used for longest, which is lost at once; or, if there are too many of all threads, of
    /// one that nobody draws with any more. Else the thread has news once there may be room.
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
        let (mut active, mut finished) = (Vec::new(), Vec::new());
        for context in of_channel {
            let State {
                loss, is_finished, ..
            } = *context.state();
            if is_finished {
                finished.push(context);
            } else if loss.is_none() && Arc::ptr_eq(&context.thread, thread) {
                active.push(context);
            }
        }
        let are_too_many = active.len() >= thread.most;
        let has_place = !are_too_many && count < MAX_CONTEXTS;
        let gives_way = if has_place {
            None
        } else {
            let could = if are_too_many { active } else { finished };
            let used_at = |context: &&Arc<Context>| context.used_at.load(Ordering::Relaxed);
            let last = could
                .into_iter()
                .filter(|_| may_take_place)
                .min_by_key(used_at);
            last.map(|last| last.id)
        };
        if !has_place && gives_way.is_none() {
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
        let all = Arc::clone(self);
        Some(WebGlContext {
            opened: Arc::new(Opened { all, context }),
            shown: AtomicSequenceNumber::default(),
            canvases: None,
        })
    }

    /// There may be room for one more: whoever there was none for hears.
    fn has_room(&self, mut state: MutexGuard<'_, ProcessState>) {
        let waiting = std::mem::take(&mut state.waiting);
        drop(state);
        for thread in waiting {
            (thread.news)();
        }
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
    /// There is more room, an answer, what it presented, or it is lost: whoever draws waits,
    /// and whoever reads.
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
    read: Read,
    loss: Option<Loss>,
    /// There never was one, as its site has none for now.
    is_blocked: bool,
    /// The thread that draws with it is to end, and waits no more.
    is_ended: bool,
    /// Nobody draws with it any more, but somebody has what it presented.
    is_finished: bool,
}

#[derive(Default)]
enum Asked {
    #[default]
    Nothing,
    /// Whoever draws waits for the answer.
    Waits,
    Answered(Answer),
}

/// As [`Asked`], of what it presented: the page's thread waits for that, which isn't always
/// the one that draws.
#[derive(Default)]
enum Read {
    #[default]
    Nothing,
    Waits,
    Told(Option<PresentedRows>),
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
            WebGlClientMsg::Presented(rows) => state.read = Read::Told(rows),
            WebGlClientMsg::Lost | WebGlClientMsg::Blocked => {
                state.is_blocked = msg == WebGlClientMsg::Blocked;
                drop(state);
                return self.lose(Loss::Gpu);
            }
        }
        drop(state);
        self.changed.notify_all();
    }

    /// It draws nothing any more, which whoever draws hears, whether it waits or not.
    fn lose(&self, loss: Loss) {
        let mut state = self.state();
        if state.loss.is_some() {
            return;
        }
        state.loss = Some(loss);
        drop(state);
        self.changed.notify_all();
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

    /// Whoever draws waits as long as `needs_more` says so of its state, till it is lost or
    /// the thread is to end: none then.
    fn wait(&self, needs_more: impl Fn(&State) -> bool) -> Option<MutexGuard<'_, State>> {
        self.wait_unless(|state| state.is_lost(), needs_more)
    }

    /// Waits as long as `needs_more` says so of its state, or `is_over`: none then.
    fn wait_unless(
        &self,
        is_over: impl Fn(&State) -> bool,
        needs_more: impl Fn(&State) -> bool,
    ) -> Option<MutexGuard<'_, State>> {
        let state = self.state();
        let waits = |state: &mut State| !is_over(state) && needs_more(state);
        let waited = self.changed.wait_while(state, waits);
        let state = waited.unwrap_or_else(PoisonError::into_inner);
        (!is_over(&state)).then_some(state)
    }
}

impl State {
    /// Whether it is for whoever draws.
    fn is_lost(&self) -> bool {
        self.loss.is_some() || self.is_ended
    }
}

/// One that the GPU process has till this is dropped.
struct Opened {
    all: Arc<InProcess>,
    context: Arc<Context>,
}

impl Opened {
    fn tell(&self, msg: WebGlMsg) {
        let time = self.all.used.get_next();
        self.context.used_at.store(time, Ordering::Relaxed);
        self.context.send(&*self.all.channel, msg);
    }
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.context.id.fmt(f)
    }
}

impl webgl::Presented for Opened {
    fn context(&self) -> WebGlContextId {
        self.context.id
    }

    fn read(&self, from: u32) -> Option<PresentedRows> {
        let _span = trace_event::trace_event!("WebGl::ReadPresented");
        let is_lost = |state: &State| state.loss.is_some();
        {
            let mut state = self.context.state();
            if is_lost(&state) {
                return None;
            }
            // Only the main thread has canvases that another draws on.
            state.read = Read::Waits;
        }
        self.tell(WebGlMsg::ReadPresented { from });
        let waits = |state: &State| matches!(state.read, Read::Waits);
        let mut state = self.context.wait_unless(is_lost, waits)?;
        match std::mem::take(&mut state.read) {
            Read::Told(rows) => rows,
            // It was waited for.
            Read::Nothing | Read::Waits => None,
        }
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        // Before there may be another in its place.
        self.context.close(&*self.all.channel);
        let mut state = self.all.state();
        // Another may have its place already.
        if state.contexts.remove(&self.context.id).is_some() {
            self.all.has_room(state);
        }
    }
}

/// One of the contexts, for whoever draws with it. The GPU process has none any more once
/// this is dropped, unless somebody has what it presented.
pub struct WebGlContext {
    // The page's thread has it as well once it is on a canvas there.
    opened: Arc<Opened>,
    /// Its pictures' numbers.
    shown: AtomicSequenceNumber<u64>,
    /// The canvases that are drawn with what it draws, and that its textures are made of, if
    /// the GPU process has them.
    canvases: Option<CanvasesOfWebGl>,
}

impl WebGlContext {
    /// Others may be drawn with what it draws by `canvases`, if there are any, and its
    /// textures be made of theirs.
    pub(crate) fn with_canvases(mut self, canvases: Option<Arc<GpuCanvases>>) -> Self {
        self.canvases = canvases.map(CanvasesOfWebGl::new);
        self
    }

    /// Why it draws nothing any more, and never will, once that is so.
    pub fn loss(&self) -> Option<Loss> {
        let state = self.opened.context.state();
        state.loss.or(state.is_ended.then_some(Loss::Gpu))
    }

    /// Whether there never was one, as its site has none for now.
    fn is_blocked(&self) -> bool {
        self.opened.context.state().is_blocked
    }

    /// Has it do what `batch` says ([`protocol::webgl::push`] writes it), after what it
    /// was sent before. If too much is on the way, this waits till there is room.
    pub fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
        if self.waits_for_room(on_the_way(batch.len())) {
            self.opened.tell(WebGlMsg::Commands(batch));
        }
    }

    /// Has it give what it drew till now to Viz, to be shown by the number that this gives:
    /// it isn't waited for, but the pictures before it may be, if they are too many. None if
    /// the context is lost.
    pub fn show(&self) -> Option<WebGlPictureId> {
        self.give_picture(WebGlMsg::Show)
    }

    fn give_picture(&self, give: impl FnOnce(u64) -> WebGlMsg) -> Option<WebGlPictureId> {
        if !self.waits_for_room(SHOWN_ON_THE_WAY) {
            return None;
        }
        let number = self.shown.get_next();
        self.opened.tell(give(number));
        Some(WebGlPictureId {
            context: self.opened.context.id,
            number,
        })
    }

    /// What it drew till now, of `size`, as an image to draw that the GPU process has, if it
    /// has room for that: it isn't waited for, but those before it may be, if the GPU has too
    /// many yet to draw. None too if the context is lost.
    pub fn snapshot(&self, size: Size) -> Option<ImageData> {
        let canvases = self.canvases.as_ref()?;
        canvases.picture(size, || self.give_picture(WebGlMsg::Copy))
    }

    /// Has it present what it drew till now, wherever its canvas is on the screen, once that
    /// is drawn: it isn't waited for, but those before it may be, if the GPU has too many yet
    /// to draw. None if the context is lost.
    pub fn present(&self) -> Option<()> {
        self.waits_for_room(SHOWN_ON_THE_WAY)
            .then(|| self.opened.tell(WebGlMsg::Present))
    }

    /// Has the GPU begin with what it was asked for till now, of which nothing is shown: it
    /// isn't waited for, but what tasks before had it draw may be, if there are too many.
    pub fn submit(&self) {
        if self.waits_for_room(TASK_ON_THE_WAY) {
            self.opened.tell(WebGlMsg::Submit);
        }
    }

    /// Has the picture that `image` is, if a decoder of this GPU process has it, be what
    /// textures get that are made of a video's. Whether it is.
    pub fn video(&self, image: &ImageData, conversion: VideoConversion) -> bool {
        let Some(LeftPixels::OnGpu(picture)) = left_picture(image).map(|picture| picture.pixels)
        else {
            return false;
        };
        let picture = picture.downcast_ref::<TrackPicture>();
        let id = picture.and_then(|picture| picture.id_by(self.opened.context.channel));
        let Some(id) = id else {
            return false;
        };
        if self.waits_for_room(on_the_way(0)) {
            // Whoever had it may be done with it by now: this has it till that is sent, by
            // the channel that says so of it, too.
            self.opened.tell(WebGlMsg::Video {
                picture: id,
                conversion,
            });
        }
        true
    }

    /// Has the picture that `image` is, if the GPU process has it for a canvas, be what
    /// textures get that are made of a canvas's. Whether it is.
    pub fn canvas(&self, image: &ImageData, conversion: CanvasConversion) -> bool {
        let Some(canvases) = &self.canvases else {
            return false;
        };
        canvases.give(image, |picture, size| {
            let has_room = self.waits_for_room(canvas_on_the_way(size));
            if has_room {
                self.opened.tell(WebGlMsg::Canvas {
                    picture,
                    size,
                    conversion,
                });
            }
            has_room
        })
    }

    /// Whether the GPU has yet to draw what two pictures count for, or more.
    pub fn is_behind(&self) -> bool {
        self.opened.context.state().on_the_way >= IS_BEHIND
    }

    /// Waits till `bytes` more may be on the way, and counts them. Not if it is lost.
    fn waits_for_room(&self, bytes: usize) -> bool {
        let has_no_room =
            |state: &State| state.on_the_way.saturating_add(bytes) > MAX_BYTES_ON_THE_WAY;
        let Some(mut state) = self.opened.context.wait(has_no_room) else {
            return false;
        };
        state.on_the_way = state.on_the_way.saturating_add(bytes);
        true
    }

    /// What it answers, once what it was sent before is done. None if it is lost.
    pub fn ask(&self, question: Question) -> Option<Answer> {
        if let Question::CanvasPixels(which) = &question {
            tracing::debug!(webgl_read = 1, ?which, "what WebGL drew read back");
        }
        self.wait_for_answer(WebGlMsg::Ask(question))
    }

    fn wait_for_answer(&self, question: WebGlMsg) -> Option<Answer> {
        let Opened { context, .. } = &*self.opened;
        context.state().asked = Asked::Waits;
        self.opened.tell(question);
        let waits = |state: &State| matches!(state.asked, Asked::Waits);
        let mut state = context.wait(waits)?;
        match std::mem::take(&mut state.asked) {
            Asked::Answered(answer) => Some(answer),
            // It was waited for.
            Asked::Nothing | Asked::Waits => None,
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

    fn present(&self) -> Option<()> {
        Self::present(self)
    }

    fn snapshot(&self, size: Size) -> Option<ImageData> {
        Self::snapshot(self, size)
    }

    fn submit(&self) {
        Self::submit(self);
    }

    fn video(&self, image: &ImageData, conversion: VideoConversion) -> bool {
        Self::video(self, image, conversion)
    }

    fn canvas(&self, image: &ImageData, conversion: CanvasConversion) -> bool {
        Self::canvas(self, image, conversion)
    }

    fn presented(&self) -> Arc<dyn webgl::Presented> {
        Arc::clone(&self.opened) as Arc<dyn webgl::Presented>
    }

    fn is_behind(&self) -> bool {
        Self::is_behind(self)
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
        if Arc::strong_count(&self.opened) == 1 {
            // It goes: nobody has what it presented, and only this could give it.
            return;
        }
        let Opened { all, context } = &*self.opened;
        self.opened.tell(WebGlMsg::Finish);
        context.state().is_finished = true;
        all.has_room(all.state());
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use compositor::GpuRasterLink;
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use gfx::VideoRotation;
    use protocol::gpu_raster::{GpuRasterClientMsg, GpuRasterMsg, ToGpuRaster};
    use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};
    use protocol::webgl::{
        Compiled, DrawingBufferAttributes, Limits, Log, ShaderId, WebGl2Limits, WebGlVersion,
    };

    use super::*;
    use crate::video_decoder::tests::left_on_gpu;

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
                || thread.create(WANTED, None),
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
                            local_root: None,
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

    /// A decoder's picture is told of by what its GPU process knows it by, and only there. All
    /// else is an image for the page's thread to read.
    #[test]
    fn a_videos_picture_is_told_of_where_it_is() {
        let gpu = Gpu::new();
        let context = gpu.create();
        let conversion = VideoConversion {
            color_space: YuvColorSpace {
                matrix: YuvMatrix::Bt709,
                range: YuvRange::Limited,
            },
            rotation: VideoRotation::Half,
            is_flipped: true,
        };
        let (picture, id) = left_on_gpu(1);
        let before = context.opened.context.state().on_the_way;
        assert!(context.video(&picture.image(), conversion));
        let told = WebGlMsg::Video {
            picture: id,
            conversion,
        };
        assert_eq!(gpu.next().msg, told);
        let after = context.opened.context.state().on_the_way;
        assert_eq!(after, before + on_the_way(0));

        let (of_another, _) = left_on_gpu(2);
        assert!(!context.video(&of_another.image(), conversion));
        let image = ImageData::decoded(Size::new(1, 1), vec![0; 4]);
        assert!(!context.video(&image, conversion));
        assert!(gpu.sent.try_recv().is_err());
    }

    /// One that counts for `bytes` on the way.
    fn of_bytes(bytes: usize) -> BoundedBigBuffer<MAX_BATCH_BYTES> {
        BoundedBigBuffer::try_new(vec![0; bytes - on_the_way(0)]).unwrap()
    }

    #[test]
    fn a_context_is_asked_and_hears_its_own_answer() {
        let gpu = Gpu::new();
        let (one, other) = (gpu.create(), gpu.create());
        let [id, others] = [&one, &other].map(|context| context.opened.context.id);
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
            || gpu.main.create(WANTED, None),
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
        let id = context.opened.context.id;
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
        let id = context.opened.context.id;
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

    /// A frame sink's channel to a GPU process, which keeps what it is told of canvases.
    struct ToCanvases(Arc<GpuCanvases>, Receiver<GpuRasterMsg>);

    impl ToCanvases {
        fn new() -> Self {
            let (sender, told) = unbounded();
            let link = GpuRasterLink::new(
                move |ToGpuRaster { msg, .. }| {
                    sender.send(msg).unwrap();
                    Ok(())
                },
                |_| unreachable!("nothing is recorded"),
            );
            let canvases = GpuCanvases::new(link, |_, _| None, |_| None, || ());
            canvases.told(GpuRasterClientMsg::On {
                image_bytes: 0,
                canvas_bytes: 1 << 20,
            });
            Self(canvases, told)
        }
    }

    /// What it drew is copied for other canvases by a number that no picture that is shown
    /// has, and they hear what is theirs then: nothing is, without them, or once it is lost,
    /// and nothing has to be copied that they have no room for.
    #[test]
    fn a_canvas_is_copied_for_others() {
        let gpu = Gpu::new();
        let ToCanvases(canvases, told) = &ToCanvases::new();
        let context = gpu.create();
        assert!(context.snapshot(SIZE).is_none());
        assert!(gpu.sent.try_recv().is_err());
        let context = context.with_canvases(Some(Arc::clone(canvases)));
        let id = context.opened.context.id;
        let shown = context.show().unwrap();
        assert_eq!(gpu.next().msg, WebGlMsg::Show(shown.number));
        let is_copied = || {
            // That the one before is let go of.
            told.try_iter().count();
            let image = context.snapshot(SIZE).unwrap();
            assert_eq!(image.decoded, Some(SIZE));
            let WebGlMsg::Copy(number) = gpu.next().msg else {
                panic!("it is to be copied");
            };
            match told.try_recv() {
                Ok(GpuRasterMsg::WebGl(made)) => {
                    let picture = WebGlPictureId {
                        context: id,
                        number,
                    };
                    assert_eq!((made.picture, made.size), (picture, SIZE));
                }
                msg => panic!("{msg:?}"),
            }
            number
        };
        let copied = [is_copied(), is_copied()];
        assert!(copied[0] != copied[1] && !copied.contains(&shown.number));
        assert_eq!(
            context.opened.context.state().on_the_way,
            3 * SHOWN_ON_THE_WAY
        );
        told.try_iter().count();
        assert!(context.snapshot(Size::new(1024, 1024)).is_none());
        gpu.says(id, WebGlClientMsg::Lost);
        assert!(context.snapshot(SIZE).is_none());
        assert!(gpu.sent.try_recv().is_err() && told.try_recv().is_err());
    }

    /// The context waits for the picture that another canvas has, which that is told to give it
    /// after. It counts for as much as it is, for which who draws waits.
    #[test]
    fn a_texture_is_made_of_another_canvas() {
        let gpu = Gpu::new();
        let ToCanvases(canvases, told) = &ToCanvases::new();
        let conversion = CanvasConversion {
            is_flipped: true,
            is_unpremultiplied: false,
        };
        let context = gpu.create();
        let others = CanvasesOfWebGl::new(Arc::clone(canvases));
        let image = others.picture(Size::new(200, 300), || {
            Some(WebGlPictureId {
                context: context.opened.context.id,
                number: 9,
            })
        });
        let image = image.unwrap();
        told.try_iter().count();
        assert!(!context.canvas(&image, conversion));
        let context = context.with_canvases(Some(Arc::clone(canvases)));
        let in_memory = ImageData::decoded(Size::new(1, 1), vec![0; 4]);
        assert!(!context.canvas(&in_memory, conversion));
        assert!(gpu.sent.try_recv().is_err());
        assert!(context.canvas(&image, conversion));
        let WebGlMsg::Canvas {
            picture,
            size,
            conversion: wanted,
        } = gpu.next().msg
        else {
            panic!("it is to wait for the picture");
        };
        assert_eq!((size, wanted), (Size::new(200, 300), conversion));
        match told.try_recv() {
            Ok(GpuRasterMsg::ForWebGl(given)) => assert_eq!(given.picture, picture),
            msg => panic!("{msg:?}"),
        }
        let bytes = 200 * 300 * 4;
        assert_eq!(context.opened.context.state().on_the_way, bytes);

        while context.opened.context.state().on_the_way + bytes <= MAX_BYTES_ON_THE_WAY {
            assert!(context.canvas(&image, conversion));
        }
        gpu.sent.try_iter().count();
        told.try_iter().count();
        std::thread::scope(|scope| {
            let waits = scope.spawn(|| context.canvas(&image, conversion));
            assert!(gpu.sent.recv_timeout(Duration::from_millis(20)).is_err());
            assert!(!waits.is_finished() && told.try_recv().is_err());
            // Nor does it wait any more once it is lost, which is no reason to read it.
            gpu.says(context.opened.context.id, WebGlClientMsg::Lost);
            assert!(waits.join().unwrap());
        });
        assert!(gpu.sent.try_recv().is_err() && told.try_recv().is_err());
    }

    /// What is presented is on the way till the GPU has drawn it: who draws hears when it is
    /// behind, and waits if it goes on all the same.
    #[test]
    fn who_presents_hears_that_the_gpu_is_behind() {
        let gpu = Gpu::new();
        let context = gpu.create();
        let id = context.opened.context.id;
        let of_one = SHOWN_ON_THE_WAY.try_into().unwrap();
        let is_drawn = || gpu.says(id, WebGlClientMsg::Taken { bytes: of_one });
        let mut was_behind = Vec::new();
        for _ in 0..4 {
            was_behind.push(context.is_behind());
            assert_eq!(context.present(), Some(()));
            assert_eq!(gpu.next().msg, WebGlMsg::Present);
        }
        assert_eq!(was_behind, [false, false, true, true]);
        std::thread::scope(|scope| {
            let presents = scope.spawn(|| context.present());
            let none = gpu.sent.recv_timeout(Duration::from_millis(20));
            assert!(none.is_err() && !presents.is_finished());
            is_drawn();
            assert_eq!(gpu.next().msg, WebGlMsg::Present);
            assert_eq!(presents.join().unwrap(), Some(()));
        });
        is_drawn();
        is_drawn();
        assert!(context.is_behind());
        is_drawn();
        assert!(!context.is_behind());
        gpu.says(id, WebGlClientMsg::Lost);
        assert_eq!(context.present(), None);
        assert!(gpu.sent.try_recv().is_err());
    }

    /// Tasks that show nothing are on the way as well, but more of them may be.
    #[test]
    fn who_shows_nothing_is_only_so_many_tasks_ahead() {
        let gpu = Gpu::new();
        let context = gpu.create();
        let id = context.opened.context.id;
        for task in 0..16 {
            assert_eq!(context.is_behind(), task >= 8, "{task}");
            context.submit();
            assert_eq!(gpu.next().msg, WebGlMsg::Submit);
        }
        std::thread::scope(|scope| {
            let submits = scope.spawn(|| context.submit());
            let none = gpu.sent.recv_timeout(Duration::from_millis(20));
            assert!(none.is_err() && !submits.is_finished());
            let bytes = TASK_ON_THE_WAY.try_into().unwrap();
            gpu.says(id, WebGlClientMsg::Taken { bytes });
            assert_eq!(gpu.next().msg, WebGlMsg::Submit);
            submits.join().unwrap();
            // Nor does it wait any more once it is lost, or say anything.
            let submits = scope.spawn(|| context.submit());
            gpu.says(id, WebGlClientMsg::Lost);
            submits.join().unwrap();
        });
        assert!(gpu.sent.try_recv().is_err());
    }

    /// Whoever has the canvas reads what is on it, whatever the one that draws waits for: also
    /// once that has ended, or nobody draws any more. It is there till both have let go.
    #[test]
    fn what_is_presented_is_there_for_who_has_the_canvas() {
        let gpu = Gpu::new();
        let worker = gpu.contexts.of_worker(no_news());
        let context = gpu.create_of(&worker);
        let id = context.opened.context.id;
        let presented = webgl::Gpu::presented(&context);
        assert_eq!(presented.context(), id);
        let rows = |byte| PresentedRows {
            size: SIZE,
            is_premultiplied: true,
            color_space: gfx::PredefinedColorSpace::Srgb,
            bytes: BoundedBigBuffer::try_new(vec![byte; 16]).unwrap(),
        };
        let reads = |from, told: Option<PresentedRows>| {
            let read = gpu.answering(
                || presented.read(from),
                |asked| {
                    let msg = WebGlMsg::ReadPresented { from };
                    assert_eq!((asked.context, asked.msg), (id, msg));
                    gpu.says(id, WebGlClientMsg::Presented(told.clone()));
                },
            );
            assert_eq!(read, told);
        };
        reads(0, Some(rows(1)));
        reads(2, None);
        // Each hears what it waits for.
        std::thread::scope(|scope| {
            let asks = scope.spawn(|| context.ask(Question::Error));
            assert_eq!(gpu.next().msg, WebGlMsg::Ask(Question::Error));
            reads(0, Some(rows(2)));
            assert!(!asks.is_finished());
            let read = scope.spawn(|| presented.read(1));
            assert_eq!(gpu.next().msg, WebGlMsg::ReadPresented { from: 1 });
            // The worker is to end: what it presented stays.
            worker.waits().end();
            assert_eq!(asks.join().unwrap(), None);
            assert!(!read.is_finished());
            gpu.says(id, WebGlClientMsg::Presented(Some(rows(3))));
            assert_eq!(read.join().unwrap(), Some(rows(3)));
        });
        assert_eq!((context.loss(), context.present()), (Some(Loss::Gpu), None));
        drop(context);
        assert_eq!(gpu.next().msg, WebGlMsg::Finish);
        reads(0, Some(rows(4)));
        gpu.says(id, WebGlClientMsg::Lost);
        assert_eq!(presented.read(0), None);
        drop(presented);
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
        assert!(gpu.contexts.0.state().contexts.is_empty());

        // The other way round.
        let context = gpu.create();
        drop(webgl::Gpu::presented(&context));
        assert!(gpu.sent.try_recv().is_err());
        drop(context);
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
        assert!(gpu.sent.try_recv().is_err());
    }

    /// One that nobody draws with counts for no thread, and gives way when there are too many
    /// of all.
    #[test]
    fn what_was_left_on_a_canvas_gives_way() {
        let gpu = Gpu::new();
        let left = |_| {
            let context = gpu.create();
            let presented = webgl::Gpu::presented(&context);
            drop(context);
            assert_eq!(gpu.next().msg, WebGlMsg::Finish);
            presented
        };
        let mut all: Vec<_> = (0..MAX_CONTEXTS - 1).map(left).collect();
        let context = gpu.create();
        // Whoever looks at one uses it.
        let read = gpu.answering(
            || all[0].read(0),
            |asked| gpu.says(asked.context, WebGlClientMsg::Presented(None)),
        );
        assert_eq!(read, None);
        let polite = Wanted {
            may_take_place: false,
            ..WANTED
        };
        assert_eq!(gpu.main.create(polite, None).err(), Some(NoContext::Failed));
        assert!(gpu.sent.try_recv().is_err());
        let another = gpu.create();
        let is_there = |id| gpu.contexts.0.state().contexts.contains_key(&id);
        let gone: Vec<_> = all.iter().map(|one| !is_there(one.context())).collect();
        assert_eq!(gone.iter().position(|is_gone| *is_gone), Some(1));
        assert_eq!(gone.iter().filter(|is_gone| **is_gone).count(), 1);
        assert_eq!((context.loss(), another.loss()), (None, None));
        assert_eq!(all[1].read(0), None);
        all.remove(1);
        assert!(gpu.sent.try_recv().is_err(), "it was closed");
        assert!(is_there(another.opened.context.id), "in its place");
    }

    /// The browser hears whose it is to be, and may say that there is none for its site: that is
    /// told, and there may be another.
    #[test]
    fn a_page_may_have_none() {
        let gpu = Gpu::new();
        let page = Some(LocalFrameToken([5; 16]));
        let mut its = None;
        let none = gpu.answering(
            || gpu.main.create(WANTED, page),
            |asked| {
                let WebGlMsg::Create { local_root, .. } = asked.msg else {
                    panic!("{asked:?}")
                };
                assert_eq!(local_root, page);
                its = Some(asked.context);
                gpu.says(asked.context, WebGlClientMsg::Blocked);
            },
        );
        assert_eq!(none.err(), Some(NoContext::Blocked));
        let closed = ToWebGl {
            context: its.unwrap(),
            msg: WebGlMsg::Close,
        };
        assert_eq!(gpu.next(), closed);
        gpu.create();
    }

    /// Nor does it take the place of one that draws.
    #[test]
    fn there_is_room_for_one_more_once_one_is_only_left_on_a_canvas() {
        let gpu = Gpu::new();
        let (news, heard) = unbounded();
        let news = Arc::new(move || news.send(()).unwrap());
        let worker = gpu.contexts.of_worker(news);
        let mut all: Vec<_> = (0..MAX_ACTIVE_IN_WORKER)
            .map(|_| gpu.create_of(&worker))
            .collect();
        let polite = Wanted {
            may_take_place: false,
            ..WANTED
        };
        assert_eq!(worker.create(polite, None).err(), Some(NoContext::Failed));
        let _presented = webgl::Gpu::presented(&all[0]);
        assert!(heard.try_recv().is_err());
        all.remove(0);
        heard.try_recv().unwrap();
        assert_eq!(gpu.next().msg, WebGlMsg::Finish);
        gpu.create_of(&worker);
        assert!(all.iter().all(|context| context.loss().is_none()));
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
        gpu.says(context.opened.context.id, WebGlClientMsg::Lost);
        assert_eq!(context.loss(), None);
        *gpu.channel.lock().unwrap() = None;
        let none = gpu.main.create(WANTED, None);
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
            gpu.says(contexts[1].opened.context.id, WebGlClientMsg::Lost);
        });
        assert_eq!(gpu.sent.try_iter().count(), 2);
        // One that is lost has no place.
        let another = gpu.create();
        assert!(contexts[2..].iter().all(|context| context.loss().is_none()));
        let made = gpu.answering(
            || gpu.main.create(WANTED, None).unwrap(),
            |closed| {
                let id = contexts[3].opened.context.id;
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
        lost.opened.tell(WebGlMsg::Show(0));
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
        assert_eq!(worker.create(WANTED, None).err(), Some(NoContext::Failed));
        assert!(gpu.sent.try_recv().is_err());
        // Also for one that has yet to be made.
        let worker = gpu.contexts.of_worker(no_news());
        let waits = worker.waits();
        let made = gpu.answering(|| worker.create(WANTED, None), |_| waits.end());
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
            let none = thread.create(polite, None);
            assert_eq!(none.err(), Some(NoContext::Failed));
        }
        assert!(heard().is_empty() && gpu.sent.try_recv().is_err());
        contexts.push(gpu.create_of(&main));
        assert_eq!(heard(), ["main"]);
        // What is lost is no room yet for who waits: its page may have another in its place.
        gpu.says(of_worker[1].opened.context.id, WebGlClientMsg::Lost);
        gpu.says(of_worker[1].opened.context.id, WebGlClientMsg::Lost);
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
            gpu.says(context.opened.context.id, WebGlClientMsg::Lost);
            context
        };
        let mut contexts: Vec<_> = (0..MAX_CONTEXTS).map(lost).collect();
        let (tell, told) = unbounded();
        let sent = gpu.sent.clone();
        let news = Arc::new(move || tell.send(sent.len()).unwrap());
        let none = gpu.contexts.of_worker(news).create(WANTED, None);
        assert_eq!(none.err(), Some(NoContext::Failed));
        assert!(gpu.sent.try_recv().is_err(), "it isn't even asked for");
        contexts.pop();
        // By then the GPU process has been told that there is room.
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [1]);
        assert_eq!(gpu.next().msg, WebGlMsg::Close);
        let made = gpu.answering(
            || gpu.main.create(WANTED, None),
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

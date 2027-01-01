//! A renderer process's WebGL contexts in the GPU process: the IO thread puts what
//! comes for each in line, and never waits, and the thread that draws does one message
//! of a context after another's, so that no page has all of it (Chromium's
//! `gpu::GpuChannel`, whose `CommandBufferStub`s have a sequence of its `Scheduler`'s
//! each).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use protocol::viz::{ChildProcessId, DecodedPictureId};
use protocol::webgl::{
    Answer, CanvasForWebGl, FromWebGl, MAX_BATCH_BYTES, MAX_BYTES_ON_THE_WAY, MAX_CONTEXTS,
    MAX_READ_BYTES, PresentedRows, SHOWN_ON_THE_WAY, TASK_ON_THE_WAY, ToWebGl, WebGlAsk,
    WebGlClientMsg, WebGlContextId, WebGlMsg, WebGlPictureId, canvas_on_the_way, on_the_way,
};
use protocol::{BoundedBigBuffer, LocalFrameToken};

use super::context::{Context, Over};
use super::sources::Left;
use super::{Allowed, Angle, InAngle, Place, WebGl};
use crate::canvases_for_webgl::{AwaitedCanvas, CanvasToGive};
use crate::picture_reader::{PictureToRead, read_rows};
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
    /// What gives each of them the canvases that it waits for, which the process is yet to
    /// say where they are. No more of a context's than may be on the way to it.
    canvases: HashMap<CanvasForWebGl, (WebGlContextId, CanvasToGive)>,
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
            canvases: HashMap::new(),
        }
    }

    /// Has a context do what the renderer says, in its turn.
    pub fn received(&mut self, msg: ToWebGl) -> Result<(), PastRoom> {
        let ToWebGl { context: id, msg } = msg;
        if let WebGlMsg::Create { local_root, .. } = msg {
            if self.contexts.len() >= MAX_CONTEXTS || self.contexts.contains_key(&id) {
                return Err(PastRoom);
            }
            let sequence = Arc::new(Sequence::new(id, &self.client, self.webgl.as_ref()));
            self.contexts.insert(id, Arc::clone(&sequence));
            sequence.add(msg)?;
            sequence.asks(local_root);
            return Ok(());
        }
        if msg == WebGlMsg::Close {
            self.contexts.remove(&id).ok_or(PastRoom)?.close();
            self.canvases.retain(|_, (context, _)| *context != id);
            return Ok(());
        }
        let sequence = self.contexts.get(&id).ok_or(PastRoom)?;
        let WebGlMsg::Canvas { picture, .. } = msg else {
            return sequence.add(msg);
        };
        if self.canvases.contains_key(&picture) {
            return Err(PastRoom);
        }
        let waits = Arc::downgrade(sequence);
        let (give, awaited) = CanvasToGive::new(move || {
            if let Some(sequence) = waits.upgrade() {
                sequence.needs_turn(sequence.line());
            }
        });
        sequence.add_with(msg, With::Canvas(awaited))?;
        self.canvases.insert(picture, (id, give));
        Ok(())
    }

    /// What gives `picture` to the context that waits for it, if one does yet.
    pub(crate) fn canvas(&mut self, picture: CanvasForWebGl) -> Option<CanvasToGive> {
        let (_, give) = self.canvases.remove(&picture)?;
        Some(give)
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

/// What is to be done, with what was promised of it, or what it is to be done with. Dropped
/// before it is, what it was to show never will be.
struct ToDo(WebGlMsg, With);

enum With {
    Nothing,
    Promise(Promise),
    /// The decoder doesn't have it back till then, though its client is done with it.
    Picture(PictureToRead),
    /// It isn't done before this is there, or it is known that it never will be.
    Canvas(Arc<AwaitedCanvas>),
}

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
    /// The browser hasn't said yet whether there may be one: it has no turn till then.
    is_asked_for: bool,
    /// It has, and the context is yet to be made.
    allowed: Option<Allowed>,
    /// Its client closed it, or it is lost: it does nothing any more.
    is_over: bool,
}

impl Line {
    /// Whether what is next has to wait for a canvas's picture, and all after it does for that.
    fn waits_for_canvas(&self) -> bool {
        let next = self.waiting.front();
        next.is_some_and(|ToDo(_, with)| matches!(with, With::Canvas(it) if !it.is_settled()))
    }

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

/// What a context had the GPU draw, and what it counts for on the way, till this is dropped,
/// as the GPU has drawn it: so long it is, for the client not to be ahead of the GPU by more
/// than there is room for.
pub(super) struct ToBeDrawn(Weak<Sequence>, usize);

impl Drop for ToBeDrawn {
    fn drop(&mut self) {
        if let Some(sequence) = self.0.upgrade() {
            sequence.took(self.1);
        }
    }
}

impl Sequence {
    fn new(id: WebGlContextId, client: &Arc<Client>, webgl: Option<&Arc<WebGl>>) -> Self {
        let place = |webgl: &Arc<WebGl>| Some((Arc::clone(webgl), webgl.line()?.place()?));
        let webgl = webgl.and_then(place);
        let line = Line {
            is_asked_for: webgl.is_some(),
            ..Line::default()
        };
        Self {
            id,
            client: Arc::clone(client),
            webgl,
            line: Mutex::new(line),
        }
    }

    pub(super) fn process(&self) -> ChildProcessId {
        self.client.process
    }

    /// The number by which the browser is asked for it: none if it can't be drawn.
    pub(super) fn ask(&self) -> Option<WebGlAsk> {
        let (_, place) = self.webgl.as_ref()?;
        Some(WebGlAsk(place.number))
    }

    /// Has the browser say whether there may be one, for a page in this local root.
    fn asks(self: &Arc<Self>, local_root: Option<LocalFrameToken>) {
        if let Some((webgl, _)) = &self.webgl
            && !webgl.ask(self, local_root)
        {
            self.lose();
        }
    }

    /// The browser says that there may be one, or it isn't `allowed`.
    pub(super) fn answered(self: &Arc<Self>, allowed: Option<Allowed>) {
        let Some(allowed) = allowed else {
            self.is_over(WebGlClientMsg::Blocked);
            return;
        };
        let mut line = self.line();
        line.is_asked_for = false;
        line.allowed = Some(allowed);
        self.needs_turn(line);
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `msg` is to be done after those before it, if there is room for it, with what it needs.
    fn add(self: &Arc<Self>, msg: WebGlMsg) -> Result<(), PastRoom> {
        let with = match msg {
            WebGlMsg::Show(number) | WebGlMsg::Copy(number) => {
                self.promise(number)?.map(With::Promise)
            }
            WebGlMsg::Video { picture, .. } => self.picture(picture).map(With::Picture),
            _ => None,
        };
        self.add_with(msg, with.unwrap_or(With::Nothing))
    }

    fn add_with(self: &Arc<Self>, msg: WebGlMsg, with: With) -> Result<(), PastRoom> {
        let to_do = ToDo(msg, with);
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

    /// The one that a decoder of the client's left on the GPU, if it is still there: one that
    /// went with its device isn't.
    fn picture(&self, id: DecodedPictureId) -> Option<PictureToRead> {
        let (webgl, _) = self.webgl.as_ref()?;
        let images = &webgl.images;
        images.decoded_picture_to_read(self.client.process, id)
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

    /// Lines up, if it isn't in line already, there may be one, and it waits for no canvas.
    fn needs_turn(self: &Arc<Self>, mut line: MutexGuard<'_, Line>) {
        if line.is_asked_for
            || line.waits_for_canvas()
            || std::mem::replace(&mut line.has_turn, true)
        {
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
        self.is_over(WebGlClientMsg::Lost);
    }

    /// It does nothing any more, and its client hears `why`.
    fn is_over(&self, why: WebGlClientMsg) {
        let mut line = self.line();
        let given_up = (std::mem::take(&mut line.waiting), line.allowed.take());
        line.is_over = true;
        drop(line);
        drop(given_up);
        self.withdraw();
        self.tell(why);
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
            ..
        } = angle;
        let (webgl, _) = self.webgl.as_ref().ok_or_else(there_is_none)?;
        let ToDo(msg, with) = to_do;
        let bytes = bytes_of(&msg);
        match msg {
            WebGlMsg::Create {
                version,
                size,
                buffer,
                local_root: _,
            } => {
                let its = InAngle {
                    context: None,
                    process: self.client.process,
                    sequence: Arc::downgrade(self),
                    read: None,
                    allowed: self.line().allowed.take(),
                };
                // Before it is made: if the driver gives it up already as it is, the browser
                // hears that before it hears that it is gone.
                contexts.insert(place.number, its);
                let images = Arc::clone(&webgl.images);
                let room = self.room(webgl, contexts, place);
                let made = Context::new(display, images, version, size, buffer, room);
                let (context, created) = made?;
                at(contexts, place)?.context = Some(context);
                self.answers(Answer::Created(Box::new(created)));
            }
            WebGlMsg::Commands(batch) => {
                let context = self.with_room(webgl, contexts, place)?;
                context.run(display, &batch)?;
                self.took(bytes);
            }
            WebGlMsg::Video { conversion, .. } => {
                let picture = match with {
                    With::Picture(picture) => Some(picture),
                    _ => None,
                };
                let context = self.with_room(webgl, contexts, place)?;
                context.takes_picture(display, Left::OnGpu(picture, conversion))?;
                self.took(bytes);
            }
            WebGlMsg::Canvas { conversion, .. } => {
                if let With::Canvas(canvas) = with {
                    let context = self.with_room(webgl, contexts, place)?;
                    context.takes_picture(display, Left::OnCanvas(canvas, conversion))?;
                }
                self.took(bytes);
            }
            WebGlMsg::Show(_) => {
                let image = at(contexts, place)?.context()?.show(display)?;
                if let With::Promise(promise) = with {
                    promise.keep(image);
                }
                self.took(bytes);
            }
            WebGlMsg::Copy(_) => {
                // A page may have as many as it likes of the same frame: it is counted till
                // Viz is done with it as well.
                let to_be_drawn = Arc::new(ToBeDrawn(Arc::downgrade(self), bytes));
                let image = at(contexts, place)?.context()?.copy(display)?;
                if let Some(gpu) = webgl.images.gpu().filter(|_| image.is_some()) {
                    presented.add(&gpu, Arc::clone(&to_be_drawn));
                }
                if let With::Promise(promise) = with {
                    promise.keep_counted(image, to_be_drawn);
                }
            }
            WebGlMsg::Present => {
                let context = at(contexts, place)?.context()?;
                let size = context.size();
                let to_be_drawn = ToBeDrawn(Arc::downgrade(self), bytes);
                let image = context.show(display)?;
                // There is none for a device that is gone, and nothing to wait for.
                if let Some(gpu) = webgl.images.gpu().filter(|_| image.is_some()) {
                    presented.add(&gpu, to_be_drawn);
                }
                let image = image.map(|image| (image, size));
                webgl.to_viz.present(self.context(), image);
            }
            WebGlMsg::Submit => {
                let fence = at(contexts, place)?.context()?.submit(display)?;
                let to_be_drawn = ToBeDrawn(Arc::downgrade(self), bytes);
                presented.submitted.push((fence, to_be_drawn));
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
            WebGlMsg::Finish => {
                let its = at(contexts, place)?;
                its.context = None;
                its.allowed = None;
            }
            // Never in line.
            WebGlMsg::Close => {}
        }
        Ok(())
    }

    /// The one at `place`, which knows how much of the GPU's memory it may have by now.
    fn with_room<'a>(
        &self,
        webgl: &WebGl,
        contexts: &'a mut HashMap<u64, InAngle>,
        place: &Place,
    ) -> Result<&'a mut Context, Over> {
        let room = self.room(webgl, contexts, place);
        let context = at(contexts, place)?.context()?;
        context.has_room(room);
        Ok(context)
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
        WebGlMsg::Video { .. } => on_the_way(0),
        WebGlMsg::Canvas { size, .. } => canvas_on_the_way(*size),
        WebGlMsg::Show(_) | WebGlMsg::Copy(_) | WebGlMsg::Present => SHOWN_ON_THE_WAY,
        WebGlMsg::Submit => TASK_ON_THE_WAY,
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
        let (webgl, place) = sequence.webgl.as_ref()?;
        // It has no turn as long as what is next waits for a canvas.
        let next = sequence.line().waiting.pop_front();
        if let Some(to_do) = next
            && let Err(over) = sequence.do_next(angle, place, to_do)
        {
            let Client {
                process, refuse, ..
            } = &*sequence.client;
            tracing::info!(?process, context = ?sequence.id, ?over, "viz: a WebGL context is lost");
            sequence.lose();
            match over {
                Over::Refused => refuse(),
                Over::GivenUp(why) if angle.is_lost() => webgl.was_reset(&why),
                Over::GivenUp(_) => {
                    let its = angle.contexts.get(&place.number);
                    if let Some(allowed) = its.and_then(|its| its.allowed.as_ref()) {
                        allowed.broke();
                    }
                }
                Over::Lost(_) => {}
            }
        }
        let mut line = sequence.line();
        if line.is_over {
            drop(line);
            angle.contexts.remove(&place.number);
            sequence.withdraw();
            return None;
        }
        // One that waits for a canvas lines up once that is settled.
        line.has_turn = !line.waiting.is_empty() && !line.waits_for_canvas();
        line.has_turn.then(|| {
            drop(line);
            Self(Some(Arc::clone(&sequence)))
        })
    }
}

/// Viz's device is gone, and all contexts are lost.
pub(super) fn lose_all(angle: &mut Angle) {
    // ANGLE's may have gone as well, of which it hears only as the GPU is to do something. The
    // browser does before it hears that they are gone.
    let mut contexts = angle.contexts.values_mut();
    let there = contexts.find_map(|its| Some((its.sequence.upgrade()?, its.context.as_mut()?)));
    if let Some((sequence, context)) = there {
        context.finish(&mut angle.display);
        if let Some((webgl, _)) = sequence.webgl.as_ref().filter(|_| angle.is_lost()) {
            webgl.was_reset("ANGLE's device went with Viz's");
        }
    }
    for its in std::mem::take(&mut angle.contexts).into_values() {
        drop(its.context);
        if let Some(sequence) = its.sequence.upgrade() {
            sequence.lose();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded, unbounded};
    use gfx::{Rect, Size, VideoRotation};
    use gl_angle::gl;
    use protocol::BoundedBigBuffer;
    use protocol::viz::{VideoDecoderId, VizHostMsg};
    use protocol::webgl::{
        BufferId, CanvasConversion, Command, DrawingBufferAttributes, FramebufferId, Part,
        PixelsOf, Plain, Question, Texels, TextureId, VideoConversion, WebGlVersion, push,
    };

    #[cfg(target_os = "linux")]
    use viz_platform::linux::test_decoder::HeldQueue;
    #[cfg(target_os = "macos")]
    use viz_platform::macos::test_decoder::HeldQueue;
    #[cfg(windows)]
    use viz_platform::windows::test_decoder::HeldQueue;

    use super::super::tests::{TIMEOUT, webgl_for, webgl_on, webgl_that_asks};
    use super::super::{Line as ToThread, PLACES, lock};
    use super::*;
    use crate::canvases_for_webgl::ForWebGl;
    use crate::canvases_for_webgl::tests::{canvas, uncounted};
    use crate::display::DirectRenderer;
    use crate::surface_aggregator::AggregatedFrame;
    use crate::webgl_images::PromisedImageLease;
    use crate::wgpu_renderer::drawing_tests::video::decoded::Textures;
    use crate::wgpu_renderer::drawing_tests::video::{HD, Picture};
    use crate::wgpu_renderer::{GpuSharedImages, WgpuRenderer, drawing_tests};

    const ONE: WebGlContextId = WebGlContextId(1);
    const OTHER: WebGlContextId = WebGlContextId(2);
    const QUARTER: usize = MAX_BYTES_ON_THE_WAY / 4;
    /// The page's that draws.
    const PAGE: Option<LocalFrameToken> = Some(LocalFrameToken([1; 16]));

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
            local_root: PAGE,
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
        // Each has it twice.
        assert_eq!(Arc::strong_count(&webgl.images), 2 + 4);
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

    /// The renderer is done with a picture once it has said that a video is of it: its decoder
    /// has it again only once it is drawn. One of another process's is none of its.
    #[test]
    fn a_videos_picture_is_there_till_it_is_drawn() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        let device = webgl.images.decoding_device().unwrap();
        let gray = Picture::solid(Size::new(8, 8), HD, [126, 128, 128]);
        let textures = &Textures::each(&device, &gray)[0];
        let (give_back, given_back) = bounded::<()>(0);
        let id = DecodedPictureId {
            decoder: VideoDecoderId(1),
            number: 1,
        };
        let leave = |of, held| {
            let whole = Rect::new(0, 0, 8, 8);
            let picture = device.picture(textures.planes(), whole, held).unwrap();
            webgl.images.add_decoded_picture(of, id, picture);
        };
        let video = WebGlMsg::Video {
            picture: id,
            conversion: VideoConversion {
                color_space: HD,
                rotation: VideoRotation::None,
                is_flipped: false,
            },
        };
        let texture = TextureId(1);
        let target = gl::GL_TEXTURE_2D;
        let framebuffer = FramebufferId(1);
        let made = [
            Command::CreateTexture { texture },
            Command::BindTexture {
                target,
                texture: Some(texture),
            },
            Command::TexImage {
                part: Part::All,
                target,
                level: 0,
                internal_format: gl::GL_RGBA.cast_signed(),
                size: [8, 8, 1],
                border: 0,
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                pixels: Texels::Picture,
            },
            Command::CreateFramebuffer { framebuffer },
            Command::BindFramebuffer {
                target: gl::GL_FRAMEBUFFER,
                framebuffer: Some(framebuffer),
            },
            Command::FramebufferTexture2D {
                target: gl::GL_FRAMEBUFFER,
                attachment: gl::GL_COLOR_ATTACHMENT0,
                texture_target: target,
                texture: Some(texture),
                level: 0,
            },
        ];
        let pixel = WebGlMsg::Ask(Question::Pixels(PixelsOf {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            format: gl::GL_RGBA,
            kind: gl::GL_UNSIGNED_BYTE,
            bytes: 4,
        }));
        let is = |process: &Process, pixel: [u8; 4]| match process.next() {
            (ONE, WebGlClientMsg::Answer(Answer::Pixels(pixels))) => {
                let near = pixels.bytes.iter().zip(pixel);
                assert!(
                    { near }.all(|(one, other)| one.abs_diff(other) <= 2),
                    "{pixels:?}"
                );
            }
            other => panic!("{other:?}"),
        };

        leave(ChildProcessId(8), None);
        process.send(ONE, video.clone()).unwrap();
        process.send(ONE, batch(&made)).unwrap();
        process.send(ONE, pixel.clone()).unwrap();
        is(&process, [0; 4]);

        leave(ChildProcessId(7), Some(give_back));
        let go_on = busy(&webgl);
        process.send(ONE, video).unwrap();
        webgl.images.release_decoded_picture(ChildProcessId(7), id);
        process.send(ONE, batch(&made[2..3])).unwrap();
        process.send(ONE, pixel).unwrap();
        let is_held = |given_back: &Receiver<()>| given_back.try_recv() == Err(TryRecvError::Empty);
        assert!(is_held(&given_back));
        drop(go_on);
        is(&process, [128, 128, 128, 255]);
        let gpu = webgl.images.gpu().unwrap();
        let deadline = Instant::now() + TIMEOUT;
        while gpu.still_reads() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!is_held(&given_back));
        assert!(process.refused.try_recv().is_err());
    }

    /// Its renderer hears of the room before there is none, and not of each message.
    /// The context is to have a canvas's picture of 8 by 8 by this number.
    fn of_canvas(number: u64) -> WebGlMsg {
        WebGlMsg::Canvas {
            picture: CanvasForWebGl(number),
            size: Size::new(8, 8),
            conversion: CanvasConversion {
                is_flipped: false,
                is_unpremultiplied: false,
            },
        }
    }

    /// A texture that is bound, of 16 by 8, and can be read.
    fn texture() -> WebGlMsg {
        let (texture, framebuffer) = (TextureId(1), FramebufferId(1));
        let target = gl::GL_TEXTURE_2D;
        batch(&[
            Command::CreateTexture { texture },
            Command::BindTexture {
                target,
                texture: Some(texture),
            },
            Command::TexImage {
                part: Part::All,
                target,
                level: 0,
                internal_format: gl::GL_RGBA.cast_signed(),
                size: [16, 8, 1],
                border: 0,
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                pixels: Texels::Zeros,
            },
            Command::CreateFramebuffer { framebuffer },
            Command::BindFramebuffer {
                target: gl::GL_FRAMEBUFFER,
                framebuffer: Some(framebuffer),
            },
            Command::FramebufferTexture2D {
                target: gl::GL_FRAMEBUFFER,
                attachment: gl::GL_COLOR_ATTACHMENT0,
                texture_target: target,
                texture: Some(texture),
                level: 0,
            },
        ])
    }

    /// The texture's columns from `x` on have the picture that there is.
    fn from_column(x: i32) -> WebGlMsg {
        batch(&[Command::TexSubImage {
            part: Part::All,
            target: gl::GL_TEXTURE_2D,
            level: 0,
            at: [x, 0, 0],
            size: [8, 8, 1],
            format: gl::GL_RGBA,
            kind: gl::GL_UNSIGNED_BYTE,
            pixels: Texels::Picture,
        }])
    }

    /// Its columns 7 and 8.
    fn columns() -> WebGlMsg {
        WebGlMsg::Ask(Question::Pixels(PixelsOf {
            x: 7,
            y: 0,
            width: 2,
            height: 1,
            format: gl::GL_RGBA,
            kind: gl::GL_UNSIGNED_BYTE,
            bytes: 8,
        }))
    }

    impl Process {
        /// `context` answers next, and with these pixels.
        fn has(&self, context: WebGlContextId, pixels: [[u8; 4]; 2]) {
            match self.next() {
                (of, WebGlClientMsg::Answer(Answer::Pixels(answer))) if of == context => {
                    assert_eq!(answer.bytes[..], *pixels.as_flattened());
                }
                other => panic!("{other:?}"),
            }
        }

        /// The process says where the canvas of this number is, which has one `color`.
        fn gives(&mut self, webgl: &WebGl, number: u64, color: [u8; 4]) {
            let give = self.contexts.canvas(CanvasForWebGl(number)).unwrap();
            let image = canvas(&webgl.images, Size::new(8, 8), &color.repeat(64));
            give.give(image, uncounted());
        }

        /// `context` is asked and answers more often than any other has anything to do.
        fn goes_on(&mut self, context: WebGlContextId) {
            for _ in 0..8 {
                self.send(context, WebGlMsg::Ask(Question::Error)).unwrap();
                assert_eq!(self.next(), (context, error(gl::GL_NO_ERROR)));
            }
        }
    }

    /// Till each canvas is there, or it is known that it won't be, all that the context was
    /// sent after waits, in its order. Others don't.
    #[test]
    fn a_context_waits_for_its_canvases_and_no_other_does() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        process.create(OTHER);
        process.send(ONE, texture()).unwrap();
        let pictures = |process: &mut Process, numbers: [u64; 2]| {
            for (number, x) in numbers.into_iter().zip([0, 8]) {
                process.send(ONE, of_canvas(number)).unwrap();
                process.send(ONE, from_column(x)).unwrap();
            }
            process.send(ONE, columns()).unwrap();
        };
        pictures(&mut process, [1, 2]);
        process.goes_on(OTHER);
        // The second is there first.
        process.gives(&webgl, 2, BLUE);
        process.goes_on(OTHER);
        process.gives(&webgl, 1, RED);
        process.has(ONE, [RED, BLUE]);
        // There before it is its turn.
        let go_on = busy(&webgl);
        pictures(&mut process, [3, 4]);
        process.gives(&webgl, 3, BLUE);
        process.gives(&webgl, 4, RED);
        drop(go_on);
        process.has(ONE, [BLUE, RED]);
        // One never will be: what it was for is as it was.
        pictures(&mut process, [5, 6]);
        process.gives(&webgl, 6, GREEN);
        process.goes_on(OTHER);
        drop(process.contexts.canvas(CanvasForWebGl(5)).unwrap());
        process.has(ONE, [BLUE, GREEN]);
        // Nobody waits for what was given, or what nobody asked for.
        for number in [5, 6, 7] {
            assert!(process.contexts.canvas(CanvasForWebGl(number)).is_none());
        }
        assert!(process.refused.try_recv().is_err());
    }

    /// Nothing is left of what it waited for then, and another of its process's waits on.
    #[test]
    fn a_context_is_closed_as_it_waits_for_a_canvas() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        for (context, number) in [(ONE, 1), (OTHER, 2)] {
            process.create(context);
            process.send(context, texture()).unwrap();
            process.send(context, of_canvas(number)).unwrap();
            process.send(context, from_column(0)).unwrap();
            process.send(context, columns()).unwrap();
        }
        // One that is given is the context's till it has it.
        let counted = ForWebGl::default();
        process.send(ONE, of_canvas(3)).unwrap();
        let image = canvas(&webgl.images, Size::new(8, 8), &RED.repeat(64));
        let left = Arc::downgrade(&image);
        let give = process.contexts.canvas(CanvasForWebGl(3)).unwrap();
        give.give(image, counted.hold(1, 1).unwrap());
        drop(give);
        assert!(left.upgrade().is_some() && counted.hold(1, 1).is_none());
        process.send(ONE, WebGlMsg::Close).unwrap();
        assert!(left.upgrade().is_none() && counted.hold(1, 1).is_some());
        assert!(process.contexts.canvas(CanvasForWebGl(1)).is_none());
        process.gives(&webgl, 2, RED);
        process.has(OTHER, [RED, [0; 4]]);
        // One whose process is gone.
        process.send(OTHER, of_canvas(4)).unwrap();
        process.send(OTHER, columns()).unwrap();
        let give = process.contexts.canvas(CanvasForWebGl(4)).unwrap();
        drop(process.contexts);
        none_is_left(&webgl);
        drop(give);
        assert!(process.said.try_recv().is_err());
    }

    /// Once all are lost, those that wait are too, and do nothing with what they are given.
    #[test]
    fn a_context_is_lost_as_it_waits_for_a_canvas() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        process.send(ONE, of_canvas(1)).unwrap();
        process.send(ONE, columns()).unwrap();
        webgl.lose_all();
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
        process.gives(&webgl, 1, RED);
        // Nor does it wait for any after that.
        process.send(ONE, of_canvas(2)).unwrap();
        process.gives(&webgl, 2, RED);
        process.create(OTHER);
        process.goes_on(OTHER);
        drop(process.contexts);
        none_is_left(&webgl);
    }

    /// A canvas counts for its pixels till it was made a texture's, and what there is no room
    /// for isn't waited for: nor is another by the number of one that is.
    #[test]
    fn so_many_canvases_are_on_the_way_at_a_time() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        let large = |number| {
            let mut msg = of_canvas(number);
            if let WebGlMsg::Canvas { size, .. } = &mut msg {
                *size = Size::new(2048, 2048);
            }
            msg
        };
        for number in 1..=4 {
            process.send(ONE, large(number)).unwrap();
        }
        assert_eq!(process.send(ONE, of_canvas(5)), Err(PastRoom));
        assert!(process.contexts.canvas(CanvasForWebGl(5)).is_none());
        for (number, color) in [(1, RED), (2, BLUE)] {
            process.gives(&webgl, number, color);
            process.is_drawn(ONE);
        }
        assert_eq!(process.send(ONE, of_canvas(3)), Err(PastRoom));
        process.send(ONE, of_canvas(5)).unwrap();
        assert!(process.contexts.canvas(CanvasForWebGl(3)).is_some());
        process.is_drawn(ONE);
    }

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
        let video = WebGlMsg::Video {
            picture: DecodedPictureId {
                decoder: VideoDecoderId(1),
                number: 1,
            },
            conversion: VideoConversion {
                color_space: HD,
                rotation: VideoRotation::None,
                is_flipped: false,
            },
        };
        assert_eq!(process.send(ONE, video.clone()), Err(PastRoom));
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
        // Whatever it was.
        process.send(ONE, of_bytes(QUARTER - 1)).unwrap();
        process.send(ONE, video).unwrap();
        let bytes = u32::try_from(QUARTER - 1 + on_the_way(0)).unwrap();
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

    /// A page may have the same copied again and again, as nothing of it is shown: each is on
    /// the way till the GPU has drawn it, and nobody has the picture any more, in whichever
    /// order.
    #[test]
    fn a_copy_is_on_the_way_till_nobody_has_it() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        for number in 1..=4 {
            process.send(ONE, WebGlMsg::Copy(number)).unwrap();
        }
        assert_eq!(process.send(ONE, WebGlMsg::Copy(5)), Err(PastRoom));
        let copies = [1, 2, 3, 4].map(|number| promised(&webgl, ONE, number));
        while !copies.iter().all(PromisedImageLease::is_settled) {
            webgl.to_viz.any_news.recv_timeout(TIMEOUT).unwrap();
        }
        webgl.images.gpu().unwrap().finish();
        assert!(copies.iter().all(|image| image.image().is_some()));
        assert!(process.said.recv_timeout(A_WHILE).is_err());
        let bytes = u32::try_from(QUARTER).unwrap();
        for copy in copies {
            drop(copy);
            assert_eq!(process.next(), (ONE, WebGlClientMsg::Taken { bytes }));
        }
        // It is promised once, as one that is shown.
        process.send(ONE, WebGlMsg::Show(6)).unwrap();
        assert_eq!(process.send(ONE, WebGlMsg::Copy(6)), Err(PastRoom));
        drop(promised(&webgl, ONE, 6));
        process.is_drawn(ONE);

        let gpu = webgl.images.gpu().unwrap();
        gpu.finish();
        let held = HeldQueue::new(&gpu.queue).unwrap();
        process.send(ONE, WebGlMsg::Copy(7)).unwrap();
        // Nobody can let go of it while the queue is held: that has the GPU do something.
        let (tell, on_the_gpu) = bounded(1);
        with(&webgl, move |angle| {
            tell.send(Arc::strong_count(&angle.presented.counted) - 1)
                .unwrap();
        });
        assert_eq!(on_the_gpu.recv_timeout(TIMEOUT), Ok(1));
        drop(held);
        drop(promised(&webgl, ONE, 7));
        process.is_drawn(ONE);
    }

    /// The page goes on with what it drew, as nothing of it is shown.
    #[test]
    fn what_is_copied_is_on_the_canvas_yet() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        let pixel = WebGlMsg::Ask(Question::CanvasPixels(PixelsOf {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            format: gl::GL_RGBA,
            kind: gl::GL_UNSIGNED_BYTE,
            bytes: 4,
        }));
        let mut red_after = |after| {
            process.send(ONE, after).unwrap();
            process.send(ONE, pixel.clone()).unwrap();
            loop {
                match process.next() {
                    (ONE, WebGlClientMsg::Taken { .. }) => {}
                    (ONE, WebGlClientMsg::Answer(Answer::Pixels(pixels))) => {
                        break pixels.bytes[0];
                    }
                    other => panic!("{other:?}"),
                }
            }
        };
        assert_eq!(red_after(cleared(1.0, 0.0)), 255);
        assert_eq!(red_after(WebGlMsg::Copy(1)), 255);
        drop(promised(&webgl, ONE, 1));
        assert_eq!(red_after(WebGlMsg::Show(2)), 0);
        drop(promised(&webgl, ONE, 2));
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
    const GREEN: [u8; 4] = [0, 255, 0, 255];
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
        assert_eq!(Arc::strong_count(&webgl.images), held - 2, "that is gone");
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

    /// What a task had drawn with nothing to show is on the way as well, till the GPU has drawn
    /// it, though nothing else is done meanwhile.
    #[test]
    fn a_task_that_shows_nothing_is_on_the_way_till_the_gpu_has_done_it() {
        const TASKS: usize = MAX_BYTES_ON_THE_WAY / TASK_ON_THE_WAY;
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        process.create(OTHER);
        let is_held = Arc::new(AtomicBool::new(false));
        let its = Arc::clone(&is_held);
        with(&webgl, |angle| angle.presented.is_held = its);
        // From here, for its thread not to have anything to do for that.
        let hold = |held| is_held.store(held, Ordering::Relaxed);
        let all_are_drawn = |process: &Process| {
            let taken = |_| match process.next() {
                (ONE, WebGlClientMsg::Taken { bytes }) => bytes as usize,
                other => panic!("{other:?}"),
            };
            let taken: usize = (0..4).map(taken).sum();
            assert_eq!(taken, MAX_BYTES_ON_THE_WAY);
        };
        for _ in 0..2 {
            hold(true);
            for _ in 0..TASKS {
                process.send(ONE, WebGlMsg::Submit).unwrap();
            }
            assert_eq!(process.send(ONE, WebGlMsg::Submit), Err(PastRoom));
            // The thread is done with them.
            process.send(OTHER, WebGlMsg::Ask(Question::Error)).unwrap();
            assert_eq!(process.next(), (OTHER, error(gl::GL_NO_ERROR)));
            assert!(process.said.recv_timeout(A_WHILE).is_err());
            hold(false);
            all_are_drawn(&process);
        }
        // It is lost meanwhile, and gone.
        hold(true);
        process.send(ONE, WebGlMsg::Submit).unwrap();
        process.send(ONE, WebGlMsg::Close).unwrap();
        hold(false);
        process.create(ONE);
        give_up(&webgl, &process, ONE);
        process.send(ONE, WebGlMsg::Submit).unwrap();
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
    }

    /// Nor does it take till there is nothing else to do.
    #[test]
    fn a_task_is_seen_to_be_done_though_there_is_always_more_to_do() {
        let (webgl, _device) = webgl();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.create(ONE);
        let go_on = busy(&webgl);
        with(&webgl, |angle| {
            angle.presented.is_held.store(true, Ordering::Relaxed);
        });
        process.send(ONE, WebGlMsg::Submit).unwrap();
        with(&webgl, |angle| {
            angle.presented.is_held.store(false, Ordering::Relaxed);
            // Not by having the context finish: Direct3D's fence may say it a little later.
            let [(fence, _)] = &angle.presented.submitted[..] else {
                panic!("{}", angle.presented.submitted.len())
            };
            let asked = Instant::now();
            while !fence.is_done() {
                assert!(asked.elapsed() < TIMEOUT);
                std::thread::yield_now();
            }
        });
        let (tell, told) = bounded(1);
        with(&webgl, move |angle| {
            tell.send(angle.presented.submitted.len()).unwrap();
        });
        drop(go_on);
        assert_eq!(told.recv_timeout(TIMEOUT).unwrap(), 0);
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
            local_root: None,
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
        let drawn: [fn() -> WebGlMsg; 6] = [
            || batch(&[]),
            || WebGlMsg::Show(1),
            || WebGlMsg::Present,
            || WebGlMsg::Submit,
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
        assert_eq!(Arc::strong_count(&webgl.images), 2 + 2);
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

        let on_line = |line: ToThread| Process::new(Some(webgl_on(line, GpuSharedImages::new())));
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

    /// WebGL whose browser is a test: what it is told, and how many hold on to the images as it
    /// is, of which each context is one. The last is to be kept meanwhile.
    fn asking() -> (Arc<WebGl>, Receiver<(VizHostMsg, usize)>, impl Sized) {
        let alone = drawing_tests::gpu();
        let images = GpuSharedImages::new();
        let size = Size::new(4, 4);
        let renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        let (tell, told) = unbounded();
        let held = Arc::downgrade(&images);
        let webgl = webgl_that_asks(images, move |msg| {
            // A test may be over before the thread has done all.
            tell.send((msg, held.strong_count())).ok();
        });
        (webgl, told, (renderer, alone))
    }

    /// The browser is asked next for one of `of`'s, in the page's local root.
    fn asked(told: &Receiver<(VizHostMsg, usize)>, of: ChildProcessId) -> WebGlAsk {
        match told.recv_timeout(TIMEOUT).unwrap() {
            (
                VizHostMsg::AsksForWebGl {
                    ask,
                    process,
                    local_root,
                },
                _,
            ) => {
                assert_eq!((process, local_root), (of, PAGE));
                ask
            }
            other => panic!("{other:?}"),
        }
    }

    /// All that the thread was given by now is done.
    fn is_done(webgl: &WebGl) {
        drop(busy(webgl));
        drop(busy(webgl));
    }

    /// Nothing is made or done till the browser has said that there may be one, and it hears
    /// once that it is gone, however that is.
    #[test]
    fn the_browser_is_asked_for_each() {
        let (webgl, told, _device) = asking();
        let none = Arc::strong_count(&webgl.images);
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        let is_gone = |ask| {
            let (msg, held) = told.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(msg, VizHostMsg::WebGlGone(ask));
            // What that drew with is gone already.
            assert_eq!(held, none);
        };
        let of = ChildProcessId(7);
        process.send(ONE, create()).unwrap();
        process
            .send(ONE, batch(&[Command::Clear { mask: 1 }]))
            .unwrap();
        let ask = asked(&told, of);
        is_done(&webgl);
        assert!(process.said.try_recv().is_err());
        assert_eq!(Arc::strong_count(&webgl.images), none);
        webgl.answered(ask, true);
        let created = process.next();
        assert!(matches!(
            created,
            (ONE, WebGlClientMsg::Answer(Answer::Created(_)))
        ));
        process.send(ONE, WebGlMsg::Ask(Question::Error)).unwrap();
        assert_eq!(process.next(), (ONE, error(gl::GL_INVALID_VALUE)));
        assert!(told.try_recv().is_err());
        process.send(ONE, WebGlMsg::Close).unwrap();
        is_gone(ask);

        // One that can't be made.
        webgl.memory_limit.set(1 << 20).unwrap();
        let mut too_large = create();
        if let WebGlMsg::Create { size, .. } = &mut too_large {
            *size = Size::new(1 << 10, 1 << 10);
        }
        process.send(ONE, too_large).unwrap();
        let ask = asked(&told, of);
        webgl.answered(ask, true);
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
        is_gone(ask);

        // The others that end one, each once.
        type End = fn(&mut Process, &WebGl);
        let ends: [End; 4] = [
            |process, _| process.send(ONE, WebGlMsg::Finish).unwrap(),
            |process, _| process.send(ONE, sent(vec![0x7F])).unwrap(),
            |_, webgl| webgl.lose_all(),
            |process, _| process.contexts = Process::new(None).contexts,
        ];
        for end in ends {
            let mut process = Process::new(Some(Arc::clone(&webgl)));
            process.send(ONE, create()).unwrap();
            let ask = asked(&told, of);
            webgl.answered(ask, true);
            process.next();
            end(&mut process, &webgl);
            is_gone(ask);
            drop(process);
            is_done(&webgl);
            assert!(told.try_recv().is_err());
        }
    }

    /// One that there may not be is lost, which says why, and does nothing of what it was sent.
    #[test]
    fn there_is_none_that_the_browser_refuses() {
        let (webgl, told, _device) = asking();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        process.send(ONE, create()).unwrap();
        process.send(ONE, WebGlMsg::Show(1)).unwrap();
        process.send(ONE, sent(vec![0x7F])).unwrap();
        let image = promised(&webgl, ONE, 1);
        assert!(!image.is_settled());
        webgl.answered(asked(&told, ChildProcessId(7)), false);
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Blocked));
        assert!(image.is_settled() && image.image().is_none());
        process.send(ONE, of_bytes(QUARTER)).unwrap();
        process.send(ONE, WebGlMsg::Close).unwrap();
        none_is_left(&webgl);
        assert!(process.said.try_recv().is_err() && process.refused.try_recv().is_err());
        assert!(told.try_recv().is_err(), "there never was one");
    }

    /// Its page may have closed it, or be gone, before the browser answers, or before the thread
    /// comes to make it.
    #[test]
    fn one_that_is_closed_before_it_is_there_is_gone_at_once() {
        let (webgl, told, _device) = asking();
        let of = ChildProcessId(7);
        let gone = |ask| {
            let (msg, _) = told.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(msg, VizHostMsg::WebGlGone(ask));
        };
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        for there_may_be in [true, false] {
            process.send(ONE, create()).unwrap();
            process.send(OTHER, create()).unwrap();
            let [ask, others] = [(); 2].map(|()| asked(&told, of));
            process.send(ONE, WebGlMsg::Close).unwrap();
            process.contexts = Process::new(Some(Arc::clone(&webgl))).contexts;
            none_is_left(&webgl);
            for ask in [ask, others] {
                webgl.answered(ask, there_may_be);
                if there_may_be {
                    gone(ask);
                }
            }
        }

        let go_on = busy(&webgl);
        process.send(ONE, create()).unwrap();
        let ask = asked(&told, of);
        webgl.answered(ask, true);
        process.send(ONE, WebGlMsg::Close).unwrap();
        drop(go_on);
        gone(ask);
        // Of one that nobody asked for it needn't be told that it is there.
        webgl.answered(WebGlAsk(u64::MAX), true);
        gone(WebGlAsk(u64::MAX));
        webgl.answered(WebGlAsk(u64::MAX), false);
        is_done(&webgl);
        assert!(process.said.try_recv().is_err() && told.try_recv().is_err());
    }

    /// Those that a process closed before they were answered count as well, and none of another's.
    #[test]
    fn a_process_asks_for_so_many_at_a_time() {
        let (webgl, told, _device) = asking();
        let new = |id| Process::of(ChildProcessId(id), Some(Arc::clone(&webgl)));
        let (mut process, mut another) = (new(7), new(8));
        let mut asks = Vec::new();
        for _ in 0..MAX_CONTEXTS {
            process.send(ONE, create()).unwrap();
            asks.push(asked(&told, ChildProcessId(7)));
            process.send(ONE, WebGlMsg::Close).unwrap();
        }
        process.send(ONE, create()).unwrap();
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
        another.send(ONE, create()).unwrap();
        webgl.answered(asked(&told, ChildProcessId(8)), true);
        assert!(matches!(
            another.next(),
            (ONE, WebGlClientMsg::Answer(Answer::Created(_)))
        ));
        webgl.answered(asks[5], false);
        process.send(OTHER, create()).unwrap();
        asked(&told, ChildProcessId(7));
    }

    /// The driver may give up one for what its page had it do, and go on with the others: the
    /// browser hears whose it was. If it is the GPU, it hears that the process can't go on.
    #[test]
    fn the_browser_hears_whose_context_the_driver_gave_up() {
        let (webgl, told, _device) = asking();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        let mut create = |id| {
            process.send(id, self::create()).unwrap();
            let ask = asked(&told, ChildProcessId(7));
            webgl.answered(ask, true);
            process.next();
            ask
        };
        let [one, _] = [ONE, OTHER].map(&mut create);
        give_up(&webgl, &process, ONE);
        process.send(ONE, batch(&[Command::Flush])).unwrap();
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
        for said in [VizHostMsg::WebGlBroke(one), VizHostMsg::WebGlGone(one)] {
            assert_eq!(told.recv_timeout(TIMEOUT).unwrap().0, said);
        }
        process.send(OTHER, WebGlMsg::Ask(Question::Error)).unwrap();
        assert_eq!(process.next(), (OTHER, error(gl::GL_NO_ERROR)));
        assert!(process.refused.try_recv().is_err() && told.try_recv().is_err());
    }

    /// Has ANGLE's thread do `task`.
    fn with(webgl: &WebGl, task: impl FnOnce(&mut Angle) + Send + 'static) {
        let line = webgl.line().unwrap();
        let task = super::super::Turn::Task(Box::new(task), line.place().unwrap());
        assert!(line.send(task));
    }

    /// The driver gives this one of `process`'s up, which nobody knows yet.
    fn give_up(webgl: &WebGl, process: &Process, id: WebGlContextId) {
        let of = Arc::downgrade(&process.contexts.contexts[&id]);
        with(webgl, move |angle| {
            let mut contexts = angle.contexts.values_mut();
            let its = contexts.find(|its| its.sequence.ptr_eq(&of)).unwrap();
            its.context.as_mut().unwrap().lose(&mut angle.display);
        });
    }

    /// The GPU was reset, till this is dropped.
    struct Reset(Arc<WebGl>);

    impl Reset {
        fn new(webgl: &Arc<WebGl>) -> Self {
            with(webgl, |angle| angle.is_lost = true);
            Self(Arc::clone(webgl))
        }
    }

    impl Drop for Reset {
        fn drop(&mut self) {
            with(&self.0, |angle| angle.is_lost = false);
        }
    }

    /// The browser hears that the GPU was reset while it still knows whose contexts there were,
    /// whether a context finds that it was or Viz does first.
    #[test]
    fn the_browser_hears_of_a_reset_before_all_are_gone() {
        let (webgl, told, _device) = asking();
        let mut process = Process::new(Some(Arc::clone(&webgl)));
        let [one, other] = [ONE, OTHER].map(|id| {
            process.send(id, create()).unwrap();
            let ask = asked(&told, ChildProcessId(7));
            webgl.answered(ask, true);
            process.next();
            ask
        });
        let next = || told.recv_timeout(TIMEOUT).unwrap().0;
        let was_reset = || matches!(next(), VizHostMsg::GpuFailed(_));

        let reset = Reset::new(&webgl);
        give_up(&webgl, &process, ONE);
        process.send(ONE, batch(&[Command::Flush])).unwrap();
        assert!(was_reset());
        assert_eq!(next(), VizHostMsg::WebGlGone(one));
        webgl.lose_all();
        assert!(was_reset());
        assert_eq!(next(), VizHostMsg::WebGlGone(other));
        drop(reset);
        assert_eq!(process.next(), (ONE, WebGlClientMsg::Lost));
        assert_eq!(process.next(), (OTHER, WebGlClientMsg::Lost));
        is_done(&webgl);
        assert!(told.try_recv().is_err());
    }
}

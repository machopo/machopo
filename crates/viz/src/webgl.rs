//! What draws WebGL in the GPU process: ANGLE, on a thread of its own that all pages
//! share, as Firefox's `CanvasRenderThread` and WebKit's `RemoteGraphicsContextGL` work
//! queue are (Chromium draws it on `CrGpuMain`, in turns with Viz). A driver compiles a
//! page's shaders in the call that first draws by them, which may take it seconds: the
//! window goes on meanwhile.

#[cfg(test)]
mod any_commands;
mod context;
mod contexts;
mod drawing_buffer;
mod extensions;
#[cfg(test)]
mod feedback;
#[cfg(test)]
mod framebuffers;
#[cfg(test)]
mod local_storage;
mod memory;
mod pictures;
mod sources;
#[cfg(test)]
mod textures;
#[cfg(test)]
mod volumes;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use base::SequenceNumber;
use gl_angle::{Display, Fence, Gpu};
#[cfg(windows)]
use media_platform::D3d11Device;
use protocol::LocalFrameToken;
use protocol::gpu_channel::WebGlDrivers;
use protocol::viz::{ChildProcessId, VizHostMsg, gpu_text};
use protocol::webgl::{MAX_CONTEXTS, MAX_CONTEXTS_IN_ALL, WebGlAsk};
#[cfg(target_os = "linux")]
use viz_platform::linux::{SharedTextures, VulkanDriver, gpu_memory, vulkan_driver};
#[cfg(target_os = "macos")]
use viz_platform::macos::{gpu_memory, registry_id};
#[cfg(windows)]
use viz_platform::windows::{gpu_memory, load_shader_compiler, open_d3d11_device};

use crate::gpu_context::GpuContext;
#[cfg(any(target_os = "linux", windows))]
use crate::gpu_driver_bug_list::draws_webgl;
use crate::gpu_watchdog::WatchedThread;
use crate::video_decoders::VideoDecoders;
use crate::webgl_images::{PromisedImage, WebGlImages};
use crate::wgpu_renderer::GpuSharedImages;

use context::Context;
pub use contexts::ClientWebGl;
use contexts::{Sequence, ToBeDrawn};
pub use pictures::{Picture, Pictures};

/// The thread's name.
pub(crate) const THREAD: &str = "WebGL";

/// Its stack: ANGLE and a driver's compiler go deep into a shader that is nested as far
/// as a page may nest one, and Firefox found a thread's usual 2 MiB too little for it.
const STACK_SIZE: usize = 4 * 1024 * 1024;

/// How many contexts there may be in the process, and tasks that wait. There is room in line
/// for each, so that whoever lines up never waits.
const PLACES: usize = MAX_CONTEXTS_IN_ALL;

/// How often it is seen whether the GPU has drawn what is presented, while there is nothing
/// else to do. Viz looks as well, as it draws a frame.
const LOOK_EVERY: Duration = Duration::from_millis(1);

/// Something to be done with ANGLE, on its thread.
type Task = Box<dyn FnOnce(&mut Angle) + Send>;

/// Who is in line for the thread.
enum Turn {
    Context(contexts::Turn),
    Task(Task, Place),
    /// All contexts there are by then are lost. It is said here that this is in line.
    LoseAll(Arc<AtomicBool>),
}

/// The way to the thread.
#[derive(Clone)]
struct Line {
    turns: SyncSender<Turn>,
    places: Arc<Mutex<Places>>,
    /// Whether [`Turn::LoseAll`] is in line.
    loses_all: Arc<AtomicBool>,
}

#[derive(Default)]
struct Places {
    numbers: SequenceNumber<u64>,
    taken: usize,
}

/// One that is taken till this is dropped: whoever lines up has one.
struct Place {
    /// No other's in the process, ever.
    number: u64,
    places: Arc<Mutex<Places>>,
}

impl Line {
    /// To the thread that takes the turns in what is returned.
    fn new() -> (Self, Receiver<Turn>) {
        const ALL: usize = PLACES.saturating_add(1);
        // The standard library's drops what is in it when nobody is left to do it. There is
        // room for `Turn::LoseAll` when all places are taken.
        let (turns, to_do) = sync_channel(ALL);
        let line = Self {
            turns,
            places: Arc::default(),
            loses_all: Arc::default(),
        };
        (line, to_do)
    }

    fn lose_all(&self) {
        if !self.loses_all.swap(true, Ordering::AcqRel) {
            // Not sent, there is no context left.
            self.send(Turn::LoseAll(Arc::clone(&self.loses_all)));
        }
    }

    /// None if all are taken.
    fn place(&self) -> Option<Place> {
        let mut places = lock(&self.places);
        if places.taken >= PLACES {
            return None;
        }
        places.taken = places.taken.saturating_add(1);
        Some(Place {
            number: places.numbers.get_next(),
            places: Arc::clone(&self.places),
        })
    }

    /// Whoever's `turn` it is has a place, and is in line only once. The turn is dropped
    /// if the thread is gone.
    fn send(&self, turn: Turn) -> bool {
        self.turns.try_send(turn).is_ok()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut places = lock(&self.places);
        places.taken = places.taken.saturating_sub(1);
    }
}

fn lock(places: &Mutex<Places>) -> MutexGuard<'_, Places> {
    places.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What only the thread touches.
struct Angle {
    display: Display,
    /// By the numbers of their places.
    contexts: HashMap<u64, InAngle>,
    presented: OnTheGpu,
    /// As if [`Display::is_lost`]: no test resets a GPU.
    #[cfg(test)]
    is_lost: bool,
}

impl Angle {
    /// Whether the GPU was reset, as far as ANGLE has seen.
    fn is_lost(&self) -> bool {
        #[cfg(test)]
        if self.is_lost {
            return true;
        }
        self.display.is_lost()
    }
}

/// What contexts presented, or asked for with nothing to show, and the GPU has yet to draw.
#[derive(Default)]
struct OnTheGpu {
    /// The last that was given something.
    gpu: Weak<GpuContext>,
    /// Cloned for each.
    counted: Arc<()>,
    /// What isn't presented, each with ANGLE's word for when it is done.
    submitted: Vec<(Fence, ToBeDrawn)>,
    /// As if the GPU were still at it.
    #[cfg(test)]
    is_held: Arc<AtomicBool>,
}

impl OnTheGpu {
    /// Drops `held` once `gpu` has drawn all that it was given till now.
    fn add(&mut self, gpu: &Arc<GpuContext>, held: impl Send + 'static) {
        self.gpu = Arc::downgrade(gpu);
        // What was shown last has Viz's queue wait for ANGLE. But on Linux that isn't
        // submitted through wgpu, which would say that all is done: it is asked of something
        // that comes after.
        #[cfg(not(target_os = "linux"))]
        {
            let submitting = gpu.submit_lock.lock();
            let _submitting = submitting.unwrap_or_else(PoisonError::into_inner);
            gpu.queue.submit([]);
        }
        gpu.drop_once_read((held, Arc::clone(&self.counted)));
    }

    /// Whether there is still something: nobody else may see that the GPU has drawn it.
    fn is_any(&mut self) -> bool {
        self.look();
        let is_counted = || Arc::strong_count(&self.counted) > 1;
        let gpu = is_counted().then(|| self.gpu.upgrade()).flatten();
        !self.submitted.is_empty() || gpu.is_some_and(|gpu| gpu.still_reads())
    }

    /// Lets go of what isn't presented and is drawn: nobody else ever does.
    fn look(&mut self) {
        #[cfg(test)]
        if self.is_held.load(Ordering::Relaxed) {
            return;
        }
        self.submitted.retain(|(fence, _)| !fence.is_done());
    }

    /// The next of `to_do`, once there is one.
    fn wait_for(&mut self, to_do: &Receiver<Turn>) -> Option<Turn> {
        while self.is_any() {
            match to_do.recv_timeout(LOOK_EVERY) {
                Err(RecvTimeoutError::Timeout) => {}
                next => return next.ok(),
            }
        }
        to_do.recv().ok()
    }
}

/// What one of a renderer process's contexts has here.
struct InAngle {
    /// None once nobody draws with it any more.
    context: Option<Context>,
    /// Whose it is.
    process: ChildProcessId,
    /// Whose turns are its.
    sequence: Weak<Sequence>,
    /// The picture of its that is being read, of which more rows are to be told.
    read: Option<Arc<PromisedImage>>,
    /// Till the context is gone.
    allowed: Option<Allowed>,
}

/// What tells the browser something.
type TellBrowser = Arc<dyn Fn(VizHostMsg) + Send + Sync>;

/// That the browser lets a context be there, which hears once this is dropped that it is
/// gone: if the process goes before, this context may be why.
struct Allowed {
    ask: WebGlAsk,
    tell_browser: TellBrowser,
}

impl Allowed {
    /// The driver gave the context up for what its page had it do.
    fn broke(&self) {
        (self.tell_browser)(VizHostMsg::WebGlBroke(self.ask));
    }
}

impl Drop for Allowed {
    fn drop(&mut self) {
        (self.tell_browser)(VizHostMsg::WebGlGone(self.ask));
    }
}

/// WebGL in this process: nothing till it is [opened](Self::open), and only the thread
/// touches ANGLE.
pub struct WebGl {
    images: Arc<GpuSharedImages>,
    to_viz: Arc<WebGlImages>,
    tell_browser: TellBrowser,
    // Whose contexts the browser was asked for and hasn't answered yet, by the numbers of
    // their places: they may be closed by then. Taken by the IO thread alone, which asks and
    // hears the answers. Nothing is done or told while it is held.
    asked: Mutex<HashMap<WebGlAsk, (ChildProcessId, Weak<Sequence>)>>,
    watched: WatchedThread,
    /// As much of the GPU's memory as a renderer process's contexts may have together, in
    /// bytes, once it is being opened.
    memory_limit: OnceLock<u64>,
    /// What may draw it, to be opened when there is something to draw.
    #[cfg(target_os = "macos")]
    drivers: OnceLock<WebGlDrivers>,
    /// The device that videos are decoded on, if there is one, to be opened with.
    #[cfg(windows)]
    decoders_device: OnceLock<Arc<D3d11Device>>,
    /// Once it is open, or being opened; none if it can't be.
    line: OnceLock<Option<Line>>,
}

impl WebGl {
    /// To be drawn on the GPU that `images` are on, for the Viz that looks at what is given
    /// `to_viz`, by a thread that is in and out of its tasks as `watched` says.
    /// `tell_browser` is told before the driver is opened, and again once it is: whoever
    /// hears of the process that it has gone then knows what it was doing. It is asked for
    /// each context, which is there once that is [answered](Self::answered), and told when the
    /// GPU is reset.
    pub fn new(
        images: Arc<GpuSharedImages>,
        to_viz: Arc<WebGlImages>,
        watched: WatchedThread,
        tell_browser: impl Fn(VizHostMsg) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let webgl = Arc::new(Self {
            images: Arc::clone(&images),
            to_viz,
            tell_browser: Arc::new(tell_browser),
            asked: Mutex::default(),
            watched,
            memory_limit: OnceLock::new(),
            #[cfg(target_os = "macos")]
            drivers: OnceLock::new(),
            #[cfg(windows)]
            decoders_device: OnceLock::new(),
            line: OnceLock::new(),
        });
        let near = Arc::downgrade(&webgl);
        images.on_new_device(move || {
            if let Some(webgl) = near.upgrade() {
                webgl.lose_all();
            }
        });
        webgl
    }

    /// Viz draws on another device than it did, and has none of the pictures any more: a
    /// page that isn't told would never draw its again (Chromium's GPU process loses all
    /// contexts with one, too).
    fn lose_all(&self) {
        // Not where that would open it.
        if let Some(Some(line)) = self.line.get() {
            line.lose_all();
        }
    }

    /// Has ANGLE and its driver opened, if that is one of `drivers` and good enough, and
    /// waits till they are: called once, when Viz has its device and before the process
    /// enters its sandbox, which has the driver's files out of reach. There is no WebGL
    /// if it can't be. On Windows the calling thread is the one that may open the driver.
    #[cfg(any(target_os = "linux", windows))]
    pub fn open(&self, drivers: WebGlDrivers) {
        let opening = self.start(drivers);
        let opened = opening.filter(|(_, is_open)| is_open.recv() == Ok(true));
        if let Some((line, _)) = opened
            && self.line.set(Some(line)).is_err()
        {
            tracing::error!("viz: WebGL was open already");
        }
    }

    /// [Opens](Self::open) ANGLE in a process whose `video_decoders`, if there are some, have
    /// their driver open.
    ///
    /// On Windows it draws by the device that they decode on, if they have one, as another on
    /// the same GPU would take each start of the browser some dozens of milliseconds and of
    /// megabytes. (Chromium has them decode on ANGLE's.) A decoder then waits while the driver
    /// compiles a shader; and if either has the device lost the other has none, though the
    /// sandbox lets neither have a new one in this process anyway.
    #[cfg_attr(
        not(windows),
        expect(
            unused_variables,
            reason = "only there have they a device of their own"
        )
    )]
    pub fn open_beside(&self, video_decoders: Option<&VideoDecoders>, drivers: WebGlDrivers) {
        #[cfg(windows)]
        if let Some(device) = video_decoders.and_then(VideoDecoders::d3d11_device) {
            // Only the first is opened with, and the others are said to be wrong there.
            self.decoders_device.get_or_init(|| device);
        }
        self.open(drivers);
    }

    /// Has ANGLE opened when the first task comes, if `drivers` may be: called once, when
    /// Viz has its device. The sandbox has within reach what that takes, which is some
    /// dozens of milliseconds, for whoever never sees a page with WebGL to be spared.
    #[cfg(target_os = "macos")]
    pub fn open(&self, drivers: WebGlDrivers) {
        if self.drivers.set(drivers).is_err() {
            tracing::error!("viz: WebGL was open already");
        } else if drivers != WebGlDrivers::Off {
            tracing::info!("viz: WebGL is opened once there is something to draw");
        }
    }

    /// Has `task` done with ANGLE after those before it, and doesn't wait for it. Whether
    /// it will be, as far as is known by now: not where there is no WebGL, or if too many
    /// wait. If there turns out to be none only as ANGLE is opened for it, it is dropped.
    pub fn post(&self, task: impl FnOnce(&mut Display) + Send + 'static) -> bool {
        self.line().is_some_and(|line| {
            let task = |angle: &mut Angle| task(&mut angle.display);
            let place = line.place();
            place.is_some_and(|place| line.send(Turn::Task(Box::new(task), place)))
        })
    }

    /// Asks the browser whether there may be the context of `sequence`, for the page that
    /// `process` has in this local root. Whether it is asked: not if too many of the process's
    /// wait for their answers, which it may have closed since.
    fn ask(&self, sequence: &Arc<Sequence>, local_root: Option<LocalFrameToken>) -> bool {
        let Some(ask) = sequence.ask() else {
            return false;
        };
        let process = sequence.process();
        let mut asked = self.asked();
        let its = asked.values().filter(|(other, _)| *other == process);
        if its.count() >= MAX_CONTEXTS {
            return false;
        }
        asked.insert(ask, (process, Arc::downgrade(sequence)));
        drop(asked);
        (self.tell_browser)(VizHostMsg::AsksForWebGl {
            ask,
            process,
            local_root,
        });
        true
    }

    /// The browser says whether there may be the context that it was asked for. It hears of
    /// each that there may be that it is gone, also if that was closed meanwhile.
    pub fn answered(&self, ask: WebGlAsk, there_may_be: bool) {
        let asked = self.asked().remove(&ask);
        let allowed = there_may_be.then(|| Allowed {
            ask,
            tell_browser: Arc::clone(&self.tell_browser),
        });
        if let Some(sequence) = asked.and_then(|(_, its)| its.upgrade()) {
            sequence.answered(allowed);
        }
    }

    fn asked(&self) -> MutexGuard<'_, HashMap<WebGlAsk, (ChildProcessId, Weak<Sequence>)>> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The GPU was reset, for `why`. ANGLE opens no other device where there is one that is
    /// lost, and the sandbox has the driver's files out of reach: the browser starts another
    /// process (as Chromium's GPU process ends itself then).
    fn was_reset(&self, why: &str) {
        tracing::warn!(why, "viz: WebGL can't go on in this process");
        (self.tell_browser)(VizHostMsg::GpuFailed(gpu_text(why)));
    }

    fn memory_limit(&self) -> u64 {
        self.memory_limit.get().copied().unwrap_or(u64::MAX)
    }

    #[cfg(any(target_os = "linux", windows))]
    fn line(&self) -> Option<&Line> {
        self.line.get()?.as_ref()
    }

    #[cfg(target_os = "macos")]
    fn line(&self) -> Option<&Line> {
        let drivers = *self.drivers.get()?;
        let start = || Some(self.start(drivers)?.0);
        self.line.get_or_init(start).as_ref()
    }

    /// Starts the thread, which opens ANGLE if one of `drivers` can draw WebGL for Viz to
    /// show, and then does what there is to do. It tells once whether it is open. None if
    /// it isn't even tried.
    fn start(&self, drivers: WebGlDrivers) -> Option<(Line, Receiver<bool>)> {
        if drivers == WebGlDrivers::Off {
            return None;
        }
        let gpu = self.images.gpu().ok_or("there is no GPU".to_owned());
        let started = gpu.and_then(|gpu| {
            let opening = Opening::begins(&self.tell_browser);
            #[cfg(not(windows))]
            let on = gpu_for_angle(&gpu, drivers)?;
            #[cfg(windows)]
            let on = gpu_for_angle(&gpu, self.decoders_device.get())?;
            // Half of it, for the other pages and what draws the window: no one page may have
            // it all. Of a GPU that doesn't say how much it has, as much as there is.
            let limit = gpu_memory(&gpu.adapter).map_or(u64::MAX, |bytes| bytes / 2);
            tracing::info!(limit, "viz: a process's WebGL may have so much memory");
            self.memory_limit.get_or_init(|| limit);
            start(on, self.watched.clone(), opening)
        });
        started.inspect_err(|why| there_is_none(why)).ok()
    }
}

fn there_is_none(why: &str) {
    tracing::info!(why, "viz: there is no WebGL");
}

/// While it is there a driver may be being opened, which it says as it begins and ends.
struct Opening(TellBrowser);

impl Opening {
    fn begins(tell_browser: &TellBrowser) -> Self {
        tell_browser(VizHostMsg::OpensWebGl(true));
        Self(Arc::clone(tell_browser))
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        (self.0)(VizHostMsg::OpensWebGl(false));
    }
}

/// Which GPU ANGLE is to draw WebGL on for Viz to sample it on `gpu`, if one of `drivers`
/// is its driver, or why none.
#[cfg(target_os = "linux")]
fn gpu_for_angle(gpu: &GpuContext, drivers: WebGlDrivers) -> Result<Gpu, String> {
    let driver = vulkan_driver(&gpu.adapter).ok_or("Viz doesn't draw by Vulkan")?;
    let on_the_cpu = gpu.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
    if !may_draw(&driver, on_the_cpu, drivers) {
        return Err(format!("not by {drivers:?} is {driver:?}"));
    }
    // Asked now, as nothing that is drawn could be shown.
    SharedTextures::new(&gpu.device, &gpu.queue, &gpu.submit_lock)?;
    Ok(Gpu::Uuid(driver.device_uuid))
}

/// Whether `driver`, which draws `on_the_cpu` or a GPU, is one of `drivers`, and good
/// enough.
#[cfg(target_os = "linux")]
fn may_draw(driver: &VulkanDriver, on_the_cpu: bool, drivers: WebGlDrivers) -> bool {
    let is_one = match drivers {
        WebGlDrivers::Off => false,
        WebGlDrivers::Gpu => !on_the_cpu,
        WebGlDrivers::Any => true,
    };
    is_one && draws_webgl(driver)
}

/// Which GPU ANGLE is to draw WebGL on for Viz to sample it on `gpu`, or why none. All of
/// Metal's are good enough, as far as is known: those that Chromium's
/// `software_rendering_list.json` has for macOS are older than Metal.
#[cfg(target_os = "macos")]
fn gpu_for_angle(gpu: &GpuContext, _: WebGlDrivers) -> Result<Gpu, String> {
    let id = registry_id(&gpu.device).ok_or("Viz doesn't draw by Metal")?;
    Ok(Gpu::RegistryId(id))
}

/// Which GPU ANGLE is to draw WebGL on for Viz to sample it on `gpu`, if its driver is good
/// enough, or why none: by the `decoders_device`, or one that is opened there for it, as only
/// this thread may have to. It may be WARP's, where there is no GPU, whichever drivers are
/// asked for: that is Windows' own, and Chromium has it draw WebGL too.
#[cfg(windows)]
fn gpu_for_angle(
    gpu: &GpuContext,
    decoders_device: Option<&Arc<D3d11Device>>,
) -> Result<Gpu, String> {
    let its = gpu.adapter.get_info();
    if !draws_webgl(&its) {
        return Err(format!("not by {}", its.name));
    }
    load_shader_compiler()?;
    match decoders_device {
        Some(device) => Ok(Gpu::Device(device.device().clone())),
        None => open_d3d11_device(&gpu.device).map(Gpu::Device),
    }
}

/// Starts the thread, which has ANGLE opened on `gpu` first and tells whether it is.
fn start(
    gpu: Gpu,
    watched: WatchedThread,
    opening: Opening,
) -> Result<(Line, Receiver<bool>), String> {
    let (line, to_do) = Line::new();
    let (tell, is_open) = sync_channel(1);
    std::thread::Builder::new()
        .name(THREAD.into())
        .stack_size(STACK_SIZE)
        .spawn(move || {
            let _part = base::memory::part(base::memory::Part::Canvas);
            let task = watched.task();
            let display = Display::open(gpu);
            drop(opening);
            // There is room for it, also if nobody waits.
            tell.send(display.is_ok()).ok();
            match display {
                Ok(display) => {
                    tracing::info!("viz: WebGL can be drawn");
                    run(display, &to_do, &task);
                }
                Err(err) => there_is_none(&format!("ANGLE: {err}")),
            }
        })
        .map_err(|err| format!("its thread didn't start: {err}"))?;
    Ok((line, is_open))
}

/// Does what there is to do, till whoever has it done is gone.
fn run(display: Display, to_do: &Receiver<Turn>, task: &crate::gpu_watchdog::Task<'_>) {
    let mut angle = Angle {
        display,
        contexts: HashMap::new(),
        presented: OnTheGpu::default(),
        #[cfg(test)]
        is_lost: false,
    };
    let mut in_line = VecDeque::new();
    let next = |in_line: &mut VecDeque<_>, presented: &mut OnTheGpu| {
        presented.look();
        let next = in_line.pop_front();
        task.idle(|| next.or_else(|| presented.wait_for(to_do)))
    };
    while let Some(next) = next(&mut in_line, &mut angle.presented) {
        let again = match next {
            Turn::Context(turn) => turn.take(&mut angle).map(Turn::Context),
            Turn::Task(task, _place) => {
                task(&mut angle);
                None
            }
            Turn::LoseAll(is_in_line) => {
                is_in_line.store(false, Ordering::Release);
                contexts::lose_all(&mut angle);
                None
            }
        };
        // Who has more to do goes behind those that came meanwhile.
        in_line.extend(to_do.try_iter().chain(again));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use crossbeam_channel::bounded;
    #[cfg(windows)]
    use protocol::video_decoder::DecodedBy;
    use viz_platform::DeviceNeeds;

    use super::*;
    use crate::wgpu_renderer::{WgpuRenderer, drawing_tests};

    /// Longer than anything here takes on a machine as busy as it gets.
    pub(super) const TIMEOUT: Duration = Duration::from_secs(30);

    /// WebGL for the Viz that `images` are of, by the thread that has ANGLE: these tests'
    /// one, as a process has one. For who holds `drawing_tests::gpu`.
    pub(crate) fn webgl_for(images: Arc<GpuSharedImages>) -> Arc<WebGl> {
        webgl_on(line(), images)
    }

    /// The same by the thread at the end of `line`, for a browser that lets each context be
    /// there.
    pub(super) fn webgl_on(line: Line, images: Arc<GpuSharedImages>) -> Arc<WebGl> {
        let itself = Arc::new(OnceLock::<Weak<WebGl>>::new());
        let asked = Arc::clone(&itself);
        let webgl = new_on(line, images, move |msg| {
            let webgl = asked.get().and_then(Weak::upgrade);
            if let (Some(webgl), VizHostMsg::AsksForWebGl { ask, .. }) = (webgl, msg) {
                webgl.answered(ask, true);
            }
        });
        itself.set(Arc::downgrade(&webgl)).unwrap();
        webgl
    }

    /// What [`webgl_for`] gives, for the browser that is told so.
    pub(crate) fn webgl_that_asks(
        images: Arc<GpuSharedImages>,
        tell_browser: impl Fn(VizHostMsg) + Send + Sync + 'static,
    ) -> Arc<WebGl> {
        new_on(line(), images, tell_browser)
    }

    fn new_on(
        line: Line,
        images: Arc<GpuSharedImages>,
        tell_browser: impl Fn(VizHostMsg) + Send + Sync + 'static,
    ) -> Arc<WebGl> {
        let watched = WatchedThread::default();
        let webgl = WebGl::new(images, Arc::default(), watched, tell_browser);
        #[cfg(target_os = "macos")]
        webgl.drivers.set(WebGlDrivers::Any).unwrap();
        assert!(webgl.line.set(Some(line)).is_ok());
        webgl
    }

    /// The way to the thread that has these tests' ANGLE.
    fn line() -> Line {
        // Not all of `WebGl`, which would hold on to Viz's device.
        static ANGLE: OnceLock<Line> = OnceLock::new();
        let line = || {
            let images = GpuSharedImages::new();
            let size = gfx::Size::new(1, 1);
            let _renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
            // As in the GPU process.
            #[cfg(windows)]
            let decoders = video_decoders(&images);
            let webgl = WebGl::new(images, Arc::default(), WatchedThread::default(), |_| {});
            #[cfg(windows)]
            webgl.open_beside(Some(&decoders), WebGlDrivers::Any);
            #[cfg(not(windows))]
            webgl.open(WebGlDrivers::Any);
            webgl.line().unwrap().clone()
        };
        ANGLE.get_or_init(line).clone()
    }

    /// The GPU's for the Viz that `images` are of, with their driver open. They aren't given
    /// anything to decode here.
    #[cfg(windows)]
    fn video_decoders(images: &Arc<GpuSharedImages>) -> Arc<VideoDecoders> {
        let factory = Box::new(crate::D3dVideoDecoders::default());
        let decoders = VideoDecoders::new(images.clone(), DecodedBy::Hardware, factory, |_| {});
        decoders.open_driver();
        decoders
    }

    /// What `task` gives, done on the thread that has ANGLE, as [`webgl_for`] says.
    pub(super) fn with_angle<R: Send + 'static>(
        task: impl FnOnce(&mut Display) -> R + Send + 'static,
    ) -> R {
        let webgl = webgl_for(GpuSharedImages::new());
        let (done, was_done) = bounded(1);
        // The thread goes on for the other tests, whatever this one finds.
        assert!(webgl.post(move |display| {
            let given = catch_unwind(AssertUnwindSafe(|| task(display)));
            done.send(given).unwrap();
        }));
        let given = was_done.recv().unwrap();
        given.unwrap_or_else(|panic| {
            // What that thread prints is told of the test that began it, not of this one.
            let text = panic.downcast_ref::<String>().map(String::as_str);
            let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
            eprintln!(
                "on the thread that has ANGLE: {}",
                text.unwrap_or("a panic")
            );
            resume_unwind(panic)
        })
    }

    /// All of it in one test, in a process of its own: a process has one ANGLE.
    #[test]
    fn tasks_are_done_in_turn_on_the_thread_that_has_angle() {
        const INSIDE: &str = "VIZ_TEST_ALONE";
        if std::env::var_os(INSIDE).is_none() {
            let name = "webgl::tests::tasks_are_done_in_turn_on_the_thread_that_has_angle";
            let mut alone = Command::new(std::env::current_exe().unwrap());
            alone
                .args(["--exact", "--nocapture", name])
                .env(INSIDE, "1");
            assert!(alone.status().unwrap().success());
            return;
        }
        let _gpu = drawing_tests::gpu();
        let images = GpuSharedImages::new();
        let (say, said) = crossbeam_channel::unbounded();
        let watched = WatchedThread::watched();
        let new = || {
            let say = say.clone();
            WebGl::new(
                Arc::clone(&images),
                Arc::default(),
                watched.clone(),
                move |msg| {
                    let VizHostMsg::OpensWebGl(opens) = msg else {
                        panic!("{msg:?}")
                    };
                    // That is an error once it is open.
                    let is_open = !opens && Display::open(Gpu::Any).is_err();
                    say.send((opens, is_open)).unwrap();
                },
            )
        };
        let opened = [(true, false), (false, true)];
        let limit = || {
            let gpu = GpuContext::shared(None, &DeviceNeeds::default()).unwrap();
            let memory = gpu_memory(&gpu.adapter).unwrap();
            assert!(((1 << 27)..(1 << 40)).contains(&memory), "{memory}");
            memory / 2
        };
        // Viz has no device yet.
        let webgl = new();
        assert!(!webgl.post(|_| panic!("done")));
        webgl.open(WebGlDrivers::Any);
        assert!(!webgl.post(|_| panic!("done")));

        let size = gfx::Size::new(1, 1);
        let _renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        let webgl = new();
        webgl.open(WebGlDrivers::Off);
        assert!(!webgl.post(|_| panic!("done")));
        assert!(said.is_empty(), "nothing was opened");

        let webgl = new();
        webgl.open(WebGlDrivers::Any);
        if cfg!(target_os = "macos") {
            assert!(webgl.line.get().is_none(), "there is nothing to draw yet");
            assert!(webgl.post(|_| {}));
            let wait = || said.recv_timeout(TIMEOUT).unwrap();
            assert_eq!([wait(), wait()], opened);
            assert_eq!(webgl.memory_limit(), limit());
        } else {
            assert_eq!(said.try_iter().collect::<Vec<_>>(), opened);
            assert_eq!(webgl.memory_limit(), limit());
        }
        let (done, was_done) = crossbeam_channel::unbounded();
        for n in 0..100 {
            let done = done.clone();
            assert!(webgl.post(move |display| {
                let mut context = display.create_context(gl_angle::WebGl::One).unwrap();
                display.make_current(&mut context).unwrap();
                let thread = std::thread::current().name().map(str::to_owned);
                done.send((n, thread)).unwrap();
            }));
        }
        for n in 0..100 {
            let next = was_done.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(next, (n, Some(THREAD.to_owned())));
        }

        // A watchdog sees it in a task, and out of it when it has nothing to do.
        let (go_on, goes_on) = bounded(0);
        assert!(webgl.post(move |_| goes_on.recv().unwrap()));
        go_on.send_timeout((), TIMEOUT).unwrap();
        let (at_it, is_at_it) = bounded(0);
        let (go_on, goes_on) = bounded(0);
        assert!(webgl.post(move |_| {
            at_it.send(()).unwrap();
            goes_on.recv().unwrap();
        }));
        is_at_it.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(watched.count() % 2, 1);
        go_on.send_timeout((), TIMEOUT).unwrap();
        let asked = Instant::now();
        while watched.count() % 2 == 1 {
            assert!(asked.elapsed() < TIMEOUT, "it has nothing to do");
            std::thread::yield_now();
        }

        // It has more room for a deep call than a thread's usual 2 MiB.
        let (done, was_done) = bounded(1);
        assert!(webgl.post(move |_| {
            goes_down(3 * 1024 * 1024);
            done.send(()).unwrap();
        }));
        was_done.recv_timeout(TIMEOUT).unwrap();

        // There is one ANGLE in a process. What was to be done with another is dropped.
        let other = new();
        other.open(WebGlDrivers::Any);
        let (done, was_done) = bounded::<()>(1);
        let is_taken = other.post(move |_| done.send(()).unwrap());
        assert_eq!(is_taken, cfg!(target_os = "macos"));
        let dropped = crossbeam_channel::RecvTimeoutError::Disconnected;
        assert_eq!(was_done.recv_timeout(TIMEOUT), Err(dropped));
        assert!(!other.post(|_| panic!("done")));
        assert!(said.try_iter().eq(opened));
    }

    /// Takes so many bytes of the stack at once.
    fn goes_down(bytes: usize) {
        let mut taken = [0_u8; 64 * 1024];
        std::hint::black_box(&mut taken);
        if let Some(rest) = bytes.checked_sub(taken.len()) {
            goes_down(rest);
        }
        std::hint::black_box(&mut taken);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn angle_draws_on_vizs_gpu() {
        let _gpu = drawing_tests::gpu();
        let gpu = GpuContext::shared(None, &DeviceNeeds::default()).unwrap();
        let id = registry_id(&gpu.device).unwrap();
        for drivers in [WebGlDrivers::Any, WebGlDrivers::Gpu] {
            assert_eq!(gpu_for_angle(&gpu, drivers), Ok(Gpu::RegistryId(id)));
        }
    }

    /// By the one that videos are decoded on, if there is one, or else by one of its own.
    #[cfg(windows)]
    #[test]
    fn angle_draws_by_a_device_that_is_open() {
        use crate::PictureDecoderFactory;
        let _gpu = drawing_tests::gpu();
        let images = GpuSharedImages::new();
        let size = gfx::Size::new(1, 1);
        let _renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        let gpu = images.gpu().unwrap();
        let decoders = video_decoders(&images);
        let device = |has_decoders: bool| {
            let watched = WatchedThread::default();
            let webgl = WebGl::new(images.clone(), Arc::default(), watched, |_| {});
            // ANGLE isn't opened, as there is one in a process.
            let decoders = has_decoders.then_some(&*decoders);
            webgl.open_beside(decoders, WebGlDrivers::Off);
            match gpu_for_angle(&gpu, webgl.decoders_device.get()) {
                Ok(Gpu::Device(device)) => device,
                other => panic!("{other:?}"),
            }
        };
        let its_own = device(false);
        let alone = crate::D3dVideoDecoders::default();
        alone.open(&images.decoding_device().unwrap());
        let is_there = alone.d3d11_device().is_some();
        assert_eq!(decoders.d3d11_device().is_some(), is_there);
        match decoders.d3d11_device() {
            Some(theirs) => {
                assert_ne!(&its_own, theirs.device());
                assert_eq!(&device(true), theirs.device());
            }
            None => assert_ne!(device(true), its_own),
        }
    }

    /// One that draws on the CPU is a test's.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_driver_on_the_cpu_is_for_those_who_ask_for_any() {
        let _gpu = drawing_tests::gpu();
        let gpu = GpuContext::shared(None, &DeviceNeeds::default()).unwrap();
        let on_the_cpu = gpu.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let driver = vulkan_driver(&gpu.adapter).unwrap();
        let taken = Ok(Gpu::Uuid(driver.device_uuid));
        assert_eq!(gpu_for_angle(&gpu, WebGlDrivers::Any), taken);
        assert_eq!(gpu_for_angle(&gpu, WebGlDrivers::Gpu) == taken, !on_the_cpu);

        let too_old = VulkanDriver {
            version: (1, 2),
            ..driver
        };
        for on_the_cpu in [false, true] {
            assert!(may_draw(&driver, on_the_cpu, WebGlDrivers::Any));
            assert_eq!(
                may_draw(&driver, on_the_cpu, WebGlDrivers::Gpu),
                !on_the_cpu
            );
            assert!(!may_draw(&driver, on_the_cpu, WebGlDrivers::Off));
            for drivers in [WebGlDrivers::Any, WebGlDrivers::Gpu] {
                assert!(!may_draw(&too_old, on_the_cpu, drivers));
            }
        }
    }
}

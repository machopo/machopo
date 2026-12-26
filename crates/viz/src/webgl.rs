//! What draws WebGL in the GPU process: ANGLE, on a thread of its own that all pages
//! share, as Firefox's `CanvasRenderThread` and WebKit's `RemoteGraphicsContextGL` work
//! queue are (Chromium draws it on `CrGpuMain`, in turns with Viz). A driver compiles a
//! page's shaders in the call that first draws by them, which may take it seconds: the
//! window goes on meanwhile.

mod pictures;

use std::sync::{Arc, OnceLock};

use crossbeam_channel::{Receiver, Sender, bounded};
use gl_angle::{Display, Gpu};
use protocol::gpu_channel::WebGlDrivers;
use viz_platform::linux::{SharedTextures, VulkanDriver, vulkan_driver};

use crate::gpu_context::GpuContext;
use crate::gpu_driver_bug_list::draws_webgl;
use crate::gpu_watchdog::WatchedThread;
use crate::wgpu_renderer::GpuSharedImages;

pub use pictures::{Picture, Pictures};

/// The thread's name.
pub(crate) const THREAD: &str = "WebGL";

/// Its stack: ANGLE and a driver's compiler go deep into a shader that is nested as far
/// as a page may nest one, and Firefox found a thread's usual 2 MiB too little for it.
const STACK_SIZE: usize = 4 * 1024 * 1024;

/// How many tasks may wait for the thread before who has another waits, too.
const TASKS: usize = 64;

/// Something to be done with ANGLE, on its thread.
type Task = Box<dyn FnOnce(&mut Display) + Send>;

/// WebGL in this process: nothing till it is [opened](Self::open), and only the thread
/// touches ANGLE.
pub struct WebGl {
    images: Arc<GpuSharedImages>,
    says_it_opens: Box<dyn Fn(bool) + Send + Sync>,
    watched: WatchedThread,
    /// Once it is open.
    tasks: OnceLock<Sender<Task>>,
}

impl WebGl {
    /// To be drawn on the GPU that `images` are on, by a thread that is in and out of its
    /// tasks as `watched` says. `says_it_opens` is told before the driver is opened, and
    /// again once it is: whoever hears of the process that it has gone then knows what it
    /// was doing.
    pub fn new(
        images: Arc<GpuSharedImages>,
        watched: WatchedThread,
        says_it_opens: impl Fn(bool) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            images,
            says_it_opens: Box::new(says_it_opens),
            watched,
            tasks: OnceLock::new(),
        })
    }

    /// Has ANGLE and its driver opened, if that is one of `drivers` and good enough, and
    /// waits till they are: called once, when Viz has its device and before the process
    /// enters its sandbox, which has the driver's files out of reach. There is no WebGL
    /// if it can't be.
    pub fn open(&self, drivers: WebGlDrivers) {
        if drivers == WebGlDrivers::Off {
            return;
        }
        let opened = self.images.gpu().ok_or("there is no GPU".to_owned());
        let opened = opened.and_then(|gpu| {
            let gpu = gpu_for_angle(&gpu, drivers)?;
            (self.says_it_opens)(true);
            let opened = start(gpu, self.watched.clone());
            (self.says_it_opens)(false);
            opened
        });
        match opened {
            Ok(tasks) => {
                tracing::info!("viz: WebGL can be drawn");
                if self.tasks.set(tasks).is_err() {
                    tracing::error!("viz: WebGL was open already");
                }
            }
            Err(why) => tracing::info!(why, "viz: there is no WebGL"),
        }
    }

    /// Has `task` done with ANGLE after those before it, and doesn't wait for it, but for
    /// room if there are many. Whether it will be: not where there is no WebGL.
    pub fn post(&self, task: impl FnOnce(&mut Display) + Send + 'static) -> bool {
        self.tasks
            .get()
            .is_some_and(|tasks| tasks.send(Box::new(task)).is_ok())
    }
}

/// Which GPU ANGLE is to draw WebGL on for Viz to sample it on `gpu`, if one of `drivers`
/// is its driver, or why none.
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
fn may_draw(driver: &VulkanDriver, on_the_cpu: bool, drivers: WebGlDrivers) -> bool {
    let is_one = match drivers {
        WebGlDrivers::Off => false,
        WebGlDrivers::Gpu => !on_the_cpu,
        WebGlDrivers::Any => true,
    };
    is_one && draws_webgl(driver)
}

/// Starts the thread, and waits till it has ANGLE open.
fn start(gpu: Gpu, watched: WatchedThread) -> Result<Sender<Task>, String> {
    let (tasks, to_do) = bounded::<Task>(TASKS);
    let (tell, opened) = bounded(1);
    std::thread::Builder::new()
        .name(THREAD.into())
        .stack_size(STACK_SIZE)
        .spawn(move || {
            let task = watched.task();
            let display = Display::open(gpu);
            let (display, told) = match display {
                Ok(display) => (Some(display), tell.send(Ok(()))),
                Err(err) => (None, tell.send(Err(format!("ANGLE: {err}")))),
            };
            if let (Some(display), Ok(())) = (display, told) {
                run(display, &to_do, &task);
            }
        })
        .map_err(|err| format!("its thread didn't start: {err}"))?;
    opened
        .recv()
        .unwrap_or_else(|_| Err("its thread ended as it opened ANGLE".to_owned()))?;
    Ok(tasks)
}

/// Does what there is to do, till whoever has it done is gone.
fn run(mut display: Display, to_do: &Receiver<Task>, task: &crate::gpu_watchdog::Task<'_>) {
    while let Ok(next) = task.idle(|| to_do.recv()) {
        next(&mut display);
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use viz_platform::DeviceNeeds;

    use super::*;
    use crate::wgpu_renderer::{WgpuRenderer, drawing_tests};

    /// Longer than anything here takes on a machine as busy as it gets.
    pub(super) const TIMEOUT: Duration = Duration::from_secs(30);

    /// What `task` gives, done on the thread that has ANGLE: these tests' one, as a
    /// process has one. For who holds `drawing_tests::gpu`.
    pub(super) fn with_angle<R: Send + 'static>(
        task: impl FnOnce(&mut Display) -> R + Send + 'static,
    ) -> R {
        // Not all of `WebGl`, which would hold on to Viz's device.
        static ANGLE: OnceLock<Sender<Task>> = OnceLock::new();
        let angle = ANGLE.get_or_init(|| {
            let images = GpuSharedImages::new();
            let size = gfx::Size::new(1, 1);
            let _renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
            let webgl = WebGl::new(images, WatchedThread::default(), |_| {});
            webgl.open(WebGlDrivers::Any);
            webgl.tasks.get().unwrap().clone()
        });
        let (done, was_done) = bounded(1);
        // The thread goes on for the other tests, whatever this one finds.
        let task: Task = Box::new(move |display| {
            let given = catch_unwind(AssertUnwindSafe(|| task(display)));
            done.send(given).unwrap();
        });
        assert!(angle.send(task).is_ok());
        let given = was_done.recv().unwrap();
        given.unwrap_or_else(|panic| resume_unwind(panic))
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
        let webgl = WebGl::new(Arc::clone(&images), watched.clone(), move |opens| {
            say.send(opens).unwrap();
        });
        // Viz has no device yet.
        webgl.open(WebGlDrivers::Any);
        assert!(!webgl.post(|_| panic!("done")));

        let size = gfx::Size::new(1, 1);
        let _renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        webgl.open(WebGlDrivers::Off);
        assert!(!webgl.post(|_| panic!("done")));
        assert!(said.is_empty(), "nothing was opened");

        webgl.open(WebGlDrivers::Any);
        assert_eq!(said.try_iter().collect::<Vec<_>>(), [true, false]);
        let (done, was_done) = crossbeam_channel::unbounded();
        for n in 0..2 * TASKS {
            let done = done.clone();
            assert!(webgl.post(move |display| {
                let mut context = display.create_context(gl_angle::WebGl::One).unwrap();
                display.make_current(&mut context).unwrap();
                let thread = std::thread::current().name().map(str::to_owned);
                done.send((n, thread)).unwrap();
            }));
        }
        for n in 0..2 * TASKS {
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

        // There is one ANGLE in a process.
        assert!(start(Gpu::Any, WatchedThread::default()).is_err());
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

    /// One that draws on the CPU is a test's.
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

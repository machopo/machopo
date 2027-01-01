//! The GPU process's sandbox (Chromium's `sandbox/policy`, the GPU
//! process's: `gpu.sb` on macOS, `GpuProcessPolicy` on Linux): what Viz
//! still needs of the operating system once it draws what renderers send
//! it. The mechanism is `sunaba`'s; this is machopo's list.
//!
//! On macOS the GPU process enters first thing, before it takes its
//! channel or makes its device: everything the device needs, from
//! loading the driver on, is then allowed by the list (Chromium's macOS
//! GPU process enters before `GpuMain` too). On Linux it enters once its
//! device and its window's presenter are made, and the driver that decodes
//! videos is opened, every thread at once, as
//! Chromium's desktop Linux GPU process does: a driver is one of many
//! (Mesa's for each GPU, NVIDIA's), each with its own files, devices and
//! threads to start with, and none of it is needed once drawing. It reads
//! no renderer's channel before. On Windows its browser starts it in the
//! sandbox ([`sandbox`]), as a renderer, and it lowers itself the rest of
//! the way once its device and presenter are made, for the same reason:
//! until then the thread that makes them may read what every application
//! may. Elsewhere [`enter`] does nothing.

use std::ffi::OsString;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::process::Command;

use crate::renderer_sandbox;

/// What tells the executable to test the GPU process's sandbox from
/// inside (its first argument, as `--type=gpu` is): it enters as the GPU
/// process would, then tries the one thing named after `--` and says what
/// came of it (`sunaba`'s probe).
pub const PROBE_SWITCH: &str = "--type=gpu-sandbox-probe";

/// Whether this build puts the GPU process in a sandbox at all.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux", windows));

/// Whether the GPU process is started with only the variables of the
/// browser's environment that [`passes_to_gpu`] lets through. Where it
/// isn't (a platform whose list hasn't been measured on it), it inherits
/// the browser's whole environment.
pub const LIMITS_ENVIRONMENT: bool = cfg!(any(target_os = "macos", target_os = "linux", windows));

/// The variables the GPU process is given by what their names start with,
/// on top of a renderer's: the switches of the graphics stack it runs,
/// which only it reads (to debug or tune it, none is set otherwise):
/// Metal's (its validation, its HUD, its shader cache), the Apple GPU
/// driver's and its shader compiler's, and Core Animation's (the layer it
/// draws a window into is one).
#[cfg(target_os = "macos")]
const GPU_PREFIXES: &[&str] = &["MTL_", "METAL_", "AGX_", "AGC_", "CA_"];

/// The same on Linux: Mesa's (its drivers' each: AMD's, Intel's,
/// NVIDIA's, Qualcomm's, Arm's, Broadcom's, Imagination's, a virtual
/// machine's, the CPU's; its loader's and its configuration's), the
/// Vulkan loader's, EGL's and GL's, libva's (which loads what decodes
/// videos), NVIDIA's own driver's and wgpu's. A
/// driver's setting by its configuration's name in lower case
/// (`radv_zero_vram`) is read from the environment too, and isn't given:
/// `~/.drirc` sets it.
#[cfg(target_os = "linux")]
const GPU_PREFIXES: &[&str] = &[
    "MESA_", "VK_", "RADV_", "ACO_", "AMD_", "AMDGPU_", "RADEON_", "R600_", "SI_", "INTEL_",
    "ANV_", "NVK_", "TU_", "FD_", "PAN_", "PANVK_", "V3D_", "V3DV_", "PVR_", "VN_", "GALLIUM_",
    "LP_", "DRAW_", "LIBGL_", "LIBVA_", "DRI_", "DRIRC_", "EGL_", "__EGL_", "__GL_", "__GLVND_",
    "WGPU_",
];

/// The same on Windows: wgpu's. Direct3D and AMD's driver, as this was
/// measured, ask for no other that is set (the driver for a game's id);
/// where a driver keeps its shader cache it has from the user's profile,
/// not the environment, and in the sandbox it opens none.
#[cfg(windows)]
const GPU_PREFIXES: &[&str] = &["WGPU_"];

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
const GPU_PREFIXES: &[&str] = &[];

/// The variables the GPU process is given by name, on top of a
/// renderer's: on Linux, where its driver finds its files and keeps its
/// shader cache (the user's home and data, configuration and cache
/// directories), and the switch that keeps Mesa's Vulkan layer from
/// choosing a GPU. Not the display's (`WAYLAND_DISPLAY`, `DISPLAY`,
/// `XDG_RUNTIME_DIR`): it connects to no compositor, and the layer that
/// would to choose a GPU doesn't without them.
#[cfg(target_os = "linux")]
const GPU_VARIABLES: &[&str] = &[
    "HOME",
    "XDG_DATA_DIRS",
    "XDG_DATA_HOME",
    "XDG_CONFIG_DIRS",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "NODEVICE_SELECT",
];

#[cfg(not(target_os = "linux"))]
const GPU_VARIABLES: &[&str] = &[];

/// Whether the variable `name` of the browser's environment is given to
/// the GPU process: what a renderer is given (none of it is a secret),
/// and the graphics stack's switches and directories.
pub fn passes_to_gpu(name: &std::ffi::OsStr) -> bool {
    renderer_sandbox::passes_to_renderer(name)
        || renderer_sandbox::is_listed(name, GPU_VARIABLES, GPU_PREFIXES)
}

/// What the GPU process is started in, where some of its sandbox is its
/// starter's to give: on Windows an app container of its own, by a name
/// no other process of this browser's is given. `None` elsewhere, or
/// where the browser was told `--no-sandbox`.
pub fn sandbox() -> Option<ipc::platform::Sandbox> {
    if renderer_sandbox::disabled() {
        return None;
    }
    #[cfg(windows)]
    {
        static NEXT: base::AtomicSequenceNumber<u64> = base::AtomicSequenceNumber::<u64>::new();
        Some(windows::policy(
            std::process::id(),
            NEXT.get_next(),
            renderer_sandbox::third_party_modules_allowed(),
        ))
    }
    #[cfg(not(windows))]
    None
}

/// Starts `command` (the GPU process's) with only what of this process's
/// environment the GPU process is given, where it is limited: the rest
/// (tokens, keys, sockets' paths) would be in its memory, which no
/// sandbox keeps it from, and it handles what renderers send it. What is
/// set on `command` after this (the channel's variable) goes too.
pub fn limit_environment(command: &mut Command) {
    if !LIMITS_ENVIRONMENT {
        return;
    }
    command.env_clear();
    let given = std::env::vars_os().filter(|(name, _)| passes_to_gpu(name));
    let given: Vec<_> = given.collect();
    #[cfg(target_os = "linux")]
    let kernels = kernels_gpu_drivers(Path::new(KERNELS_GPUS));
    #[cfg(target_os = "linux")]
    if let Some(others) = vulkan_drivers_of_others(&given, &kernels) {
        command.env(LEAVES_OUT_DRIVERS, others);
    }
    command.envs(given);
}

/// How the Vulkan loader is told which drivers to leave out, by how their manifests' names
/// begin (from its 1.3.234 on).
#[cfg(target_os = "linux")]
const LEAVES_OUT_DRIVERS: &str = "VK_LOADER_DRIVERS_DISABLE";

/// Mesa's Vulkan drivers, as their manifests' names begin, and what the kernel's are called of
/// the GPUs that each is for, where that is one of [`DESKTOP_GPUS`].
#[cfg(target_os = "linux")]
const MESAS_DRIVERS: &[(&str, &[&str])] = &[
    ("asahi", &[]),
    ("broadcom", &[]),
    ("dzn", &[]),
    ("freedreno", &[]),
    ("gfxstream", &[]),
    ("intel", &["i915", "xe"]),
    ("nouveau", &["nouveau"]),
    ("panfrost", &[]),
    ("powervr", &[]),
    ("radeon", &["amdgpu"]),
    ("virtio", &[]),
];

/// The kernel's drivers of the GPUs that computers have which aren't a virtual machine or
/// all on one chip: what draws on these is known, by Mesa's or by NVIDIA's own.
#[cfg(target_os = "linux")]
const DESKTOP_GPUS: &[&str] = &["amdgpu", "i915", "nouveau", "nvidia", "xe"];

/// Mesa's Vulkan drivers that can't draw on any of the GPUs here, whose `kernels` drivers are
/// these, as [`LEAVES_OUT_DRIVERS`] takes them. A distribution installs all of them, and the
/// loader loads each that there is, once for Viz and once more for WebGL: that is about a
/// third of the time till the first frame.
///
/// None if any GPU isn't known, or if the variables `given` already say which drivers to load.
#[cfg(target_os = "linux")]
fn vulkan_drivers_of_others(
    given: &[(OsString, OsString)],
    kernels: &[OsString],
) -> Option<String> {
    let says_which = |name: &OsString| {
        let names = [
            LEAVES_OUT_DRIVERS,
            "VK_ADD_DRIVER_FILES",
            "VK_DRIVER_FILES",
            "VK_ICD_FILENAMES",
            "VK_LOADER_DRIVERS_SELECT",
        ];
        names.iter().any(|one| name == one)
    };
    let is_known = |kernels: &OsString| DESKTOP_GPUS.iter().any(|one| kernels == one);
    if given.iter().any(|(name, _)| says_which(name))
        || kernels.is_empty()
        || !kernels.iter().all(is_known)
    {
        return None;
    }
    let is_of_others = |of: &[&str]| !kernels.iter().any(|its| of.iter().any(|one| its == one));
    let others = MESAS_DRIVERS.iter().filter(|(_, of)| is_of_others(of));
    let others: Vec<_> = others.map(|(name, _)| format!("{name}_*")).collect();
    Some(others.join(","))
}

/// Where the kernel lists the GPUs.
#[cfg(target_os = "linux")]
const KERNELS_GPUS: &str = "/sys/class/drm";

/// What the kernel calls its driver of each GPU that can draw of those in `list`: an empty
/// name where it doesn't say.
#[cfg(target_os = "linux")]
fn kernels_gpu_drivers(list: &Path) -> Vec<OsString> {
    let draws =
        |node: &std::fs::DirEntry| node.file_name().as_encoded_bytes().starts_with(b"renderD");
    let driver = |node: std::fs::DirEntry| {
        let driver = std::fs::read_link(node.path().join("device/driver")).ok()?;
        driver.file_name().map(std::ffi::OsStr::to_owned)
    };
    let nodes = std::fs::read_dir(list).into_iter().flatten();
    let nodes = nodes.flatten().filter(draws);
    nodes.map(|node| driver(node).unwrap_or_default()).collect()
}

/// What tells the GPU process that Viz is threads of its browser's if it
/// fails as it starts: one that can't use the machine's GPU in its sandbox
/// then does, and the threads use it. One whose browser would end instead
/// (`--gpu-process`) draws as it can. The browser's own, not for a person.
pub const FALLS_BACK_SWITCH: &str = "--falls-back";

/// What the GPU process is told on its command line, after `--type=gpu`:
/// only what it has to know to enter its sandbox: the browser's
/// `--no-sandbox`, and whether it `falls_back`.
pub fn append_switches(command: &mut Command, falls_back: bool) {
    if renderer_sandbox::disabled() {
        command.arg(renderer_sandbox::NO_SANDBOX_SWITCH);
    }
    if falls_back {
        command.arg(FALLS_BACK_SWITCH);
    }
}

/// Whether the GPU process's arguments after `--type=gpu` (up to a `--`)
/// have `switch`. What it doesn't know it leaves: the browser is this same
/// executable.
fn has(arguments: impl IntoIterator<Item = OsString>, switch: &str) -> bool {
    arguments
        .into_iter()
        .take_while(|argument| argument != "--")
        .any(|argument| argument == switch)
}

/// Whether they say it isn't to enter a sandbox.
fn no_sandbox(arguments: impl IntoIterator<Item = OsString>) -> bool {
    has(arguments, renderer_sandbox::NO_SANDBOX_SWITCH)
}

/// The GPU process enters its sandbox, unless its arguments after
/// `--type=gpu` say not to: on macOS now, called first thing, before the
/// process has a second thread, as a renderer's is; on Linux and Windows
/// what is returned enters once Viz's device is made (called first thing
/// all the same: on Windows this thread gives up here what it started
/// with, for the one that makes the device).
///
/// An error is why the process isn't in a sandbox, and it is not to go on.
pub fn enter(arguments: impl IntoIterator<Item = OsString>) -> Result<viz::GpuSandbox, String> {
    let arguments: Vec<OsString> = arguments.into_iter().collect();
    if no_sandbox(arguments.iter().cloned()) || !SUPPORTED {
        return Ok(viz::GpuSandbox::BeforeViz);
    }
    #[cfg(target_os = "macos")]
    {
        let browser = std::os::unix::process::parent_id();
        sunaba::macos::enter(&macos::profile(browser)).map_err(|error| error.to_string())?;
    }
    #[cfg(target_os = "linux")]
    return Ok(viz::GpuSandbox::OnceDeviceMade(Box::new(|| {
        Box::new(|_| {
            linux::enter_or_end();
            Ok(())
        })
    })));
    #[cfg(windows)]
    return windows::before_device(has(arguments, FALLS_BACK_SWITCH))
        .map(viz::GpuSandbox::OnceDeviceMade);
    #[cfg(not(any(target_os = "linux", windows)))]
    Ok(viz::GpuSandbox::BeforeViz)
}

/// Ends the GPU process, which couldn't enter its sandbox once its device
/// was made, on the thread that made it, with others running: a process
/// left outside isn't to read what renderers send.
#[cfg(any(target_os = "linux", windows))]
fn end(error: &dyn std::fmt::Display) -> ! {
    eprintln!(
        "machopo: the GPU process ends: it couldn't enter its sandbox once its device was made: \
         {error}. ({} runs it without one.)",
        renderer_sandbox::NO_SANDBOX_SWITCH
    );
    // Its other threads are wherever they are, and may be in the sandbox
    // already: nothing an ordinary exit runs.
    ipc::platform::terminate_current_process_immediately(i32::from(
        renderer_sandbox::NO_SANDBOX_EXIT,
    ));
}

/// The executable as [`PROBE_SWITCH`] has it: `arguments` are the GPU
/// process's switches, `--`, and the attempt. Exits with 2 where there is
/// no sandbox to test.
pub fn probe(arguments: impl IntoIterator<Item = OsString>) -> ! {
    let arguments: Vec<OsString> = arguments.into_iter().collect();
    let no_sandbox = no_sandbox(arguments.iter().cloned());
    let attempt = arguments
        .iter()
        .skip_while(|argument| *argument != "--")
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned());
    #[cfg(target_os = "macos")]
    match enter(arguments.iter().cloned()) {
        Ok(_) if !no_sandbox => sunaba::macos::probe::attempt_and_exit(attempt),
        Ok(_) => eprintln!(
            "machopo: {}: there is no sandbox to probe",
            renderer_sandbox::NO_SANDBOX_SWITCH
        ),
        Err(error) => eprintln!("machopo: the sandbox wasn't entered: {error}"),
    }
    // As the GPU process enters, with threads running (its IO thread,
    // Viz's, the driver's): one is, and `earlier` tries on it.
    #[cfg(target_os = "linux")]
    if no_sandbox {
        eprintln!(
            "machopo: {}: there is no sandbox to probe",
            renderer_sandbox::NO_SANDBOX_SWITCH
        );
    } else {
        sunaba::linux::probe::no_core_dumps();
        match sunaba::linux::probe::start_earlier_thread() {
            Ok(()) => match sunaba::linux::enter(&linux::policy()) {
                Ok(_) => sunaba::linux::probe::attempt_and_exit(attempt),
                Err(error) => eprintln!("machopo: the sandbox wasn't entered: {error}"),
            },
            Err(error) => eprintln!("machopo: the probe's thread didn't start: {error}"),
        }
    }
    // As a renderer's probe: the executable starts itself as its browser
    // starts a GPU process, and that process lowers itself on another
    // thread than its first, as the GPU process does, and makes the
    // attempt there (or, `first`, on its first thread).
    #[cfg(windows)]
    {
        let mut attempt: Vec<String> = attempt.collect();
        if attempt
            .first()
            .is_some_and(|word| word == renderer_sandbox::windows::INSIDE)
        {
            attempt.remove(0);
            let error = match enter(arguments.iter().cloned()) {
                Ok(viz::GpuSandbox::OnceDeviceMade(before)) => {
                    windows::probe_inside(before, attempt)
                }
                Ok(viz::GpuSandbox::BeforeViz) => "it is told not to".to_owned(),
                Err(error) => error,
            };
            eprintln!("machopo: the sandbox wasn't entered: {error}");
        } else if no_sandbox {
            eprintln!(
                "machopo: {}: there is no sandbox to probe",
                renderer_sandbox::NO_SANDBOX_SWITCH
            );
        } else {
            let falls_back = has(arguments.iter().cloned(), FALLS_BACK_SWITCH);
            let switches: &[&str] = if falls_back {
                &[FALLS_BACK_SWITCH]
            } else {
                &[]
            };
            let error = renderer_sandbox::windows::start_probe(
                PROBE_SWITCH,
                switches,
                attempt,
                sandbox().as_ref(),
            );
            eprintln!("machopo: the probe wasn't started: {error}");
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (no_sandbox, attempt);
        eprintln!("machopo: this build has no GPU process sandbox to probe");
    }
    std::process::exit(2);
}

#[cfg(windows)]
pub mod windows {
    use sunaba::windows::{InitialToken, InitialTokenHere, Policy};

    use crate::renderer_sandbox;

    /// The GPU process's policy, for the process `number` of the browser
    /// `browser`: a renderer's (an app container of its own with no
    /// capability, a lockdown token, a job of one process, Microsoft's
    /// DLLs alone unless told otherwise), but for win32k, which the GPU's
    /// driver calls into. What its memory comes to isn't limited: a page's
    /// textures are in it, every tab's, and Chromium's limit is what no
    /// machine has.
    ///
    /// The thread that makes Viz's device isn't the process's first, and
    /// is given the token that one started with ([`before_device`]).
    pub fn policy(browser: u32, number: u64, third_party_modules: bool) -> Policy {
        let mut policy = Policy::new(format!("machopo.gpu.{browser}.{number}"));
        policy.allow_win32k().hand_over_initial_token();
        if third_party_modules {
            policy.allow_third_party_modules();
        }
        policy
    }

    /// The token the process's first thread started with, taken from it,
    /// first thing: from here on it opens no file and loads no DLL.
    fn take_initial_token() -> Result<InitialToken, String> {
        InitialToken::take()
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "it wasn't started in one".to_owned())
    }

    /// The GPU process, started in its sandbox, lowers itself the rest of
    /// the way once its device is made: what `CrGpuMain` does before it
    /// makes the device (it takes the first thread's token, which lets it
    /// load the driver) and after (it lowers the process, which no thread
    /// has more than the lockdown token of from then on). One that can't
    /// use the machine's GPU isn't to draw, where its browser then
    /// `falls_back`. Called on the process's first thread, first thing.
    pub fn before_device(falls_back: bool) -> Result<viz::BeforeDevice, String> {
        let token = take_initial_token()?;
        Ok(Box::new(move || {
            let here = match token.give_to_this_thread() {
                Ok(here) => here,
                Err(error) => super::end(&error),
            };
            Box::new(move |made| {
                let gpu_listed = viz_platform::windows::gpu_listed;
                if let Some(why) = gpu_unused(*made, falls_back, gpu_listed)? {
                    tracing::warn!("{why}");
                }
                lower_or_end(here);
                Ok(())
            })
        }))
    }

    /// In the process the probe started, whose first thread has entered as
    /// the GPU process's does: another does what `CrGpuMain` does
    /// (`before_device`, as it says), and the attempt is made on that
    /// other, or, its first word `first`, on the first. Its first word
    /// `no-gpu`, it is as with a device made on the CPU for want of a GPU.
    /// Returns only why the sandbox wasn't entered.
    pub fn probe_inside(before_device: viz::BeforeDevice, mut attempt: Vec<String>) -> String {
        use sunaba::windows::probe::attempt_and_exit;

        let mut begins_with = |word: &str| {
            let does = attempt.first().is_some_and(|first| first == word);
            if does {
                attempt.remove(0);
            }
            does
        };
        let made = viz::MadeDevice {
            no_gpu: begins_with("no-gpu"),
        };
        let on_first = begins_with("first");
        let there = (!on_first).then(|| attempt.clone());
        let gpu_main = std::thread::spawn(move || {
            before_device()(&made)?;
            if let Some(attempt) = there {
                attempt_and_exit(attempt);
            }
            Ok(())
        });
        match gpu_main.join() {
            Ok(Ok(())) => attempt_and_exit(attempt),
            Ok(Err(error)) => error,
            Err(_) => "the thread that enters it panicked".to_owned(),
        }
    }

    fn lower_or_end(here: InitialTokenHere) {
        match here.lower() {
            Ok(()) => tracing::info!("the GPU process is in its sandbox"),
            Err(error) => super::end(&error),
        }
    }

    /// What comes of a GPU process that found no GPU in its sandbox where
    /// the machine has one (`listed` is its name): its driver was kept out,
    /// without a word of its own. An error, why it isn't to draw, where its
    /// browser `falls_back` to threads, which can use it; else what to say
    /// of it. `None` where there is nothing to say: it uses a GPU, was told
    /// to draw on the CPU, or the machine has none.
    pub(super) fn gpu_unused(
        made: viz::MadeDevice,
        falls_back: bool,
        listed: impl FnOnce() -> Option<String>,
    ) -> Result<Option<String>, String> {
        if !made.no_gpu {
            return Ok(None);
        }
        let Some(gpu) = listed() else {
            return Ok(None);
        };
        let why = format!(
            "the GPU process can't use the machine's GPU ({gpu}) in its sandbox: its driver may \
             have a DLL Microsoft didn't sign ({} lets it load) or need what the sandbox refuses \
             ({} runs without it)",
            renderer_sandbox::ALLOW_THIRD_PARTY_MODULES_SWITCH,
            renderer_sandbox::NO_SANDBOX_SWITCH
        );
        if falls_back { Err(why) } else { Ok(Some(why)) }
    }
}

#[cfg(target_os = "linux")]
pub mod linux {
    use sunaba::linux::{Arg, Policy, Test};

    fn int(value: libc::c_int) -> u64 {
        u64::from(value.unsigned_abs())
    }

    /// Enters the GPU process's sandbox, every thread of the process, or
    /// ends the process.
    pub fn enter_or_end() {
        match sunaba::linux::enter(&policy()) {
            Ok(_) => tracing::info!("the GPU process is in its sandbox"),
            Err(error) => super::end(&error),
        }
    }

    /// The kinds of `ioctl` the GPU process makes on a GPU's files (a
    /// request's bits 8 to 15, its type): DRM's (`'d'`: every driver's
    /// commands, buffers, sync objects and PRIME), dma-buf's (`'b'`: a
    /// buffer's fence as a sync file, out and in), sync files' (`'>'`:
    /// Mesa's for AMD makes one of all that a submission waits for which
    /// has nothing to draw), udmabuf's (`'u'`: the CPU's Vulkan driver
    /// makes its buffers dmabufs so), and NVIDIA's own driver's (`'F'`, as
    /// Firefox allows it; not tried here). No
    /// socket's, file system's or terminal's: the process has its
    /// channels' sockets, shared memory, its trace's file and standard
    /// error open, which the policy doesn't otherwise let it ask about.
    const IOCTL_TYPES: [u8; 5] = *b"db>uF";

    /// The GPU process's policy, entered once Viz's device and its window's
    /// presenter are made, and libva has loaded what decodes videos, with the
    /// process's threads running
    /// (`multi_threaded`: its seccomp filters alone, on every thread).
    /// Nothing is opened from then on, nor any path looked at: the
    /// driver's files were read and its devices opened as the device was
    /// made, and Mesa's shader cache goes without what it would read or
    /// write later (a shader first used after is made again on each run).
    /// The system calls Viz, wgpu, the driver, the channel, the
    /// allocators and the standard library make while drawing; the rest
    /// ends the process.
    pub fn policy() -> Policy {
        let mut policy = Policy::new();
        policy.multi_threaded();

        policy.allow(&[
            // Memory: its own, and the GPU's buffers mapped.
            libc::SYS_mmap,
            libc::SYS_munmap,
            libc::SYS_mprotect,
            libc::SYS_mremap,
            libc::SYS_brk,
            // The channel's shared memory: anonymous, its own.
            libc::SYS_memfd_create,
            libc::SYS_ftruncate,
            // Threads and their ends.
            libc::SYS_futex,
            libc::SYS_set_robust_list,
            libc::SYS_rseq,
            libc::SYS_set_tid_address,
            libc::SYS_sched_yield,
            libc::SYS_sched_getaffinity,
            libc::SYS_sched_getparam,
            libc::SYS_sched_getscheduler,
            libc::SYS_gettid,
            libc::SYS_getpid,
            libc::SYS_exit,
            libc::SYS_exit_group,
            // Signals within the process.
            libc::SYS_rt_sigaction,
            libc::SYS_rt_sigprocmask,
            libc::SYS_rt_sigreturn,
            libc::SYS_sigaltstack,
            // A wait a stop interrupted goes on as the process is
            // continued (as a renderer's).
            libc::SYS_restart_syscall,
            // Clocks.
            libc::SYS_clock_gettime,
            libc::SYS_clock_getres,
            libc::SYS_clock_nanosleep,
            libc::SYS_nanosleep,
            libc::SYS_gettimeofday,
            libc::SYS_getrandom,
            // What is already open (the channels, the GPU's files, sync
            // files), and the channels.
            libc::SYS_read,
            libc::SYS_write,
            libc::SYS_readv,
            libc::SYS_writev,
            libc::SYS_pread64,
            libc::SYS_pwrite64,
            libc::SYS_close,
            libc::SYS_dup,
            libc::SYS_fcntl,
            libc::SYS_lseek,
            libc::SYS_fstat,
            libc::SYS_fstatfs,
            // Its trace's file, as the trace ends.
            libc::SYS_fdatasync,
            libc::SYS_sendmsg,
            libc::SYS_recvmsg,
            libc::SYS_shutdown,
            libc::SYS_getsockopt,
            libc::SYS_epoll_create1,
            libc::SYS_epoll_ctl,
            libc::SYS_epoll_pwait,
            libc::SYS_eventfd2,
            libc::SYS_ppoll,
            // About the machine and the process.
            libc::SYS_uname,
            libc::SYS_sysinfo,
            libc::SYS_getuid,
            libc::SYS_geteuid,
            libc::SYS_getgid,
            libc::SYS_getegid,
        ]);
        #[cfg(target_arch = "x86_64")]
        policy.allow(&[libc::SYS_poll, libc::SYS_epoll_wait]);

        policy.allow_threads();

        // A signal only to itself (`abort`).
        let this = u64::from(std::process::id());
        policy
            .allow_when(libc::SYS_tgkill, &[Arg::int(0, Test::Equals(this))])
            .allow_when(libc::SYS_kill, &[Arg::int(0, Test::Equals(this))]);

        // A thread's name, a mapping's name, the auxiliary vector, and no
        // core dump of a crash that was asked for.
        for option in [
            libc::PR_SET_NAME,
            libc::PR_GET_NAME,
            libc::PR_SET_VMA,
            PR_GET_AUXV,
        ] {
            policy.allow_when(libc::SYS_prctl, &[Arg::int(0, Test::Equals(int(option)))]);
        }
        policy.allow_when(
            libc::SYS_prctl,
            &[
                Arg::int(0, Test::Equals(int(libc::PR_SET_DUMPABLE))),
                Arg::long(1, Test::Equals(0)),
            ],
        );

        // The GPU's, by kind, and whether a descriptor is a terminal.
        for kind in IOCTL_TYPES {
            let of_kind = Test::MaskedEquals {
                mask: 0xff00,
                value: u64::from(kind) << 8,
            };
            policy.allow_when(libc::SYS_ioctl, &[Arg::int(1, of_kind)]);
        }
        for request in [libc::TCGETS, libc::TCGETS2] {
            policy.allow_when(libc::SYS_ioctl, &[Arg::int(1, Test::Equals(request))]);
        }

        // Advice the allocators, the driver and glibc's thread stacks give
        // of their own memory.
        for advice in [
            libc::MADV_NORMAL,
            libc::MADV_RANDOM,
            libc::MADV_SEQUENTIAL,
            libc::MADV_WILLNEED,
            libc::MADV_DONTNEED,
            libc::MADV_FREE,
            libc::MADV_HUGEPAGE,
            libc::MADV_NOHUGEPAGE,
            libc::MADV_DONTFORK,
            libc::MADV_DOFORK,
            libc::MADV_DONTDUMP,
            libc::MADV_DODUMP,
            MADV_GUARD_INSTALL,
            MADV_GUARD_REMOVE,
        ] {
            policy.allow_when(libc::SYS_madvise, &[Arg::int(2, Test::Equals(int(advice)))]);
        }

        // Its own limits, read.
        policy.allow_when(
            libc::SYS_prlimit64,
            &[Arg::int(0, Test::Equals(0)), Arg::long(2, Test::Equals(0))],
        );

        // The CPU's Vulkan driver gives back the pages of the memory it
        // frees in its own anonymous file, by punching a hole in it. Only
        // that: no file grows, and what is open is no more written than
        // `write` could.
        let punch_hole = libc::FALLOC_FL_KEEP_SIZE | libc::FALLOC_FL_PUNCH_HOLE;
        policy.allow_when(
            libc::SYS_fallocate,
            &[Arg::int(1, Test::Equals(int(punch_hole)))],
        );

        // A worker thread Mesa starts has its priority lowered
        // (`SCHED_BATCH`, and the lowest `nice`) and sets itself to run on
        // any CPU; where it can't, it goes on at the usual priority, on
        // the CPUs it was started with. Refused, not fatal: each call
        // takes any thread's id, the user's other processes' too
        // (Chromium allows the first for a priority that isn't real-time,
        // the last for the process itself).
        for call in [
            libc::SYS_sched_setscheduler,
            libc::SYS_setpriority,
            libc::SYS_sched_setaffinity,
        ] {
            policy.fail(call, libc::EPERM);
        }

        // Every call that names a path fails, not fatal: the driver goes
        // without what it would read (its shader cache, a GPU found again
        // after a device is lost) or write (its shader cache), as Chromium's
        // broker refuses a path it doesn't list. Their file descriptor's
        // forms are allowed above (`fstat`); `statx` and `newfstatat` of
        // one take a path too (an empty one), and fail with the rest: the
        // standard library then asks `fstat`.
        for call in [
            libc::SYS_openat,
            libc::SYS_openat2,
            libc::SYS_newfstatat,
            libc::SYS_statx,
            libc::SYS_faccessat,
            libc::SYS_faccessat2,
            libc::SYS_readlinkat,
            libc::SYS_statfs,
            libc::SYS_unlinkat,
            libc::SYS_renameat,
            libc::SYS_renameat2,
            libc::SYS_mkdirat,
            libc::SYS_mknodat,
            libc::SYS_symlinkat,
            libc::SYS_linkat,
            libc::SYS_fchmodat,
            libc::SYS_fchownat,
            libc::SYS_utimensat,
            libc::SYS_truncate,
            // A file's own mode and owner, of what is open.
            libc::SYS_fchmod,
            libc::SYS_fchown,
        ] {
            policy.fail(call, libc::EACCES);
        }
        #[cfg(target_arch = "x86_64")]
        for call in [
            libc::SYS_open,
            libc::SYS_creat,
            libc::SYS_stat,
            libc::SYS_lstat,
            libc::SYS_access,
            libc::SYS_readlink,
            libc::SYS_unlink,
            libc::SYS_rename,
            libc::SYS_mkdir,
            libc::SYS_rmdir,
            libc::SYS_mknod,
            libc::SYS_symlink,
            libc::SYS_link,
            libc::SYS_chmod,
            libc::SYS_chown,
            libc::SYS_lchown,
        ] {
            policy.fail(call, libc::EACCES);
        }
        policy
    }

    /// glibc reads the auxiliary vector with it (Linux 6.4): newer than
    /// `libc`'s constants.
    const PR_GET_AUXV: libc::c_int = 0x4155_5856;

    /// `madvise`'s guard pages (Linux 6.13; glibc's thread stacks): newer
    /// than `libc`'s constants.
    const MADV_GUARD_INSTALL: libc::c_int = 102;
    const MADV_GUARD_REMOVE: libc::c_int = 103;
}

#[cfg(target_os = "macos")]
pub mod macos {
    use sunaba::macos::Profile;

    /// The GPU process's profile (Chromium's `sandbox/policy/mac`:
    /// `common.sb` and `gpu.sb`). Nothing is allowed but what is named
    /// here: what the GPU process was seen to do on an Apple GPU, drawing
    /// for a window and without one, and decoding videos, where Chromium's
    /// GPU process is allowed it too (written as Chromium writes it); and
    /// what Chromium allows other Macs' GPUs, which this one has none of. What it was
    /// seen to try that Chromium doesn't allow it is refused, and it
    /// draws without: the boot's arguments (`kern.bootargs`) and whether
    /// the machine is shutting down, the analytics and privacy services,
    /// the unified log's settings, and handing the compiler service a
    /// sandbox extension to the executable's directory. Its own files
    /// are opened before it enters: the trace's.
    const SOURCE: &str = r#"(version 1)
(deny default)
; What `(deny default)` leaves allowed and the GPU process does without.
; Not what IOKit says of a service: Metal reads the GPU's properties.
(deny process-info* nvram*)
(deny distributed-notification-post)

; Of itself: its threads' names, and what Metal asks of the process.
(allow process-info-setcontrol process-info-pidinfo process-info-rusage (target self))

; Its end of the channel waits at its browser's rendezvous server.
(allow mach-lookup
  (global-name (string-append "org.machopo.MachPortRendezvousServer." (param "BROWSER_PID"))))

; What it draws for a window is a layer of Core Animation's render
; server (a `CAContext`), on a connection to the window server.
(allow mach-lookup
  (global-name "com.apple.CARenderServer")
  (global-name "com.apple.windowserver.active"))

; Metal compiles a shader that isn't in its cache in a service of its own.
(allow mach-lookup (xpc-service-name "com.apple.MTLCompilerService"))

; What decodes videos: VideoToolbox has a service of its own parse them and
; ask the hardware, and looks in the process that asks for which decoders
; there are.
(allow mach-lookup (xpc-service-name "com.apple.coremedia.videodecoder"))
(allow file-read* (subpath "/System/Library/Video/Plug-Ins"))

; The user's record (CoreFoundation finds the home directory by it), the
; user's directories made where they are missing, and Launch Services,
; which CoreFoundation asks of the main bundle.
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.bsd.dirhelper")
  (global-name "com.apple.CoreServices.coreservicesd")
  (global-name "com.apple.coreservices.launchservicesd"))

; The GPU (`IOAccelerator`, the family of every GPU's driver) and the
; surfaces it draws into.
(allow iokit-open
  (iokit-connection "IOAccelerator")
  (iokit-user-client-class "IOSurfaceRootUserClient"))

; Other Macs' GPUs: Intel's, AMD's, and a Mac with two it switches
; between. What Chromium allows them; not seen here (an Apple GPU opens
; none of these).
(allow iokit-open
  (iokit-user-client-class "AGPMClient")
  (iokit-user-client-class "AppleGraphicsControlClient")
  (iokit-user-client-class "AppleGraphicsPolicyClient")
  (iokit-user-client-class "AppleIntelMEUserClient")
  (iokit-user-client-class "AppleMGPUPowerControlClient")
  (iokit-user-client-class "AppleSNBFBUserClient")
  (iokit-user-client-class "IOAccelerationUserClient")
  (iokit-user-client-class "IOFramebufferSharedUserClient"))

; Any path's metadata: what `realpath` and the volume a path is on take.
(allow file-read-metadata (subpath "/"))

; CoreFoundation's main bundle, which IOSurface asks for as it connects:
; a program outside an app bundle's is the executable's directory. The
; directory's names and the executable, not the other files in it.
(when (string? (param "EXECUTABLE_PATH"))
  (allow file-read*
    (literal (param "EXECUTABLE_PATH"))
    (literal (param "BUNDLE_PATH"))))

; The GPU's driver (Metal's bundle for it) and the frameworks Metal loads
; from disk (its compiler).
(allow file-read*
  (subpath "/System/Library/Extensions")
  (subpath "/System/Library/PrivateFrameworks"))

; The system's version.
(allow file-read*
  (subpath "/System/Library/CoreServices/SystemVersion.bundle"))
(allow file-read-data
  (literal "/System/Library/CoreServices/SystemVersion.plist"))

; The global preferences, which CoreFoundation reads itself: it reaches
; no preferences service.
(allow file-read-data (literal "/Library/Preferences/.GlobalPreferences.plist"))
(when (string? (param "HOME"))
  (allow file-read-data
    (literal (string-append (param "HOME") "/Library/Preferences/.GlobalPreferences.plist"))
    (literal (string-append (param "HOME") "/Library/Preferences/.GlobalPreferences_m.plist"))
    (prefix (string-append (param "HOME") "/Library/Preferences/ByHost/.GlobalPreferences"))))

; ICU's data and the time zone, which CoreFoundation reads.
(allow file-read-data (subpath "/usr/share/icu"))
(allow file-read* (subpath "/private/var/db/timezone"))

; What Metal asks of the machine, and the number of CPUs: ANGLE has that
; many threads compile shaders, and with none it would wait for ever.
(allow sysctl-read
  (sysctl-name "hw.memsize")
  (sysctl-name "hw.ncpu")
  (sysctl-name "kern.hv_vmm_present")
  (sysctl-name "kern.osproductversion")
  (sysctl-name-prefix "hw.perflevel"))

; Metal's shader cache, in `dir`: its directories, and its files (only
; regular ones, by the names Metal gives them). Chromium's
; `allow-metal-shader-cache-in`.
(define (allow-metal-shader-cache-in dir)
  (allow file-read* file-write-create
    (require-all
      (vnode-type DIRECTORY)
      (require-any
        (literal dir)
        (subpath (string-append dir "/com.apple.gpuarchiver"))
        (subpath (string-append dir "/com.apple.metalfe"))
        (subpath (string-append dir "/com.apple.metal")))))
  (allow file-read*
    file-write-data
    file-write-create
    file-write-unlink
    file-write-xattr
    (require-all
      (vnode-type REGULAR-FILE)
      (require-any
        (literal (string-append dir "/com.apple.metalfe/modules.timestamp"))
        (regex (string-append
          "^" (regex-quote dir) #"/com\.apple\.metal/[^/]+/"
          #"(functions|libraries)[0-9]*\.(data|list)(\.tmp)?$"))))))

; A program outside an app bundle has its shader cache in the user's
; cache directory itself, shared with every other such program's.
(when (string? (param "DARWIN_USER_CACHE_DIR"))
  (allow-metal-shader-cache-in (param "DARWIN_USER_CACHE_DIR")))
"#;

    /// The profile of the GPU process started by the process `browser`,
    /// by what this process is and whose it is: its executable, the
    /// user's home and the user's cache directory, as the sandbox knows
    /// them (each link followed). One that can't be had is left out, and
    /// what it would allow isn't.
    pub fn profile(browser: u32) -> Profile {
        let mut profile = Profile::new(SOURCE);
        profile.parameter("BROWSER_PID", browser.to_string());
        let canonical = |path: Option<std::path::PathBuf>| {
            path.and_then(|path| std::fs::canonicalize(path).ok())
                .and_then(|path| path.into_os_string().into_string().ok())
        };
        if let Some(executable) = canonical(std::env::current_exe().ok())
            && let Some(bundle) = std::path::Path::new(&executable)
                .parent()
                .and_then(std::path::Path::to_str)
        {
            profile.parameter("BUNDLE_PATH", bundle);
            profile.parameter("EXECUTABLE_PATH", executable);
        }
        if let Some(home) = canonical(std::env::home_dir()) {
            profile.parameter("HOME", home);
        }
        if let Some(cache) = canonical(viz_platform::macos::darwin_user_cache_dir()) {
            profile.parameter("DARWIN_USER_CACHE_DIR", cache);
        }
        profile
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_gpu_process_is_given_a_renderers_variables_and_wgpus() {
        for name in [
            "WGPU_DX12_PRESENTATION_SYSTEM",
            "Wgpu_Backend",
            "RUST_LOG",
            "MACHOPO_TRACE",
            "SystemRoot",
            "SYSTEMROOT",
        ] {
            assert!(passes_to_gpu(OsStr::new(name)), "{name}");
        }
        for name in [
            "PATH",
            "USERPROFILE",
            "LOCALAPPDATA",
            "SOME_API_TOKEN",
            "WGPU",
            "XWGPU_BACKEND",
        ] {
            assert!(!passes_to_gpu(OsStr::new(name)), "{name}");
        }
    }

    /// Its policy is a renderer's but for win32k, the token handed to
    /// `CrGpuMain`, and no limit on its memory; each process has an app
    /// container of its own, no renderer's.
    #[cfg(windows)]
    #[test]
    fn a_gpu_processs_policy_is_its_own() {
        use sunaba::windows::Policy;

        let mut expected = Policy::new("machopo.gpu.7.3");
        expected.allow_win32k().hand_over_initial_token();
        assert_eq!(windows::policy(7, 3, false), expected);
        assert_eq!(expected.memory_limit(), None);
        assert_ne!(windows::policy(7, 4, false), expected);
        assert_ne!(windows::policy(8, 3, false), expected);
        expected.allow_third_party_modules();
        assert_eq!(windows::policy(7, 3, true), expected);
        assert_ne!(
            Policy::new(renderer_sandbox::windows::app_container(7, 3)),
            Policy::new("machopo.gpu.7.3")
        );
        // Another each time one is started.
        assert_ne!(sandbox().unwrap(), sandbox().unwrap());
    }

    /// A GPU process that draws on the CPU where the machine has a GPU
    /// isn't to, where its browser falls back to threads, which can use it;
    /// else it says what of its sandbox may be why. One that has a GPU, or
    /// was told to draw on the CPU, and one on a machine with none, draw
    /// and say nothing.
    #[cfg(windows)]
    #[test]
    fn a_gpu_unused_in_the_sandbox_is_threads_to_use_or_said() {
        let unused = |no_gpu: bool, falls_back: bool, listed: Option<&str>| {
            let made = viz::MadeDevice { no_gpu };
            windows::gpu_unused(made, falls_back, || listed.map(str::to_owned))
        };
        for said in [
            unused(true, false, Some("A GPU")).unwrap().unwrap(),
            unused(true, true, Some("A GPU")).unwrap_err(),
        ] {
            assert!(said.contains("(A GPU)"), "{said}");
            assert!(said.contains("--allow-third-party-modules"), "{said}");
            assert!(said.contains("--no-sandbox"), "{said}");
        }
        for falls_back in [false, true] {
            assert_eq!(unused(true, falls_back, None), Ok(None));
            assert_eq!(unused(false, falls_back, Some("A GPU")), Ok(None));
        }
    }

    /// A GPU process whose browser falls back once none can run is told so;
    /// one whose browser doesn't (`--gpu-process`) isn't.
    #[test]
    fn a_gpu_process_is_told_whether_its_browser_falls_back() {
        for falls_back in [false, true] {
            let fall_back: browser::GpuFallBack = Box::new(|_| Err("not started".to_owned()));
            let launcher = crate::gpu_process_launcher(
                "machopo".into(),
                protocol::gpu_channel::GpuOutput::Offscreen(gfx::Size::new(1, 1)),
                None,
                falls_back.then_some(fall_back),
                None,
            );
            let browser::GpuLauncher::Process { start, .. } = launcher else {
                panic!("a GPU process's");
            };
            let told: Vec<OsString> = start().command.get_args().map(OsStr::to_owned).collect();
            assert_eq!(has(told, FALLS_BACK_SWITCH), falls_back);
        }
        let after = ["--", FALLS_BACK_SWITCH].map(OsString::from);
        assert!(!has(after, FALLS_BACK_SWITCH));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_gpu_process_is_given_a_renderers_variables_and_the_graphics_stacks() {
        for name in [
            "MTL_DEBUG_LAYER",
            "MTL_SHADER_VALIDATION",
            "METAL_DEVICE_WRAPPER_TYPE",
            "AGX_DISABLE_CONSERVATIVE_DEPTH",
            "AGC_RTV",
            "CA_DEBUG_TRANSACTIONS",
            "RUST_LOG",
            "MACHOPO_TRACE",
            "TZ",
        ] {
            assert!(passes_to_gpu(OsStr::new(name)), "{name}");
        }
        for name in [
            "HOME",
            "PATH",
            "SSH_AUTH_SOCK",
            "SOME_API_TOKEN",
            "MTL",
            "XMTL_HUD",
            "CAT",
            "FRAMEPACING_PER_DRAWABLE_SIGNPOSTS",
        ] {
            assert!(!passes_to_gpu(OsStr::new(name)), "{name}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_gpu_process_is_given_a_renderers_variables_and_the_graphics_stacks() {
        for name in [
            "MESA_SHADER_CACHE_DISABLE",
            "MESA_VK_DEVICE_SELECT",
            "VK_ICD_FILENAMES",
            "RADV_DEBUG",
            "ACO_DEBUG",
            "AMD_DEBUG",
            "AMDGPU_ASIC_ID_TABLE_PATHS",
            "INTEL_DEBUG",
            "ANV_DEBUG",
            "NVK_DEBUG",
            "TU_DEBUG",
            "GALLIUM_DRIVER",
            "LP_NUM_THREADS",
            "LIBGL_ALWAYS_SOFTWARE",
            "LIBVA_DRIVERS_PATH",
            "__GL_SYNC_TO_VBLANK",
            "__EGL_VENDOR_LIBRARY_DIRS",
            "EGL_LOG_LEVEL",
            "DRIRC_CONFIGDIR",
            "WGPU_BACKEND",
            "NODEVICE_SELECT",
            "HOME",
            "XDG_DATA_DIRS",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "RUST_LOG",
            "MACHOPO_TRACE",
            "TZ",
        ] {
            assert!(passes_to_gpu(OsStr::new(name)), "{name}");
        }
        for name in [
            "WAYLAND_DISPLAY",
            "WAYLAND_SOCKET",
            "XDG_RUNTIME_DIR",
            "DISPLAY",
            "XAUTHORITY",
            "DBUS_SESSION_BUS_ADDRESS",
            "PATH",
            "SSH_AUTH_SOCK",
            "SOME_API_TOKEN",
            "MESA",
            "XMESA_DEBUG",
            "radv_zero_vram",
            "NODEVICE_SELECTED",
            "HOMEDIR",
        ] {
            assert!(!passes_to_gpu(OsStr::new(name)), "{name}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_loader_leaves_out_the_drivers_of_gpus_that_arent_here() {
        const ALWAYS: [&str; 8] = [
            "asahi_*",
            "broadcom_*",
            "dzn_*",
            "freedreno_*",
            "gfxstream_*",
            "panfrost_*",
            "powervr_*",
            "virtio_*",
        ];
        let names = |names: &[&str]| names.iter().map(OsString::from).collect::<Vec<_>>();
        let of = |given: &[(OsString, OsString)], kernels: &[&str]| {
            let others = vulkan_drivers_of_others(given, &names(kernels))?;
            let others = others.split(',').map(str::to_owned);
            Some(others.collect::<Vec<_>>())
        };
        for (kernels, too) in [
            (&["amdgpu"][..], &["intel_*", "nouveau_*"][..]),
            (&["i915"], &["nouveau_*", "radeon_*"]),
            (&["xe"], &["nouveau_*", "radeon_*"]),
            (&["nouveau"], &["intel_*", "radeon_*"]),
            (&["nvidia"], &["intel_*", "nouveau_*", "radeon_*"]),
            (&["i915", "nvidia"], &["nouveau_*", "radeon_*"]),
            (&["amdgpu", "amdgpu", "xe"], &["nouveau_*"]),
        ] {
            let mut others = [&ALWAYS, too].concat();
            others.sort_unstable();
            let others: Vec<_> = others.into_iter().map(str::to_owned).collect();
            assert_eq!(of(&[], kernels), Some(others), "{kernels:?}");
        }
        for kernels in [
            &[][..],
            &[""],
            &["virtio_gpu"],
            &["amdgpu", "virtio_gpu"],
            &["msm"],
            &["nova"],
        ] {
            assert_eq!(of(&[], kernels), None, "{kernels:?}");
        }
        let variable = |name: &str| [(OsString::from(name), OsString::from("x"))];
        for says in [
            "VK_ADD_DRIVER_FILES",
            "VK_DRIVER_FILES",
            "VK_ICD_FILENAMES",
            "VK_LOADER_DRIVERS_DISABLE",
            "VK_LOADER_DRIVERS_SELECT",
        ] {
            assert_eq!(of(&variable(says), &["amdgpu"]), None, "{says}");
        }
        assert!(of(&variable("VK_LOADER_DEBUG"), &["amdgpu"]).is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_gpu_whose_driver_the_kernel_doesnt_say_is_one_all_the_same() {
        let list = std::env::temp_dir().join(format!("machopo-gpus-{}", std::process::id()));
        for (node, driver) in [
            ("card1", Some("amdgpu")),
            ("renderD128", Some("amdgpu")),
            ("renderD129", None),
        ] {
            let device = list.join(node).join("device");
            std::fs::create_dir_all(&device).unwrap();
            if let Some(driver) = driver {
                let driver = Path::new("../../../bus/pci/drivers").join(driver);
                std::os::unix::fs::symlink(driver, device.join("driver")).unwrap();
            }
        }
        let mut kernels = kernels_gpu_drivers(&list);
        std::fs::remove_dir_all(&list).unwrap();
        kernels.sort_unstable();
        assert_eq!(kernels, ["", "amdgpu"]);
        assert_eq!(kernels_gpu_drivers(&list), Vec::<OsString>::new());
    }

    /// Those that a GPU process is started with, where there is a GPU.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_gpu_process_is_told_which_drivers_to_leave_out() {
        let mut command = Command::new("machopo");
        limit_environment(&mut command);
        let told = command
            .get_envs()
            .find(|(name, _)| *name == LEAVES_OUT_DRIVERS);
        let told = told.and_then(|(_, value)| value.map(OsStr::to_owned));
        let given: Vec<_> = std::env::vars_os().collect();
        let users = std::env::var_os(LEAVES_OUT_DRIVERS);
        let kernels = kernels_gpu_drivers(Path::new(KERNELS_GPUS));
        let others = vulkan_drivers_of_others(&given, &kernels);
        assert_eq!(told, users.or(others.map(OsString::from)));
        for node in std::fs::read_dir("/dev/dri")
            .into_iter()
            .flatten()
            .flatten()
        {
            if node.file_name().as_encoded_bytes().starts_with(b"renderD") {
                assert!(!kernels.is_empty());
            }
        }
    }

    #[test]
    fn no_sandbox_is_a_switch_before_the_attempt() {
        let arguments = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(!no_sandbox(arguments(&[])));
        assert!(no_sandbox(arguments(&["--no-sandbox"])));
        assert!(no_sandbox(arguments(&[
            "--other",
            "--no-sandbox",
            "--",
            "x"
        ])));
        assert!(!no_sandbox(arguments(&["--", "--no-sandbox"])));
    }
}

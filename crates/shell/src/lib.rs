//! The browser shell (`//chrome/browser/ui` + `content_shell`) as a library,
//! so its end-to-end tests can drive the pipeline headless in-process. The `machopo` binary (`main.rs`) adds the window and argument
//! parsing.

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

pub mod animation_settings;
pub mod automation;
mod automation_cookies;
pub mod automation_session;
pub mod browser_view;
pub mod browser_view_layout;
pub mod browser_window;
pub mod bubble;
mod card;
pub mod chrome;
#[cfg(not(any(target_os = "macos", windows)))]
mod desktop_entry;
pub mod devtools_http_handler;
pub mod devtools_pipe_handler;
pub mod dialog;
pub mod external_protocol_bubble;
pub mod external_protocol_dialog;
pub mod external_protocols;
pub mod fd_limit;
pub mod fullscreen_bubble;
pub mod gpu_sandbox;
pub mod gpu_watchdog;
pub mod headless;
pub mod input_event_activation_protector;
pub mod javascript_dialog;
pub mod keyboard;
#[cfg(test)]
mod language_tests;
pub mod mouse;
pub mod omnibox;
pub mod paste_menu;
pub mod popup_bubble;
pub mod popup_menu;
pub mod renderer_sandbox;
pub mod sad_tab;
pub mod scenario;
pub mod shutdown_signals;
pub mod sidebar;
pub mod storage_access_bubble;
pub mod system_colors;
pub mod tab_strip;
pub mod tab_strip_model;
pub mod theme;
pub mod toolbar;
pub mod trace;
pub mod url_fixup;
pub mod version_info;
mod web_view_fade;
pub mod windowless;

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use protocol::gpu_channel::{GpuPreferences, GpuRasterDrivers, WebGlDrivers};

/// The renderer's script engines (its `ScriptEngineFactory`): V8, and
/// wasmtime for a document that declares its scripts wasm; V8 for a
/// dedicated worker's.
pub const SCRIPT_ENGINES: browser::ScriptEngineFactory = browser::ScriptEngineFactory {
    engine: dom_js::V8Engine::boxed,
    wasm_engine: Some(dom_wasm::WasmEngine::boxed),
    worker_engine: Some(dom_js::V8WorkerEngine::boxed),
    message_codec: Some(dom_js::message_codec),
    set_default_locale: Some(dom_js::set_default_locale),
};

/// What tells the executable which kind of child process it is to be
/// (Chromium's `--type=`): its first argument is this and the kind, so
/// that it knows what it is before it reads anything else. Without one,
/// it is the browser.
pub const PROCESS_TYPE_SWITCH: &str = "--type=";

/// What tells the executable it is to be a renderer process (Chromium's
/// `--type=renderer`): [`PROCESS_TYPE_SWITCH`] and the kind.
pub const RENDERER_PROCESS_SWITCH: &str = "--type=renderer";

/// What tells the executable it is to be the GPU process (Chromium's
/// `--type=gpu-process`): [`PROCESS_TYPE_SWITCH`] and the kind.
pub const GPU_PROCESS_SWITCH: &str = "--type=gpu";

/// What the executable exits with as a renderer process or the GPU
/// process that had no channel to a browser (it was started by hand).
pub const NO_CHANNEL_EXIT: u8 = 2;

/// Whether Viz is a GPU process of its own when neither `--gpu-process`
/// nor `--in-process-gpu` says (Chromium's is everywhere but Android
/// WebView): where the window shows what a GPU process draws and it is in
/// a sandbox.
pub const GPU_PROCESS_BY_DEFAULT: bool =
    cfg!(any(target_os = "macos", target_os = "linux", windows));

/// Viz as a GPU process of its own: `executable` (machopo's) started again
/// as one, and whether, once none can run (one has gone too often lately,
/// or none starts), Viz is threads of the browser's in its place for the
/// rest of the run. Only a GPU process by default falls back: one asked
/// for (`--gpu-process`) ends machopo, so that a run that asked for it
/// never goes on as another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuProcess {
    pub executable: std::path::PathBuf,
    pub falls_back: bool,
}

/// The GPU process as it has started, before it is anything else: in its
/// sandbox, with the watchdog its arguments say.
pub struct GpuStart {
    watchdog: viz::Watchdog,
    /// Where it enters its sandbox later (Linux and Windows: once its
    /// device is made).
    sandbox: viz::GpuSandbox,
}

/// The first thing the GPU process does, before it has a second thread
/// (a log, a trace) or a device: it enters its sandbox, as its arguments
/// after [`GPU_PROCESS_SWITCH`] say (on Linux and Windows, it is told how
/// to once its device is made). An error is what the process exits with,
/// the reason said on standard error.
pub fn start_gpu() -> Result<GpuStart, u8> {
    match gpu_sandbox::enter(std::env::args_os().skip(2)) {
        Ok(sandbox) => Ok(GpuStart {
            watchdog: gpu_watchdog::from_arguments(std::env::args_os().skip(2)),
            sandbox,
        }),
        Err(error) => {
            eprintln!(
                "machopo: the GPU process isn't started: it couldn't enter its sandbox: \
                 {error}. ({} runs it without one.)",
                renderer_sandbox::NO_SANDBOX_SWITCH
            );
            Err(renderer_sandbox::NO_SANDBOX_EXIT)
        }
    }
}

/// Is the GPU process until it ends (Chromium's `GpuMain`): the end of
/// the channel its browser started it with, and Viz run on it. What the
/// process exits with.
pub fn gpu_main(start: GpuStart) -> u8 {
    let Some(channel) = ipc::platform::inherited() else {
        eprintln!(
            "machopo: {GPU_PROCESS_SWITCH} is how machopo starts its own GPU process: there is \
             no browser to draw for"
        );
        return NO_CHANNEL_EXIT;
    };
    match viz::run_gpu_process(channel, start.watchdog, start.sandbox, picture_decoders()) {
        viz::GpuExit::Ended => 0,
        viz::GpuExit::NotStarted => 3,
    }
}

/// What decodes the renderers' videos on this system: on its GPUs, where anything here
/// does, and otherwise, where it has a decoder of its own for that.
fn picture_decoders() -> viz::PictureDecoderFactories {
    #[cfg(windows)]
    return viz::PictureDecoderFactories {
        hardware: Some(Box::new(viz::D3dVideoDecoders::default())),
        software: None,
    };
    #[cfg(target_os = "macos")]
    return viz::PictureDecoderFactories {
        hardware: Some(Box::new(viz::VideoToolboxDecoders)),
        software: Some(Box::new(viz::VideoToolboxDecoders)),
    };
    #[cfg(target_os = "linux")]
    return viz::PictureDecoderFactories {
        hardware: Some(Box::new(viz::VaapiVideoDecoders::default())),
        software: None,
    };
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    viz::PictureDecoderFactories::default()
}

/// Only the CPU decodes videos, as Chromium's switch.
pub const DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH: &str = "--disable-accelerated-video-decode";

/// By what WebGL is drawn, [`parse_webgl`]'s to read.
pub const WEBGL_SWITCH: &str = "--webgl";

/// The drivers that `value`, [`WEBGL_SWITCH`]'s, says may draw WebGL.
pub fn parse_webgl(value: &str) -> Result<WebGlDrivers, String> {
    match value {
        "off" => Ok(WebGlDrivers::Off),
        "gpu" => Ok(WebGlDrivers::Gpu),
        "any" => Ok(WebGlDrivers::Any),
        other => Err(format!(
            "{WEBGL_SWITCH} wants off, gpu or any, not {other:?}"
        )),
    }
}

/// By what the pages' tiles are drawn, [`parse_gpu_raster`]'s to read.
pub const GPU_RASTER_SWITCH: &str = "--gpu-raster";

/// [`GPU_RASTER_SWITCH`] as tests that look at what is drawn give it: no two GPUs
/// draw quite the same, nor does one as the CPU does, and the CPU draws the pages
/// till the GPU's shaders are compiled.
pub const NO_GPU_RASTER: &str = "--gpu-raster=off";

/// The drivers that `value`, [`GPU_RASTER_SWITCH`]'s, says may draw the pages'
/// tiles.
pub fn parse_gpu_raster(value: &str) -> Result<GpuRasterDrivers, String> {
    match value {
        "off" => Ok(GpuRasterDrivers::Off),
        "gpu" => Ok(GpuRasterDrivers::Gpu),
        "any" => Ok(GpuRasterDrivers::Any),
        other => Err(format!(
            "{GPU_RASTER_SWITCH} wants off, gpu or any, not {other:?}"
        )),
    }
}

/// Has the GPU process that draws the pages' tiles draw their 2D canvases too. Not by
/// default till all that a canvas does works there.
pub const GPU_CANVAS_SWITCH: &str = "--gpu-canvas";

/// Whether [`GPU_CANVAS_SWITCH`] was given, for the browsers started from now on.
pub static GPU_CANVAS: AtomicBool = AtomicBool::new(false);

/// What the GPU processes are told ([`set_gpu_preferences`]).
static GPU_PREFERENCES: Mutex<GpuPreferences> = Mutex::new(GpuPreferences {
    decodes_videos: false,
    webgl: WebGlDrivers::Off,
    gpu_raster: GpuRasterDrivers::Off,
});

/// What drivers may do in the GPU processes that are started from now on: said by
/// machopo, as its switches say. A browser in a test's process has them do nothing but
/// draw it: tests play many videos at once, and what a driver makes of that may
/// take the computer's other programs down with it.
pub fn set_gpu_preferences(preferences: GpuPreferences) {
    *GPU_PREFERENCES.lock().unwrap_or_else(|e| e.into_inner()) = preferences;
}

/// Viz as a GPU process of its own, `executable` started again as one
/// ([`GPU_PROCESS_SWITCH`]), as often as one is in place of one gone,
/// drawing into `output`, ticked by `vsync`'s
/// display if there is one (it stays here and forwards its ticks), the
/// buffers it draws the window into shown by `presentation` where the
/// browser shows them. It is started in its sandbox, or enters it (unless
/// the browser was told `--no-sandbox`), has the watchdog the browser's
/// switches say, has drivers do what [they may](set_gpu_preferences), and
/// has only the listed part of the browser's environment.
/// Once none can run, Viz is what `fall_back` makes, if there is one.
pub fn gpu_process_launcher(
    executable: std::path::PathBuf,
    output: protocol::gpu_channel::GpuOutput,
    vsync: Option<Box<dyn viz::VSyncSource>>,
    fall_back: Option<browser::GpuFallBack>,
    presentation: Option<std::sync::Arc<dyn browser::GpuPresentation>>,
) -> browser::GpuLauncher {
    let falls_back = fall_back.is_some();
    browser::GpuLauncher::Process {
        start: Box::new(move || {
            let mut command = std::process::Command::new(&executable);
            command.arg(GPU_PROCESS_SWITCH);
            gpu_sandbox::append_switches(&mut command, falls_back);
            gpu_watchdog::append_switches(&mut command);
            gpu_sandbox::limit_environment(&mut command);
            // Its input is nothing, its output and errors the browser's,
            // as a renderer process's.
            command.stdin(std::process::Stdio::null());
            let mut process = browser::ChildProcess::new(command);
            // What `limit_environment` cleared, where the process isn't the
            // standard library's to start.
            #[cfg(windows)]
            {
                process.clear_environment = gpu_sandbox::LIMITS_ENVIRONMENT;
            }
            process.sandbox = gpu_sandbox::sandbox();
            // Started inside its sandbox, it can open nothing: what it writes
            // is opened for it here.
            #[cfg(windows)]
            if process.sandbox.is_some() {
                renderer_sandbox::windows::hand_trace(&mut process);
            }
            process
        }),
        output,
        vsync,
        fall_back,
        presentation,
        preferences: *GPU_PREFERENCES.lock().unwrap_or_else(|e| e.into_inner()),
    }
}

/// A renderer process as it has started, before it is anything else: in
/// its sandbox.
pub struct RendererStart(());

/// The first thing a renderer process does, before it has a second thread
/// (a log, a trace): it enters its sandbox, as its arguments after
/// [`RENDERER_PROCESS_SWITCH`] say. An error is what the process exits
/// with, the reason said on standard error.
pub fn start_renderer() -> Result<RendererStart, u8> {
    let switches = renderer_sandbox::ChildSwitches::parse(std::env::args_os().skip(2));
    match renderer_sandbox::enter(&switches) {
        Ok(()) => Ok(RendererStart(())),
        Err(error) => {
            eprintln!(
                "machopo: the renderer process isn't started: it couldn't enter its sandbox: \
                 {error}. ({} runs it without one.)",
                renderer_sandbox::NO_SANDBOX_SWITCH
            );
            Err(renderer_sandbox::NO_SANDBOX_EXIT)
        }
    }
}

/// Is a renderer process until it ends (Chromium's `RendererMain`): the
/// end of the channel its browser started it with, and the renderer run
/// on it with this executable's script engines. What the process exits
/// with.
pub fn renderer_main(_: RendererStart) -> u8 {
    let Some(channel) = ipc::platform::inherited() else {
        eprintln!(
            "machopo: {RENDERER_PROCESS_SWITCH} is how machopo starts its own renderers: \
             there is no browser to render for"
        );
        return NO_CHANNEL_EXIT;
    };
    match browser::run_child_process(channel, SCRIPT_ENGINES) {
        browser::ChildExit::Ended => 0,
        browser::ChildExit::NotStarted => 3,
        browser::ChildExit::Crashed => 4,
    }
}

/// How the tabs' renderers are run: each in a process of its own when
/// `process_per_tab` (`executable`, or else this one again, as a renderer:
/// [`RENDERER_PROCESS_SWITCH`], and what it is to know before it enters
/// its sandbox; on Windows, started in it), or as threads of this
/// process. `test_fonts` as the renderers' flags have it.
pub fn renderer_launcher(
    process_per_tab: bool,
    executable: Option<std::path::PathBuf>,
    test_fonts: bool,
) -> browser::RendererLauncher {
    if !process_per_tab {
        return browser::RendererLauncher::InProcess(SCRIPT_ENGINES);
    }
    browser::RendererLauncher::Process {
        start: std::sync::Arc::new(move || {
            // The executable as it was started: one replaced on disk since is
            // another build, which may speak otherwise. A path that can't be
            // had starts nothing, and the tab says its renderer didn't start.
            let executable = executable
                .clone()
                .unwrap_or_else(|| std::env::current_exe().unwrap_or_default());
            let mut command = std::process::Command::new(executable);
            command.arg(RENDERER_PROCESS_SWITCH);
            renderer_sandbox::ChildSwitches::for_renderer(test_fonts).append_to(&mut command);
            renderer_sandbox::limit_environment(&mut command);
            // This machine's time zone, by name: ICU then finds it without the
            // zone files, which the renderer's sandbox doesn't let it read.
            #[cfg(target_os = "linux")]
            if let Some(zone) = renderer_sandbox::linux::renderer_time_zone() {
                command.env("TZ", zone);
            }
            // Its input is nothing, as a Chromium child's (`LaunchProcess`); its
            // output and errors are the browser's, as a Chromium child's are.
            // The pipe isn't among them: the browser took its ends
            // close-on-exec (not inheritable on Windows), so a client hears the
            // pipe end as the browser does, not once the last renderer has.
            command.stdin(std::process::Stdio::null());
            let mut process = browser::ChildProcess::new(command);
            // What `limit_environment` cleared, where the process isn't the
            // standard library's to start.
            #[cfg(windows)]
            {
                process.clear_environment = renderer_sandbox::LIMITS_ENVIRONMENT;
            }
            process.sandbox = renderer_sandbox::sandbox();
            // Started inside its sandbox, it can open nothing: what it writes
            // is opened for it here.
            #[cfg(windows)]
            if process.sandbox.is_some() {
                renderer_sandbox::windows::hand_files(&mut process);
            }
            process
        }),
        wasm_engine: true,
    }
}

/// URLs pass through; anything else is a file path, which becomes a
/// `file://` URL (relative paths are resolved against the working
/// directory).
pub fn to_url(arg: &str) -> String {
    if arg.starts_with("about:") || arg.contains("://") {
        return arg.to_owned();
    }
    let path = std::path::Path::new(arg);
    let absolute = std::fs::canonicalize(path)
        .or_else(|_| std::env::current_dir().map(|dir| dir.join(path)))
        .unwrap_or_else(|_| path.to_owned());
    browser::loader::file_url(&absolute).unwrap_or_else(|| arg.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gpu_processes_have_drivers_do_nothing_till_that_is_said() {
        let told = || {
            let output = protocol::gpu_channel::GpuOutput::Offscreen(gfx::Size::new(1, 1));
            match gpu_process_launcher("machopo".into(), output, None, None, None) {
                browser::GpuLauncher::Process { preferences, .. } => preferences,
                _ => panic!("a GPU process's"),
            }
        };
        assert_eq!(told(), GpuPreferences::default());
        let both = GpuPreferences {
            decodes_videos: true,
            webgl: WebGlDrivers::Gpu,
            gpu_raster: GpuRasterDrivers::Gpu,
        };
        set_gpu_preferences(both);
        assert_eq!(told(), both);
        // For the other tests in this process.
        set_gpu_preferences(GpuPreferences::default());
    }
}

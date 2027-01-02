//! `machopo`: the browser shell (`//chrome/browser/ui` + `content_shell`).
//! `machopo --help` describes the options and environment variables.
//!
//! Thread layout:
//!
//! - `main` (Chromium: `CrBrowserMain`): winit event loop, window, UI.
//! - `VizCompositorThread`: aggregates frames and presents with wgpu; in the
//!   GPU process by default (`--type=gpu`), with `CrGpuMain`.
//! - `CrRendererMain`: one per tab; V8, pipeline, cc's main side.
//! - `Compositor`: one per tab; cc's impl side: Viz's `BeginFrame`s and the
//!   browser's input come here, and it scrolls without the main thread.
//! - `Chrome_IOThread`: renderer -> browser messages, and `RendererGone`
//!   once the renderer's channel closes; passes the renderer's subresource
//!   requests to the network service.
//! - `NetworkService`: every load (`net`), on a tokio runtime.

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

mod window;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use base::memory::{self, Part};
use browser::{HostMappingRules, NetworkContextParams};
use ipc::platform::InheritError;
use protocol::gpu_channel::{GpuPreferences, GpuRasterDrivers, WebGlDrivers};
use shell::chrome::UiLayout;
use shell::devtools_http_handler::{self, AllowedOrigins};
use shell::theme::ColorMode;
use shell::{devtools_pipe_handler, to_url};
use tracing_log::AsLog;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const DEFAULT_URL: &str = "about:demo";
// Rust's allocations in machopo (the nodes' data, the parser's, style's) go
// through mimalloc, as Chromium's go through PartitionAlloc (PartitionAlloc-
// Everywhere); C++'s (V8, Skia) stay with the platform's malloc, so memory
// one side allocates the other must never free. On request `allocator` keeps
// a ledger of what it is for. Only this executable: the other crates' tests
// keep the platform's allocator.
#[global_allocator]
static GLOBAL: allocator::Allocator = allocator::Allocator;

const DEFAULT_LOG_FILTER: &str = "info,wgpu_core=warn,wgpu_hal=warn,naga=warn";

const USAGE: &str = "\
usage: machopo [--ui-layout LAYOUT] [--ui-theme THEME] [--lang LANGUAGE] [--scale F]
           [--test-fonts] [--num-raster-threads N] [--num-style-threads N]
           [--num-image-decode-threads N] [--user-data-dir DIR]
           [--use-mock-keychain] [--single-process | --process-per-tab] [--no-sandbox]
           [--disable-audio-output] [--autoplay-policy=POLICY]
           [--gpu-process | --in-process-gpu]
           [--gpu-watchdog-timeout-seconds N | --disable-gpu-watchdog]
           [--disable-accelerated-video-decode] [--webgl off|gpu|any]
           [--gpu-raster off|gpu|any]
           [--remote-debugging-port PORT [--remote-allow-origins ORIGINS]]
           [URL|PATH]
       machopo --remote-debugging-pipe [--headless [--hang-timeout MS]
           [--wait-for-all-pipeline-stages-before-draw] [--hide-scrollbars]]
           [--lang LANGUAGE] [--scale F]
           [--host-resolver-rules RULES] [--additional-trust-anchors PEM] [--test-fonts]
           [--num-raster-threads N] [--num-style-threads N]
           [--num-image-decode-threads N] [--user-data-dir DIR]
           [--use-mock-keychain] [--single-process | --process-per-tab] [--no-sandbox]
           [--disable-audio-output] [--autoplay-policy=POLICY]
           [--gpu-process | --in-process-gpu]
           [--gpu-watchdog-timeout-seconds N | --disable-gpu-watchdog]
           [--disable-accelerated-video-decode] [--webgl off|gpu|any]
           [--gpu-raster off|gpu|any]
           [--remote-debugging-port PORT [--remote-allow-origins ORIGINS]]

Options that take a value take it as --name VALUE or --name=VALUE.";

/// `machopo --help`. Keep it in step with `parse_args` and the environment
/// variables `bindings` and `main` read.
fn help() -> String {
    format!(
        "\
machopo: a Chromium-like browser in Rust.

{USAGE}

Opens URL or the file at PATH in a window, or with --remote-debugging-pipe
is driven through a pipe by what started it. URLs:
http://..., https://..., file://..., about:blank, about:demo (the built-in
demo page, the default), about:memory (what each process uses memory for).
Anything else is taken as a path; a relative one is resolved against the
working directory.

Options:
  --ui-layout LAYOUT  In a window (not with --remote-debugging-pipe): how the
                      UI is laid out at first, horizontal (the default: the
                      tabs above the toolbar) or sidebar (the toolbar and
                      the tabs down the left). Cmd+Shift+, (Ctrl+Shift+,
                      elsewhere) switches between them.
  --ui-theme THEME    In a window (not with --remote-debugging-pipe): light or
                      dark, the UI's colors (not the pages'). By default the
                      system's, changing as it does.
  --lang LANGUAGE     The UI's language and the one pages are told the user
                      reads, as Chrome's switch. The UI has {languages}.
                      Without it, or if there is no translation to it, the UI
                      is in the first of the system's languages that has one,
                      or else in English. Pages are told of more languages
                      than those. With --remote-debugging-pipe the system
                      isn't asked.
  --scale F           The device scale factor, as Chromium's
                      --force-device-scale-factor. With --headless it is 1
                      by default, and the pipe's screenshots are the viewport times F, in
                      physical pixels. A window takes F in place of the
                      screen's, F physical pixels a CSS pixel.
  --test-fonts        Use only the built-in test fonts: Ahem, and Lato for
                      every generic family, as the reftests do.
  --process-per-tab   Each tab's renderer is a process of its own (machopo
                      started again with --type=renderer), which a page
                      that crashes takes down alone, and so is that of
                      each site its page has an iframe of. The default.
  --single-process    Every renderer is threads of machopo's own process,
                      as Chromium's switch: a tab's, and the one each site
                      of its iframes has. They are then outside the
                      operating system's sandbox, and no site is kept from
                      another's memory. Viz is threads of it too.
  --gpu-process       Viz, which draws what the tabs and the UI show, is a
                      process of its own (machopo started again with
                      --type=gpu), in a sandbox. The default. Given, it
                      never becomes threads of machopo's own process,
                      which by default it does once GPU processes keep
                      ending, on macOS and Windows when the window can't
                      show what it draws (Windows' can't with
                      WGPU_DX12_PRESENTATION_SYSTEM=hwnd set), and on
                      Windows when it can't use the machine's GPU in its
                      sandbox. On Linux a
                      window is a Wayland compositor's (X11's doesn't
                      open), and shows what a GPU process draws with
                      Linux 6.0 or later and a compositor that takes
                      dmabufs: without them it opens only with
                      --in-process-gpu.
  --in-process-gpu    Viz is threads of machopo's own process, as
                      Chromium's switch, outside the GPU process's
                      sandbox.
  --gpu-watchdog-timeout-seconds N
                      How long a task of Viz's in the GPU process may run,
                      as Chromium's switch: one stuck, its driver or Viz
                      itself, is found between N and 2N seconds after it
                      began, and the GPU process ends and another is
                      started in its place. By default 25 on macOS, 30 on
                      Windows and 15 elsewhere.
  --disable-gpu-watchdog
                      Nothing ends a GPU process that is stuck, as
                      Chromium's switch: for stepping through one in a
                      debugger.
  --disable-accelerated-video-decode
                      The GPU process has its GPU decode no videos, as
                      Chromium's switch: the pages' own processes do, on
                      the CPU.
  --webgl off|gpu|any
                      The GPU process opens the driver that WebGL is drawn
                      by, on Linux and Windows as it starts and on macOS
                      once a page draws: not at all, and pages have no
                      WebGL; a GPU's (or Windows' own that draws on the
                      CPU, where there is no GPU), which is the default;
                      or also one that draws on the CPU, for tests.
  --gpu-raster off|gpu|any
                      What the GPU process draws of the pages: only the
                      window, from what the pages' own processes drew on
                      the CPU; what is in them too, and what is on their
                      2D canvases but small ones, on a GPU, which is the
                      default (where there is none, the CPU draws them);
                      or also on a driver that draws on the CPU, and
                      nothing is drawn till the GPU process can draw
                      that too, for tests.
  --no-sandbox        A renderer process isn't put in the operating
                      system's sandbox, nor the GPU process, as
                      Chromium's switch: a page that takes over its
                      renderer then has what machopo has. For finding out
                      whether the sandbox is what breaks something. (The
                      sandbox is Linux's, Landlock and seccomp, macOS's,
                      a Seatbelt profile, and Windows's, an app
                      container, a job and the process's mitigations; a
                      process doesn't start without it.)
  --allow-third-party-modules
                      On Windows, a renderer process and the GPU process
                      may load DLLs that Microsoft didn't sign, as
                      Chromium's switch: for a machine where other
                      software puts its own DLL into every process and
                      one doesn't start without, or whose GPU's driver
                      isn't signed (Viz is then threads of machopo's own
                      process, and with --gpu-process draws on the CPU;
                      the log says so). The rest of the sandbox stays.
  --num-raster-threads N
                      Threads each page's tiles are rastered on at once, as
                      Chromium's switch (default 1: on the compositor's
                      thread). More raster a page of many tiles faster
                      (resizing it: about 4 times on 9 threads), but take
                      CPU and memory from the page while it runs; here,
                      {threads} would leave a processor to its main thread.
  --num-style-threads N
                      Total threads each renderer's style recalc uses (1
                      stays on the renderer main thread; N > 1 spawns N - 1
                      background workers plus the main thread; default:
                      automatic based on logical CPU count, capped at 4).
  --num-image-decode-threads N
                      Background worker threads each renderer process shares
                      for off-compositor image decoding and mipmap scaling
                      (0 decodes synchronously on the compositor thread;
                      default: automatic based on logical CPU count, 1 or 2,
                      capped at 16).
  --remote-debugging-pipe
                      Be driven through a pipe, as Chrome's switch, by
                      machopo's WebDriver driver (machopodriver), the
                      scenario tests' runner or Chrome's clients
                      (Playwright, Puppeteer): DevTools-protocol JSON
                      messages, each followed by a NUL, read from file
                      descriptor 3 and written to 4 (on Windows, the
                      handles --remote-debugging-io-pipes=READ,WRITE
                      names). In a shell, 3<&0 4>&1 makes them standard
                      input and output. The window is a real one, which
                      stays on top and ignores the mouse and keyboard
                      meanwhile (but with --headless). Ends when the
                      pipe's input does. Logs go to standard error, as
                      always.
  --headless          With --remote-debugging-pipe: a window without the
                      platform's, as Chrome's switch: nothing shows.
  --hang-timeout MS   With --remote-debugging-pipe --headless: how long a
                      renderer may leave a commit or an input event
                      unanswered before it counts as not responding
                      (Machopo.targetUnresponsive), for tests; else 30 s
                      for a commit and 15 s for input.
  --wait-for-all-pipeline-stages-before-draw
                      With --remote-debugging-pipe --headless: wait for each
                      started main frame to commit before answering Viz's
                      BeginFrame (no 8 ms commit deadline), for tests.
  --hide-scrollbars   With --remote-debugging-pipe --headless: draw no
                      overlay scrollbars, as Chromium's switch, for tests
                      that compare screenshots (a scroll shows them for a
                      second).
  --host-resolver-rules RULES
                      With --remote-debugging-pipe: hosts that resolve to a fixed
                      address (and port, for URLs that name none), or not
                      at all, as Chromium's switch; web tests map WPT's
                      domains to this machine with
                      \"MAP nonexistent.*.test ^NOTFOUND, MAP *.test 127.0.0.1\".
  --additional-trust-anchors PEM
                      With --remote-debugging-pipe: trust the root
                      certificates in the PEM file too, as web tests do
                      WPT's.
  --user-data-dir DIR Keep the profile (what pages store) in the folder DIR,
                      made if it isn't there, as Chrome's switch, its HTTP
                      cache in DIR's Cache (for a DIR in the user's data
                      folder, at the same place in the system's folder
                      for caches, as the user's own is). Without it a
                      window's is the user's own ({default_profile}, its
                      HTTP cache in {default_cache}), and
                      --remote-debugging-pipe's is in memory, gone as it
                      ends.
                      Only one machopo has a folder at a time: a second one
                      doesn't start.
  --use-mock-keychain Encrypt on-disk cookies with a fixed in-memory key
                      instead of the operating system's credential store, as
                      Chromium's switch. For automated tests and environments
                      without a keyring service; do not use for real profiles.
  --disable-audio-output
                      Pages play as always, but nothing is heard, as
                      Chromium's switch: the system's sound output isn't
                      opened. With --headless it never is.
  --autoplay-policy POLICY
                      When a page may play sound, as Chromium's switch:
                      document-user-activation-required (the default), once
                      the user has clicked or typed in it, or in a page of
                      the same site that led to it; no-user-gesture-required,
                      always.
  --remote-debugging-port PORT
                      In a window or with --remote-debugging-pipe: serve the
                      DevTools protocol on 127.0.0.1:PORT (0: a free port),
                      as Chrome's switch, for Chrome's DevTools
                      (chrome://inspect) and other CDP clients: /json/list
                      lists the tabs, and websockets connect to the
                      browser or straight to a tab. Where it listens goes
                      to standard error. The methods are the pipe's; of its
                      Machopo domain, a window without
                      --remote-debugging-pipe has only Machopo.getMemory.
  --remote-allow-origins ORIGINS
                      Pages of these origins (comma-separated, or *) may
                      connect too, as Chrome's switch; by default no page
                      may but Chrome's DevTools' own.
  --block-loopback-port PORT
                      Block web requests (HTTP/HTTPS/WebSocket, including DNS
                      rebinding to loopback/unspecified addresses) to loopback
                      TCP PORT (1..=65535). Repeatable up to 64 ports.
  --version           Print which machopo this is.
  -h, --help          Print this help.

Environment (a renderer in a process of its own is given these, the other
MACHOPO_ and MIMALLOC_ ones, RUST_BACKTRACE, RUST_MIN_STACK, NO_COLOR, the
time zone's, LD_PRELOAD and LD_LIBRARY_PATH on Linux,
DYLD_INSERT_LIBRARIES, DYLD_LIBRARY_PATH, __CF_USER_TEXT_ENCODING and
SAMPLY_BOOTSTRAP_SERVER_NAME on macOS, SystemRoot and SystemDrive on
Windows, where names are in any case, and nothing else of the
environment):
  RUST_LOG                 Log filter (default: {DEFAULT_LOG_FILTER}).
                           style=debug lists the CSS that was ignored.
                           style, layout, paint and compositor at debug log
                           what each frame did again: elements restyled,
                           boxes rebuilt and laid out, boxes painted, tiles
                           rastered.
  MACHOPO_V8_FLAGS             Extra V8 flags, e.g. \"--trace-gc\".
  MACHOPO_V8_THREAD_POOL_SIZE  V8 worker threads (default: V8 decides).
  MACHOPO_GC_OPTIONS           The DOM's heap's options for the GC's test runs,
                           comma-separated: stress (a GC's work at every
                           safepoint), verify (the heap checked after each
                           GC), nursery=BYTES (default: none).
  MIMALLOC_PURGE_DELAY     How long machopo's allocator (mimalloc, for the Rust
                           side) keeps freed memory before giving it back to
                           the system, in ms (default 1000); 0 gives it back at
                           once: less memory at its peak, a little slower.
  MACHOPO_MEMORY_PARTS         1 has about:memory say what Rust's memory is used for,
                           part by part, and how much of it is in use; it
                           costs a few percent of speed and memory.
  MACHOPO_TRACE                A file to write a trace of what each thread did to,
                           as Perfetto's protobuf (Perfetto's UI opens it):
                           the spans, named as Chrome's trace events, V8's
                           own events (GC, deopts), cppgc's phases (the
                           DOM's heap), and the page's
                           performance.mark() and measure(), as Chrome's
                           blink.user_timing. A renderer in a process of
                           its own, and the GPU process, write their own,
                           the file's name with its process id after it.
  MACHOPO_GPU_ADAPTER          cpu draws with the CPU adapter (WARP on Windows,
                           Mesa's lavapipe or llvmpipe on Linux) even with a
                           GPU; by default a GPU, the CPU adapter only if
                           there is none.

Keyboard and mouse shortcuts in the window: see crates/shell/README.md.",
        languages = l10n::LOCALES_WITH_STRINGS.join(", "),
        threads =
            std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1)),
        default_profile = browser::default_user_data_dir().map_or_else(
            || "nowhere here: the environment doesn't say where".to_owned(),
            |dir| dir.display().to_string()
        ),
        default_cache = browser::default_user_data_dir().map_or_else(
            || "nowhere".to_owned(),
            |dir| browser::user_cache_dir_on(browser::Platform::current(), &dir, |name| {
                std::env::var_os(name)
            })
            .join("Cache")
            .display()
            .to_string()
        ),
    )
}

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Version,
    Run(Box<Args>),
}

/// Maximum number of `--block-loopback-port` flags accepted on the CLI.
const MAX_BLOCKED_LOOPBACK_PORTS: usize = 64;

#[derive(Debug, PartialEq)]
struct Args {
    url: String,
    /// `--ui-layout`.
    ui_layout: UiLayout,
    /// `--ui-theme`; `None`: the system's.
    ui_theme: Option<ColorMode>,
    /// `--lang`; `None`: the system's.
    lang: Option<l10n::Locale>,
    test_fonts: bool,
    /// `--remote-debugging-pipe`.
    pipe: Option<PipeArgs>,
    /// `--scale` for a real window: in place of the screen's.
    window_scale: Option<f32>,
    /// `--num-raster-threads`; `None`: the default.
    num_raster_threads: Option<usize>,
    /// `--num-style-threads`; `None`: automatic default.
    num_style_threads: Option<usize>,
    /// `--num-image-decode-threads`; `None`: automatic default.
    num_image_decode_threads: Option<usize>,
    /// Not `--single-process`: each tab's renderer is a process of its
    /// own.
    process_per_tab: bool,
    /// `--gpu-process` (`true`), `--in-process-gpu` or `--single-process`
    /// (`false`); `None`: the platform's default.
    gpu_process: Option<bool>,
    /// `--no-sandbox`: the renderer processes aren't put in a sandbox,
    /// nor the GPU process.
    no_sandbox: bool,
    /// `--gpu-watchdog-timeout-seconds` or `--disable-gpu-watchdog`.
    gpu_watchdog: viz::Watchdog,
    /// `--disable-accelerated-video-decode`, `--webgl` and `--gpu-raster`: what drivers
    /// may do besides draw the window.
    gpu_preferences: GpuPreferences,
    /// `--allow-third-party-modules`: a renderer process and the GPU
    /// process may load DLLs that Microsoft didn't sign.
    allow_third_party_modules: bool,
    /// `--remote-debugging-port` and `--remote-allow-origins`.
    remote_debugging: Option<devtools_http_handler::Options>,
    /// `--block-loopback-port` ports blocked from web requests to loopback.
    blocked_loopback_ports: Vec<u16>,
    /// `--user-data-dir`.
    user_data_dir: Option<PathBuf>,
    /// `--use-mock-keychain`: use a fixed in-memory key instead of the OS
    /// credential store for on-disk cookies.
    use_mock_keychain: bool,
    /// `--disable-audio-output`: nothing is heard.
    disable_audio_output: bool,
    /// `--autoplay-policy=no-user-gesture-required`.
    autoplay_without_gesture: bool,
}

/// `--remote-debugging-pipe`, and the settings that go with it.
#[derive(Debug, PartialEq)]
struct PipeArgs {
    /// `--headless`: the window without the platform's; else the real one.
    headless: bool,
    /// `--scale`: the device scale factor of the window without the
    /// platform's (a real window takes the screen's).
    scale: f32,
    host_resolver_rules: Option<String>,
    additional_trust_anchors: Option<PathBuf>,
    /// `--hang-timeout`: how long a renderer may leave what the browser
    /// waits for of it unanswered, a test's in place of the defaults.
    hang_timeout: Option<std::time::Duration>,
    /// `--wait-for-all-pipeline-stages-before-draw`: disable the short
    /// `BeginImplFrame` commit deadline so every started main frame commits
    /// on the `BeginFrame` that started it.
    wait_for_all_pipeline_stages_before_draw: bool,
    /// `--hide-scrollbars`: no overlay scrollbars.
    hide_scrollbars: bool,
    /// `--remote-debugging-io-pipes`: on Windows, the pipe's two handles
    /// (elsewhere it is 3 and 4, whatever this says, as Chrome's).
    io_pipes: Option<String>,
}

impl Default for PipeArgs {
    /// Headless, at 1x, the network as it is, no handles named.
    fn default() -> Self {
        Self {
            headless: true,
            scale: 1.0,
            host_resolver_rules: None,
            additional_trust_anchors: None,
            hang_timeout: None,
            wait_for_all_pipeline_stages_before_draw: false,
            hide_scrollbars: false,
            io_pipes: None,
        }
    }
}

/// Parses the arguments after the program name. Errors say what was wrong.
fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut url = None;
    let mut ui_layout = None;
    let mut ui_theme = None;
    let mut lang = None;
    let mut scale = None;
    let mut test_fonts = false;
    let mut pipe = false;
    let mut headless = false;
    let mut io_pipes = None;
    let mut hang_timeout = None;
    let mut wait_for_all_pipeline_stages_before_draw = false;
    let mut hide_scrollbars = false;
    let mut host_resolver_rules = None;
    let mut additional_trust_anchors = None;
    let mut num_raster_threads = None;
    let mut num_style_threads = None;
    let mut num_image_decode_threads = None;
    let mut single_process = false;
    let mut process_per_tab = false;
    let mut no_sandbox = false;
    let mut gpu_process_switch = false;
    let mut in_process_gpu = false;
    let mut gpu_watchdog_timeout = None;
    let mut disable_gpu_watchdog = false;
    let mut gpu_preferences = GpuPreferences {
        decodes_videos: true,
        webgl: WebGlDrivers::Gpu,
        gpu_raster: GpuRasterDrivers::Gpu,
    };
    let mut allow_third_party_modules = false;
    let mut remote_debugging_port = None;
    let mut remote_allow_origins = None;
    let mut blocked_loopback_ports = Vec::new();
    let mut user_data_dir = None;
    let mut use_mock_keychain = false;
    let mut disable_audio_output = false;
    let mut autoplay_without_gesture = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        // `--name=value`, as Chrome's switches are written (and the tools
        // that start Chrome write them), or `--name value`.
        let (name, mut inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                (name.to_owned(), Some(value.to_owned()))
            }
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| match inline.take() {
            Some(value) => Ok(value),
            None => it.next().ok_or_else(|| format!("{name} needs a value")),
        };
        match name.as_str() {
            "--scale" => {
                let v = value("--scale")?;
                let parsed = v.parse::<f32>().ok().filter(|f| f.is_finite() && *f > 0.0);
                scale = Some(parsed.ok_or_else(|| {
                    format!("--scale wants a positive number, like 2, not {v:?}")
                })?);
            }
            "--ui-layout" => {
                let v = value("--ui-layout")?;
                ui_layout = Some(match v.as_str() {
                    "horizontal" => UiLayout::Horizontal,
                    "sidebar" => UiLayout::Sidebar,
                    _ => {
                        return Err(format!(
                            "--ui-layout wants horizontal or sidebar, not {v:?}"
                        ));
                    }
                });
            }
            "--ui-theme" => {
                let v = value("--ui-theme")?;
                ui_theme = Some(match v.as_str() {
                    "light" => ColorMode::Light,
                    "dark" => ColorMode::Dark,
                    _ => return Err(format!("--ui-theme wants light or dark, not {v:?}")),
                });
            }
            "--lang" => {
                let v = value("--lang")?;
                lang = Some(v.parse::<l10n::Locale>().map_err(|_| {
                    format!("--lang must be a language's tag, as en-US or zh-TW, not {v:?}")
                })?);
            }
            "--test-fonts" => test_fonts = true,
            "--num-raster-threads" => {
                let v = value("--num-raster-threads")?;
                let parsed = v.parse::<usize>().ok().filter(|n| *n > 0);
                num_raster_threads = Some(parsed.ok_or_else(|| {
                    format!("--num-raster-threads wants a whole number from 1, like 4, not {v:?}")
                })?);
            }
            "--num-style-threads" => {
                let v = value("--num-style-threads")?;
                let parsed = v.parse::<usize>().ok().filter(|n| *n > 0);
                num_style_threads = Some(parsed.ok_or_else(|| {
                    format!("--num-style-threads wants a whole number from 1, like 4, not {v:?}")
                })?);
            }
            "--num-image-decode-threads" => {
                let v = value("--num-image-decode-threads")?;
                let parsed = v.parse::<usize>().ok();
                num_image_decode_threads = Some(parsed.ok_or_else(|| {
                    format!(
                        "--num-image-decode-threads wants a whole number from 0, like 2, not {v:?}"
                    )
                })?);
            }
            "--single-process" => single_process = true,
            "--process-per-tab" => process_per_tab = true,
            "--gpu-process" => gpu_process_switch = true,
            "--in-process-gpu" => in_process_gpu = true,
            shell::gpu_watchdog::TIMEOUT_SWITCH => {
                let v = value(shell::gpu_watchdog::TIMEOUT_SWITCH)?;
                gpu_watchdog_timeout = Some(shell::gpu_watchdog::parse_timeout(&v)?);
            }
            shell::gpu_watchdog::DISABLE_SWITCH => disable_gpu_watchdog = true,
            shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH => {
                gpu_preferences.decodes_videos = false;
            }
            shell::WEBGL_SWITCH => {
                gpu_preferences.webgl = shell::parse_webgl(&value(shell::WEBGL_SWITCH)?)?;
            }
            shell::GPU_RASTER_SWITCH => {
                let drivers = value(shell::GPU_RASTER_SWITCH)?;
                gpu_preferences.gpu_raster = shell::parse_gpu_raster(&drivers)?;
            }
            "--no-sandbox" => no_sandbox = true,
            "--disable-audio-output" => disable_audio_output = true,
            "--autoplay-policy" => {
                autoplay_without_gesture = match value("--autoplay-policy")?.as_str() {
                    "document-user-activation-required" => false,
                    "no-user-gesture-required" => true,
                    other => return Err(format!("unknown --autoplay-policy {other}")),
                };
            }
            "--allow-third-party-modules" => allow_third_party_modules = true,
            "--remote-debugging-pipe" => pipe = true,
            "--headless" => headless = true,
            "--remote-debugging-io-pipes" => io_pipes = Some(value("--remote-debugging-io-pipes")?),
            // What these were, now Chrome's.
            "--automation-pipe" => {
                return Err(
                    "--automation-pipe is --remote-debugging-pipe --headless now: the \
                            pipe is file descriptors 3 and 4, as Chrome's"
                        .into(),
                );
            }
            "--window" => {
                return Err(
                    "--window is gone: --remote-debugging-pipe without --headless is the real \
                     window"
                        .into(),
                );
            }
            "--host-resolver-rules" => host_resolver_rules = Some(value("--host-resolver-rules")?),
            "--hang-timeout" => {
                let v = value("--hang-timeout")?;
                let parsed = v.parse::<u64>().ok().filter(|ms| *ms > 0);
                hang_timeout = Some(std::time::Duration::from_millis(parsed.ok_or_else(
                    || format!("--hang-timeout wants milliseconds from 1, like 500, not {v:?}"),
                )?));
            }
            "--wait-for-all-pipeline-stages-before-draw" => {
                wait_for_all_pipeline_stages_before_draw = true;
            }
            "--hide-scrollbars" => hide_scrollbars = true,
            "--additional-trust-anchors" => {
                additional_trust_anchors =
                    Some(PathBuf::from(value("--additional-trust-anchors")?));
            }
            "--remote-debugging-port" => {
                let v = value("--remote-debugging-port")?;
                remote_debugging_port = Some(v.parse::<u16>().map_err(|_| {
                    format!("--remote-debugging-port wants a port, 0 to 65535, not {v:?}")
                })?);
            }
            "--remote-allow-origins" => {
                remote_allow_origins = Some(value("--remote-allow-origins")?);
            }
            "--block-loopback-port" => {
                let v = value("--block-loopback-port")?;
                let port = v.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| {
                    format!("--block-loopback-port wants a port, 1 to 65535, not {v:?}")
                })?;
                if blocked_loopback_ports.len() >= MAX_BLOCKED_LOOPBACK_PORTS {
                    return Err(format!(
                        "--block-loopback-port accepts at most {MAX_BLOCKED_LOOPBACK_PORTS} ports"
                    ));
                }
                blocked_loopback_ports.push(port);
            }
            "--user-data-dir" => {
                let v = value("--user-data-dir")?;
                if v.is_empty() {
                    return Err("--user-data-dir wants a folder".into());
                }
                user_data_dir = Some(PathBuf::from(v));
            }
            "--use-mock-keychain" => use_mock_keychain = true,
            "-h" | "--help" => return Ok(Command::Help),
            "--version" => return Ok(Command::Version),
            s if s.starts_with('-') => return Err(format!("unknown option {s:?}")),
            _ if url.is_none() => url = Some(arg),
            _ => return Err(format!("more than one URL or path: {arg:?}")),
        }
        if inline.is_some() {
            return Err(format!("{name} takes no value"));
        }
    }
    if single_process && process_per_tab {
        return Err(
            "--single-process and --process-per-tab say opposite things: give one of them".into(),
        );
    }
    // A process a tab unless told otherwise, as Chromium.
    let process_per_tab = !single_process;
    if gpu_process_switch && in_process_gpu {
        return Err(
            "--gpu-process and --in-process-gpu say opposite things: give one of them".into(),
        );
    }
    if gpu_process_switch && single_process {
        return Err(
            "--single-process keeps Viz in machopo's own process too: it and --gpu-process say \
             opposite things"
                .into(),
        );
    }
    let gpu_process = if gpu_process_switch {
        Some(true)
    } else {
        (in_process_gpu || single_process).then_some(false)
    };
    let gpu_watchdog = match (gpu_watchdog_timeout, disable_gpu_watchdog) {
        (Some(_), true) => {
            return Err(format!(
                "{} and {} say opposite things: give one of them",
                shell::gpu_watchdog::TIMEOUT_SWITCH,
                shell::gpu_watchdog::DISABLE_SWITCH
            ));
        }
        (Some(timeout), false) => viz::Watchdog::On { timeout },
        (None, true) => viz::Watchdog::Off,
        (None, false) => viz::Watchdog::default(),
    };
    if pipe && ui_layout.is_some() {
        return Err(
            "--ui-layout only applies to a window: what drives the pipe starts horizontal, so \
             that the page's size doesn't change with it"
                .into(),
        );
    }
    if pipe && ui_theme.is_some() {
        return Err(
            "--ui-theme only applies to a window: what drives the pipe sees the light UI, so \
             that its screenshots don't change with the machine"
                .into(),
        );
    }
    if pipe && url.is_some() {
        return Err(
            "--remote-debugging-pipe is driven through the pipe, which navigates: no URL or path"
                .into(),
        );
    }
    if !pipe
        && (headless
            || host_resolver_rules.is_some()
            || additional_trust_anchors.is_some()
            || io_pipes.is_some())
    {
        return Err(
            "--headless, --host-resolver-rules, --additional-trust-anchors and \
             --remote-debugging-io-pipes only apply with --remote-debugging-pipe"
                .into(),
        );
    }
    if hang_timeout.is_some() && !(pipe && headless) {
        return Err("--hang-timeout only applies with --remote-debugging-pipe --headless".into());
    }
    if wait_for_all_pipeline_stages_before_draw && !(pipe && headless) {
        return Err(
            "--wait-for-all-pipeline-stages-before-draw only applies with \
             --remote-debugging-pipe --headless"
                .into(),
        );
    }
    if hide_scrollbars && !(pipe && headless) {
        return Err(
            "--hide-scrollbars only applies with --remote-debugging-pipe --headless".into(),
        );
    }
    if remote_debugging_port.is_none() && remote_allow_origins.is_some() {
        return Err("--remote-allow-origins only applies with --remote-debugging-port".into());
    }
    let remote_debugging = remote_debugging_port.map(|port| devtools_http_handler::Options {
        port,
        allowed_origins: remote_allow_origins
            .as_deref()
            .map(AllowedOrigins::parse)
            .unwrap_or_default(),
    });
    // A real window's, if given; the pipe's window without the platform's
    // has 1 by default.
    let window_scale = scale.filter(|_| !headless);
    let scale = scale.unwrap_or(1.0);
    Ok(Command::Run(Box::new(Args {
        window_scale,
        url: url.map_or_else(|| DEFAULT_URL.to_owned(), |arg| to_url(&arg)),
        ui_layout: ui_layout.unwrap_or_default(),
        ui_theme,
        lang,
        test_fonts,
        num_raster_threads,
        num_style_threads,
        num_image_decode_threads,
        process_per_tab,
        gpu_process,
        no_sandbox,
        gpu_watchdog,
        gpu_preferences,
        allow_third_party_modules,
        remote_debugging,
        blocked_loopback_ports,
        user_data_dir,
        use_mock_keychain,
        disable_audio_output,
        autoplay_without_gesture,
        pipe: pipe.then_some(PipeArgs {
            headless,
            scale,
            host_resolver_rules,
            additional_trust_anchors,
            hang_timeout,
            wait_for_all_pipeline_stages_before_draw,
            hide_scrollbars,
            io_pipes,
        }),
    })))
}

/// The languages the user reads, best first: `lang` (`--lang`'s), and then the
/// `system`'s, as Chrome's. What drives machopo through a pipe sees English
/// unless it says otherwise, so that its screenshots don't change with the
/// machine.
fn user_languages(
    lang: Option<l10n::Locale>,
    pipe: bool,
    system: impl FnOnce() -> Vec<String>,
) -> Vec<l10n::Locale> {
    let system = if pipe { Vec::new() } else { system() };
    let system = system.iter().filter_map(|language| {
        // On Linux, the locale that translates nothing.
        let language = match language.as_str() {
            "C" | "POSIX" => "en-US",
            language => language,
        };
        language.parse().ok()
    });
    lang.into_iter().chain(system).collect()
}

/// The cookie encryption delegate for `profile`: disk profiles encrypt with the
/// OS credential store (or a fixed test key with `--use-mock-keychain`);
/// in-memory profiles never touch the OS keyring.
fn cookie_crypto_for(
    profile: &browser::Profile,
    use_mock_keychain: bool,
) -> Option<std::sync::Arc<dyn browser::CookieCryptoDelegate>> {
    profile.dir()?;
    if use_mock_keychain {
        tracing::warn!(
            "--use-mock-keychain: encrypting on-disk cookies with a fixed test key; do not use \
             for real profiles"
        );
        Some(browser::mock_cookie_crypto())
    } else {
        Some(browser::system_cookie_crypto())
    }
}

/// What a window's pages are heard through: the system's sound output, unless
/// `--disable-audio-output`.
fn audio_service(disabled: bool) -> browser::AudioService {
    if disabled {
        browser::AudioService::silent()
    } else {
        browser::AudioService::new(Box::new(audio::CpalAudioManager::default()))
    }
}

/// The network service's settings: cookie encryption for disk profiles,
/// blocked loopback ports, plus `--remote-debugging-pipe`'s host rules and
/// trust anchors when present.
fn network_params(
    pipe: Option<&PipeArgs>,
    profile: &browser::Profile,
    use_mock_keychain: bool,
    blocked_loopback_ports: &[u16],
) -> Result<NetworkContextParams, String> {
    let mut params = NetworkContextParams {
        cookie_crypto: cookie_crypto_for(profile, use_mock_keychain),
        ..Default::default()
    };
    params
        .blocked_loopback_ports
        .extend_from_slice(blocked_loopback_ports);
    if let Some(pipe) = pipe {
        if let Some(rules) = &pipe.host_resolver_rules {
            params.host_resolver_rules = HostMappingRules::parse(rules)
                .map_err(|e| format!("--host-resolver-rules: {e}"))?;
        }
        if let Some(path) = &pipe.additional_trust_anchors {
            let pem = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            params
                .add_trust_anchors_pem(&pem)
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(params)
}

/// The folder of the profile `args` ask for: `--user-data-dir`'s, as the
/// working directory has it now; without it the user's own for a window
/// (none where the environment doesn't say where the user's files are),
/// and none for what is driven through the pipe. None: a profile in
/// memory.
fn profile_dir(args: &Args) -> Option<PathBuf> {
    match &args.user_data_dir {
        Some(dir) => Some(std::path::absolute(dir).unwrap_or_else(|_| dir.clone())),
        None if args.pipe.is_some() => None,
        None => browser::default_user_data_dir(),
    }
}

/// The profile `args` ask for (`profile_dir`), its folder opened.
fn profile(args: &Args) -> Result<browser::Profile, browser::ProfileError> {
    match profile_dir(args) {
        Some(dir) => browser::Profile::open(dir),
        None => {
            if args.pipe.is_none() {
                tracing::warn!(
                    "the environment doesn't say where the user's files are: nothing pages store \
                     is kept (--user-data-dir says where)"
                );
            }
            Ok(browser::Profile::in_memory())
        }
    }
}

/// The log on standard error, as `filter` says.
fn log_layer<S>(filter: tracing_subscriber::EnvFilter) -> impl tracing_subscriber::Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    tracing_subscriber::fmt::layer()
        .with_thread_names(true)
        // As Chrome's, with standard output left to what writes there.
        .with_writer(std::io::stderr)
        .with_filter(filter)
}

/// Starts the process's trace into `file`, if there is to be one: the
/// layer that records it, and what ends it when dropped. Before anything
/// starts V8, which records its events only if the trace is up by then.
fn start_trace<S>(
    file: Option<&Path>,
) -> (
    Option<impl tracing_subscriber::Layer<S> + Send + Sync + 'static>,
    Option<shell::trace::TraceEnd>,
)
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a> + Send + Sync,
{
    let Some(file) = file else {
        return (None, None);
    };
    match shell::trace::layer(file) {
        Ok((layer, end)) => (Some(layer), Some(end)),
        Err(e) => {
            eprintln!(
                "machopo: MACHOPO_TRACE: can't trace into {}: {e:?}",
                file.display()
            );
            (None, None)
        }
    }
}

/// A trace's file, made (or emptied) to be written: said if it can't be.
fn open_trace(file: &Path) -> Option<(std::fs::File, &Path)> {
    match std::fs::File::create(file) {
        Ok(opened) => Some((opened, file)),
        Err(e) => {
            eprintln!(
                "machopo: MACHOPO_TRACE: can't trace into {}: {e}",
                file.display()
            );
            None
        }
    }
}

/// As [`start_trace`], into a file [`open_trace`] opened: a renderer
/// process, which opens it before it enters its sandbox and starts the
/// trace after (on Windows, is handed it by its browser).
fn start_trace_into<S>(
    opened: Option<(std::fs::File, &Path)>,
) -> (
    Option<impl tracing_subscriber::Layer<S> + Send + Sync + 'static>,
    Option<shell::trace::TraceEnd>,
)
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a> + Send + Sync,
{
    let Some((opened, file)) = opened else {
        return (None, None);
    };
    match shell::trace::layer_into(opened) {
        Ok((layer, end)) => (Some(layer), Some(end)),
        Err(e) => {
            eprintln!(
                "machopo: MACHOPO_TRACE: can't trace into {}: {e:?}",
                file.display()
            );
            (None, None)
        }
    }
}

/// What to say of renderers that run outside the operating system's
/// sandbox, where this build has one: a page that takes over its renderer
/// then has everything machopo has.
fn sandbox_warning(no_sandbox: bool, process_per_tab: bool) -> Option<&'static str> {
    if !shell::renderer_sandbox::SUPPORTED {
        return None;
    }
    if !process_per_tab {
        Some(
            "--single-process: the renderers are threads of this process, outside the \
             operating system's sandbox. Only for pages you trust.",
        )
    } else if no_sandbox {
        Some(
            "--no-sandbox: the renderer processes and the GPU process run outside the \
             operating system's sandbox. Only for pages you trust.",
        )
    } else {
        None
    }
}

/// What an idle thread gives back its memory with, in every process.
fn collect_thread_memory() {
    let _span = trace_event::trace_event!("CollectThreadMemory");
    allocator::collect_thread();
}

/// The GPU process: its log and its trace (a file of its own, as a
/// renderer process's is), in its sandbox where there is one, then Viz
/// until its browser goes.
fn gpu_process() -> ExitCode {
    // Before its sandbox, which may not let it look then.
    let _allocator = allocator::register_memory_dump_provider();
    memory::set_collector(collect_thread_memory);
    let _part = memory::part(Part::Viz);
    let file = std::env::var_os("MACHOPO_TRACE").map(|file| {
        let mut file = file;
        file.push(format!(".{}", std::process::id()));
        std::path::PathBuf::from(file)
    });
    // Its trace's file is opened first, while it has the file system (on
    // Windows it is in its sandbox already, and takes the one its browser
    // opened for it, as a renderer); then into its sandbox, before the log
    // and the trace, as a renderer.
    #[cfg(windows)]
    let trace = shell::renderer_sandbox::windows::HandedFiles::parse(std::env::args_os().skip(2))
        .trace
        .and_then(ipc::platform::inherited_file);
    #[cfg(not(windows))]
    let trace: Option<std::fs::File> = None;
    let opened = match (trace, file.as_deref()) {
        (Some(trace), Some(file)) => Some((trace, file)),
        (_, file) => file.and_then(open_trace),
    };
    let start = match shell::start_gpu() {
        Ok(start) => start,
        Err(code) => return ExitCode::from(code),
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| DEFAULT_LOG_FILTER.into());
    let log_records = filter
        .max_level_hint()
        .unwrap_or(LevelFilter::TRACE)
        .as_log();
    // Ended, and its last events written, as the process ends.
    let (trace, trace_end) = start_trace_into(opened);
    tracing_subscriber::registry()
        .with(log_layer(filter))
        .with(trace)
        .init();
    tracing_log::log::set_max_level(log_records);
    end(shell::gpu_main(start), trace_end);
}

/// Is a renderer process until it ends. Its trace is a file of its own,
/// the browser's with this process's id after it: a trace is one
/// process's, and two writing one file would spoil it. The two are on one
/// clock, the machine's.
fn renderer_process() -> ExitCode {
    // Before its sandbox, which may not let it look then.
    let _allocator = allocator::register_memory_dump_provider();
    memory::set_collector(collect_thread_memory);
    // What it writes is opened first, while it has the file system:
    // its census's file, a file of its own as its trace is, and its
    // trace's. On Windows it is in its sandbox already, and takes the
    // files its browser opened for it; with no sandbox it opens them
    // as elsewhere.
    #[cfg(windows)]
    let handed = shell::renderer_sandbox::windows::HandedFiles::parse(std::env::args_os().skip(2));
    #[cfg(windows)]
    let census = handed.census.and_then(ipc::platform::inherited_file);
    #[cfg(not(windows))]
    let census: Option<std::fs::File> = None;
    match census {
        Some(census) => base::census::own_file_from(census),
        None => base::census::own_file(),
    }
    let file = std::env::var_os("MACHOPO_TRACE").map(|file| {
        let mut file = file;
        file.push(format!(".{}", std::process::id()));
        std::path::PathBuf::from(file)
    });
    #[cfg(windows)]
    let trace = handed.trace.and_then(ipc::platform::inherited_file);
    #[cfg(not(windows))]
    let trace: Option<std::fs::File> = None;
    let opened = match (trace, file.as_deref()) {
        (Some(trace), Some(file)) => Some((trace, file)),
        (_, file) => file.and_then(open_trace),
    };
    // Then into its sandbox, before the log and the trace: the trace
    // starts a thread, and the process enters while it is one.
    let start = match shell::start_renderer() {
        Ok(start) => start,
        Err(code) => return ExitCode::from(code),
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| DEFAULT_LOG_FILTER.into());
    let log_records = filter
        .max_level_hint()
        .unwrap_or(LevelFilter::TRACE)
        .as_log();
    // Ended, and its last events written, as the process ends.
    let (trace, trace_end) = start_trace_into(opened);
    tracing_subscriber::registry()
        .with(log_layer(filter))
        .with(trace)
        .init();
    // As the browser's: only as many of the `log` crate's records as the
    // log takes, not every one the trace's layer would let through
    // (html5ever's for each token, made only to be dropped).
    tracing_log::log::set_max_level(log_records);
    end(shell::renderer_main(start), trace_end);
}

fn main() -> ExitCode {
    // A child process, of the kind its first argument says (Chromium's
    // `--type=`, which `ContentMainRunnerImpl` dispatches on): it knows
    // what it is before it reads anything else, and nothing of the
    // browser's is read or started. A kind machopo doesn't start is a
    // mistake on the command line, as a switch it doesn't know is.
    let first = std::env::args_os().nth(1);
    match first.as_deref().and_then(std::ffi::OsStr::to_str) {
        Some(shell::RENDERER_PROCESS_SWITCH) => return renderer_process(),
        Some(shell::GPU_PROCESS_SWITCH) => return gpu_process(),
        Some(shell::renderer_sandbox::PROBE_SWITCH) => {
            shell::renderer_sandbox::probe(std::env::args_os().skip(2))
        }
        Some(shell::gpu_sandbox::PROBE_SWITCH) => {
            shell::gpu_sandbox::probe(std::env::args_os().skip(2))
        }
        Some(kind) if kind.starts_with(shell::PROCESS_TYPE_SWITCH) => {
            eprintln!("machopo: {kind} isn't a kind of process machopo starts");
            return ExitCode::from(2);
        }
        _ => {}
    }
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(Command::Run(args)) => *args,
        Ok(Command::Help) => {
            println!("{}", help());
            return ExitCode::SUCCESS;
        }
        Ok(Command::Version) => {
            println!("{}", shell::version_info::version_line());
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("machopo: {e}\n\n{USAGE}\n\nRun machopo --help for the details.");
            return ExitCode::from(2);
        }
    };
    // Viz as a GPU process of its own: this executable again. Where the
    // window can't show what it draws, that is said rather than drawn
    // another way, if it was asked for (or, on Linux, by default); where
    // it can show nothing, no window opens.
    let viz = match gpu_process_to_start(
        args.gpu_process,
        shell::GPU_PROCESS_BY_DEFAULT,
        FALLS_BACK_WHERE_WINDOW_LACKS,
        args.pipe.as_ref().is_some_and(|pipe| pipe.headless),
        window_lacks,
    ) {
        Ok(viz) => viz,
        Err(e) => {
            eprintln!("machopo: {e}");
            return ExitCode::from(2);
        }
    };
    // Before anything is opened (the system's file of this process's memory,
    // the trace's, the profile's): with 3 and 4 closed as machopo started,
    // what it opened next would be given those numbers, and taken for the
    // pipe.
    let pipe = match args.pipe.as_ref().map(take_pipe).transpose() {
        Ok(pipe) => pipe,
        Err(e) => {
            eprintln!("machopo: --remote-debugging-pipe: {e}");
            return ExitCode::from(2);
        }
    };
    // The browser says what its allocator has when it is asked, as the
    // processes it starts do.
    let _allocator = allocator::register_memory_dump_provider();
    memory::set_collector(collect_thread_memory);
    let _part = memory::part(Part::Ui);
    // Before the files and the renderers the browser opens, which take it.
    shell::fd_limit::increase_fd_limit();

    if let Some(warning) = sandbox_warning(args.no_sandbox, args.process_per_tab) {
        eprintln!("machopo: {warning}");
    }
    if args.no_sandbox {
        shell::renderer_sandbox::disable();
    }
    shell::gpu_watchdog::set(args.gpu_watchdog);
    shell::set_gpu_preferences(args.gpu_preferences);
    if args.allow_third_party_modules {
        shell::renderer_sandbox::allow_third_party_modules();
    }

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| DEFAULT_LOG_FILTER.into());
    let log_records = filter
        .max_level_hint()
        .unwrap_or(LevelFilter::TRACE)
        .as_log();
    let log = log_layer(filter);
    // The trace's end is written as the process ends (or when `trace_end`
    // drops, as `main` returns before anything has started). Before
    // anything starts V8, which records its events only if the trace is up
    // by then.
    let file = std::env::var_os("MACHOPO_TRACE").map(std::path::PathBuf::from);
    let (trace, trace_end) = start_trace(file.as_deref());
    tracing_subscriber::registry().with(log).with(trace).init();
    // The `log` crate's records go only to the log. `init` lets them through
    // as far as any layer takes anything, and the trace's takes spans of
    // every level (but no events): each record would be made, html5ever's
    // for every token it parses, only to be dropped.
    tracing_log::log::set_max_level(log_records);
    let gpu_process = match viz {
        VizRuns::InThisProcess => None,
        VizRuns::InGpuProcess(gpu_process) => Some(gpu_process),
        // Said once, as when GPU processes stop running later on.
        VizRuns::FellBack(why) => {
            tracing::warn!("{why}");
            None
        }
    };
    let profile = match profile(&args) {
        Ok(profile) => profile,
        Err(e) => {
            eprintln!("machopo: {e}");
            return ExitCode::FAILURE;
        }
    };
    let network = match network_params(
        args.pipe.as_ref(),
        &profile,
        args.use_mock_keychain,
        &args.blocked_loopback_ports,
    ) {
        Ok(network) => network,
        Err(e) => {
            eprintln!("machopo: {e}");
            return ExitCode::from(2);
        }
    };
    let languages = user_languages(args.lang, args.pipe.is_some(), || {
        sys_locale::get_locales().collect()
    });
    // One for the UI, of the languages there are translations to, and one for
    // pages, which may have others.
    let accept_languages = l10n::AcceptLanguages::of(languages.iter().cloned());
    let application_locale = l10n::application_locale(languages);
    let result = match (&args.pipe, pipe) {
        (Some(args_pipe), Some(pipe)) if !args_pipe.headless => window::run(window::Options {
            url: args.url,
            ui_layout: UiLayout::Horizontal,
            ui_theme: Some(ColorMode::Light),
            application_locale,
            accept_languages,
            test_fonts: args.test_fonts,
            num_raster_threads: args.num_raster_threads,
            num_style_threads: args.num_style_threads,
            num_image_decode_threads: args.num_image_decode_threads,
            process_per_tab: args.process_per_tab,
            network,
            pipe: Some(pipe),
            remote_debugging: args.remote_debugging,
            profile,
            audio: audio_service(args.disable_audio_output),
            autoplay_without_gesture: args.autoplay_without_gesture,
            scale: args.window_scale,
            gpu_process,
        }),
        (Some(args_pipe), Some(pipe)) => devtools_pipe_handler::run(
            pipe,
            devtools_pipe_handler::Options {
                scale: args_pipe.scale,
                application_locale,
                accept_languages,
                test_fonts: args.test_fonts,
                network,
                num_raster_threads: args.num_raster_threads,
                num_style_threads: args.num_style_threads,
                num_image_decode_threads: args.num_image_decode_threads,
                process_per_tab: args.process_per_tab,
                wait_for_all_pipeline_stages_before_draw: args_pipe
                    .wait_for_all_pipeline_stages_before_draw,
                hide_scrollbars: args_pipe.hide_scrollbars,
                autoplay_without_gesture: args.autoplay_without_gesture,
                remote_debugging: args.remote_debugging,
                profile,
                hang_timeouts: args_pipe.hang_timeout.map(|limit| browser::HangTimeouts {
                    input: limit,
                    commit: limit,
                }),
                gpu_process,
                ..Default::default()
            },
        ),
        _ => window::run(window::Options {
            url: args.url,
            ui_layout: args.ui_layout,
            ui_theme: args.ui_theme,
            application_locale,
            accept_languages,
            test_fonts: args.test_fonts,
            num_raster_threads: args.num_raster_threads,
            num_style_threads: args.num_style_threads,
            num_image_decode_threads: args.num_image_decode_threads,
            process_per_tab: args.process_per_tab,
            network,
            pipe: None,
            remote_debugging: args.remote_debugging,
            profile,
            audio: audio_service(args.disable_audio_output),
            autoplay_without_gesture: args.autoplay_without_gesture,
            scale: args.window_scale,
            gpu_process,
        }),
    };
    let code = match result {
        Ok(()) => 0,
        Err(e) => {
            tracing::error!("{e}");
            1
        }
    };
    end(code, trace_end)
}

/// Where Viz runs, as [`gpu_process_to_start`] has it.
#[derive(Debug, PartialEq)]
enum VizRuns {
    /// Threads of this process, as asked or by default.
    InThisProcess,
    /// A GPU process of its own.
    InGpuProcess(shell::GpuProcess),
    /// Threads of this process in place of the GPU process it has by
    /// default, which the window can't show, for the reason given (to be
    /// said once the log is up).
    FellBack(String),
}

/// What the platform's window can't show, and why.
#[derive(Debug, Clone, PartialEq)]
enum WindowLacks {
    /// Anything Viz draws, wherever it runs: machopo opens no window.
    #[cfg_attr(
        all(not(target_os = "linux"), not(test)),
        expect(dead_code, reason = "only a Linux session can lack all a window needs")
    )]
    Everything(String),
    /// What a GPU process draws; what Viz draws in this process it can.
    GpuProcess(String),
}

/// Whether Viz is by default threads of this process where the window
/// can't show what a GPU process draws, rather than no window opening: on
/// macOS, where what shows it is an API of the system's own, which
/// machopo chose and the system may not have (Chromium's falls back the
/// same), so machopo's to do without; on Windows, where it is a person
/// who has Viz draw on the window itself, which only threads do (for a
/// tool that captures its frames); not on Linux, where it is what
/// Wayland's compositors and Linux have as their standard, and a session
/// without it is one machopo's window isn't for.
const FALLS_BACK_WHERE_WINDOW_LACKS: bool = cfg!(any(target_os = "macos", windows));

/// Where Viz runs, as `asked` (`--gpu-process` or `--in-process-gpu`) or
/// else `by_default` says: a GPU process is this executable, as it was
/// started, which falls back only when it wasn't asked for. A window
/// without the platform's (`headless`) always can have one; the
/// platform's, as far as `window_lacks` says it can show what Viz draws:
/// where it can show nothing, no window opens; where only what another
/// process draws, one asked for is refused, and one by default is too, or
/// threads of this process from the start where `falls_back_where_lacks`
/// (as Chromium's is when macOS lacks the API).
fn gpu_process_to_start(
    asked: Option<bool>,
    by_default: bool,
    falls_back_where_lacks: bool,
    headless: bool,
    window_lacks: impl FnOnce() -> Result<(), WindowLacks>,
) -> Result<VizRuns, String> {
    let lacks = if headless { None } else { window_lacks().err() };
    if let Some(WindowLacks::Everything(e)) = lacks {
        return Err(format!("{e}, so machopo opens no window here"));
    }
    if !asked.unwrap_or(by_default) {
        return Ok(VizRuns::InThisProcess);
    }
    if let Some(WindowLacks::GpuProcess(e)) = lacks {
        return match asked {
            Some(_) => Err(format!(
                "--gpu-process: {e}, so the window can't show what a GPU process draws; \
                 --in-process-gpu draws it in machopo's own process"
            )),
            None if falls_back_where_lacks => Ok(VizRuns::FellBack(format!(
                "{e}, so the window can't show what a GPU process draws; Viz runs in the \
                 browser's process, without the GPU process's sandbox"
            ))),
            None => Err(format!(
                "{e}, so the window can't show what machopo's GPU process draws; \
                 --in-process-gpu draws it in machopo's own process, without the GPU \
                 process's sandbox"
            )),
        };
    }
    let executable = std::env::current_exe()
        .map_err(|e| format!("--gpu-process: this executable's path: {e}"))?;
    Ok(VizRuns::InGpuProcess(shell::GpuProcess {
        executable,
        falls_back: asked.is_none(),
    }))
}

/// What the platform's window can't show, if anything: on macOS, what a
/// GPU process draws, by an API of the system's own it may not have
/// (Chromium's `ui::RemoteLayerAPISupported`); on Windows, what a GPU
/// process draws, without DirectComposition; on Linux, anything without
/// a Wayland compositor that has what a window's content subsurface
/// needs, and what a GPU process draws without Linux 6.0 and the
/// compositor's dmabufs (Chromium's `WaylandBufferManagerHost` asks the
/// latter as the GPU process starts).
fn window_lacks() -> Result<(), WindowLacks> {
    #[cfg(target_os = "macos")]
    return viz_platform::macos::remote_layer_api_supported().map_err(WindowLacks::GpuProcess);
    #[cfg(target_os = "linux")]
    return viz_platform::linux::wayland_window_supported().map_err(wayland_lacks);
    #[cfg(windows)]
    return window::composition_lacks(wgpu::Dx12SwapchainKind::from_env())
        .map_err(WindowLacks::GpuProcess);
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    Err(WindowLacks::GpuProcess(
        "this platform's window can't show another process's drawing yet".to_owned(),
    ))
}

/// What a Wayland window can't show, lacking `lack`: nothing, without its
/// content subsurface, which whatever draws it needs.
#[cfg(target_os = "linux")]
fn wayland_lacks(lack: viz_platform::linux::WaylandLack) -> WindowLacks {
    match lack {
        viz_platform::linux::WaylandLack::Subsurface(e) => WindowLacks::Everything(e),
        viz_platform::linux::WaylandLack::Dmabuf(e) => WindowLacks::GpuProcess(e),
    }
}

/// The pipe this process was started with, for `--remote-debugging-pipe`
/// (`pipe`'s handles on Windows), or why there is none.
fn take_pipe(pipe: &PipeArgs) -> Result<devtools_pipe_handler::Pipe, String> {
    match ipc::platform::inherited_pipe(pipe.io_pipes.as_deref()) {
        Ok((input, output)) => Ok(devtools_pipe_handler::Pipe { input, output }),
        // What a person who started machopo in a shell is most likely to
        // need.
        Err(e @ (InheritError::Missing(_) | InheritError::NotAPipe(_))) if cfg!(unix) => {
            Err(format!(
                "{e}: what starts machopo gives it the pipe at file descriptors 3 and 4 (in a \
                 shell, 3<&0 4>&1 makes them standard input and output)"
            ))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Ends this process, its renderers and its threads wound down, with
/// `code`: the trace's end written, and then at once, its destructors not
/// run (as Chromium's renderer and GPU process end,
/// `base::Process::TerminateCurrentProcessImmediately`). The GPU's drivers,
/// V8 and LLVM have destructors of their own, which would run beside the
/// threads that can't be stopped (the drivers' own, V8's workers, those a
/// shutdown gave up on) and crash under them. Nothing else is left to
/// write by then: the census is written as each thread that counts ends
/// (none is this one), the pipe's writer flushes each message, and the
/// profile is closed as the window shuts down.
fn end(code: u8, trace_end: Option<shell::trace::TraceEnd>) -> ! {
    drop(trace_end);
    ipc::platform::terminate_current_process_immediately(i32::from(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The memory mimalloc has committed now, from its statistics.
    fn mimalloc_committed() -> usize {
        let stats = mimalloc::MiMalloc::stats_json().expect("mimalloc's statistics");
        let stats = stats.to_str().expect("UTF-8");
        let committed = &stats[stats.find("\"committed\"").expect("committed")..];
        let current =
            &committed[committed.find("\"current\":").expect("current") + "\"current\":".len()..];
        current
            .trim_start()
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|n| n.parse().ok())
            .expect("a number")
    }

    /// Rust's allocations in machopo are mimalloc's (`GLOBAL`): a big one
    /// shows in mimalloc's own statistics, which the platform's
    /// allocator's wouldn't move.
    #[test]
    fn the_gpu_processs_watchdog_is_as_its_switches_say() {
        let seconds = |n| viz::Watchdog::On {
            timeout: std::time::Duration::from_secs(n),
        };
        assert_eq!(run(&["about:blank"]).gpu_watchdog, viz::Watchdog::default());
        assert_eq!(
            run(&["--gpu-watchdog-timeout-seconds", "3"]).gpu_watchdog,
            seconds(3)
        );
        assert_eq!(
            run(&[
                "--remote-debugging-pipe",
                "--headless",
                "--gpu-process",
                "--gpu-watchdog-timeout-seconds=1"
            ])
            .gpu_watchdog,
            seconds(1)
        );
        assert_eq!(
            run(&["--disable-gpu-watchdog"]).gpu_watchdog,
            viz::Watchdog::Off
        );
        assert!(parse(&["--gpu-watchdog-timeout-seconds=0"]).is_err());
        assert!(parse(&["--gpu-watchdog-timeout-seconds"]).is_err());
        assert!(parse(&["--disable-gpu-watchdog=1"]).is_err());
        assert!(
            parse(&["--gpu-watchdog-timeout-seconds=2", "--disable-gpu-watchdog"]).is_err(),
            "opposite things"
        );
        assert!(help().contains("--gpu-watchdog-timeout-seconds"));
        assert!(help().contains("--disable-gpu-watchdog"));
    }

    #[test]
    fn no_sandbox_is_a_switch_and_renderers_outside_one_are_warned_of() {
        assert!(!run(&["about:blank"]).no_sandbox);
        assert!(!run(&["about:blank"]).allow_third_party_modules);
        assert!(run(&["--allow-third-party-modules"]).allow_third_party_modules);
        assert!(!run(&["--allow-third-party-modules"]).no_sandbox);
        assert!(run(&["--no-sandbox"]).no_sandbox);
        assert!(run(&["--remote-debugging-pipe", "--headless", "--no-sandbox"]).no_sandbox);
        if !shell::renderer_sandbox::SUPPORTED {
            assert_eq!(sandbox_warning(true, true), None);
            return;
        }
        assert_eq!(sandbox_warning(false, true), None);
        assert!(
            sandbox_warning(true, true)
                .unwrap()
                .starts_with("--no-sandbox")
        );
        assert!(
            sandbox_warning(false, false)
                .unwrap()
                .starts_with("--single-process")
        );
        assert!(
            sandbox_warning(true, false)
                .unwrap()
                .starts_with("--single-process")
        );
    }

    #[test]
    fn renderers_are_processes_unless_told_otherwise() {
        let run = |args: &[&str]| match parse(args) {
            Ok(Command::Run(args)) => *args,
            other => panic!("{other:?}"),
        };
        // The default, and said outright; in a window and by the pipe.
        assert!(run(&["about:blank"]).process_per_tab);
        assert!(run(&["--remote-debugging-pipe", "--headless"]).process_per_tab);
        assert!(run(&["--remote-debugging-pipe"]).process_per_tab);
        assert!(!run(&["--single-process"]).process_per_tab);
        assert!(
            !run(&["--remote-debugging-pipe", "--headless", "--single-process"]).process_per_tab
        );
        assert!(!run(&["--remote-debugging-pipe", "--single-process"]).process_per_tab);
        assert!(run(&["--process-per-tab"]).process_per_tab);
        assert!(
            run(&["--remote-debugging-pipe", "--headless", "--process-per-tab"]).process_per_tab
        );
        assert!(run(&["--remote-debugging-pipe", "--process-per-tab"]).process_per_tab);
        let both = parse(&["--single-process", "--process-per-tab"]);
        assert!(
            matches!(&both, Err(e) if e.contains("opposite")),
            "{both:?}"
        );
    }

    #[test]
    fn rusts_allocations_are_mimallocs() {
        const SIZE: usize = 64 << 20;
        let before = mimalloc_committed();
        let block = vec![1u8; SIZE];
        assert!(mimalloc_committed() >= before + SIZE);
        drop(block);
    }

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    fn run(args: &[&str]) -> Args {
        match parse(args) {
            Ok(Command::Run(args)) => *args,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn defaults() {
        let args = run(&[]);
        assert_eq!(args.url, DEFAULT_URL);
        assert!(args.pipe.is_none());
        assert!(!args.test_fonts);
        assert_eq!(args.num_raster_threads, None);
        assert_eq!(args.num_style_threads, None);
        assert_eq!(args.num_image_decode_threads, None);
        assert!(args.process_per_tab);
        assert!(!args.use_mock_keychain);
        assert_eq!(parse(&["x", "--help"]), Ok(Command::Help));
        assert_eq!(parse(&["-h"]), Ok(Command::Help));
        assert_eq!(parse(&["--version"]), Ok(Command::Version));
    }

    /// The switch that put a cross-site iframe in a renderer of its own
    /// is gone with the mode it switched from: it is no option now.
    #[test]
    fn a_cross_site_iframes_renderer_is_no_option() {
        assert!(parse(&["--site-per-process", "about:blank"]).is_err());
        assert!(!help().contains("--site-per-process"));
    }

    /// `--user-data-dir` names a folder, in a window or with the pipe;
    /// without it a window has the user's own, the pipe one in memory.
    #[test]
    fn the_user_data_dir() {
        assert_eq!(run(&[]).user_data_dir, None);
        let dir = run(&["--user-data-dir", "profile"]).user_data_dir;
        assert_eq!(dir, Some(PathBuf::from("profile")));
        let absolute = std::env::temp_dir().join("p");
        let flag = format!("--user-data-dir={}", absolute.display());
        let piped = run(&["--remote-debugging-pipe", "--headless", &flag]);
        assert_eq!(piped.user_data_dir.as_ref(), Some(&absolute));
        assert!(parse(&["--user-data-dir="]).is_err());
        assert!(parse(&["--user-data-dir"]).is_err());
        assert_eq!(
            profile_dir(&run(&["--remote-debugging-pipe", "--headless"])),
            None
        );
        assert_eq!(profile_dir(&run(&[])), browser::default_user_data_dir());
        // As the working directory has it as machopo starts.
        assert_eq!(
            profile_dir(&run(&["--user-data-dir", "profile"])),
            Some(std::env::current_dir().unwrap().join("profile"))
        );
        assert_eq!(profile_dir(&piped), Some(absolute));
    }

    #[test]
    fn sound_comes_out_unless_told_otherwise() {
        assert!(!run(&[]).disable_audio_output);
        assert!(run(&["--disable-audio-output"]).disable_audio_output);
        assert!(run(&["--remote-debugging-pipe", "--disable-audio-output"]).disable_audio_output);
        assert!(help().contains("--disable-audio-output"));
    }

    #[test]
    fn a_gpu_may_decode_videos_unless_told_otherwise() {
        const SWITCH: &str = "--disable-accelerated-video-decode";
        assert!(run(&[]).gpu_preferences.decodes_videos);
        assert!(!run(&[SWITCH]).gpu_preferences.decodes_videos);
        let piped = run(&["--remote-debugging-pipe", SWITCH]);
        assert!(!piped.gpu_preferences.decodes_videos);
        assert!(help().contains(SWITCH));
    }

    #[test]
    fn a_gpu_may_draw_webgl_unless_told_otherwise() {
        assert_eq!(run(&[]).gpu_preferences.webgl, WebGlDrivers::Gpu);
        for (value, drivers) in [
            ("off", WebGlDrivers::Off),
            ("gpu", WebGlDrivers::Gpu),
            ("any", WebGlDrivers::Any),
        ] {
            assert_eq!(run(&["--webgl", value]).gpu_preferences.webgl, drivers);
            let piped = run(&["--remote-debugging-pipe", &format!("--webgl={value}")]);
            assert_eq!(piped.gpu_preferences.webgl, drivers);
            assert!(piped.gpu_preferences.decodes_videos);
        }
        assert!(parse(&["--webgl", "on"]).is_err());
        assert!(parse(&["--webgl"]).is_err());
        assert!(help().contains("--webgl off|gpu|any"));
    }

    #[test]
    fn a_gpu_draws_the_pages_tiles_unless_told_not_to() {
        assert_eq!(run(&[]).gpu_preferences.gpu_raster, GpuRasterDrivers::Gpu);
        for (value, drivers) in [
            ("off", GpuRasterDrivers::Off),
            ("gpu", GpuRasterDrivers::Gpu),
            ("any", GpuRasterDrivers::Any),
        ] {
            let window = run(&["--gpu-raster", value]);
            assert_eq!(window.gpu_preferences.gpu_raster, drivers);
            let piped = run(&["--remote-debugging-pipe", &format!("--gpu-raster={value}")]);
            assert_eq!(piped.gpu_preferences.gpu_raster, drivers);
            assert_eq!(piped.gpu_preferences.webgl, WebGlDrivers::Gpu);
        }
        // As the tests that look at what is drawn say it, and one of them that has the
        // GPU draw after all.
        let told_not_to = run(&[shell::NO_GPU_RASTER]);
        assert_eq!(
            told_not_to.gpu_preferences.gpu_raster,
            GpuRasterDrivers::Off
        );
        let after_all = run(&[shell::NO_GPU_RASTER, "--gpu-raster=any"]);
        assert_eq!(after_all.gpu_preferences.gpu_raster, GpuRasterDrivers::Any);
        assert!(parse(&["--gpu-raster", "on"]).is_err());
        assert!(parse(&["--gpu-raster"]).is_err());
        assert!(help().contains("--gpu-raster off|gpu|any"));
    }

    /// Pages wait for the user to act on them before they play, as Chrome's do,
    /// unless told otherwise.
    #[test]
    fn when_pages_may_play() {
        assert!(!run(&[]).autoplay_without_gesture);
        for (policy, expected) in [
            ("no-user-gesture-required", true),
            ("document-user-activation-required", false),
        ] {
            let policy = format!("--autoplay-policy={policy}");
            assert_eq!(run(&[&policy]).autoplay_without_gesture, expected);
            let piped = run(&["--remote-debugging-pipe", &policy]);
            assert_eq!(piped.autoplay_without_gesture, expected);
        }
        assert!(parse(&["--autoplay-policy=user-gesture-required"]).is_err());
        assert!(parse(&["--autoplay-policy"]).is_err());
        assert!(help().contains("--autoplay-policy"));
    }

    /// Viz is a GPU process of its own or threads of machopo's as the
    /// switches say, the platform's default without them; the switches
    /// that say opposite things are refused, and a window can't have one
    /// yet.
    #[test]
    fn where_viz_runs() {
        assert_eq!(run(&[]).gpu_process, None);
        assert_eq!(run(&["--gpu-process"]).gpu_process, Some(true));
        assert_eq!(run(&["--in-process-gpu"]).gpu_process, Some(false));
        assert_eq!(run(&["--single-process"]).gpu_process, Some(false));
        assert!(parse(&["--gpu-process", "--in-process-gpu"]).is_err());
        assert!(parse(&["--gpu-process", "--single-process"]).is_err());
        assert!(help().contains("--gpu-process"));
        assert!(help().contains("--in-process-gpu"));

        let shows = || Ok(());
        let cant = || Err(WindowLacks::GpuProcess("no CALayerHost".to_owned()));
        let nothing = || Err(WindowLacks::Everything("no Wayland compositor".to_owned()));
        let exe = |falls_back| {
            Ok(VizRuns::InGpuProcess(shell::GpuProcess {
                executable: std::env::current_exe().unwrap(),
                falls_back,
            }))
        };
        let threads = Ok(VizRuns::InThisProcess);
        for (by_default, falls_back) in [(false, false), (true, false), (true, true)] {
            let to_start = |asked, headless, lacks: fn() -> Result<(), WindowLacks>| {
                gpu_process_to_start(asked, by_default, falls_back, headless, lacks)
            };
            assert_eq!(to_start(Some(false), false, shows), threads);
            assert_eq!(to_start(Some(false), false, cant), threads);
            assert_eq!(to_start(Some(false), true, shows), threads);
            // Asked for, it never falls back.
            assert_eq!(to_start(Some(true), false, shows), exe(false));
            let refused = to_start(Some(true), false, cant).unwrap_err();
            assert!(refused.contains("no CALayerHost"), "{refused}");
            assert!(refused.contains("--in-process-gpu"), "{refused}");
            // Without the platform's window nothing has to show it.
            assert_eq!(to_start(Some(true), true, cant), exe(false));
            // A window that can show nothing doesn't open, wherever Viz
            // would run.
            for asked in [Some(false), Some(true), None] {
                let refused = to_start(asked, false, nothing).unwrap_err();
                assert!(refused.contains("no Wayland compositor"), "{refused}");
                assert!(refused.contains("no window"), "{refused}");
                assert!(!refused.contains("--in-process-gpu"), "{refused}");
                assert!(to_start(asked, true, nothing).is_ok());
            }
            // By default, it falls back.
            if by_default {
                assert_eq!(to_start(None, false, shows), exe(true));
                assert_eq!(to_start(None, true, shows), exe(true));
                assert_eq!(to_start(None, true, cant), exe(true));
            } else {
                assert_eq!(to_start(None, false, shows), threads);
                assert_eq!(to_start(None, false, cant), threads);
            }
        }
        // By default, a window that can't show it has threads from the
        // start, saying why, where the platform falls back for it...
        let Ok(VizRuns::FellBack(why)) = gpu_process_to_start(None, true, true, false, cant) else {
            panic!("falls back");
        };
        assert!(why.contains("no CALayerHost"), "{why}");
        assert!(why.contains("the browser's process"), "{why}");
        // ... and opens no window where it doesn't, saying what does.
        let refused = gpu_process_to_start(None, true, false, false, cant).unwrap_err();
        assert!(refused.contains("no CALayerHost"), "{refused}");
        assert!(refused.contains("--in-process-gpu"), "{refused}");
        // The default where machopo's window shows it: macOS's, falling back
        // where its API isn't; Linux's, on Wayland, opening no window where
        // it lacks what that takes; and Windows', falling back where Viz is
        // to draw on the window itself.
        assert_eq!(
            shell::GPU_PROCESS_BY_DEFAULT,
            cfg!(any(target_os = "macos", target_os = "linux", windows))
        );
        assert_eq!(
            FALLS_BACK_WHERE_WINDOW_LACKS,
            cfg!(any(target_os = "macos", windows))
        );
        let lacks = window_lacks();
        // macOS's shows it, through its private API: this one has it.
        #[cfg(target_os = "macos")]
        assert_eq!(lacks, Ok(()));
        #[cfg(target_os = "linux")]
        {
            use viz_platform::linux::WaylandLack;
            assert_eq!(
                lacks,
                viz_platform::linux::wayland_window_supported().map_err(wayland_lacks)
            );
            let why = || "it".to_owned();
            assert_eq!(
                wayland_lacks(WaylandLack::Subsurface(why())),
                WindowLacks::Everything(why())
            );
            assert_eq!(
                wayland_lacks(WaylandLack::Dmabuf(why())),
                WindowLacks::GpuProcess(why())
            );
        }
        // Windows' does, unless its environment says to draw on the window
        // itself.
        #[cfg(windows)]
        assert_eq!(
            lacks,
            window::composition_lacks(wgpu::Dx12SwapchainKind::from_env())
                .map_err(WindowLacks::GpuProcess)
        );
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        assert!(matches!(lacks, Err(WindowLacks::GpuProcess(_))));
    }

    #[test]
    fn use_mock_keychain_flag_and_cookie_crypto_selection() {
        assert!(!run(&[]).use_mock_keychain);
        assert!(run(&["--use-mock-keychain"]).use_mock_keychain);
        assert!(
            run(&[
                "--remote-debugging-pipe",
                "--headless",
                "--use-mock-keychain"
            ])
            .use_mock_keychain
        );
        assert!(
            parse(&["--use-mock-keychain=yes"])
                .unwrap_err()
                .contains("--use-mock-keychain takes no value")
        );

        let memory = browser::Profile::in_memory();
        assert!(cookie_crypto_for(&memory, false).is_none());
        assert!(cookie_crypto_for(&memory, true).is_none());
        assert!(
            network_params(None, &memory, false, &[])
                .unwrap()
                .cookie_crypto
                .is_none()
        );

        let dir = base::ScopedTempDir::new("main-cookie-crypto").unwrap();
        let disk = browser::Profile::open(dir.path()).unwrap();
        let mock = network_params(None, &disk, true, &[])
            .unwrap()
            .cookie_crypto
            .expect("disk profile with --use-mock-keychain gets a delegate");
        // Verify the returned delegate uses the deterministic mock KEK (not the OS keyring).
        let wrapped = match mock.init(None) {
            net::CookieCryptoInit::Ready {
                wrapped_key: Some(wrapped),
                ..
            } => wrapped,
            _ => panic!("expected mock delegate to initialize with a wrapped DEK"),
        };
        assert!(matches!(
            browser::mock_cookie_crypto().init(Some(&wrapped)),
            net::CookieCryptoInit::Ready {
                wrapped_key: None,
                ..
            }
        ));
        // Without --use-mock-keychain a disk profile gets a delegate too (system keystore);
        // do not invoke `.init()` here so unit tests never touch the host OS keyring.
        assert!(
            network_params(None, &disk, false, &[])
                .unwrap()
                .cookie_crypto
                .is_some()
        );
    }

    #[test]
    fn window_options() {
        let args = run(&[
            "--test-fonts",
            "--num-raster-threads",
            "3",
            "--num-style-threads",
            "4",
            "--num-image-decode-threads",
            "0",
            "about:blank",
        ]);
        assert_eq!(args.url, "about:blank");
        assert!(args.test_fonts);
        assert_eq!(args.num_raster_threads, Some(3));
        assert_eq!(args.num_style_threads, Some(4));
        assert_eq!(args.num_image_decode_threads, Some(0));
    }

    /// Chrome's `--name=value`, as well as `--name value`; a switch
    /// without a value takes none.
    #[test]
    fn the_ui_layout_of_a_window() {
        assert_eq!(run(&[]).ui_layout, UiLayout::Horizontal);
        assert_eq!(
            run(&["--ui-layout", "sidebar"]).ui_layout,
            UiLayout::Sidebar
        );
        assert_eq!(
            run(&["--ui-layout=horizontal"]).ui_layout,
            UiLayout::Horizontal
        );
        let err = |args: &[&str]| parse(args).unwrap_err();
        assert!(err(&["--ui-layout", "vertical"]).contains("horizontal or sidebar"));
        // What drives the pipe starts horizontal.
        assert!(
            err(&[
                "--remote-debugging-pipe",
                "--headless",
                "--ui-layout",
                "sidebar"
            ])
            .contains("only applies")
        );
    }

    #[test]
    fn the_ui_theme_of_a_window() {
        assert_eq!(run(&[]).ui_theme, None);
        assert_eq!(run(&["--ui-theme", "dark"]).ui_theme, Some(ColorMode::Dark));
        assert_eq!(run(&["--ui-theme=light"]).ui_theme, Some(ColorMode::Light));
        let err = |args: &[&str]| parse(args).unwrap_err();
        assert!(err(&["--ui-theme", "auto"]).contains("light or dark"));
        // What drives the pipe sees the light UI.
        assert!(
            err(&[
                "--remote-debugging-pipe",
                "--headless",
                "--ui-theme",
                "dark"
            ])
            .contains("only applies")
        );
    }

    #[test]
    fn the_language_asked_for() {
        assert_eq!(run(&[]).lang, None);
        let lang = |args: &[&str]| run(args).lang.unwrap().to_string();
        assert_eq!(lang(&["--lang", "zh-TW"]), "zh-TW");
        assert_eq!(lang(&["--lang=ja"]), "ja");
        // A test of the UI in another language drives it.
        let piped = ["--remote-debugging-pipe", "--headless", "--lang=zh-TW"];
        assert_eq!(lang(&piped), "zh-TW");
        // One there is no translation to isn't a mistake: another version
        // may have it.
        assert_eq!(lang(&["--lang=da"]), "da");
        for wrong in ["--lang=", "--lang=zh_TW", "--lang=Chinese (Taiwan)"] {
            let error = parse(&[wrong]).unwrap_err();
            assert!(error.contains("as en-US or zh-TW"), "{wrong}: {error}");
        }
        let help = help();
        let (_, languages) = help.split_once("The UI has en-US").unwrap();
        let (languages, _) = languages.split_once('.').unwrap();
        for language in ["zh-TW", "zh-CN", "ja", "ko"] {
            assert!(languages.contains(language), "{language}: {languages}");
        }
    }

    /// The UI's language, and what pages are told first.
    #[test]
    fn the_languages_of_the_ui_and_of_pages() {
        let languages = |lang: Option<&str>, pipe, system: &[&str]| {
            let system = system.iter().map(|&language| language.to_owned());
            let lang = lang.map(|lang| lang.parse().unwrap());
            let languages = user_languages(lang, pipe, || system.collect());
            let told = l10n::AcceptLanguages::of(languages.iter().cloned());
            let ui = l10n::application_locale(languages).to_string();
            (ui, told.locale())
        };
        let same = |locale: &'static str| (locale.to_owned(), locale);
        // The one asked for, whatever the system's.
        assert_eq!(languages(Some("zh-TW"), false, &["en-US"]), same("zh-TW"));
        assert_eq!(languages(Some("en-US"), false, &["zh-TW"]), same("en-US"));
        // Else the system's, as for one that isn't there.
        assert_eq!(languages(None, false, &["zh-TW", "en-US"]), same("zh-TW"));
        assert_eq!(languages(None, false, &[]), same("en-US"));
        assert_eq!(languages(Some("xx"), false, &["ja-JP"]).1, "ja");
        // Pages are told of a language the UI doesn't have.
        let danish = |ui: &str| (ui.to_owned(), "da");
        assert_eq!(languages(Some("da"), false, &["zh-HK"]), danish("zh-HK"));
        assert_eq!(languages(None, false, &["da-DK", "zh-TW"]), danish("zh-TW"));
        assert_eq!(languages(None, false, &["da-DK"]), danish("en-US"));
        // What isn't a language's tag is passed over.
        assert_eq!(languages(None, false, &["", "?", "zh-TW"]), same("zh-TW"));
        // `LC_ALL=C machopo`, on a Linux in Chinese.
        assert_eq!(languages(None, false, &["C", "zh-TW"]), same("en-US"));
        assert_eq!(languages(None, false, &["POSIX", "zh-TW"]), same("en-US"));
        // What drives the pipe sees English, or what it asks for.
        assert_eq!(languages(None, true, &["zh-TW"]), same("en-US"));
        assert_eq!(languages(Some("zh-TW"), true, &[]), same("zh-TW"));
        assert_eq!(languages(Some("da"), true, &["zh-TW"]), danish("en-US"));
    }

    #[test]
    fn values_come_after_an_equals_sign_too() {
        let args = run(&[
            "--num-raster-threads=2",
            "--num-style-threads=6",
            "--num-image-decode-threads=2",
            "about:blank?a=b",
        ]);
        assert_eq!(args.url, "about:blank?a=b");
        assert_eq!(args.num_raster_threads, Some(2));
        assert_eq!(args.num_style_threads, Some(6));
        assert_eq!(args.num_image_decode_threads, Some(2));
        assert!(parse(&["--num-style-threads=0"]).is_err());
        assert_eq!(
            run(&["--num-image-decode-threads=0"]).num_image_decode_threads,
            Some(0)
        );
        for n in ["-1", "two"] {
            assert!(
                parse(&["--num-image-decode-threads", n])
                    .unwrap_err()
                    .contains("whole number from 0"),
                "{n}"
            );
        }
        let args = run(&["--remote-debugging-pipe", "--headless", "--scale=1.5"]);
        assert_eq!(args.pipe.map(|pipe| pipe.scale), Some(1.5));
        let err = |args: &[&str]| parse(args).unwrap_err();
        assert!(err(&["--test-fonts=yes"]).contains("--test-fonts takes no value"));
    }

    #[test]
    fn remote_debugging_options() {
        let args = run(&["--remote-debugging-port=0"]);
        assert_eq!(
            args.remote_debugging,
            Some(devtools_http_handler::Options {
                port: 0,
                allowed_origins: AllowedOrigins::None,
            })
        );
        let args = run(&[
            "--remote-debugging-pipe",
            "--headless",
            "--remote-debugging-port",
            "9222",
            "--remote-allow-origins=*",
        ]);
        assert_eq!(
            args.remote_debugging,
            Some(devtools_http_handler::Options {
                port: 9222,
                allowed_origins: AllowedOrigins::Any,
            })
        );
        let err = |args: &[&str]| parse(args).unwrap_err();
        assert!(err(&["--remote-debugging-port=x"]).contains("wants a port"));
        assert!(err(&["--remote-debugging-port=65536"]).contains("wants a port"));
        assert!(
            err(&["--remote-allow-origins=*"])
                .contains("only applies with --remote-debugging-port")
        );
    }

    #[test]
    fn errors_say_what_is_wrong() {
        let err = |args: &[&str]| parse(args).unwrap_err();
        assert!(
            err(&["--remote-debugging-pipe", "--headless", "--scale", "-1"]).contains("positive")
        );
        assert!(
            err(&["--remote-debugging-pipe", "--headless", "--scale"])
                .contains("--scale needs a value")
        );
        for n in ["0", "-1", "two"] {
            assert!(
                err(&["--num-raster-threads", n]).contains("whole number from 1"),
                "{n}"
            );
        }
        // A real window's takes the place of the screen's; the pipe's
        // window without the platform's has its own.
        assert_eq!(run(&["--scale", "2"]).window_scale, Some(2.0));
        let window = run(&["--remote-debugging-pipe", "--scale=1"]);
        assert_eq!(window.window_scale, Some(1.0));
        assert_eq!(
            run(&["--remote-debugging-pipe", "--headless", "--scale", "2"]).window_scale,
            None
        );
        assert_eq!(run(&[]).window_scale, None);
        assert!(err(&["--frobnicate"]).contains("unknown option"));
        // The modes machopo has no more.
        for gone in ["--size", "--automation", "--out"] {
            assert!(err(&[gone, "x"]).contains("unknown option"), "{gone}");
        }
        // The switches Chrome's took the place of say what they are now.
        assert!(err(&["--automation-pipe"]).contains("--remote-debugging-pipe --headless now"));
        assert!(err(&["--window"]).contains("without --headless is the real window"));
        // As Chrome's: no value (`=cbor`, its other format, isn't machopo's).
        assert!(
            err(&["--remote-debugging-pipe=cbor"])
                .contains("--remote-debugging-pipe takes no value")
        );
        assert!(err(&["a.html", "b.html"]).contains("more than one"));
        assert!(err(&["--script", "wasm"]).contains("--script"));
        assert!(
            err(&["--remote-debugging-pipe", "--headless", "about:blank"])
                .contains("driven through the pipe")
        );
        assert!(err(&["--host-resolver-rules", "MAP * 127.0.0.1"]).contains("only apply with"));
        assert!(err(&["--headless"]).contains("only apply with"));
        assert!(err(&["--additional-trust-anchors", "a.pem"]).contains("only apply with"));
        assert!(err(&["--remote-debugging-io-pipes=1,2"]).contains("only apply with"));
        assert!(err(&["--host-resolver-rules"]).contains("needs a value"));
        // A test's, so only where the tests drive it.
        assert!(err(&["--hang-timeout", "500"]).contains("--remote-debugging-pipe --headless"));
        assert!(
            err(&["--remote-debugging-pipe", "--hang-timeout", "500"])
                .contains("--remote-debugging-pipe --headless")
        );
        assert!(
            err(&["--wait-for-all-pipeline-stages-before-draw"])
                .contains("--remote-debugging-pipe --headless")
        );
        assert!(
            err(&[
                "--remote-debugging-pipe",
                "--wait-for-all-pipeline-stages-before-draw",
            ])
            .contains("--remote-debugging-pipe --headless")
        );
        assert!(err(&["--hide-scrollbars"]).contains("--remote-debugging-pipe --headless"));
        assert!(
            err(&["--remote-debugging-pipe", "--hide-scrollbars"])
                .contains("--remote-debugging-pipe --headless")
        );
        for bad in ["0", "-1", "1.5", "soon"] {
            assert!(
                err(&[
                    "--remote-debugging-pipe",
                    "--headless",
                    "--hang-timeout",
                    bad
                ])
                .contains("--hang-timeout wants milliseconds"),
                "{bad}"
            );
        }
    }

    #[test]
    fn remote_debugging_pipe() {
        let args = run(&[
            "--remote-debugging-pipe",
            "--host-resolver-rules",
            "MAP *.test 127.0.0.1",
            "--additional-trust-anchors",
            "ca.pem",
            "--test-fonts",
            "--remote-debugging-io-pipes=12,34",
        ]);
        assert_eq!(
            args.pipe,
            Some(PipeArgs {
                headless: false,
                scale: 1.0,
                host_resolver_rules: Some("MAP *.test 127.0.0.1".into()),
                additional_trust_anchors: Some("ca.pem".into()),
                hang_timeout: None,
                wait_for_all_pipeline_stages_before_draw: false,
                hide_scrollbars: false,
                io_pipes: Some("12,34".into()),
            })
        );
        assert!(args.test_fonts);
        assert_eq!(
            run(&["--remote-debugging-pipe", "--headless"]).pipe,
            Some(PipeArgs::default())
        );
        assert_eq!(
            run(&[
                "--remote-debugging-pipe",
                "--headless",
                "--hang-timeout=250"
            ])
            .pipe,
            Some(PipeArgs {
                hang_timeout: Some(std::time::Duration::from_millis(250)),
                ..Default::default()
            })
        );
        assert_eq!(
            run(&[
                "--remote-debugging-pipe",
                "--headless",
                "--wait-for-all-pipeline-stages-before-draw",
            ])
            .pipe,
            Some(PipeArgs {
                wait_for_all_pipeline_stages_before_draw: true,
                ..Default::default()
            })
        );
        assert_eq!(
            run(&["--remote-debugging-pipe", "--headless", "--hide-scrollbars"]).pipe,
            Some(PipeArgs {
                hide_scrollbars: true,
                ..Default::default()
            })
        );
        assert_eq!(
            run(&["--remote-debugging-pipe", "--headless", "--scale", "2"]).pipe,
            Some(PipeArgs {
                scale: 2.0,
                ..Default::default()
            })
        );
        assert_eq!(run(&[]).pipe, None);
        // The rules are checked, and the certificates read, before the
        // browser starts.
        let bad = PipeArgs {
            host_resolver_rules: Some("FLY *".into()),
            ..Default::default()
        };
        assert!(
            network_params(Some(&bad), &browser::Profile::in_memory(), false, &[])
                .unwrap_err()
                .starts_with("--host-resolver-rules: ")
        );
        let missing = PipeArgs {
            additional_trust_anchors: Some("no-such.pem".into()),
            ..Default::default()
        };
        assert!(
            network_params(Some(&missing), &browser::Profile::in_memory(), false, &[])
                .unwrap_err()
                .starts_with("no-such.pem: ")
        );
    }

    #[test]
    fn help_mentions_every_option() {
        let help = help();
        for option in [
            "--scale",
            "--test-fonts",
            "--remote-debugging-pipe",
            "--headless",
            "--remote-debugging-io-pipes",
            "--host-resolver-rules",
            "--additional-trust-anchors",
            "--num-raster-threads",
            "--num-style-threads",
            "--num-image-decode-threads",
            "--user-data-dir",
            "--block-loopback-port",
            "--use-mock-keychain",
            "--no-sandbox",
            "--allow-third-party-modules",
            "--version",
            "--help",
        ] {
            assert!(help.contains(option), "{option}");
        }
        for var in [
            "RUST_LOG",
            "MACHOPO_V8_FLAGS",
            "MACHOPO_V8_THREAD_POOL_SIZE",
            "MACHOPO_GC_OPTIONS",
            "MACHOPO_MEMORY_PARTS",
            "MACHOPO_TRACE",
            "MIMALLOC_PURGE_DELAY",
            "MACHOPO_GPU_ADAPTER",
        ] {
            assert!(help.contains(var), "{var}");
        }
    }

    #[test]
    fn block_loopback_port_cli_validation() {
        let parsed = run(&[
            "--block-loopback-port",
            "4444",
            "--block-loopback-port=9222",
        ]);
        assert_eq!(parsed.blocked_loopback_ports, vec![4444, 9222]);

        let params = network_params(
            Some(&PipeArgs::default()),
            &browser::Profile::in_memory(),
            false,
            &parsed.blocked_loopback_ports,
        )
        .unwrap();
        assert_eq!(params.blocked_loopback_ports, vec![4444, 9222]);

        for bad in ["0", "-1", "65536", "abc"] {
            assert!(
                parse(&["--block-loopback-port", bad])
                    .unwrap_err()
                    .contains("1 to 65535"),
                "{bad}"
            );
        }
        assert!(
            parse(&["--block-loopback-port"])
                .unwrap_err()
                .contains("needs a value")
        );

        let mut too_many = Vec::new();
        for port in 1..=(MAX_BLOCKED_LOOPBACK_PORTS + 1) {
            too_many.push("--block-loopback-port".to_owned());
            too_many.push(port.to_string());
        }
        assert!(
            parse_args(too_many)
                .unwrap_err()
                .contains("at most 64 ports")
        );
    }
}

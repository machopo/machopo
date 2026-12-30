//! A browser window without the platform's window, for the scenario tests
//! and `machopo --remote-debugging-pipe --headless`: a [`BrowserWindow`] whose Viz thread draws
//! into a texture of its own on the process's GPU device ([`start`]), with
//! input given straight to its `BrowserView` (what
//! `window` does with winit's events), driven by `protocol::automation`'s
//! commands ([`drive`]). Everything else is as in the window: the
//! renderer's flags, Viz's own `BeginFrame`s every 16.7 ms, the compositor
//! drawing without waiting for the main thread. So time is real, and checks
//! wait for what they expect.

use std::path::{Path, PathBuf};

use base::numerics::clamp_round;
use browser::{ContentsEvent, ContentsEventCallback};
use crossbeam_channel::{Receiver, select, unbounded};
use gfx::Size;
use protocol::TabId;
use protocol::automation::{Message, WindowState};
use protocol::gpu_channel::GpuOutput;
use protocol::input::MouseButton;
use winit::keyboard::ModifiersState;

use crate::automation::{self, Client, Context, Failure};
use crate::automation_session::{AutomationSession, ClientEvent, Input};
use crate::browser_view::UiFrameSinkEvent;
use crate::browser_window::{self, BrowserWindow};
use crate::devtools_pipe_handler::Read;
use crate::keyboard::KeyInput;
use crate::omnibox::Clipboard;
use crate::scenario::{self, Scenario};

/// The window a scenario runs in, unless its `window` lines say otherwise.
#[derive(Debug, Clone)]
pub struct Options {
    /// CSS px.
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    /// Viz is a GPU process of its own, machopo started as one (falling
    /// back to threads of this process, if it may, once none can run);
    /// `None`: threads of this process.
    pub gpu_process: Option<crate::GpuProcess>,
    /// Each tab's renderer is a process of its own, this executable (machopo's)
    /// started as one; `None`: threads of this process.
    pub renderer_process: Option<PathBuf>,
}

impl Default for Options {
    /// 800×600 at 1x, as WPT's window, Viz and the renderers in this process.
    fn default() -> Self {
        Self {
            width: 800.0,
            height: 600.0,
            scale: 1.0,
            gpu_process: None,
            renderer_process: None,
        }
    }
}

/// Runs the scenario in the file at `path` in a new window, with macOS's
/// keyboard shortcuts if `mac`, whatever the system; screenshots go to
/// `out`, if given.
pub fn run_file(
    path: &Path,
    out: Option<&Path>,
    mac: bool,
    options: &Options,
) -> Result<(), Failure> {
    let failure = |message: String| Failure { line: 0, message };
    let text =
        std::fs::read_to_string(path).map_err(|e| failure(format!("{}: {e}", path.display())))?;
    let scenario = scenario::parse(&text).map_err(|e| Failure {
        line: e.line,
        message: e.message,
    })?;
    let context = Context {
        base: path.parent().unwrap_or(Path::new(".")).to_owned(),
        out: out.map(Path::to_owned),
        mac,
        block_popups: None,
        storage_access_prompts: None,
        javascript_dialogs: None,
        ui_animations: None,
    };
    run(&scenario, &context, options)
}

/// A browser window without the platform's window, `size` physical px:
/// Viz draws into a texture of its own, which frames are read back from,
/// on its process's GPU device, and the tiles go straight onto it as in
/// the window (Chromium's shared images). Viz is a GPU process of its own,
/// `gpu_process` started as one, or threads of this process. What Viz
/// tells the browser's own compositor comes by the receiver, for
/// [`drive`].
pub fn start(
    options: browser_window::Options,
    size: Size,
    scale: f32,
    gpu_process: Option<crate::GpuProcess>,
    clipboard: Box<dyn Clipboard>,
    on_message: ContentsEventCallback,
) -> Result<(BrowserWindow, Receiver<UiFrameSinkEvent>), String> {
    let (ui_tx, ui_rx) = unbounded();
    let gpu = match gpu_process {
        Some(crate::GpuProcess {
            executable,
            falls_back,
        }) => crate::gpu_process_launcher(
            executable,
            GpuOutput::Offscreen(size),
            None,
            falls_back.then(fall_back),
            None,
        ),
        None => in_this_process(size),
    };
    let browser = BrowserWindow::start(
        options,
        size,
        scale,
        gpu,
        clipboard,
        on_message,
        Box::new(move |event| {
            let _ = ui_tx.send(event);
        }),
    )?;
    Ok((browser, ui_rx))
}

/// Viz as threads of this process, drawing into a texture of its own of
/// `size` physical px, at its own 60 Hz.
fn in_this_process(size: Size) -> browser::GpuLauncher {
    browser::GpuLauncher::InProcess {
        make_renderer: Box::new(move || {
            viz::WgpuRenderer::offscreen(size, viz::GpuSharedImages::new())
        }),
        vsync: Box::new(viz::SoftwareVSyncSource::default_60hz()),
    }
}

/// Viz as threads of this process in place of a GPU process that can't
/// run any more: drawing into a texture as large as the output is then.
fn fall_back() -> browser::GpuFallBack {
    Box::new(|output| {
        let (GpuOutput::Offscreen(size) | GpuOutput::Window { size, .. }) = output;
        let size = *size;
        Ok(in_this_process(size))
    })
}

/// The browser window a scenario's `window` settings ask for, its renderers
/// `renderer_process` started as processes ([`Options::renderer_process`]): the
/// test fonts, automated.
fn browser_options(
    window: &scenario::WindowSettings,
    renderer_process: Option<PathBuf>,
) -> browser_window::Options {
    browser_window::Options {
        process_per_tab: renderer_process.is_some(),
        renderer_executable: renderer_process,
        test_fonts: true,
        automation: true,
        caret_blink_interval: window.caret_blink,
        accept_languages: l10n::AcceptLanguages::of(window.lang.clone()),
        // `navigate-site`'s names, as `--window`'s machopo has them.
        network: browser::NetworkContextParams {
            host_resolver_rules: browser::HostMappingRules::parse(
                crate::automation::SITE_HOST_RULES,
            )
            .expect("the scenarios' host mapping parses"),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Runs `scenario` in a new window, which is closed after.
pub fn run(scenario: &Scenario, context: &Context, options: &Options) -> Result<(), Failure> {
    let failure = |message: String| Failure { line: 0, message };
    let window = &scenario.window;
    let options = Options {
        width: window.size.map_or(options.width, |(width, _)| width),
        height: window.size.map_or(options.height, |(_, height)| height),
        scale: window.scale.unwrap_or(options.scale),
        gpu_process: options.gpu_process.clone(),
        renderer_process: options.renderer_process.clone(),
    };
    let size = physical(options.width, options.height, options.scale);
    let (host_tx, host_rx) = unbounded();
    let (mut browser, ui_frame_sink) = start(
        browser_options(window, options.renderer_process),
        size,
        options.scale,
        options.gpu_process,
        Box::new(MemoryClipboard::default()),
        Box::new(move |tab, msg| {
            let _ = host_tx.send((tab, msg));
        }),
    )
    .map_err(failure)?;
    browser.view_mut().set_mac(context.mac);
    if let Some(lang) = &scenario.window.lang {
        browser.view_mut().set_application_locale(lang);
    }

    // The scenario's runner is the session's client, in this process.
    let (outbox, messages) = unbounded::<Message>();
    let mut session = AutomationSession::new(&browser, outbox);
    let (command_tx, commands) = unbounded::<Read>();
    let (done_tx, done) = unbounded();
    let context = Context {
        block_popups: context.block_popups.or(scenario.window.block_popups),
        storage_access_prompts: context
            .storage_access_prompts
            .or(scenario.window.storage_access_prompts),
        javascript_dialogs: context
            .javascript_dialogs
            .or(scenario.window.javascript_dialogs),
        ui_animations: context.ui_animations.or(scenario.window.ui_animations),
        ..context.clone()
    };
    let ended = std::thread::scope(|scope| {
        scope.spawn(move || {
            let client = Client::new(
                Box::new(move |command| command_tx.send(Ok(command)).is_ok()),
                messages,
            );
            let _ = done_tx.send(automation::run(&scenario.steps, &context, &client));
        });
        let ended = drive(
            &mut browser,
            &mut session,
            &host_rx,
            &ui_frame_sink,
            &commands,
            &crossbeam_channel::never(),
            &done,
            options.scale,
        );
        // The runner's waits end with the session's answers.
        drop(session);
        ended
    });
    browser.shutdown();
    match ended {
        Ended::Done(Some(result)) => result,
        Ended::Done(None) => Err(failure("the scenario panicked".into())),
        Ended::Closed => Err(failure(
            "the window closed before the scenario ended".into(),
        )),
        Ended::RendererGone => Err(failure("the renderer has gone".into())),
        Ended::GpuFailed(error) => Err(failure(format!("Viz can't draw: {error}"))),
    }
}

/// Why [`drive`] stopped.
pub enum Ended<T> {
    /// What `done` brought; `None` if a channel closed (the pipe's input
    /// ended; the scenario's thread panicked).
    Done(Option<T>),
    /// The window closed (its last tab), or `Browser.close`.
    Closed,
    /// The renderers' messages stopped.
    RendererGone,
    /// Viz has no GPU device that draws (`VizHostMsg::GpuFailed`):
    /// machopo ends as closing it does, with an error.
    GpuFailed(String),
}

/// Drives `browser` with the driver's commands `commands` brings, and what
/// remote debugging's clients ask (`clients`), through `session`, until
/// `done` brings something (the commands that came before it answered
/// first), the commands stop, or the window closes: the
/// renderers' messages go to the view and then to the session, and the
/// input the session hands back is given to the view as the platform's
/// would be, at `scale`.
#[allow(clippy::too_many_arguments)]
pub fn drive<T>(
    browser: &mut BrowserWindow,
    session: &mut AutomationSession,
    host_rx: &Receiver<(Option<TabId>, ContentsEvent)>,
    ui_frame_sink: &Receiver<UiFrameSinkEvent>,
    commands: &Receiver<Read>,
    clients: &Receiver<ClientEvent>,
    done: &Receiver<T>,
    scale: f32,
) -> Ended<T> {
    let mut ui_frame_sink = ui_frame_sink.clone();
    loop {
        // A renderer's deadline: one that hasn't answered in time doesn't
        // respond, which the session tells of.
        let deadline = browser
            .view()
            .next_deadline()
            .map_or_else(crossbeam_channel::never, crossbeam_channel::at);
        select! {
            recv(deadline) -> _ => {
                if browser.view_mut().tick(std::time::Instant::now()) {
                    session.sync(browser);
                }
            }
            recv(ui_frame_sink) -> event => match event {
                Ok(UiFrameSinkEvent::BeginFrame(args)) => browser.on_ui_begin_frame(args),
                Ok(UiFrameSinkEvent::ContextLost) => browser.view_mut().did_lose_context(),
                Err(_) => ui_frame_sink = crossbeam_channel::never(),
            },
            recv(host_rx) -> msg => {
                let Ok((tab, event)) = msg else {
                    return Ended::RendererGone;
                };
                // A navigation's, to DevTools before the tab goes on with it.
                if let Some(tab) = tab
                    && !matches!(event, ContentsEvent::Renderer { .. })
                {
                    session.on_contents_event(tab, &event, browser);
                }
                let delivered = match browser.on_contents_event(tab, event) {
                    Ok(delivered) => delivered,
                    Err(error) => return Ended::GpuFailed(error),
                };
                if delivered.is_empty() {
                    session.sync(browser);
                } else {
                    for (tab, msg) in delivered {
                        session.on_renderer_message(tab, &msg, browser);
                    }
                }
                if browser.view().close_requested() {
                    return Ended::Closed;
                }
            }
            recv(commands) -> read => match read {
                Ok(read) => {
                    if let Some(ended) = run_command(browser, session, read, scale) {
                        return ended;
                    }
                }
                // A runner sends what it came to before its commands'
                // channel closes, but `select!` may see the close first.
                Err(_) => return Ended::Done(done.try_recv().ok()),
            },
            recv(clients) -> event => {
                // Whoever posts them keeps a sender while the loop runs.
                let Ok(event) = event else { continue };
                if let Some((input, reply)) = session.client_event(event, browser) {
                    give(browser, input, scale);
                    reply.done();
                    session.sync(browser);
                }
                if session.close_requested() || browser.view().close_requested() {
                    return Ended::Closed;
                }
            }
            recv(done) -> result => {
                // The commands that came before the end are answered first:
                // the pipe's reader sends them, then its input's end, on
                // two channels, and `select!` picks between those ready at
                // random (Chromium's pipe handles its messages in order).
                while let Ok(read) = commands.try_recv() {
                    if let Some(ended) = run_command(browser, session, read, scale) {
                        return ended;
                    }
                }
                return Ended::Done(result.ok());
            }
        }
    }
}

/// `read`, a command of the driver's, run through `session`, with the
/// input it hands back given to the view; how the drive ends, if the
/// command closed the browser.
fn run_command<T>(
    browser: &mut BrowserWindow,
    session: &mut AutomationSession,
    read: Read,
    scale: f32,
) -> Option<Ended<T>> {
    match read {
        Ok(command) => {
            if let Some((input, reply)) = session.command(command, browser) {
                give(browser, input, scale);
                reply.done();
                session.sync(browser);
            }
            (session.close_requested() || browser.view().close_requested()).then_some(Ended::Closed)
        }
        Err((id, error)) => {
            session.refuse(id, error);
            None
        }
    }
}

pub(crate) fn physical(width: f32, height: f32, scale: f32) -> Size {
    Size::new(clamp_round(width * scale), clamp_round(height * scale))
}

/// `input` as `window` gives winit's events to the view.
fn give(browser: &mut BrowserWindow, input: Input, scale: f32) {
    match input {
        Input::Move(at) => browser.view_mut().pointer_moved(at),
        Input::Click(at) | Input::DoubleClick(at) => {
            let clicks = if matches!(input, Input::Click(_)) {
                1
            } else {
                2
            };
            let view = browser.view_mut();
            view.pointer_moved(at);
            for count in 1..=clicks {
                view.mouse_input_with_count(MouseButton::Left, true, count);
                view.mouse_input_with_count(MouseButton::Left, false, count);
            }
        }
        Input::Wheel { at, delta } => {
            let view = browser.view_mut();
            view.pointer_moved(at);
            view.wheel(delta);
        }
        Input::Key {
            key,
            modifiers,
            text,
        } => {
            let view = browser.view_mut();
            view.set_modifiers(modifiers);
            let press = KeyInput::press(key, text);
            view.key(&press);
            view.key(&press.release());
            view.set_modifiers(ModifiersState::empty());
        }
        Input::SetBounds {
            window_state,
            origin,
            width,
            height,
        } => {
            match window_state {
                Some(WindowState::Fullscreen) => {
                    let view = browser.view_mut();
                    view.set_browser_fullscreen(true);
                    if let Some(info) = view.screen_info() {
                        view.move_to(gfx::PointF::new(info.rect.x, info.rect.y));
                        browser.resize(physical(info.rect.width, info.rect.height, scale), scale);
                    }
                }
                Some(WindowState::Normal) => {
                    let saved = browser.view_mut().exit_all_fullscreen();
                    if let Some(target_origin) = origin.or_else(|| saved.map(|(o, _)| o)) {
                        browser.view_mut().move_to(target_origin);
                    }
                    let target_size = match (width, height) {
                        (Some(w), Some(h)) => Some((w, h)),
                        _ => saved.map(|(_, s)| (s.width, s.height)),
                    };
                    if let Some((w, h)) = target_size {
                        browser.resize(physical(w, h, scale), scale);
                    }
                }
                None => {
                    // No platform window to move: where it is is only kept.
                    if let Some(origin) = origin {
                        browser.view_mut().move_to(origin);
                    }
                    if let (Some(w), Some(h)) = (width, height) {
                        browser.resize(physical(w, h, scale), scale);
                    }
                }
            }
        }
    }
}

/// A clipboard of the window's own, for one that a program drives: what the
/// person at the machine copied stays theirs, unread and in place. It counts no
/// changes, as Linux's doesn't.
#[derive(Default)]
pub struct MemoryClipboard(Option<String>);

impl Clipboard for MemoryClipboard {
    fn read(&mut self) -> Option<String> {
        self.0.clone()
    }

    fn write(&mut self, text: &str) -> bool {
        self.0 = Some(text.to_owned());
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A scenario's window is on the DOM the options name, with its
    /// script language and caret.
    #[test]
    fn the_browser_window_a_scenario_asks_for() {
        let window = scenario::WindowSettings {
            caret_blink: Some(Duration::from_millis(500)),
            ..Default::default()
        };
        let browser = browser_options(&window, None);
        assert!(browser.test_fonts && browser.automation);
        assert_eq!(
            browser.caret_blink_interval,
            Some(Duration::from_millis(500))
        );
    }
}

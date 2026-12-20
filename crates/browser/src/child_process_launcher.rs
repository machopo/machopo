//! Starting a child process (Chromium's `ChildProcessLauncher`): any kind
//! of child the browser starts, as the embedder says to start it. What the
//! child is to be is the embedder's to tell it (on its command); the
//! browser knows only which host started it.

use std::process::Command;

/// A child process to start: its command, and what its starter gives it
/// beside the command where the operating system has the starter give it
/// (Windows): the sandbox it is started in, and files it is to write and
/// couldn't open inside one (each told to it on the command, by its
/// handle's value). Elsewhere a child enters its own sandbox and opens its
/// own files before, and both are left empty.
pub struct ChildProcess {
    pub command: Command,
    pub sandbox: Option<ipc::platform::Sandbox>,
    pub files: Vec<std::fs::File>,
    /// The process has only the variables `command` sets, none of the
    /// browser's: `command`'s `env_clear`, which the standard library
    /// doesn't let be read back, and the process isn't started by it on
    /// Windows. Elsewhere `env_clear` is followed as it is.
    #[cfg(windows)]
    pub clear_environment: bool,
    /// Called with the process's id once it has started.
    pub started: Option<Box<dyn FnOnce(u32) + Send>>,
}

impl ChildProcess {
    /// `command`, with no sandbox of its starter's and no files.
    pub fn new(command: Command) -> Self {
        Self {
            command,
            sandbox: None,
            files: Vec::new(),
            #[cfg(windows)]
            clear_environment: false,
            started: None,
        }
    }
}

/// Starts `process` with a channel to it (Chromium's
/// `ChildProcessLauncher::Launch`): the child takes its end with
/// `ipc::platform::inherited`. The files it was handed are closed here
/// once it has its own, and `started` is called before this returns.
pub(crate) fn launch(
    mut process: ChildProcess,
) -> std::io::Result<(ipc::platform::Child, ipc::platform::Channel)> {
    #[cfg(windows)]
    let (child, channel) = ipc::platform::spawn_handing(
        &mut process.command,
        process.sandbox.as_ref(),
        &process.files,
        process.clear_environment,
    )?;
    #[cfg(not(windows))]
    let (child, channel) = ipc::platform::spawn_in(&mut process.command, process.sandbox.as_ref())?;
    // The child has its own; these were the browser's.
    drop(std::mem::take(&mut process.files));
    if let Some(started) = process.started.take() {
        started(child.id());
    }
    Ok((child, channel))
}

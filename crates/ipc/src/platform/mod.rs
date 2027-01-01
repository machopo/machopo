//! What each operating system does for a channel (Chromium's
//! `mojo/core/platform` and `base/memory/platform_shared_memory_region_*`):
//! it moves bytes and handles, waits, and makes and maps shared memory.
//! There is no judgement here: what to make of anything a peer sent is the
//! core's. Each is thin enough to read line by line, which is how it is
//! checked: no tool sees through a system call.

//!
//! Whatever the system, a host and its child get their ends the same
//! way: the host starts the child with [`spawn`] and has its own end; the
//! child takes its with [`inherited`]; and when the child exits, the host
//! says so with [`child_gone`], for the systems where the kernel doesn't.
//! [`Channel`] is the end: an [`crate::endpoint::Platform`].
//!
//! A child doesn't outlive its host. On Windows the kernel sees to it
//! (`spawn` puts the child in a job); on macOS and Linux the child does,
//! once its channel says the host is gone, with
//! `terminate_current_process_immediately`, which machopo's processes
//! also end with once they have wound down.
//!
//! A process driven through a pipe, as Chrome's `--remote-debugging-pipe`
//! is, gets its two ends the same way, apart from the channel: whatever
//! starts it hands them over with [`spawn_with_pipe`], or as Chrome's
//! clients do, and it takes them with [`inherited_pipe`].
//!
//! Beside the channel, four things of the system's that the rest asks
//! for: how much a disk has free ([`available_disk_space`], for the HTTP
//! cache's size) and in all ([`total_disk_space`], for the quota a site is
//! told), how much memory the machine has
//! ([`amount_of_physical_memory`], for the GPU's budgets) and how much of it
//! a process has ([`process_memory`]), and that a thread be run in time for
//! sound ([`raise_thread_for_audio`]), system calls like the others, in the
//! one place that makes them.

use crate::channel_end::ChannelEnd;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
mod pipe;
mod process_memory;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub use pipe::{INPUT_FD, OUTPUT_FD};
pub use pipe::{IO_PIPES_SWITCH, InheritError, PipeEnd, inherited_pipe, spawn_with_pipe};
pub use process_memory::{ProcessMemory, process_memory};

#[cfg(target_os = "linux")]
pub use linux::channel::{Channel, child_gone, inherited, spawn};
#[cfg(target_os = "macos")]
pub use macos::channel::{Channel, child_gone, inherited, spawn};
#[cfg(unix)]
pub use unix::{
    amount_of_physical_memory, available_disk_space, on_shutdown_signals,
    terminate_current_process_immediately, total_disk_space,
};
#[cfg(windows)]
pub use windows::channel::{
    Channel, child_gone, inherited, inherited_file, spawn, spawn_handing, spawn_in,
    spawn_reading_errors,
};

/// A new channel, both ends of which are in this process: this end, the one
/// that attaches handles, and the other, as it is on its way to a peer. For
/// a peer that is threads of this process where another is a process of its
/// own, and has a channel made to it by
/// [`Link::channel_to_peer`](crate::endpoint::Link::channel_to_peer): the two
/// are then the same from there on. `None` when the system gives none.
pub fn channel_to_self() -> Option<(Channel, ChannelEnd<Channel>)> {
    let (ours, theirs) = Channel::to_self()?;
    Some((ours, ChannelEnd::new(theirs)))
}

/// Has the calling thread, from now on, run as soon as it is woken, whatever
/// else the machine does (Chromium's `ThreadType::kRealtimeAudio`): one that
/// sound waits for. It is to do little each time, as others wait for it then.
///
/// Where the system doesn't let it, which is said, the thread goes on as it
/// was: sound breaks when the machine is very busy. On Linux nothing is done:
/// its threads are in time as they are for what the browser asks for at once,
/// and raising one of a renderer's, from its sandbox, takes another process
/// (`rtkit`), which may refuse.
pub fn raise_thread_for_audio() {
    #[cfg(target_os = "macos")]
    let raised = macos::thread::raise_for_audio();
    #[cfg(windows)]
    let raised = windows::thread::raise_for_audio();
    #[cfg(any(target_os = "macos", windows))]
    if !raised {
        tracing::warn!(
            thread = std::thread::current().name(),
            "a thread for sound has no more than the usual priority"
        );
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    /// Any thread may: it takes no rights.
    #[test]
    fn a_thread_is_raised_for_audio() {
        #[cfg(target_os = "macos")]
        use super::macos::thread::raise_for_audio;
        #[cfg(windows)]
        use super::windows::thread::raise_for_audio;
        assert!(std::thread::spawn(raise_for_audio).join().unwrap());
    }
}

/// A child [`spawn`] started: the standard library's, but on Windows,
/// where a child is started here with what the standard library can't
/// say (which handles it inherits, its sandbox), and can't be made one of
/// the standard library's.
#[cfg(not(windows))]
pub use std::process::Child;
#[cfg(windows)]
pub use sunaba::windows::Child;

#[cfg(target_os = "linux")]
pub use sunaba::linux::Namespaces as Sandbox;
/// What a child is started in ([`spawn_in`]), where part of a process's
/// sandbox is given by whoever starts it: on Windows all of it, on Linux
/// its own user and network namespaces (it enters the rest itself).
/// Elsewhere a process enters its own, and there is nothing to start it
/// with.
#[cfg(windows)]
pub use sunaba::windows::Policy as Sandbox;
#[cfg(not(any(windows, target_os = "linux")))]
#[derive(Clone, Debug)]
pub enum Sandbox {}

/// [`spawn_in`], with what the child writes to its standard error read
/// from the reader, not written where this process's goes.
#[cfg(not(windows))]
pub fn spawn_reading_errors(
    command: &mut std::process::Command,
    sandbox: Option<&Sandbox>,
) -> std::io::Result<(Child, Channel, std::io::PipeReader)> {
    let (reader, writer) = std::io::pipe()?;
    command.stderr(writer);
    let spawned = spawn_in(command, sandbox);
    // The command keeps no end of the pipe: the reader reads the end
    // when the child goes.
    command.stderr(std::process::Stdio::inherit());
    let (child, channel) = spawned?;
    Ok((child, channel, reader))
}

/// [`spawn`], where a sandbox isn't the starter's to give.
#[cfg(not(windows))]
pub fn spawn_in(
    command: &mut std::process::Command,
    sandbox: Option<&Sandbox>,
) -> std::io::Result<(Child, Channel)> {
    #[cfg(target_os = "linux")]
    if let Some(namespaces) = sandbox {
        let namespaces = namespaces.clone();
        // SAFETY: the closure runs in the child between fork and exec,
        // where only what is async-signal-safe may be done: `enter` makes
        // system calls on what it was made with, allocating nothing.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(command, move || namespaces.enter());
        }
    }
    #[cfg(not(target_os = "linux"))]
    if let Some(sandbox) = sandbox {
        match *sandbox {}
    }
    spawn(command)
}
#[cfg(windows)]
pub use windows::disk::{amount_of_physical_memory, available_disk_space, total_disk_space};
#[cfg(windows)]
pub use windows::{on_shutdown_signals, terminate_current_process_immediately};

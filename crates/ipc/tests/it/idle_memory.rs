//! An IO thread's loop gives back the memory kept for its thread once it has
//! had nothing to do for a while, and then not again until it has: over each
//! platform's own wait.

use std::sync::{Mutex, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use base::memory;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Endpoint, Handler, IoLoop, Platform, Received};
use ipc::local;

use super::process_channel::{KIB, Msg, SOON, config, text};

/// How much sooner than it was told to a wait may end: Windows counts a wait
/// in its clock's ticks.
const TICK: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    Heard,
    Collected,
}

/// What every thread did, in order.
static DONE: Mutex<Vec<(ThreadId, What, Instant)>> = Mutex::new(Vec::new());

fn done(what: What) {
    let now = (thread::current().id(), what, Instant::now());
    DONE.lock().unwrap().push(now);
}

fn done_by(thread: ThreadId) -> Vec<(What, Instant)> {
    let all = DONE.lock().unwrap();
    let of_thread = all.iter().filter(|(by, ..)| *by == thread);
    of_thread.map(|&(_, what, at)| (what, at)).collect()
}

struct Hears(mpsc::Sender<()>);

impl<P: Platform> Handler<P> for Hears {
    fn message(&mut self, mut message: Received<'_, P>) -> Result<(), BadMessage> {
        message.decode::<Msg>()?;
        done(What::Heard);
        let _ = self.0.send(());
        Ok(())
    }
}

/// A loop that serves `endpoint`, which hears something each time `say` is
/// called.
fn gives_back_once_idle<P: Platform<Waiter: Send>>(endpoint: Endpoint<P>, say: impl Fn()) {
    memory::set_collector(|| done(What::Collected));
    let (io, handle) = IoLoop::new().unwrap();
    let io = thread::spawn(move || io.run());
    let (hears, heard) = mpsc::channel();
    handle.serve(endpoint, Hears(hears));
    for _ in 0..2 {
        for _ in 0..3 {
            say();
            heard.recv_timeout(SOON).expect("heard");
            thread::sleep(memory::IDLE / 4);
        }
        let start = Instant::now();
        while !matches!(done_by(io.thread().id())[..], [.., (What::Collected, _)]) {
            assert!(start.elapsed() < SOON, "never gave back");
            thread::sleep(memory::IDLE / 20);
        }
        // Time to do it again, were it to.
        thread::sleep(2 * memory::IDLE);
    }
    let did = done_by(io.thread().id());
    for pair in did.windows(2) {
        let [(before, then), (what, at)] = pair else {
            unreachable!()
        };
        if *what == What::Collected {
            assert_eq!(*before, What::Heard, "twice: {did:?}");
            assert!(*at - *then >= memory::IDLE - TICK, "at work: {did:?}");
        }
    }
    handle.stop();
    io.join().unwrap();
}

#[test]
fn a_loop_over_queues() {
    let (host, child) = local::pair(Some(64 * KIB));
    let (_host, host_endpoint) = endpoint::endpoint(host, config(true));
    let (child, _child_endpoint) = endpoint::endpoint(child, config(false));
    gives_back_once_idle(host_endpoint, || child.send(0, &text("here")).unwrap());
}

/// With a child that answers each message.
#[test]
fn a_loop_over_the_platforms_channel() {
    use super::process_channel::command;

    let mut command = command("process_channel::child", "echo");
    let (mut child, channel) = ipc::platform::spawn(&mut command).unwrap();
    let (link, endpoint) = endpoint::endpoint(channel, config(true));
    gives_back_once_idle(endpoint, || link.send(0, &text("here")).unwrap());
    drop(link);
    let _ = child.wait();
}

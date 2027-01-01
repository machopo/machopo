//! What every process of the browser uses memory for, asked of all of them at
//! once (Chromium's `memory_instrumentation::CoordinatorImpl`, which its
//! browser process has): each says what it has of each source
//! ([`base::memory_dump`]), and the browser reads how much each has in all
//! from the system, as a process in a sandbox can't, and as it isn't the
//! process's word then. What no source says is what is left.
//!
//! Nothing here waits on the UI thread: a collection has a thread of its own,
//! and a process that hangs is waited for no longer than it is given.

use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use base::SequenceNumber;
use base::memory_dump::{self, ProcessMemoryDump, Source};
use ipc::core::frame::BadMessage;
use ipc::platform::process_memory;
use protocol::memory_instrumentation::{MemoryDumpAnswer, MemoryDumpRequest};

/// How long a process waits for those of its threads that are busy.
const PROVIDERS_LIMIT: Duration = Duration::from_secs(1);

/// How long the browser waits for the processes: theirs, and what it takes one
/// to look at its own memory and for its answer to come.
const LIMIT: Duration = Duration::from_millis(1500);

/// Where the processes say what they have, each with its number.
type SaidBy = mpsc::SyncSender<(u32, ProcessMemoryDump)>;
type Said = mpsc::Receiver<(u32, ProcessMemoryDump)>;

/// What a process is for (Chromium's `mojom::ProcessType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessType {
    /// With the renderers and Viz in it that aren't processes of their own.
    Browser,
    Gpu,
    Renderer,
}

/// What one process has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessMemory {
    pub process_type: ProcessType,
    pub pid: u32,
    /// Whose documents a renderer has: its site's. Empty for the others, and
    /// for one that has had none.
    pub site: String,
    /// In all, as the system counts it. `None` if it doesn't say.
    pub total: Option<ipc::platform::ProcessMemory>,
    /// What for, as the process says. `None` if it didn't in time.
    pub dump: Option<ProcessMemoryDump>,
}

impl ProcessMemory {
    /// What of the total no source says it has: the system's, the drivers',
    /// and whatever nobody is asked about. Below zero where the sources say
    /// more than there is: some is counted twice, or was given back meanwhile.
    pub fn unaccounted(&self) -> Option<i64> {
        let (total, dump) = (self.total?, self.dump.as_ref()?);
        let known = Source::ALL
            .into_iter()
            .filter(|source| is_in_total(*source))
            .filter_map(|source| dump.of(source).held)
            .fold(0, u64::saturating_add);
        let wide = |bytes: u64| i64::try_from(bytes).unwrap_or(i64::MAX);
        Some(wide(total.now).saturating_sub(wide(known)))
    }
}

/// Whether what `source` has is in a process's total
/// ([`ipc::platform::ProcessMemory::now`]). Only macOS counts the shared memory
/// a process has touched as its own. What a GPU's driver has is the computer's
/// memory on a Mac, and on Windows what is said to be held of it is what the
/// driver has among the process's private memory. On Linux it may be the GPU's
/// own, and the driver's share of the computer's isn't the process's private
/// memory either.
pub fn is_in_total(source: Source) -> bool {
    match source {
        Source::SharedMemory => cfg!(target_os = "macos"),
        Source::Gpu => cfg!(any(target_os = "macos", windows)),
        Source::V8
        | Source::ArrayBuffers
        | Source::Rust
        | Source::DomHeap
        | Source::Malloc
        | Source::Program => true,
    }
}

/// The child processes, each while its channel is open. The UI thread, which
/// asks, and the browser's IO thread, which hears, both have them.
static COORDINATOR: Coordinator = Coordinator::new();

struct Coordinator(Mutex<Clients>);

struct Clients {
    ids: SequenceNumber<u64>,
    all: Vec<Client>,
}

struct Client {
    id: u64,
    process_type: ProcessType,
    pid: u32,
    /// Whether it was sent.
    ask: Box<dyn Fn(MemoryDumpRequest) -> bool + Send>,
    /// It was asked and hasn't answered: it isn't asked again meanwhile, and
    /// its answer is for all who wait for one.
    asked: bool,
    waiting: Vec<Waiting>,
}

/// A collection that waits for a process's answer.
struct Waiting {
    until: Instant,
    /// The process's number goes with it.
    said: SaidBy,
}

/// A child process that is asked, until this is dropped: what hears its
/// channel has it (Chromium's `ClientProcess` remote, registered with the
/// coordinator).
pub(crate) struct ClientProcess {
    coordinator: &'static Coordinator,
    id: u64,
}

impl std::fmt::Debug for ClientProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientProcess")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl ClientProcess {
    /// The process `pid`, which `ask` sends what it is to answer.
    pub(crate) fn new(
        process_type: ProcessType,
        pid: u32,
        ask: impl Fn(MemoryDumpRequest) -> bool + Send + 'static,
    ) -> Self {
        COORDINATOR.register(process_type, pid, Box::new(ask))
    }

    /// It answered. An answer to nothing is a bad message.
    pub(crate) fn answered(&self, answer: MemoryDumpAnswer) -> Result<(), BadMessage> {
        let mut clients = self.coordinator.clients();
        let client = clients
            .all
            .iter_mut()
            .find(|client| client.id == self.id)
            .filter(|client| client.asked)
            .ok_or(BadMessage::Rejected)?;
        client.asked = false;
        let dump = ProcessMemoryDump::from(answer);
        for waiting in client.waiting.drain(..) {
            if waiting.said.try_send((client.pid, dump.clone())).is_err() {
                tracing::debug!(pid = client.pid, "what a process said too late");
            }
        }
        Ok(())
    }
}

impl Drop for ClientProcess {
    fn drop(&mut self) {
        // Whoever waits for it hears that it won't answer.
        let mut clients = self.coordinator.clients();
        clients.all.retain(|client| client.id != self.id);
    }
}

impl Coordinator {
    const fn new() -> Self {
        Self(Mutex::new(Clients {
            ids: SequenceNumber::new(),
            all: Vec::new(),
        }))
    }

    fn clients(&self) -> MutexGuard<'_, Clients> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register(
        &'static self,
        process_type: ProcessType,
        pid: u32,
        ask: Box<dyn Fn(MemoryDumpRequest) -> bool + Send>,
    ) -> ClientProcess {
        let mut clients = self.clients();
        let id = clients.ids.get_next();
        clients.all.push(Client {
            id,
            process_type,
            pid,
            ask,
            asked: false,
            waiting: Vec::new(),
        });
        ClientProcess {
            coordinator: self,
            id,
        }
    }

    /// Asks every child process, for one who waits until `until`: each process,
    /// its number and what it is, where they say, and the end to say there.
    fn ask_all(&self, until: Instant) -> (Vec<(ProcessType, u32)>, SaidBy, Said) {
        let now = Instant::now();
        let mut clients = self.clients();
        // Each says once, and so does the browser: nobody waits to.
        let (said, answers) = mpsc::sync_channel(clients.all.len().saturating_add(1));
        let asked = clients
            .all
            .iter_mut()
            .map(|client| {
                // One that never answers doesn't gather those who gave up on
                // it.
                client.waiting.retain(|waiting| now < waiting.until);
                client.asked = client.asked
                    || (client.ask)(MemoryDumpRequest {
                        limit: PROVIDERS_LIMIT,
                    });
                if client.asked {
                    client.waiting.push(Waiting {
                        until,
                        said: said.clone(),
                    });
                }
                (client.process_type, client.pid)
            })
            .collect();
        (asked, said, answers)
    }
}

/// What every process has now, told to `done` on a thread of its own within
/// [`LIMIT`] or so: the browser's first, then the GPU process's and the
/// renderers', whose sites `site_of` has by their process's number. An error
/// where there is no such thread to be had.
pub(crate) fn request_global_dump(
    site_of: Vec<(u32, String)>,
    done: impl FnOnce(Vec<ProcessMemory>) + Send + 'static,
) -> std::io::Result<()> {
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a second and a half from now, which an `Instant` has room for"
    )]
    let until = Instant::now() + LIMIT;
    let (mut processes, said, answers) = COORDINATOR.ask_all(until);
    let own = std::process::id();
    processes.push((ProcessType::Browser, own));
    processes.sort_by_key(|(process_type, _)| *process_type as u8);
    memory_dump::collect_on_thread(PROVIDERS_LIMIT, move |dump| {
        if said.try_send((own, dump)).is_err() {
            tracing::debug!("what the browser said too late");
        }
    })?;
    std::thread::Builder::new()
        .name("MemoryInfra".into())
        .spawn(move || done(gather(&processes, &site_of, until, &answers)))
        .map(drop)
}

/// What each of `processes` has: what it says by `until`, and its total as it
/// does, so that both are of about the same time; else its total then. One that
/// has gone is left out.
fn gather(
    processes: &[(ProcessType, u32)],
    site_of: &[(u32, String)],
    until: Instant,
    answers: &Said,
) -> Vec<ProcessMemory> {
    let mut said = Vec::new();
    // Over once each has said or gone, or the time is up.
    while let Ok((pid, dump)) =
        answers.recv_timeout(until.saturating_duration_since(Instant::now()))
    {
        said.push((pid, process_memory(pid), dump));
    }
    processes
        .iter()
        .filter_map(|&(process_type, pid)| {
            let (total, dump) = match said.iter().position(|(of, ..)| *of == pid) {
                Some(at) => {
                    let (_, total, dump) = said.swap_remove(at);
                    (total, Some(dump))
                }
                None => (Some(process_memory(pid)?), None),
            };
            let site = site_of.iter().find(|(of, _)| *of == pid);
            Some(ProcessMemory {
                process_type,
                pid,
                site: site.map(|(_, site)| site.clone()).unwrap_or_default(),
                total,
                dump,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use base::memory_dump::Amount;

    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn v8(held: u64) -> ProcessMemoryDump {
        let mut dump = ProcessMemoryDump::default();
        dump.add(Source::V8, Amount::new(1, held));
        dump
    }

    /// A coordinator of the test's own: the browser's has other tests'
    /// processes.
    fn coordinator() -> &'static Coordinator {
        Box::leak(Box::new(Coordinator::new()))
    }

    const PID: u32 = 7;

    /// A process that counts how often it is asked, and can be.
    struct Child {
        client: ClientProcess,
        asked: Arc<AtomicU32>,
        is_there: Arc<AtomicBool>,
    }

    impl Child {
        fn of(coordinator: &'static Coordinator) -> Self {
            let asked = Arc::new(AtomicU32::new(0));
            let is_there = Arc::new(AtomicBool::new(true));
            let (counted, there) = (asked.clone(), is_there.clone());
            let ask = move |request: MemoryDumpRequest| {
                assert_eq!(request.limit, PROVIDERS_LIMIT);
                counted.store(counted.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
                there.load(Ordering::Relaxed)
            };
            Child {
                client: coordinator.register(ProcessType::Renderer, PID, Box::new(ask)),
                asked,
                is_there,
            }
        }

        fn answers(&self, held: u64) -> Result<(), BadMessage> {
            self.client.answered(MemoryDumpAnswer::from(&v8(held)))
        }

        fn asked(&self) -> u32 {
            self.asked.load(Ordering::Relaxed)
        }
    }

    /// Asks as one collection, for `wait` from now.
    fn ask(coordinator: &Coordinator, wait: Duration) -> Said {
        let (asked, _, answers) = coordinator.ask_all(Instant::now() + wait);
        assert_eq!(asked, [(ProcessType::Renderer, PID)]);
        answers
    }

    /// What the process has said of V8 so far, and whether it will say more.
    fn said(answers: &Said) -> (Vec<Option<u64>>, bool) {
        let mut heard = Vec::new();
        loop {
            match answers.try_recv() {
                Ok((pid, dump)) => {
                    assert_eq!(pid, PID);
                    heard.push(dump.of(Source::V8).held);
                }
                Err(e) => return (heard, e == mpsc::TryRecvError::Empty),
            }
        }
    }

    #[test]
    fn an_answer_nobody_asked_for_is_a_bad_message() {
        let coordinator = coordinator();
        let child = Child::of(coordinator);
        assert_eq!(child.answers(5), Err(BadMessage::Rejected));
        let answers = ask(coordinator, LONG);
        assert_eq!(said(&answers), (vec![], true));
        assert_eq!(child.answers(6), Ok(()));
        assert_eq!(child.answers(7), Err(BadMessage::Rejected));
        assert_eq!(said(&answers), (vec![Some(6)], false));
    }

    /// Nor can it be made to queue up questions: its one answer is everyone's.
    #[test]
    fn a_process_is_asked_again_once_it_has_answered() {
        let coordinator = coordinator();
        let child = Child::of(coordinator);
        let (one, other) = (ask(coordinator, LONG), ask(coordinator, LONG));
        assert_eq!(child.asked(), 1);
        assert_eq!(child.answers(5), Ok(()));
        assert_eq!(said(&one), (vec![Some(5)], false));
        assert_eq!(said(&other), (vec![Some(5)], false));
        let again = ask(coordinator, LONG);
        assert_eq!(child.asked(), 2);
        assert_eq!(child.answers(8), Ok(()));
        assert_eq!(said(&again), (vec![Some(8)], false));
    }

    #[test]
    fn those_who_gave_up_on_a_process_are_forgotten() {
        let coordinator = coordinator();
        let _child = Child::of(coordinator);
        let _waits = ask(coordinator, LONG);
        for _ in 0..5 {
            drop(ask(coordinator, Duration::ZERO));
        }
        // The one that waits, and the last.
        assert_eq!(coordinator.clients().all[0].waiting.len(), 2);
    }

    /// One that couldn't be asked isn't waited for, and owes no answer.
    #[test]
    fn a_process_that_cant_be_asked_is_not_waited_for() {
        let coordinator = coordinator();
        let child = Child::of(coordinator);
        child.is_there.store(false, Ordering::Relaxed);
        assert_eq!(said(&ask(coordinator, LONG)), (vec![], false));
        assert_eq!(child.answers(5), Err(BadMessage::Rejected));
    }

    /// Whoever waited hears that it went: nothing else would say.
    #[test]
    fn a_process_that_went_is_not_waited_for() {
        let coordinator = coordinator();
        let (one, other) = (Child::of(coordinator), Child::of(coordinator));
        let (asked, own, answers) = coordinator.ask_all(Instant::now() + LONG);
        assert_eq!(asked.len(), 2);
        drop(own);
        drop(one);
        assert_eq!(said(&answers), (vec![], true));
        assert_eq!(other.answers(5), Ok(()));
        assert_eq!(said(&answers), (vec![Some(5)], false));
        drop(other);
        assert!(coordinator.clients().all.is_empty());
    }

    /// There is room for every process's answer, the browser's too, before
    /// anyone listens.
    #[test]
    fn all_may_say_before_anyone_listens() {
        let coordinator = coordinator();
        let (one, other) = (Child::of(coordinator), Child::of(coordinator));
        let (_, own, answers) = coordinator.ask_all(Instant::now() + LONG);
        assert_eq!(one.answers(5), Ok(()));
        assert_eq!(other.answers(6), Ok(()));
        own.try_send((PID, v8(7))).unwrap();
        assert_eq!(said(&answers).0, [Some(5), Some(6), Some(7)]);
    }

    /// Each with what it said and its site. One that said nothing and is there
    /// has its total; one that has gone isn't there.
    #[test]
    fn what_was_said_is_put_with_who_said_it() {
        // One the system has numbers of, and two it doesn't.
        let (here, said_then_went, gone) = (std::process::id(), u32::MAX - 1, u32::MAX);
        let processes = [
            (ProcessType::Browser, here),
            (ProcessType::Gpu, gone),
            (ProcessType::Renderer, said_then_went),
        ];
        let sites = [(said_then_went, "https://a.example".to_owned())];
        let (said, answers) = mpsc::sync_channel(2);
        said.send((said_then_went, v8(5))).unwrap();
        // The others' is waited for until then, and no longer.
        let until = Instant::now() + Duration::from_millis(20);
        let found = gather(&processes, &sites, until, &answers);
        assert!(Instant::now() >= until);
        let [browser, renderer] = found.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!((browser.pid, &browser.dump), (here, &None));
        assert!(browser.total.is_some() && browser.site.is_empty());
        assert_eq!(renderer.process_type, ProcessType::Renderer);
        assert_eq!((renderer.total, &renderer.dump), (None, &Some(v8(5))));
        assert_eq!(renderer.site, "https://a.example");

        // Once all have said, it isn't waited any longer.
        said.send((here, v8(6))).unwrap();
        drop(said);
        let found = gather(&processes[..1], &[], Instant::now() + LONG, &answers);
        assert_eq!(found[0].dump, Some(v8(6)));
        assert!(found[0].total.is_some());
    }

    /// The browser itself is asked as the others are, and is first.
    #[test]
    fn the_browser_says_what_it_has_too() {
        let (done, told) = mpsc::channel();
        request_global_dump(Vec::new(), move |processes| done.send(processes).unwrap()).unwrap();
        let processes = told.recv().unwrap();
        let browser = &processes[0];
        assert_eq!(browser.process_type, ProcessType::Browser);
        assert_eq!(browser.pid, std::process::id());
        assert!(browser.dump.is_some() && browser.total.is_some());
    }

    /// The total without what is known to be in it, and nothing else.
    #[test]
    fn what_no_source_has_is_unaccounted() {
        let mut process = ProcessMemory {
            process_type: ProcessType::Browser,
            pid: 1,
            site: String::new(),
            total: Some(ipc::platform::ProcessMemory { now: 100, peak: 0 }),
            dump: Some(v8(30)),
        };
        assert_eq!(process.unaccounted(), Some(70));
        let dump = process.dump.as_mut().unwrap();
        dump.add(Source::SharedMemory, Amount::new(0, 50));
        let shared = if cfg!(target_os = "macos") { 50 } else { 0 };
        assert_eq!(process.unaccounted(), Some(70 - shared));
        let dump = process.dump.as_mut().unwrap();
        dump.add(Source::Gpu, Amount::new(0, 7));
        let gpu = if cfg!(target_os = "linux") { 0 } else { 7 };
        assert_eq!(process.unaccounted(), Some(70 - shared - gpu));
        let dump = process.dump.as_mut().unwrap();
        dump.add(Source::Rust, Amount::new(0, 90));
        assert_eq!(process.unaccounted(), Some(-20 - shared - gpu));
        // What is asked for and not there takes none of it.
        let dump = process.dump.as_mut().unwrap();
        let asked_for = Amount {
            in_use: Some(1000),
            held: None,
        };
        dump.add(Source::DomHeap, asked_for);
        assert_eq!(process.unaccounted(), Some(-20 - shared - gpu));
        process.total = None;
        assert_eq!(process.unaccounted(), None);
    }
}

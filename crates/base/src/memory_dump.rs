//! What this process uses memory for, said when it is asked (Chromium's
//! `base::trace_event::MemoryDumpManager` and its `ProcessMemoryDump`). Whoever
//! has memory that isn't one of Rust's allocations, or that only its thread can
//! say of, [`register`]s a [`MemoryDumpProvider`]; [`collect_on_thread`] asks
//! them all, and waits no longer than it is told: one that is busy is counted
//! as such, not taken for none.
//!
//! What Rust's are for is the ledger's ([`memory`](crate::memory)), and the
//! process's total the system's, which another process reads. The GPU's memory
//! and shared memory are of a [`Kind`] each, which whoever makes some says with
//! a [`Counted`] beside it.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use crate::SequenceNumber;
use crate::memory::{self, Usage};

/// Where a process's memory comes from. Each byte comes from one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Source {
    /// V8's heaps, each isolate's: objects and code.
    V8,
    /// The bytes of the pages' `ArrayBuffer`s, which V8's heap points to.
    ArrayBuffers,
    /// Rust's allocations.
    Rust,
    /// The DOM's garbage-collected heaps, which ask the system themselves.
    DomHeap,
    /// C's `malloc`: V8's and Skia's C++, and the drivers'.
    Malloc,
    /// What the GPU's driver has for this process.
    Gpu,
    /// Shared memory this process has mapped, whoever made it.
    SharedMemory,
    /// The program's own and its libraries': their data, each thread's stack.
    Program,
}

impl Source {
    /// Every source, each at its own number.
    pub const ALL: [Source; 8] = [
        Source::V8,
        Source::ArrayBuffers,
        Source::Rust,
        Source::DomHeap,
        Source::Malloc,
        Source::Gpu,
        Source::SharedMemory,
        Source::Program,
    ];

    /// For a person to read.
    pub fn name(self) -> &'static str {
        match self {
            Source::V8 => "V8",
            Source::ArrayBuffers => "ArrayBuffers",
            Source::Rust => "Rust",
            Source::DomHeap => "DOM heap",
            Source::Malloc => "C malloc",
            Source::Gpu => "GPU",
            Source::SharedMemory => "Shared memory",
            Source::Program => "Program",
        }
    }
}

const SOURCES: usize = Source::ALL.len();

/// What memory of the GPU's, or shared memory, is for: whoever makes some says
/// so (Chromium's `debug_label` of a shared image, and the names its `gpu/` and
/// `cc/` dumps give theirs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Kind {
    /// The GPU's: what the pages' and the window's tiles are drawn on.
    Tiles,
    /// The GPU's: what 2D canvases are drawn on, where the GPU draws them.
    Canvases,
    /// The GPU's: what tiles and canvases are drawn with that is neither's own:
    /// glyphs, layers, gradients, the edges of shapes.
    Raster,
    /// The GPU's: textures nothing is on any more, kept for the next tile or
    /// picture of their size.
    SpareTextures,
    /// The GPU's: images that tiles and canvases are drawn with, canvases too
    /// where the CPU draws them.
    Images,
    /// The GPU's: what a part of a frame is drawn on first, to be filtered,
    /// masked or blended.
    RenderPasses,
    /// The GPU's: what the whole frame is drawn on.
    Window,
    /// The GPU's: videos' pictures.
    Video,
    /// The GPU's: what the pages' WebGL contexts have, their canvases too.
    WebGl,
    /// The GPU's: what was asked of the driver ahead, and nothing is in yet.
    Reserved,
    /// Shared: large messages between the browser and another process.
    Messages,
    /// Shared: large messages between two that aren't the browser, as a
    /// renderer's tiles, pictures and WebGL to the GPU process.
    DirectMessages,
    /// Shared: bytes that come a piece at a time, as the bodies of responses.
    DataPipes,
}

impl Kind {
    /// Every kind, each at its own number.
    pub const ALL: [Kind; 13] = [
        Kind::Tiles,
        Kind::Canvases,
        Kind::Raster,
        Kind::SpareTextures,
        Kind::Images,
        Kind::RenderPasses,
        Kind::Window,
        Kind::Video,
        Kind::WebGl,
        Kind::Reserved,
        Kind::Messages,
        Kind::DirectMessages,
        Kind::DataPipes,
    ];

    /// For a person to read.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Tiles => "Tiles",
            Kind::Canvases => "Canvases",
            Kind::Raster => "Raster",
            Kind::SpareTextures => "Spare textures",
            Kind::Images => "Images",
            Kind::RenderPasses => "Render passes",
            Kind::Window => "Window",
            Kind::Video => "Video",
            Kind::WebGl => "WebGL",
            Kind::Reserved => "Reserved",
            Kind::Messages => "Messages",
            Kind::DirectMessages => "Direct messages",
            Kind::DataPipes => "Data pipes",
        }
    }

    /// Whose memory is of this kind.
    pub fn source(self) -> Source {
        match self {
            Kind::Tiles
            | Kind::Canvases
            | Kind::Raster
            | Kind::SpareTextures
            | Kind::Images
            | Kind::RenderPasses
            | Kind::Window
            | Kind::Video
            | Kind::WebGl
            | Kind::Reserved => Source::Gpu,
            Kind::Messages | Kind::DirectMessages | Kind::DataPipes => Source::SharedMemory,
        }
    }
}

const KINDS: usize = Kind::ALL.len();

/// How much a source has, in bytes, as far as it can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Amount {
    /// What was asked for and not given back, whether or not it was ever
    /// written.
    pub in_use: Option<u64>,
    /// What there is of the system's memory for it: of that, what was written,
    /// and what is kept to give out again.
    pub held: Option<u64>,
}

impl Amount {
    pub fn new(in_use: u64, held: u64) -> Self {
        Self {
            in_use: Some(in_use),
            held: Some(held),
        }
    }

    /// Both together; what one of them can't say, as the other has it.
    fn and(self, other: Self) -> Self {
        let sum = |one: Option<u64>, other: Option<u64>| match (one, other) {
            (Some(one), Some(other)) => Some(one.saturating_add(other)),
            (one, other) => one.or(other),
        };
        Self {
            in_use: sum(self.in_use, other.in_use),
            held: sum(self.held, other.held),
        }
    }
}

/// What one process said.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessMemoryDump {
    amounts: [Amount; SOURCES],
    kinds: [u64; KINDS],
    /// What Rust's allocations are for, where a ledger is kept.
    pub parts: Option<Usage>,
    /// How many providers didn't say in time: what they have is missing.
    pub unanswered: u32,
}

impl ProcessMemoryDump {
    pub fn of(&self, source: Source) -> Amount {
        self.amounts
            .get(usize::from(source as u8))
            .copied()
            .unwrap_or_default()
    }

    /// `source` has `amount` more.
    pub fn add(&mut self, source: Source, amount: Amount) {
        if let Some(sum) = self.amounts.get_mut(usize::from(source as u8)) {
            *sum = sum.and(amount);
        }
    }

    /// How many bytes of its source are of `kind`, as they were asked for.
    pub fn of_kind(&self, kind: Kind) -> u64 {
        self.kinds
            .get(usize::from(kind as u8))
            .copied()
            .unwrap_or(0)
    }

    /// There are `bytes` more of `kind`. What its source has in all isn't
    /// changed by it.
    pub fn add_kind(&mut self, kind: Kind, bytes: u64) {
        if let Some(sum) = self.kinds.get_mut(usize::from(kind as u8)) {
            *sum = sum.saturating_add(bytes);
        }
    }

    /// How many bytes of `source` are of some kind.
    pub fn of_kinds(&self, source: Source) -> u64 {
        Kind::ALL
            .into_iter()
            .filter(|kind| kind.source() == source)
            .map(|kind| self.of_kind(kind))
            .fold(0, u64::saturating_add)
    }

    /// How many bytes `source` has in use of each kind, for a person to read,
    /// those of no kind last: what a driver has for itself, or adds to what it
    /// was asked for. Nothing of what there is none of.
    pub fn kinds_by_name(&self, source: Source) -> Vec<(&'static str, u64)> {
        let mut kinds: Vec<_> = Kind::ALL
            .into_iter()
            .filter(|kind| kind.source() == source)
            .map(|kind| (kind.name(), self.of_kind(kind)))
            .collect();
        if !kinds.is_empty()
            && let Some(in_use) = self.of(source).in_use
        {
            kinds.push(("Other", in_use.saturating_sub(self.of_kinds(source))));
        }
        kinds.retain(|(_, bytes)| *bytes > 0);
        kinds
    }
}

/// Someone who has memory to say of.
pub trait MemoryDumpProvider: Send + Sync {
    /// Called on the thread that collects, which isn't the provider's: one
    /// that has to look on its own thread hands `answer` over to it, and
    /// doesn't wait.
    fn on_memory_dump(&self, answer: Answer);
}

/// A provider's answer, to be given on any thread. Dropped, there is no one to
/// give it any more (the thread it was for has ended), and nothing is missing.
pub struct Answer(mpsc::Sender<Said>);

type Said = Vec<(Source, Amount)>;

impl Answer {
    pub fn give(self, amounts: &[(Source, Amount)]) {
        // Too late, no one listens.
        let _ = self.0.send(amounts.to_vec());
    }
}

/// The process's providers.
struct MemoryDumpManager(Mutex<Providers>);

struct Providers {
    numbers: SequenceNumber<u64>,
    /// An `Arc`, as one is asked without the lock: it may go meanwhile.
    all: Vec<(u64, Arc<dyn MemoryDumpProvider>)>,
}

static MANAGER: MemoryDumpManager = MemoryDumpManager::new();

/// The provider is asked until this is dropped.
#[must_use = "the provider is asked until this is dropped"]
pub struct Registration {
    manager: &'static MemoryDumpManager,
    number: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut providers = self.manager.providers();
        let gone = providers
            .all
            .iter()
            .position(|(number, _)| *number == self.number)
            .map(|at| providers.all.remove(at));
        // After the lock: it may have anything.
        drop(providers);
        drop(gone);
    }
}

/// Asks `provider` too, each time.
pub fn register(provider: Arc<dyn MemoryDumpProvider>) -> Registration {
    MANAGER.register(provider)
}

/// What the process has now, told to `done` on a thread of its own (Chromium's
/// "MemoryInfra"), in `limit` or soon after: asking the system can take tens of
/// milliseconds, which no other thread should wait for. An error where there is
/// no such thread to be had.
pub fn collect_on_thread(
    limit: Duration,
    done: impl FnOnce(ProcessMemoryDump) + Send + 'static,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("MemoryInfra".into())
        .spawn(move || done(MANAGER.collect(limit)))
        .map(drop)
}

/// What `providers` say within `limit`: all are asked, then waited for.
pub fn ask(providers: &[Arc<dyn MemoryDumpProvider>], limit: Duration) -> ProcessMemoryDump {
    let start = Instant::now();
    // One channel each: a provider with no one to answer is told from one that
    // is late by its end being closed.
    let answers: Vec<_> = providers
        .iter()
        .map(|provider| {
            let (answer, said) = mpsc::channel();
            provider.on_memory_dump(Answer(answer));
            said
        })
        .collect();
    let mut dump = ProcessMemoryDump::default();
    for said in answers {
        // None left once the limit is over: what has come still counts.
        let left = limit.saturating_sub(start.elapsed());
        match said.recv_timeout(left) {
            Ok(amounts) => {
                for (source, amount) in amounts {
                    dump.add(source, amount);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                dump.unanswered = dump.unanswered.saturating_add(1);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
        }
    }
    dump
}

impl MemoryDumpManager {
    const fn new() -> Self {
        Self(Mutex::new(Providers {
            numbers: SequenceNumber::new(),
            all: Vec::new(),
        }))
    }

    fn providers(&self) -> MutexGuard<'_, Providers> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register(&'static self, provider: Arc<dyn MemoryDumpProvider>) -> Registration {
        let mut providers = self.providers();
        let number = providers.numbers.get_next();
        providers.all.push((number, provider));
        Registration {
            manager: self,
            number,
        }
    }

    fn collect(&self, limit: Duration) -> ProcessMemoryDump {
        let all: Vec<_> = self
            .providers()
            .all
            .iter()
            .map(|(_, provider)| provider.clone())
            .collect();
        let mut dump = ask(&all, limit);
        for (kind, bytes) in Kind::ALL.into_iter().zip(&COUNTED) {
            dump.add_kind(kind, bytes.load(Ordering::Relaxed));
        }
        // All of it is of a kind: no one else knows how much is mapped.
        let mapped = Amount {
            in_use: Some(dump.of_kinds(Source::SharedMemory)),
            held: None,
        };
        dump.add(Source::SharedMemory, mapped);
        dump.parts = memory::usage();
        if let Some(parts) = &dump.parts {
            // Below zero only for a moment (`memory::usage`).
            let in_use = Some(u64::try_from(parts.total()).unwrap_or(0));
            dump.add(Source::Rust, Amount { in_use, held: None });
        }
        dump
    }
}

/// How many bytes of each kind the process has now, each at its number.
static COUNTED: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

/// The counter of the kind whose number is `kind`.
fn counter(kind: u8) -> Option<&'static AtomicU64> {
    COUNTED.get(usize::from(kind))
}

/// Memory of a kind, counted from its making until this is dropped: whoever
/// makes some has one beside it.
#[derive(Debug)]
pub struct Counted {
    /// Its number. Atomic, as what a texture is for changes while others have
    /// it, too.
    kind: AtomicU8,
    bytes: u64,
}

impl Counted {
    /// `bytes` for `kind`.
    pub fn new(kind: Kind, bytes: u64) -> Self {
        let counted = Self {
            kind: AtomicU8::new(kind as u8),
            bytes,
        };
        counted.more(kind as u8);
        counted
    }

    /// How many bytes it is.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// What it is for.
    pub fn kind(&self) -> Kind {
        let number = usize::from(self.kind.load(Ordering::Relaxed));
        // Only a kind's own number is ever there.
        Kind::ALL.get(number).copied().unwrap_or(Kind::Tiles)
    }

    /// It is for `kind` from now on.
    pub fn is_now(&self, kind: Kind) {
        let kind = kind as u8;
        let was = self.kind.swap(kind, Ordering::Relaxed);
        if was != kind {
            self.more(kind);
            self.fewer(was);
        }
    }

    /// There are as many as `bytes` of it now.
    pub fn resize(&mut self, bytes: u64) {
        let kind = *self.kind.get_mut();
        self.fewer(kind);
        self.bytes = bytes;
        self.more(kind);
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "bytes a process has asked for, which there are fewer of than a u64 counts; what \
                  a GPU is asked for is checked against its limits first"
    )]
    fn more(&self, kind: u8) {
        if let Some(counter) = counter(kind) {
            counter.fetch_add(self.bytes, Ordering::Relaxed);
        }
    }

    /// As many as [`more`](Self::more) added.
    fn fewer(&self, kind: u8) {
        if let Some(counter) = counter(kind) {
            counter.fetch_sub(self.bytes, Ordering::Relaxed);
        }
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let kind = *self.kind.get_mut();
        self.fewer(kind);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A manager of the test's own: the process's has other tests' providers.
    fn manager() -> &'static MemoryDumpManager {
        Box::leak(Box::new(MemoryDumpManager::new()))
    }

    struct Provider<F>(F);

    impl<F: Fn(Answer) + Send + Sync> MemoryDumpProvider for Provider<F> {
        fn on_memory_dump(&self, answer: Answer) {
            (self.0)(answer);
        }
    }

    fn says(amounts: &'static [(Source, Amount)]) -> Arc<dyn MemoryDumpProvider> {
        Arc::new(Provider(move |answer: Answer| answer.give(amounts)))
    }

    const LONG: Duration = Duration::from_secs(60);

    fn amount(in_use: u64, held: u64) -> Amount {
        Amount::new(in_use, held)
    }

    #[test]
    fn each_source_is_at_its_number() {
        for (number, source) in Source::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(source as u8), number, "{source:?}");
        }
    }

    #[test]
    fn what_all_say_is_added_up_until_they_go() {
        const ONE: &[(Source, Amount)] = &[
            (
                Source::V8,
                Amount {
                    in_use: Some(3),
                    held: Some(10),
                },
            ),
            (
                Source::DomHeap,
                Amount {
                    in_use: Some(1),
                    held: Some(2),
                },
            ),
        ];
        const OTHER: &[(Source, Amount)] = &[(
            Source::V8,
            Amount {
                in_use: Some(4),
                held: Some(20),
            },
        )];
        let manager = manager();
        let _one = manager.register(says(ONE));
        let other = manager.register(says(OTHER));
        let dump = manager.collect(LONG);
        assert_eq!(dump.of(Source::V8), amount(7, 30));
        assert_eq!(dump.of(Source::DomHeap), amount(1, 2));
        assert_eq!(dump.of(Source::Gpu), Amount::default(), "no one said");
        assert_eq!(dump.unanswered, 0);
        drop(other);
        assert_eq!(manager.collect(LONG).of(Source::V8), amount(3, 10));
    }

    #[test]
    fn what_one_cant_say_is_as_another_has_it() {
        let half = Amount {
            in_use: None,
            held: Some(5),
        };
        assert_eq!(half.and(Amount::default()), half);
        assert_eq!(Amount::default().and(half), half);
        assert_eq!(half.and(amount(1, u64::MAX)), amount(1, u64::MAX));
    }

    /// The limit is for all together: each late one doesn't have it again.
    #[test]
    fn many_who_are_late_take_no_longer_than_one() {
        let manager = manager();
        let kept = Arc::new(Mutex::new(Vec::new()));
        let hang = || {
            let kept = kept.clone();
            manager.register(Arc::new(Provider(move |answer| {
                kept.lock().unwrap().push(answer);
            })))
        };
        let _hang: Vec<_> = (0..50).map(|_| hang()).collect();
        let start = Instant::now();
        let dump = manager.collect(Duration::from_millis(100));
        assert!(start.elapsed() < Duration::from_millis(2500));
        assert_eq!(dump.unanswered, 50);
    }

    /// One that hangs takes nothing from those asked after it, and one whose
    /// thread has ended isn't late.
    #[test]
    fn whoever_is_late_is_counted_and_whoever_is_gone_isnt() {
        const SAID: &[(Source, Amount)] = &[(
            Source::Malloc,
            Amount {
                in_use: Some(1),
                held: Some(1),
            },
        )];
        let manager = manager();
        let kept = Arc::new(Mutex::new(Vec::new()));
        let hangs = {
            let kept = kept.clone();
            Provider(move |answer| kept.lock().unwrap().push(answer))
        };
        let _hangs = manager.register(Arc::new(hangs));
        let _gone = manager.register(Arc::new(Provider(drop)));
        let _says = manager.register(says(SAID));
        let dump = manager.collect(Duration::ZERO);
        assert_eq!(dump.unanswered, 1);
        assert_eq!(dump.of(Source::Malloc), amount(1, 1));
        // And what it says after is for no one.
        for answer in kept.lock().unwrap().drain(..) {
            answer.give(SAID);
        }
    }

    #[test]
    fn it_is_waited_for_another_threads_answer() {
        const SAID: &[(Source, Amount)] = &[(
            Source::V8,
            Amount {
                in_use: Some(1),
                held: Some(2),
            },
        )];
        let (to_thread, asked) = mpsc::channel::<Answer>();
        let to_thread = Mutex::new(to_thread);
        let manager = manager();
        let _thread = manager.register(Arc::new(Provider(move |answer| {
            to_thread.lock().unwrap().send(answer).unwrap();
        })));
        let collecting = std::thread::spawn(|| manager.collect(LONG));
        asked.recv().unwrap().give(SAID);
        let dump = collecting.join().unwrap();
        assert_eq!((dump.of(Source::V8), dump.unanswered), (amount(1, 2), 0));
    }

    #[test]
    fn each_kind_is_at_its_number() {
        for (number, kind) in Kind::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(kind as u8), number, "{kind:?}");
        }
    }

    /// The process's own, on its thread: no other test of this crate counts
    /// any.
    #[test]
    fn what_is_counted_is_its_kinds_until_it_goes() {
        fn now() -> ProcessMemoryDump {
            let (done, dump) = mpsc::channel();
            collect_on_thread(LONG, move |dump| done.send(dump).unwrap()).unwrap();
            dump.recv().unwrap()
        }
        fn kinds(all: &[(Kind, u64)]) -> ProcessMemoryDump {
            let mut dump = ProcessMemoryDump::default();
            for (kind, bytes) in all {
                dump.add_kind(*kind, *bytes);
            }
            dump
        }
        let pipe = Counted::new(Kind::DataPipes, 4096);
        let message = Counted::new(Kind::Messages, 100);
        let mut tile = Counted::new(Kind::Tiles, 7);
        let dump = now();
        let all = [
            (Kind::DataPipes, 4096),
            (Kind::Messages, 100),
            (Kind::Tiles, 7),
        ];
        assert_eq!(dump.kinds, kinds(&all).kinds);
        // All that is mapped is of a kind, and no one said how much the GPU has.
        assert_eq!(dump.of(Source::SharedMemory).in_use, Some(4196));
        assert_eq!(dump.of(Source::Gpu), Amount::default());

        drop(pipe);
        tile.is_now(Kind::SpareTextures);
        let dump = now();
        let all = [(Kind::Messages, 100), (Kind::SpareTextures, 7)];
        assert_eq!(dump.kinds, kinds(&all).kinds);
        assert_eq!(dump.of(Source::SharedMemory).in_use, Some(100));

        // To what it is already, and of another size, as what it is now.
        tile.is_now(Kind::SpareTextures);
        tile.resize(50);
        let all = [(Kind::Messages, 100), (Kind::SpareTextures, 50)];
        assert_eq!(now().kinds, kinds(&all).kinds);

        drop((message, tile));
        assert_eq!(now().kinds, [0; KINDS]);
        assert_eq!(now().of(Source::SharedMemory).in_use, Some(0));
    }

    #[test]
    fn a_sources_kinds_are_added_up() {
        let mut dump = ProcessMemoryDump::default();
        for (bytes, kind) in (1..).zip(Kind::ALL) {
            dump.add_kind(kind, bytes);
            dump.add_kind(kind, bytes);
        }
        assert_eq!(dump.of_kind(Kind::SpareTextures), 8);
        let (gpu, shared) = (
            dump.of_kinds(Source::Gpu),
            dump.of_kinds(Source::SharedMemory),
        );
        assert_eq!((gpu, shared), (2 * 55, 2 * (11 + 12 + 13)));
        assert_eq!(dump.of_kinds(Source::Rust), 0);
        assert_eq!(dump.kinds_by_name(Source::Rust), []);
        dump.add_kind(Kind::Tiles, u64::MAX);
        assert_eq!(dump.of_kinds(Source::Gpu), u64::MAX);
    }

    /// What is in use past what is of a kind is said as well, once someone says
    /// how much that is.
    #[test]
    fn what_is_of_no_kind_is_said_last() {
        let mut dump = ProcessMemoryDump::default();
        dump.add_kind(Kind::Video, 5);
        dump.add_kind(Kind::Tiles, 3);
        dump.add_kind(Kind::DataPipes, 9);
        let kinds = [("Tiles", 3), ("Video", 5)];
        assert_eq!(dump.kinds_by_name(Source::Gpu), kinds);
        dump.add(Source::Gpu, amount(8, 20));
        assert_eq!(dump.kinds_by_name(Source::Gpu), kinds);
        dump.add(Source::Gpu, amount(2, 0));
        assert_eq!(
            dump.kinds_by_name(Source::Gpu),
            [("Tiles", 3), ("Video", 5), ("Other", 2)]
        );
        dump.add(Source::V8, amount(2, 0));
        assert_eq!(dump.kinds_by_name(Source::V8), []);
    }
}

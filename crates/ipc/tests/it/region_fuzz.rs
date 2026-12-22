//! What the fuzzer runs on the regions (`fuzz/fuzz_targets/region.rs`
//! includes this file): a pool and a table driven by the input against a
//! plain model of them, the same for pipes' rings (taken for a pipe this
//! end opens or one its peer names, and withdrawn), and the input read as
//! a payload that names regions and as one of the core's own messages.
//! Nothing a peer sends may panic or reach outside a region (the fuzzer
//! runs with ASan), a region is never written while what was put in it is
//! still out, and a ring never over what its reader has yet to read. The
//! tests here replay `fuzz/regressions/region/`.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use ipc::codec::{self, NoRegions};
use ipc::core::control::Control;
use ipc::core::frame::BadMessage;
use ipc::core::region::{
    AddError, HeapMemory, LargeRegions, Limits, MAX_REGION_LEN, MIN_REGION_LEN, Memory, Pool,
    Rings, Table, class_len, copy_out,
};
use ipc::core::ring;
use serde::{Deserialize, Serialize};

type Shared = Arc<HeapMemory>;

/// What the model knows of a region: its length, what is out in it, and
/// whether it is out to a taker that hasn't lent it to a message.
struct Known {
    len: usize,
    out: Option<Vec<u8>>,
    held: bool,
}

const LIMIT: usize = 4 * MIN_REGION_LEN;

/// The large regions of the pool that has some: two of the second
/// shortest length, which are then the longest there are.
const LARGE: LargeRegions = LargeRegions {
    len: 2 * MIN_REGION_LEN,
    count: 2,
};

/// The pool and the table over the same regions, and the model.
struct Ends {
    pool: Pool<Shared>,
    large: Option<LargeRegions>,
    table: Table<Shared>,
    known: BTreeMap<u32, Known>,
}

impl Ends {
    fn new(large: Option<LargeRegions>) -> Self {
        Self {
            pool: Pool::with_limits(Limits {
                bytes: LIMIT,
                large,
            }),
            large,
            table: Table::new(),
            known: BTreeMap::new(),
        }
    }

    fn total(&self) -> usize {
        self.known.values().map(|known| known.len).sum()
    }

    fn is_large(&self, len: usize) -> bool {
        self.large.is_some_and(|large| large.len == len)
    }

    /// The bytes of the regions that aren't large, and how many are.
    fn given(&self) -> (usize, usize) {
        let (large, rest): (Vec<usize>, Vec<usize>) = self
            .known
            .values()
            .map(|known| known.len)
            .partition(|len| self.is_large(*len));
        (rest.into_iter().sum(), large.len())
    }

    /// The shortest free region that holds `len` bytes, by the model: a
    /// large one only what no other could.
    fn fit(&self, len: usize) -> Option<usize> {
        self.known
            .values()
            .filter(|known| known.out.is_none() && known.len >= len)
            .filter(|known| !self.is_large(known.len) || len > known.len / 2)
            .map(|known| known.len)
            .min()
    }

    fn step(&mut self, op: u8, number: u32, amount: usize) {
        match op % 8 {
            0 => {
                // Lengths around the two smallest classes, and not classes.
                let len = match amount % 5 {
                    0 => MIN_REGION_LEN,
                    1 => 2 * MIN_REGION_LEN,
                    2 => MIN_REGION_LEN + 1,
                    3 => MIN_REGION_LEN / 2,
                    _ => amount % (3 * MIN_REGION_LEN),
                };
                let memory = Arc::new(HeapMemory::new(len));
                let (bytes, large) = self.given();
                let over = match self.large {
                    Some(regions) if len > regions.len => true,
                    Some(regions) if len == regions.len => large == regions.count,
                    _ => bytes + len > LIMIT,
                };
                let expected = if self.known.contains_key(&number) {
                    Err(AddError::Duplicate)
                } else if class_len(len) != Some(len) {
                    Err(AddError::NotAClass)
                } else if over {
                    Err(AddError::OverLimit)
                } else {
                    Ok(())
                };
                assert_eq!(self.pool.add(number, memory.clone()), expected);
                if expected.is_ok() {
                    assert!(self.table.insert(number, memory));
                    self.known.insert(
                        number,
                        Known {
                            len,
                            out: None,
                            held: false,
                        },
                    );
                }
            }
            1 => {
                let bytes: Vec<u8> = (0..amount % (2 * MIN_REGION_LEN + 2))
                    .map(|i| (i as u8) ^ op)
                    .collect();
                let fit = self.fit(bytes.len());
                match self.pool.put(&bytes) {
                    Some(placed) => {
                        let known = self
                            .known
                            .get_mut(&placed)
                            .expect("a region the pool was never given");
                        assert!(known.out.is_none(), "written while what was in it is out");
                        assert_eq!(Some(known.len), fit, "not the shortest that holds it");
                        known.out = Some(bytes);
                    }
                    None => assert_eq!(fit, None, "a free region holds it"),
                }
            }
            2 => {
                // Out, and not to a taker that has yet to send it.
                let was_out = self
                    .known
                    .get(&number)
                    .map(|known| known.out.is_some() && !known.held);
                let expected = match was_out {
                    None => Err(BadMessage::UnknownRegion { number }),
                    Some(false) => Err(BadMessage::RegionNotOut { number }),
                    Some(true) => Ok(()),
                };
                assert_eq!(self.pool.released(number), expected);
                if expected.is_ok() {
                    self.known.get_mut(&number).unwrap().out = None;
                }
            }
            3 => {
                let free = self
                    .known
                    .get(&number)
                    .is_some_and(|known| known.out.is_none());
                assert_eq!(self.pool.remove(number).is_some(), free);
                if free {
                    assert!(self.table.remove(number).is_some());
                    self.known.remove(&number);
                }
            }
            4 => {
                let len = u32::try_from(amount).unwrap_or(u32::MAX);
                let mut read = vec![0x77];
                let expected = match self.known.get(&number) {
                    None => Err(BadMessage::UnknownRegion { number }),
                    Some(known) if amount > known.len => {
                        Err(BadMessage::OutsideRegion { number, len })
                    }
                    Some(_) => Ok(()),
                };
                assert_eq!(self.table.read(number, len, &mut read), expected);
                match expected {
                    Ok(()) => assert_eq!(read.len(), 1 + amount),
                    Err(_) => assert_eq!(read, [0x77]),
                }
            }
            5 => {
                let fit = self.fit(amount);
                match self.pool.take(amount) {
                    Some(taken) => {
                        let known = self.known.get_mut(&taken).unwrap();
                        assert!(known.out.is_none());
                        assert_eq!(Some(known.len), fit);
                        // Whoever took it wrote nothing: what it holds is
                        // what the model has for it from now on.
                        let mut held = Vec::new();
                        self.table.read(taken, known.len as u32, &mut held).unwrap();
                        known.out = Some(held);
                        known.held = true;
                    }
                    None => assert_eq!(fit, None),
                }
            }
            6 => {
                let was_out = self
                    .known
                    .get(&number)
                    .is_some_and(|known| known.out.is_some());
                assert_eq!(self.pool.give_back(number), was_out);
                if was_out {
                    let known = self.known.get_mut(&number).unwrap();
                    known.out = None;
                    known.held = false;
                }
            }
            _ => {
                // Lent to a message by its taker, once: still out, and
                // the peer's to give back from now.
                let held = self.known.get(&number).is_some_and(|known| known.held);
                assert_eq!(self.pool.lend(number), held);
                if held {
                    self.known.get_mut(&number).unwrap().held = false;
                }
            }
        }
        self.check();
    }

    /// What is out is still what was put, and the pool counts what the
    /// model does.
    fn check(&mut self) {
        let pool = &self.pool;
        assert_eq!(pool.total(), self.total());
        let (bytes, large) = self.given();
        assert!(bytes <= LIMIT);
        assert!(large <= self.large.map_or(0, |large| large.count));
        let free: BTreeMap<u32, usize> = pool.free().collect();
        for (number, known) in &self.known {
            assert_eq!(
                free.get(number).copied(),
                known.out.is_none().then_some(known.len)
            );
            if let Some(bytes) = &known.out {
                let mut read = Vec::new();
                self.table
                    .read(*number, bytes.len() as u32, &mut read)
                    .unwrap();
                assert!(
                    read == *bytes,
                    "region {number} changed under what was out in it"
                );
            }
        }
        assert_eq!(
            free.len(),
            self.known
                .values()
                .filter(|known| known.out.is_none())
                .count()
        );
        self.table.take_read();
    }
}

/// What the model knows of a ring: its length, and the pipe it is, if
/// it is one's.
struct KnownRing {
    len: usize,
    pipe: Option<RingPipe>,
}

/// A pipe on a ring: which, how many bytes were written, and how many
/// its reader read.
struct RingPipe {
    id: u8,
    sent: u64,
    read: u64,
}

/// Byte `k` of pipe `id`.
fn piped(id: u8, k: u64) -> u8 {
    (k as u8).wrapping_mul(31) ^ (k >> 8) as u8 ^ id
}

const RING_LIMIT: usize = 8 * MIN_REGION_LEN;
const RING_SPARE: usize = 2 * MIN_REGION_LEN;

/// Rings and the table their reader has them in, and the model.
struct RingEnds {
    rings: Rings<Shared>,
    table: Table<Shared>,
    known: BTreeMap<u32, KnownRing>,
    pipes: u8,
}

impl RingEnds {
    fn new() -> Self {
        Self {
            rings: Rings::new(RING_LIMIT, RING_SPARE),
            table: Table::new(),
            known: BTreeMap::new(),
            pipes: 0,
        }
    }

    fn free(&self) -> impl Iterator<Item = (u32, usize)> {
        self.known
            .iter()
            .filter(|(_, known)| known.pipe.is_none())
            .map(|(number, known)| (*number, known.len))
    }

    /// The `count` bytes from `from` of ring `number`, as its reader reads
    /// them.
    fn read(&self, number: u32, from: u64, count: u64) -> Vec<u8> {
        let memory = self.table.named(number, 0).unwrap();
        let runs = ring::runs(memory.len() as u64, from, count).unwrap();
        let mut out = vec![0; count as usize];
        let (head, tail) = out.split_at_mut(runs.first as usize);
        assert!(copy_out(memory.as_ref(), runs.at as usize, head));
        assert!(copy_out(memory.as_ref(), 0, tail));
        out
    }

    fn step(&mut self, op: u8, number: u32, amount: usize) {
        match op % 8 {
            0 => {
                let len = match amount % 4 {
                    0 => MIN_REGION_LEN,
                    1 => 2 * MIN_REGION_LEN,
                    2 => 4 * MIN_REGION_LEN,
                    _ => amount % (3 * MIN_REGION_LEN),
                };
                let memory = Arc::new(HeapMemory::new(len));
                let total: usize = self.known.values().map(|known| known.len).sum();
                let expected = if self.known.contains_key(&number) {
                    Err(AddError::Duplicate)
                } else if class_len(len) != Some(len) {
                    Err(AddError::NotAClass)
                } else if total + len > RING_LIMIT {
                    Err(AddError::OverLimit)
                } else {
                    Ok(())
                };
                assert_eq!(self.rings.add(number, memory.clone()), expected);
                if expected.is_ok() {
                    assert!(self.table.insert(number, memory));
                    self.known.insert(number, KnownRing { len, pipe: None });
                }
            }
            1 => {
                let want = amount % (5 * MIN_REGION_LEN);
                let fit = self
                    .free()
                    .filter(|(_, len)| *len >= want)
                    .map(|(_, len)| len)
                    .min();
                match self.rings.take(want) {
                    Some((taken, len)) => {
                        let known = self.known.get_mut(&taken).unwrap();
                        assert!(known.pipe.is_none(), "a pipe's ring taken for another");
                        assert_eq!(Some(len), fit, "not the shortest that holds it");
                        assert_eq!(known.len, len);
                        self.pipes = self.pipes.wrapping_add(1);
                        known.pipe = Some(RingPipe {
                            id: self.pipes,
                            sent: 0,
                            read: 0,
                        });
                    }
                    None => assert_eq!(fit, None, "a free ring holds it"),
                }
            }
            2 => {
                // The writer writes as much as it likes, by the counts it
                // keeps: past what is free is nothing written.
                let count = amount as u64 % (2 * MIN_REGION_LEN as u64 + 2);
                let Some(known) = self.known.get_mut(&number) else {
                    assert!(!self.rings.write(number, 0, 0, &[1]));
                    return;
                };
                let Some(pipe) = &mut known.pipe else {
                    assert!(!self.rings.write(number, 0, 0, &[1]));
                    return;
                };
                let unread = pipe.sent - pipe.read;
                let bytes: Vec<u8> = (pipe.sent..pipe.sent + count)
                    .map(|k| piped(pipe.id, k))
                    .collect();
                let fits = unread + count <= known.len as u64;
                assert_eq!(self.rings.write(number, pipe.sent, unread, &bytes), fits);
                if fits {
                    pipe.sent += count;
                }
            }
            3 => {
                // The reader reads some of what is unread.
                let Some(KnownRing {
                    pipe: Some(pipe), ..
                }) = self.known.get(&number)
                else {
                    return;
                };
                let count = amount as u64 % (pipe.sent - pipe.read + 1);
                let read = self.read(number, pipe.read, count);
                let expected: Vec<u8> = (pipe.read..pipe.read + count)
                    .map(|k| piped(pipe.id, k))
                    .collect();
                assert!(
                    read == expected,
                    "ring {number} read other bytes than written"
                );
                if let Some(KnownRing {
                    pipe: Some(pipe), ..
                }) = self.known.get_mut(&number)
                {
                    pipe.read += count;
                }
            }
            4 => {
                let was_pipes = self
                    .known
                    .get(&number)
                    .is_some_and(|known| known.pipe.is_some());
                assert_eq!(self.rings.give_back(number), was_pipes);
                if was_pipes {
                    self.known.get_mut(&number).unwrap().pipe = None;
                }
            }
            6 => {
                // The peer names the ring a pull of it is to write: taken
                // if it is one of these and no pipe's.
                assert_eq!(self.rings.holds(number), self.known.contains_key(&number));
                let expected = self
                    .known
                    .get(&number)
                    .filter(|known| known.pipe.is_none())
                    .map(|known| known.len);
                assert_eq!(self.rings.take_number(number), expected);
                if expected.is_some() {
                    self.pipes = self.pipes.wrapping_add(1);
                    self.known.get_mut(&number).unwrap().pipe = Some(RingPipe {
                        id: self.pipes,
                        sent: 0,
                        read: 0,
                    });
                }
            }
            7 => {
                // The peer withdraws a ring: gone if it is one of these
                // and no pipe's.
                let free = self
                    .known
                    .get(&number)
                    .is_some_and(|known| known.pipe.is_none());
                let gone = self.rings.remove(number);
                assert_eq!(gone.is_some(), free);
                if let Some(memory) = gone {
                    let known = self.known.remove(&number).unwrap();
                    assert_eq!(memory.len(), known.len);
                    assert!(self.rings.memory(number).is_none());
                    assert!(self.table.remove(number).is_some());
                }
            }
            _ => {
                let free_before: usize = self.free().map(|(_, len)| len).sum();
                let gone = self.rings.trim();
                let mut left = free_before;
                for (gone_number, memory) in &gone {
                    let known = self
                        .known
                        .remove(gone_number)
                        .expect("a ring never added left");
                    assert!(known.pipe.is_none(), "a pipe's ring left");
                    assert_eq!(memory.len(), known.len);
                    assert!(
                        left > RING_SPARE,
                        "left when the free ones were within the spare"
                    );
                    // The longest first.
                    assert!(self.free().all(|(_, len)| len <= known.len));
                    left -= known.len;
                    assert!(self.table.remove(*gone_number).is_some());
                }
                assert!(left <= RING_SPARE, "{left} bytes of free rings kept");
            }
        }
        self.check();
    }

    /// What every pipe's reader has yet to read is what was written, and
    /// the rings count what the model does.
    fn check(&self) {
        let total: usize = self.known.values().map(|known| known.len).sum();
        assert_eq!(self.rings.total(), total);
        assert!(total <= RING_LIMIT);
        for (number, known) in &self.known {
            if let Some(pipe) = &known.pipe {
                let unread = self.read(*number, pipe.read, pipe.sent - pipe.read);
                let expected: Vec<u8> = (pipe.read..pipe.sent).map(|k| piped(pipe.id, k)).collect();
                assert!(
                    unread == expected,
                    "ring {number} written over what is unread"
                );
            }
        }
    }
}

/// A message with bytes at several depths, as a peer's payload is read.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Message {
    id: u32,
    body: Bytes,
    parts: Vec<Part>,
    extra: Option<Box<Message>>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Part {
    None,
    Bytes(Bytes),
    Named { name: String, bytes: Bytes },
    More(Vec<Part>),
}

/// The input as a payload: whatever it names, reading it stays inside
/// the regions; and what it reads as writes and reads back the same.
fn as_payload(data: &[u8]) {
    let mut table = Table::<Shared>::new();
    for (number, len) in [(0, MIN_REGION_LEN), (1, 2 * MIN_REGION_LEN)] {
        table.insert(number, Arc::new(HeapMemory::new(len)));
    }
    let Ok(message) = codec::decode::<Message>(data, &mut table) else {
        return;
    };
    let mut pool = Pool::<Shared>::new(MAX_REGION_LEN);
    let mut peer = Table::new();
    for number in 0..4 {
        let memory = Arc::new(HeapMemory::new(2 * MIN_REGION_LEN));
        pool.add(number, memory.clone()).unwrap();
        peer.insert(number, memory);
    }
    let mut payload = Vec::new();
    codec::encode(&message, &mut pool, &mut payload).unwrap();
    assert_eq!(
        codec::decode::<Message>(&payload, &mut peer).as_ref(),
        Ok(&message)
    );
    payload.clear();
    codec::encode(&message, &mut NoRegions, &mut payload).unwrap();
    assert_eq!(
        codec::decode::<Message>(&payload, &mut NoRegions),
        Ok(message)
    );
}

/// One input: as a payload, as one of the core's messages, and as steps
/// (an operation, a region's number, an amount in three bytes).
pub fn run(data: &[u8]) {
    as_payload(data);
    if let Ok(control) = Control::decode(data) {
        let mut again = Vec::new();
        control.encode(&mut again);
        assert_eq!(again, data);
    }
    let mut ends = Ends::new(None);
    let mut with_large = Ends::new(Some(LARGE));
    let mut rings = RingEnds::new();
    for step in data.as_chunks::<5>().0.iter().take(64) {
        let amount = usize::from(step[2]) | usize::from(step[3]) << 8 | usize::from(step[4]) << 16;
        ends.step(step[0], u32::from(step[1] % 6), amount);
        with_large.step(step[0], u32::from(step[1] % 6), amount);
        rings.step(step[0], u32::from(step[1] % 6), amount);
    }
}

#[test]
fn seeds_run() {
    run(&[]);
    // Each operation, on regions there and not.
    let mut steps = Vec::new();
    for round in 0..40u8 {
        for op in 0..8u8 {
            let amount =
                (usize::from(round) * 7919 + usize::from(op) * 30011) % (3 * MIN_REGION_LEN);
            steps.extend([
                op,
                round.wrapping_add(op),
                amount as u8,
                (amount >> 8) as u8,
                (amount >> 16) as u8,
            ]);
            run(&steps);
        }
    }
    // Payloads: good, naming regions, cut, and with bytes changed.
    let message = Message {
        id: 7,
        body: Bytes::from(vec![5; MIN_REGION_LEN]),
        parts: vec![
            Part::None,
            Part::Bytes(Bytes::from_static(b"small")),
            Part::More(vec![Part::Named {
                name: "n".into(),
                bytes: Bytes::from(vec![6; MIN_REGION_LEN + 9]),
            }]),
        ],
        extra: Some(Box::new(Message {
            id: 8,
            body: Bytes::new(),
            parts: vec![],
            extra: None,
        })),
    };
    let mut pool = Pool::<Shared>::new(MAX_REGION_LEN);
    pool.add(0, Arc::new(HeapMemory::new(MIN_REGION_LEN)))
        .unwrap();
    pool.add(1, Arc::new(HeapMemory::new(2 * MIN_REGION_LEN)))
        .unwrap();
    let mut payload = Vec::new();
    codec::encode(&message, &mut pool, &mut payload).unwrap();
    assert!(payload.len() < 100);
    run(&payload);
    for at in 0..payload.len() {
        run(&payload[..at]);
        for flip in [0x01, 0x80, 0xff] {
            let mut broken = payload.clone();
            broken[at] ^= flip;
            run(&broken);
        }
    }
    let mut control = Vec::new();
    Control::Released(vec![1, 2, 3]).encode(&mut control);
    run(&control);
    control.clear();
    Control::Granted {
        number: 1,
        len: 1 << 16,
        writable: true,
    }
    .encode(&mut control);
    run(&control);
}

/// The fuzzer's finds, kept with their fixes.
#[test]
fn regressions_run() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/region");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "bin") {
            run(&std::fs::read(&path).unwrap());
        }
    }
}

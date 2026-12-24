//! A file that is downloaded as far as it is needed, by a server that is only
//! played here.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use base::budget::Budget;
use ipc::data_pipe::{self, Producer};
use media::{
    DataSource, Download, DownloadClient, DownloadEvent, FileInfo, Jumps, MAX_KEPT, Ranges,
    ReadError,
};

use crate::files::{Sound, open_sound};
use crate::{flac, mp3_frames};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

/// How much is downloaded before it is read, if nobody says how fast it plays,
/// and what a file is kept in parts of.
const AHEAD: u64 = 2 * MIB;
const BLOCK: u64 = 64 * KIB;

/// How much a request brings before it ends for another place that is read in
/// turns with its own, and how much is waited for.
const NEAR: u64 = 256 * KIB;

struct Client(Sender<DownloadEvent>);

impl DownloadClient for Client {
    fn event(&self, event: DownloadEvent) {
        self.0.send(event).unwrap();
    }
}

/// What the file has at `position`: not the same after any number of blocks.
fn byte(position: u64) -> u8 {
    (position ^ position >> 8 ^ position >> 16) as u8
}

fn bytes(from: u64, count: u64) -> Vec<u8> {
    (from..from + count).map(byte).collect()
}

/// A download, and what is told of it.
struct Page {
    download: Arc<Download>,
    events: Receiver<DownloadEvent>,
}

const LOCAL: bool = true;

fn read(download: &Download, position: u64, count: u64) -> Result<Vec<u8>, ReadError> {
    let mut buffer = vec![0; count as usize];
    let count = download.read(position, &mut buffer)?;
    buffer.truncate(count);
    Ok(buffer)
}

impl Page {
    fn new(len: Option<u64>, local: bool, budget: &Arc<Budget>) -> Self {
        let (told, events) = channel();
        let info = FileInfo { len, local };
        let download = Download::new(info, budget, Box::new(Client(told)));
        Self { download, events }
    }

    /// Of a file on a server that is `len` long, and whose first `come` bytes
    /// have come.
    fn of(len: impl Into<Option<u64>>, ranges: Ranges, come: u64) -> (Self, Producer) {
        let page = Self::new(len.into(), !LOCAL, &Arc::new(Budget::new(MAX_KEPT)));
        let mut server = page.respond(0, ranges);
        server.try_write(bytes(0, come).into()).unwrap();
        (page, server)
    }

    /// Responds with what is from `at` on: that is to be written.
    fn respond(&self, at: u64, ranges: Ranges) -> Producer {
        let (producer, consumer) = data_pipe::create(64 * MIB as usize);
        self.download.respond(consumer, at, ranges);
        producer
    }

    /// Where each part that is there starts and ends.
    fn parts(&self) -> Vec<(u64, u64)> {
        let parts = self.download.parts().into_iter();
        parts.map(|part| (part.start, part.end)).collect()
    }

    fn told(&self) -> Vec<DownloadEvent> {
        self.events.try_iter().collect()
    }

    /// Waits until it is told that another request is wanted, and says from
    /// where on.
    fn asked(&self) -> u64 {
        let soon = Duration::from_secs(20);
        while self.events.recv_timeout(soon).unwrap() != DownloadEvent::Wanted {}
        self.download.next_request().unwrap()
    }

    fn read(&self, position: u64, count: u64) -> Result<Vec<u8>, ReadError> {
        read(&self.download, position, count)
    }

    /// Reads what is from `from` on, which is all there.
    fn read_all(&self, from: u64, count: u64) {
        let mut at = from;
        while at < from + count {
            assert!(self.download.available(at) > at, "nothing at {at}");
            let read = self.read(at, from + count - at).unwrap();
            assert_eq!(read, bytes(at, read.len() as u64), "at {at}");
            at += read.len() as u64;
        }
    }

    /// What a read of four bytes at `position` finds, which waits, most likely,
    /// until `meanwhile` is done.
    fn waits_for<T>(
        &self,
        position: u64,
        meanwhile: impl FnOnce() -> T,
    ) -> (Result<Vec<u8>, ReadError>, T) {
        let download = &self.download;
        std::thread::scope(|scope| {
            let read = scope.spawn(move || read(download, position, 4));
            // It finds the same if it has yet to begin.
            std::thread::sleep(Duration::from_millis(5));
            let done = meanwhile();
            (read.join().unwrap(), done)
        })
    }

    /// Reads at `position`, which another request is wanted for; it comes from
    /// a server like that, as far as that. From where on it was asked for, and
    /// what brings the rest.
    fn jump(&self, position: u64, ranges: Ranges) -> (u64, Producer) {
        let (read, asked) = self.waits_for(position, || {
            let from = self.asked();
            let at = if ranges == Ranges::No { 0 } else { from };
            let mut server = self.respond(at, ranges);
            server
                .try_write(bytes(at, position + 4 - at).into())
                .unwrap();
            (from, server)
        });
        assert_eq!(read, Ok(bytes(position, 4)));
        asked
    }
}

fn block_of(position: u64) -> u64 {
    position - position % BLOCK
}

#[test]
fn it_is_read_as_it_comes() {
    let (page, mut server) = Page::of(None, Ranges::Unknown, 3);
    let download = &page.download;
    assert_eq!(download.byte_len(), None);
    assert!(download.take_progress() && !download.take_progress());
    assert_eq!(page.read(0, 2), Ok(bytes(0, 2)));
    // What was read is there yet.
    assert_eq!([0, 2, 3, 9].map(|at| download.available(at)), [3, 3, 3, 9]);
    assert_eq!(page.read(0, 9), Ok(bytes(0, 3)));
    let (more, ()) = page.waits_for(3, || server.try_write(bytes(3, 2).into()).unwrap());
    assert_eq!(more, Ok(bytes(3, 2)));
    assert!(download.take_progress());

    // Its end is known by both: there may be more in the pipe.
    server.try_write(bytes(5, 1).into()).unwrap();
    download.end(true);
    assert_eq!(page.read(5, 2), Ok(bytes(5, 1)));
    assert_eq!((download.byte_len(), page.told()), (None, vec![]));
    let (end, ()) = page.waits_for(6, || drop(server));
    assert_eq!(end, Ok(vec![]));
    assert_eq!(download.byte_len(), Some(6));
    assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
    assert_eq!(page.parts(), [(0, 6)]);
    page.read_all(0, 6);
}

/// However long whoever tells of the response's end takes.
#[test]
fn it_ends_where_its_head_says() {
    let (page, mut server) = Page::of(3, Ranges::Unknown, 3);
    assert_eq!(page.download.byte_len(), Some(3));
    assert_eq!(page.read(0, 9), Ok(bytes(0, 3)));
    assert_eq!(page.read(3, 9), Ok(vec![]));
    assert_eq!(page.read(30, 9), Ok(vec![]));
    assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
    // There is no more of it, whatever comes.
    server.try_write(vec![0; 9].into()).unwrap();
    assert_eq!(page.download.available(0), 3);
    page.read_all(0, 3);
    page.download.end(true);
    drop(server);
    assert_eq!(page.told(), []);
    assert_eq!(page.parts(), [(0, 3)]);
}

/// What a server sends past that is of no use, but has to be taken: it would
/// wait for ever to be rid of it.
#[test]
fn what_comes_after_the_end_is_left_out() {
    // With the last of it, too.
    let (page, _server) = Page::of(3, Ranges::Unknown, 12);
    assert_eq!(page.read(0, 9), Ok(bytes(0, 3)));
    assert_eq!(page.parts(), [(0, 3)]);

    let page = Page::new(Some(AHEAD), !LOCAL, &Arc::new(Budget::new(MAX_KEPT)));
    let (mut server, pipe) = data_pipe::create(AHEAD as usize);
    page.download.respond(pipe, 0, Ranges::Unknown);
    server.try_write(bytes(0, AHEAD).into()).unwrap();
    for _ in 0..3 {
        server.try_write(vec![0; AHEAD as usize].into()).unwrap();
    }
    assert_eq!(page.parts(), [(0, AHEAD)]);
}

#[test]
fn an_empty_file() {
    for len in [Some(0), None] {
        let (page, server) = Page::of(len, Ranges::Unknown, 0);
        assert_eq!(page.parts(), []);
        page.download.end(true);
        drop(server);
        assert_eq!(page.read(0, 4), Ok(vec![]));
        assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
    }
}

#[test]
fn no_more_is_downloaded_than_is_read_soon() {
    let (page, server) = Page::of(3 * AHEAD, Ranges::Yes, 3 * AHEAD);
    let download = &page.download;
    assert_eq!(download.available(0), AHEAD);
    assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
    page.read_all(0, 256 * KIB - 1);
    assert_eq!((download.available(0), page.told()), (AHEAD, vec![]));
    // It loads for as long as that takes.
    page.read_all(256 * KIB - 1, 1);
    assert_eq!(download.available(0), AHEAD + 256 * KIB);
    assert_eq!(page.told(), []);
    page.read_all(256 * KIB, AHEAD);
    page.read_all(AHEAD + 256 * KIB, AHEAD - 256 * KIB);
    assert_eq!(download.available(0), 3 * AHEAD);
    // All of it is there, and that is the last of it to be told.
    drop(server);
    download.end(true);
    assert_eq!(page.told(), []);
    page.read_all(2 * AHEAD, AHEAD);
    assert_eq!(page.told(), []);
    assert_eq!(page.read(3 * AHEAD, 1), Ok(vec![]));
}

#[test]
fn what_is_left_out_is_as_well_as_read() {
    let (page, _server) = Page::of(3 * AHEAD, Ranges::Yes, 3 * AHEAD);
    let on = AHEAD / 4;
    page.read_all(on, 4);
    assert_eq!(page.download.available(0), on + AHEAD + BLOCK);
}

#[test]
fn what_is_played_in_ten_seconds_is_downloaded() {
    let (page, _server) = Page::of(100 * MIB, Ranges::Yes, 60 * MIB);
    let ahead = |bytes_a_second| {
        page.download.set_byte_rate(bytes_a_second);
        page.download.available(0)
    };
    assert_eq!(ahead(AHEAD / 10), AHEAD);
    assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
    assert_eq!(ahead(MIB), 10 * MIB);
    // In whole parts.
    assert_eq!(ahead(2 * MIB + 1), 20 * MIB + BLOCK);
    assert_eq!(ahead(5 * MIB), 50 * MIB);
    assert_eq!(ahead(u64::MAX), 50 * MIB);
    // What is there stays there.
    assert_eq!(ahead(0), 50 * MIB);
    assert!(!page.told().contains(&DownloadEvent::Wanted));
    // One that was let go of is asked for again.
    let (page, server) = Page::of(100 * MIB, Ranges::Yes, AHEAD);
    assert!(page.download.let_go() && server.is_closed());
    page.told();
    page.download.set_byte_rate(MIB);
    let starts = DownloadEvent::Loading(true);
    assert_eq!(page.told(), [DownloadEvent::Wanted, starts]);
    assert_eq!(page.download.next_request(), Some(AHEAD));
}

/// Some files have all their pictures before all their sound, and both are read
/// in turns.
#[test]
fn a_file_that_is_read_in_two_places() {
    let wanted = |page: &Page| page.told().contains(&DownloadEvent::Wanted);
    let (page, first) = Page::of(100 * MIB, Ranges::Yes, MIB);
    page.read_all(0, MIB);
    let far = 60 * MIB;
    let (_, mut second) = page.jump(far, Ranges::Yes);
    assert!(first.is_closed());
    // What is left out between isn't another place.
    let (found, ()) = page.waits_for(far + 100, || {
        second.try_write(bytes(far + 4, NEAR - 5).into()).unwrap();
    });
    assert_eq!(found, Ok(bytes(far + 100, 4)));
    // Nothing is left of what was there first, but the request that was sent
    // just now goes on till it was worth it.
    let (read, mut third) = page.waits_for(MIB, || {
        assert!(!wanted(&page) && !second.is_closed());
        second.try_write(bytes(far + NEAR - 1, 1).into()).unwrap();
        assert_eq!(page.asked(), MIB);
        let mut third = page.respond(MIB, Ranges::Yes);
        third.try_write(bytes(MIB, 100).into()).unwrap();
        third
    });
    assert_eq!(read, Ok(bytes(MIB, 4)));
    assert!(second.is_closed());

    // Though there is little at the other, too, this one goes on till it has all
    // that it is to have.
    page.read_all(far, NEAR - 100);
    third
        .try_write(bytes(MIB + 100, AHEAD - 200).into())
        .unwrap();
    page.read_all(far + NEAR - 100, 99);
    assert!(!wanted(&page) && !third.is_closed());
    page.read_all(MIB, 4);
    third
        .try_write(bytes(MIB + AHEAD - 100, 104).into())
        .unwrap();
    assert!(!wanted(&page) && !third.is_closed());
    page.read_all(far + NEAR - 1, 1);
    assert_eq!(page.asked(), far + NEAR);
    assert!(third.is_closed());
    let mut fourth = page.respond(far + NEAR, Ranges::Yes);
    fourth
        .try_write(bytes(far + NEAR, 2 * AHEAD).into())
        .unwrap();

    // That is there, and nothing is wanted until half of it is read at one of
    // them.
    let here = MIB + 4;
    page.read_all(here, MIB - 1);
    page.read_all(far + NEAR, AHEAD);
    page.told();
    assert!(!fourth.is_closed());
    page.read_all(here + MIB - 1, 1);
    assert_eq!(page.asked(), MIB + AHEAD + 4);
    assert!(fourth.is_closed());
}

/// They are read on for longer than what is kept of them: nothing comes twice,
/// nor is there a request for each piece.
#[test]
fn two_places_that_are_read_in_turns_come_once() {
    let places = [0, 50 * MIB];
    let some = 20 * MIB;
    let (Page { download, events }, first) = Page::of(100 * MIB, Ranges::Yes, some);
    let there = Arc::downgrade(&download);
    let server = std::thread::spawn(move || {
        let (mut asked, mut connection) = (Vec::new(), first);
        // Until it is gone.
        for event in events {
            let Some(download) = there.upgrade() else {
                break;
            };
            if event == DownloadEvent::Wanted
                && let Some(from) = download.next_request()
            {
                asked.push(from);
                let (mut server, pipe) = data_pipe::create(some as usize);
                server.try_write(bytes(from, some).into()).unwrap();
                download.respond(pipe, from, Ranges::Yes);
                connection = server;
            }
        }
        drop(connection);
        asked
    });
    // As after it was sent somewhere.
    download.interrupt(true);
    download.interrupt(false);
    let mut read_to = places;
    while read_to[1] < places[1] + 15 * MIB {
        for at in &mut read_to {
            let found = read(&download, *at, 16 * KIB).unwrap();
            assert_eq!(found, bytes(*at, found.len() as u64));
            *at += found.len() as u64;
        }
    }
    drop(download);
    let asked = server.join().unwrap();
    let (one, other): (Vec<u64>, Vec<u64>) = asked.iter().partition(|from| **from < places[1]);
    for asked in [one, other] {
        let is_after = |one: &u64, next: &u64| one + AHEAD / 2 <= *next;
        assert!(asked.len() > 5 && asked.is_sorted_by(is_after), "{asked:?}");
    }
}

/// There is nothing more to come where it is: the request for what it was read
/// at before isn't kept.
#[test]
fn at_the_end_nothing_is_downloaded() {
    let len = 100 * MIB;
    let (page, _first) = Page::of(len, Ranges::Yes, 100);
    let (_, mut second) = page.jump(len - MIB, Ranges::Yes);
    let rest = bytes(len - MIB + 4, MIB - 4);
    second.try_write(rest.into()).unwrap();
    page.download.end(true);
    drop(second);
    let (_, third) = page.jump(10 * MIB, Ranges::Yes);
    page.told();
    assert!(!page.download.let_go());
    page.download.interrupt(true);
    page.download.interrupt(false);
    page.read_all(len - 100, 4);
    assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
    assert!(page.download.let_go() && third.is_closed());
    page.read_all(len - 96, 96);
    assert_eq!(page.told(), []);
}

/// One that is so short, or in this computer, is all waited for: whatever is
/// read first, one request brings it.
#[test]
fn a_short_file_takes_one_request() {
    for (len, local) in [(AHEAD, false), (5 * AHEAD, LOCAL), (25 * MIB, LOCAL)] {
        for ranges in [Ranges::Yes, Ranges::Unknown, Ranges::No] {
            let page = Page::new(Some(len), local, &Arc::new(Budget::new(MAX_KEPT)));
            let mut server = page.respond(0, ranges);
            assert_eq!(page.download.can_jump(), Jumps::Yes);
            let all = || server.try_write(bytes(0, len).into()).unwrap();
            let (last, ()) = page.waits_for(len - 4, all);
            assert_eq!(last, Ok(bytes(len - 4, 4)));
            assert!(!page.told().contains(&DownloadEvent::Wanted));
            page.read_all(0, len);
            assert!(!page.told().contains(&DownloadEvent::Wanted));
        }
    }
}

#[test]
fn what_is_far_on_in_a_long_file_is_asked_for() {
    for (len, local, says, jumps) in [
        (10 * AHEAD, false, Ranges::Yes, Jumps::Yes),
        (10 * AHEAD, false, Ranges::Unknown, Jumps::Perhaps),
        // One in this computer, too, if it isn't kept as a whole.
        (25 * MIB + 1, LOCAL, Ranges::Yes, Jumps::Yes),
    ] {
        let page = Page::new(Some(len), local, &Arc::new(Budget::new(MAX_KEPT)));
        let mut server = page.respond(0, says);
        server.try_write(bytes(0, 100).into()).unwrap();
        assert_eq!(page.download.can_jump(), jumps);
        // What isn't is waited for.
        let near = NEAR + 100;
        let (found, ()) = page.waits_for(near, || {
            server.try_write(bytes(100, near - 96).into()).unwrap();
        });
        assert_eq!((found, page.told()), (Ok(bytes(near, 4)), vec![]));

        // From where a part that is kept begins.
        let come = near + 4;
        let far = come + NEAR + BLOCK;
        let (from, mut second) = page.jump(far, Ranges::Yes);
        assert_eq!(from, block_of(far));
        assert!(server.is_closed() && !second.is_closed());
        assert_eq!(page.download.can_jump(), Jumps::Yes);
        assert_eq!(page.parts(), [(0, come), (from, far + 4)]);

        // Back there is what was there, and what comes after it isn't.
        let more = bytes(far + 4, from + NEAR - (far + 4));
        second.try_write(more.into()).unwrap();
        page.read_all(0, come);
        assert_eq!(page.asked(), come);
        assert!(second.is_closed());
        let mut third = page.respond(come, Ranges::Yes);
        // Up to where it is there again, and past that.
        third.try_write(bytes(come, AHEAD).into()).unwrap();
        assert_eq!(page.parts(), [(0, come + AHEAD)]);
        page.read_all(0, come + AHEAD);
        assert!(!page.told().contains(&DownloadEvent::Wanted));
    }
}

/// The server has no parts of it: whatever it is asked for, it sends all.
#[test]
fn a_file_of_which_there_are_no_parts() {
    let len = 30 * MIB;
    let (page, first) = Page::of(len, Ranges::Unknown, 100);
    // That shows now.
    let far = 9 * MIB + 7;
    let (from, mut second) = page.jump(far, Ranges::No);
    assert_eq!(from, block_of(far));
    assert!(first.is_closed());
    assert_eq!(page.download.can_jump(), Jumps::No);
    // From here on it is waited for, however far it is.
    let further = 20 * MIB + 7;
    let (found, ()) = page.waits_for(further, || {
        let more = bytes(far + 4, further - far);
        second.try_write(more.into()).unwrap();
    });
    assert_eq!(found, Ok(bytes(further, 4)));
    assert!(!page.told().contains(&DownloadEvent::Wanted));
    // And what isn't there any more, from the start on.
    assert!(page.parts()[0].0 > MIB);
    let (from, _third) = page.jump(MIB, Ranges::Unknown);
    assert_eq!(from, 0);
    assert!(second.is_closed());
    assert_eq!(page.download.can_jump(), Jumps::No, "that is known");
}

#[test]
fn a_request_that_is_let_go_of() {
    let len = 3 * AHEAD;
    let (page, mut server) = Page::of(len, Ranges::Yes, AHEAD - 1);
    // There isn't enough yet.
    assert!(!page.download.let_go() && !server.is_closed());
    server.try_write(bytes(AHEAD - 1, 1).into()).unwrap();
    assert!(page.download.let_go() && server.is_closed());
    assert!(!page.download.let_go(), "it was already");
    assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
    // As much as half of it is there yet.
    page.read_all(0, MIB - 1);
    assert_eq!(page.told(), []);
    page.read_all(MIB - 1, 1);
    let loading = DownloadEvent::Loading(true);
    assert_eq!(page.told(), [DownloadEvent::Wanted, loading]);
    assert_eq!(page.download.next_request(), Some(AHEAD));
    let mut server = page.respond(AHEAD, Ranges::Yes);
    server.try_write(bytes(AHEAD, len - AHEAD).into()).unwrap();
    page.read_all(0, len);
}

#[test]
fn a_request_that_has_to_be_kept() {
    let (yes, no, unknown) = (Ranges::Yes, Ranges::No, Ranges::Unknown);
    for (len, ranges, local) in [
        // There may be no other way to the rest.
        (Some(2 * AHEAD), unknown, false),
        (Some(2 * AHEAD), no, false),
        (None, yes, false),
        (Some(2 * AHEAD), yes, LOCAL),
        // It has brought it all.
        (Some(AHEAD), yes, false),
    ] {
        let page = Page::new(len, local, &Arc::new(Budget::new(MAX_KEPT)));
        let mut server = page.respond(0, ranges);
        server.try_write(bytes(0, AHEAD).into()).unwrap();
        assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
        assert!(!page.download.let_go(), "{len:?} {ranges:?} {local}");
        assert!(!server.is_closed());
    }
    // It is over; what the pipe has is the rest.
    let (page, server) = Page::of(2 * AHEAD, Ranges::Yes, 2 * AHEAD);
    page.download.end(true);
    assert!(!page.download.let_go());
    drop(server);
    page.read_all(0, AHEAD);
    page.read_all(AHEAD, AHEAD);
    assert_eq!(page.told(), [DownloadEvent::Loading(false)]);
}

/// Servers do that, if nothing was taken for a while.
#[test]
fn a_response_that_breaks_off_is_gone_on_with() {
    for (complete, ranges) in [
        (false, Ranges::Yes),
        (false, Ranges::Unknown),
        // It was asked for all that is left, and sent less.
        (true, Ranges::Yes),
    ] {
        let len = 5 * AHEAD;
        let (page, server) = Page::of(len, ranges, 1_000);
        page.download.end(complete);
        assert_eq!(page.told(), [], "there may be more in the pipe");
        drop(server);
        assert_eq!(page.told(), [DownloadEvent::Wanted]);
        assert_eq!(page.download.next_request(), Some(1_000));
        let mut server = page.respond(1_000, Ranges::Yes);
        server.try_write(bytes(1_000, 1).into()).unwrap();
        page.download.end(complete);
        drop(server);
        assert_eq!(page.asked(), 1_001);

        // Nothing comes any more.
        drop(page.respond(1_001, Ranges::Yes));
        page.download.end(complete);
        assert_eq!(page.told(), [], "whoever reads it is told");
        page.read_all(0, 1_001);
        assert_eq!(page.read(1_001, 4), Err(ReadError::Network));
        assert_eq!(page.download.next_request(), None);
        assert_eq!(page.parts(), [(0, 1_001)]);
    }
}

/// As long as it brings what the one before didn't.
#[test]
fn a_response_of_all_that_breaks_off() {
    let len = 5 * AHEAD;
    let (page, server) = Page::of(len, Ranges::No, 1_000);
    page.download.end(false);
    drop(server);
    assert_eq!(page.asked(), 0);
    let mut server = page.respond(0, Ranges::No);
    server.try_write(bytes(0, 1_001).into()).unwrap();
    page.download.end(false);
    drop(server);
    assert_eq!(page.asked(), 0);
    let mut server = page.respond(0, Ranges::No);
    server.try_write(bytes(0, 1_001).into()).unwrap();
    page.download.end(false);
    drop(server);
    page.read_all(0, 1_001);
    assert_eq!(page.read(1_001, 4), Err(ReadError::Network));
}

#[test]
fn a_request_that_is_not_answered() {
    let (page, server) = Page::of(5 * AHEAD, Ranges::Yes, 1_000);
    page.download.end(false);
    drop(server);
    assert_eq!(page.asked(), 1_000);
    let (read, ()) = page.waits_for(1_000, || page.download.end(false));
    assert_eq!(read, Err(ReadError::Network));
    page.read_all(0, 1_000);
}

/// How long it is isn't known, so there is no asking for the rest.
#[test]
fn a_file_without_a_length_that_breaks_off() {
    let (page, server) = Page::of(None, Ranges::Yes, 1_000);
    assert_eq!(page.download.can_jump(), Jumps::No);
    drop(server);
    // It may have been all of it.
    let (read, ()) = page.waits_for(1_000, || page.download.end(false));
    assert_eq!(read, Err(ReadError::Network));
    page.read_all(0, 1_000);
    assert_eq!(page.told(), []);
}

/// Once all of it is there, nobody has to be asked for a part of it.
#[test]
fn a_file_without_a_length_that_has_ended() {
    for (len, jumps) in [(3 * AHEAD, Jumps::Yes), (26 * MIB, Jumps::No)] {
        let (page, mut server) = Page::of(None, Ranges::No, 3);
        let mut at = 3;
        while at < len {
            let more = MIB.min(len - at);
            server.try_write(bytes(at, more).into()).unwrap();
            page.read_all(at, more);
            assert_eq!(page.download.can_jump(), Jumps::No);
            at += more;
        }
        drop(server);
        page.download.end(true);
        assert_eq!(page.download.byte_len(), Some(len));
        // The start of the longer one is gone.
        assert_eq!(page.download.can_jump(), jumps);
        assert_eq!(page.download.kept_from() == 0, jumps == Jumps::Yes);
    }
}

/// As one that goes on for ever: what is far on is waited for, and what is gone
/// can't be asked for.
#[test]
fn a_file_without_a_length() {
    let (page, mut server) = Page::of(None, Ranges::Yes, 3);
    let (far, ()) = page.waits_for(MIB, || {
        server.try_write(bytes(3, 2 * MIB).into()).unwrap();
    });
    assert_eq!(far, Ok(bytes(MIB, 4)));
    let mut at = 2 * MIB + 3;
    while at < 26 * MIB {
        server.try_write(bytes(at, MIB).into()).unwrap();
        page.read_all(at, MIB);
        at += MIB;
    }
    assert!(page.parts()[0].0 > 0);
    assert_eq!(page.read(0, 4), Err(ReadError::Network));
    assert!(!page.told().contains(&DownloadEvent::Wanted));
}

/// What was wanted may be of no use by the time that somebody could ask for it,
/// or something else may be wanted by the time that it comes.
#[test]
fn what_is_wanted_changes() {
    let (page, server) = Page::of(10 * AHEAD, Ranges::Yes, 2 * AHEAD);
    page.read_all(0, 256 * KIB);
    page.told();
    let gives_up = |position| {
        let (read, ()) = page.waits_for(position, || {
            while page.events.recv().unwrap() != DownloadEvent::Wanted {}
            page.download.interrupt(true);
        });
        assert_eq!(read, Err(ReadError::Interrupted));
        page.download.interrupt(false);
    };
    gives_up(8 * AHEAD);
    page.read_all(0, 10);
    assert_eq!(page.download.next_request(), None);
    assert_eq!(page.told().last(), Some(&DownloadEvent::Loading(false)));
    assert!(server.is_closed());

    gives_up(8 * AHEAD);
    assert_eq!(page.download.next_request(), Some(8 * AHEAD));
    assert_eq!(page.download.next_request(), None, "it is as good as sent");
    gives_up(6 * AHEAD);
    // What answers the one before is of no use.
    assert!(page.respond(8 * AHEAD, Ranges::Yes).is_closed());
    page.download.end(false);
    assert_eq!(page.download.next_request(), Some(6 * AHEAD));
    let mut server = page.respond(6 * AHEAD, Ranges::Yes);
    server.try_write(bytes(6 * AHEAD, 4).into()).unwrap();
    assert_eq!(page.read(6 * AHEAD, 4), Ok(bytes(6 * AHEAD, 4)));
}

#[test]
fn a_file_that_is_not_wanted_any_more() {
    let (page, server) = Page::of(6, Ranges::Yes, 3);
    let (read, ()) = page.waits_for(3, || page.download.abort());
    assert_eq!(read, Err(ReadError::Aborted));
    assert!(server.is_closed());
    // Nor what there is of it, which is known all the same.
    assert_eq!(page.read(0, 4), Err(ReadError::Aborted));
    assert_eq!(page.read(6, 4), Err(ReadError::Aborted));
    assert_eq!(page.parts(), [(0, 3)]);
    assert_eq!(page.told(), []);

    // Nor before anything came.
    let page = Page::new(Some(6), !LOCAL, &Arc::new(Budget::new(MAX_KEPT)));
    let (read, ()) = page.waits_for(0, || page.download.abort());
    assert_eq!(read, Err(ReadError::Aborted));
}

#[test]
fn a_read_that_is_interrupted_can_be_done_again() {
    let (page, mut server) = Page::of(6, Ranges::Yes, 3);
    let (read, ()) = page.waits_for(3, || page.download.interrupt(true));
    assert_eq!(read, Err(ReadError::Interrupted));
    // Though there is some.
    assert_eq!(page.read(0, 4), Err(ReadError::Interrupted));
    page.download.interrupt(false);
    page.read_all(0, 3);
    server.try_write(bytes(3, 3).into()).unwrap();
    page.read_all(3, 3);
}

// --- What is kept -----------------------------------------------------------

/// Reads all of a file that is `len` long, as it comes.
fn read_through(len: u64, says_len: bool, budget: &Arc<Budget>) -> Page {
    let page = Page::new(says_len.then_some(len), !LOCAL, budget);
    let mut server = page.respond(0, Ranges::Yes);
    let mut at = 0;
    while at < len {
        let count = (len - at).min(MIB);
        server.try_write(bytes(at, count).into()).unwrap();
        page.read_all(at, count);
        at += count;
    }
    drop(server);
    page.download.end(true);
    page
}

#[test]
fn a_file_of_some_length_is_kept_as_a_whole() {
    let whole = 25 * MIB;
    for says_len in [true, false] {
        let budget = Arc::new(Budget::new(MAX_KEPT));
        let page = read_through(whole, says_len, &budget);
        assert_eq!(page.parts(), [(0, whole)]);
        assert_eq!(page.download.kept_from(), 0);
        assert_eq!(budget.used(), whole);
        drop(page);
        assert_eq!(budget.used(), 0);

        // Of a longer one, what is around the place where it is read.
        let len = whole + 1;
        let page = read_through(len, says_len, &budget);
        let from = whole - 2 * AHEAD;
        assert_eq!(page.parts(), [(from, len)]);
        assert_eq!(page.download.kept_from(), from);
        assert_eq!(budget.used(), 0);
    }
}

/// In the middle of it: as much before that place as after it, and its block.
#[test]
fn what_is_kept_is_around_where_it_is_read() {
    let (page, _server) = Page::of(100 * MIB, Ranges::Yes, 30 * MIB);
    for part in 0..4 {
        page.read_all(part * AHEAD, AHEAD);
    }
    let first = (3 * AHEAD - BLOCK, 5 * AHEAD);
    assert_eq!(page.parts(), [first]);
    // And around the place where it was before.
    let far = 60 * MIB;
    let (_, mut second) = page.jump(far, Ranges::Yes);
    second.try_write(bytes(far + 4, 5 * AHEAD).into()).unwrap();
    for part in 0..3 {
        page.read_all(far + part * AHEAD, AHEAD);
    }
    let parts = page.parts();
    let [kept, (from, to)] = parts[..] else {
        panic!("{parts:?}");
    };
    assert_eq!(kept, first);
    assert!(from <= far + 2 * AHEAD && to >= far + 4 * AHEAD - NEAR);
    assert!(to - from <= 2 * AHEAD + BLOCK, "{from} to {to}");
    // But not around those before that, once there is as much at a third.
    let further = 80 * MIB;
    let (_, mut third) = page.jump(further, Ranges::Yes);
    let more = bytes(further + 4, 5 * AHEAD);
    third.try_write(more.into()).unwrap();
    for part in 0..3 {
        page.read_all(further + part * AHEAD, AHEAD);
    }
    let kept = page.parts()[0];
    assert!((from..=from + BLOCK).contains(&kept.0), "{kept:?}");
    assert_eq!(kept.1, to);
}

/// Of three places, those that it was read at last.
#[test]
fn where_it_is_read_again_is_kept() {
    let (page, _first) = Page::of(100 * MIB, Ranges::Yes, AHEAD);
    let (_, _second) = page.jump(60 * MIB, Ranges::Yes);
    let far = 80 * MIB;
    let (_, mut third) = page.jump(far, Ranges::Yes);
    // There is enough of it, so the request stays where it is.
    page.read_all(0, 4);
    third.try_write(bytes(far + 4, 5 * AHEAD).into()).unwrap();
    for part in 0..3 {
        page.read_all(far + part * AHEAD, AHEAD);
    }
    let parts = page.parts();
    assert_eq!((parts[0], parts.len()), ((0, AHEAD), 2), "{parts:?}");
}

/// Whatever a second of it has: what was downloaded isn't let go of before it is
/// read.
#[test]
fn a_long_file_comes_once() {
    for bytes_a_second in [0, 299_999, 300_001, 777_777] {
        let len = 26 * MIB;
        let page = Page::new(Some(len), !LOCAL, &Arc::new(Budget::new(MAX_KEPT)));
        page.download.set_byte_rate(bytes_a_second);
        let mut server = page.respond(0, Ranges::Yes);
        server.try_write(bytes(0, len).into()).unwrap();
        for at in (0..len).step_by(100_003) {
            page.read_all(at, 100_003.min(len - at));
        }
        assert!(!server.is_closed() && !page.told().contains(&DownloadEvent::Wanted));
    }
}

/// Others keep what they have; one that comes when there is no room has less.
#[test]
fn files_share_the_room_for_what_is_kept() {
    let budget = Arc::new(Budget::new(12 * MIB));
    let first = read_through(6 * MIB, true, &budget);
    let second = read_through(6 * MIB, true, &budget);
    let third = read_through(6 * MIB, true, &budget);
    assert_eq!(first.parts(), [(0, 6 * MIB)]);
    assert_eq!(second.parts(), [(0, 6 * MIB)]);
    assert_eq!(third.parts(), [(2 * MIB - BLOCK, 6 * MIB)]);
    drop(first);
    let fourth = read_through(6 * MIB, true, &budget);
    assert_eq!(fourth.parts(), [(0, 6 * MIB)]);
}

struct Random(mp3_frames::Random);

impl Random {
    fn new(seed: u64) -> Self {
        Self(mp3_frames::Random((seed + 1) * 0x9e37_79b9))
    }

    fn below(&mut self, most: u64) -> u64 {
        self.0.below(most as usize) as u64
    }
}

/// Whatever the server does, and wherever it is read: what is read is what the
/// file has there, and it never waits for what nobody sends.
#[test]
fn a_file_that_is_read_anywhere() {
    for seed in 0..60 {
        let mut random = Random::new(seed);
        let len = 1 + random.below([200_000, 6_000_000, 40_000_000][seed as usize % 3]);
        let ranges = [Ranges::Yes, Ranges::Unknown, Ranges::No][random.below(3) as usize];
        let has_parts = ranges != Ranges::No && random.below(4) > 0;
        let budget = Arc::new(Budget::new([MAX_KEPT, 10 * MIB][random.below(2) as usize]));
        let page = Page::new(Some(len), random.below(8) == 0, &budget);
        let download = &page.download;
        std::thread::scope(|scope| {
            let reads = scope.spawn(move || {
                let mut random = Random::new(seed + 1_000);
                for _ in 0..40 {
                    let mut at = random.below(len + 10);
                    let end = at + random.below(400_000);
                    while at < end {
                        let count = 1 + random.below(100_000);
                        let read = read(download, at, count).unwrap();
                        assert_eq!(read, bytes(at, read.len() as u64), "{seed}: at {at}");
                        assert_eq!(read.is_empty(), at >= len, "{seed}: at {at}");
                        if read.is_empty() {
                            break;
                        }
                        at += read.len() as u64;
                    }
                }
                download.abort();
            });
            let (mut from, mut first) = (Some(0), true);
            while !reads.is_finished() {
                let Some(asked) = from.take() else {
                    let waits = Duration::from_millis(1);
                    if page.events.recv_timeout(waits) == Ok(DownloadEvent::Wanted) {
                        from = page.download.next_request();
                    }
                    continue;
                };
                let (mut at, says) = match (asked, has_parts) {
                    (0, _) => (0, ranges),
                    (_, true) => (asked, Ranges::Yes),
                    (_, false) => (0, Ranges::No),
                };
                let (mut server, consumer) = data_pipe::create(512 * KIB as usize);
                page.download.respond(consumer, at, says);
                // It always gets a bit further than what was wanted, if it is
                // told what that is.
                let told = asked > 0 || first;
                first = false;
                let breaks_off = match random.below(3) {
                    0 if told => asked + 1 + random.below(3_000_000),
                    _ => len,
                };
                while at < len.min(breaks_off) && !server.is_closed() {
                    let count = (1 + random.below(200_000)).min(len - at);
                    match server.try_write(bytes(at, count).into()) {
                        Ok(()) => at += count,
                        Err(_) => std::thread::sleep(Duration::from_micros(50)),
                    }
                    if random.below(10) == 0 {
                        page.download.let_go();
                    }
                }
                if !server.is_closed() {
                    page.download.end(at == len || random.below(2) == 0);
                }
            }
            reads.join().unwrap();
        });
    }
}

/// It says that it has parts, and sends all from the start on all the same: a
/// moment isn't looked for in place after place then, for each of which all that
/// is before it would come again.
#[test]
fn a_moment_in_a_file_that_has_no_parts_after_all() {
    let count = 5_000_000;
    let file = flac::counting(count, count as u64, None);
    let page = Page::new(
        Some(file.len() as u64),
        !LOCAL,
        &Arc::new(Budget::new(MAX_KEPT)),
    );
    let mut server = page.respond(0, Ranges::Yes);
    server.try_write(file[..100_000].to_vec().into()).unwrap();
    let mut demuxer = open_sound(Arc::clone(&page.download) as _).unwrap();
    let packet = std::thread::scope(|scope| {
        let packet = scope.spawn(move || {
            demuxer.seek(4_000_000).unwrap();
            demuxer.next_sound().unwrap().unwrap()
        });
        assert!(page.asked() > MIB);
        // Not much more than is before it: what is after it isn't looked at.
        let come = file.len() / 100 * 82;
        let mut server = page.respond(0, Ranges::No);
        server.try_write(file[..come].to_vec().into()).unwrap();
        packet.join().unwrap()
    });
    assert!((3_900_000..=4_000_000).contains(&packet.start));
    assert!(!page.told().contains(&DownloadEvent::Wanted));
}

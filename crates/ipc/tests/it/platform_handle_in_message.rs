//! A handle to hand on in a message's value
//! (`ipc::platform_handle::PlatformHandle`): the codec attaches it as it
//! does a file, by a name of its own; the other end's value has a handle
//! of its own to the same thing. A host sends one to its child as it does
//! a file; a child sends one to its host only on a channel that lets it
//! (`Config::child_attaches_platform_handles`), and what else it attaches
//! there (a file to read, a channel's end, a region) closes the channel.
//!
//! A real child gives its host one on Linux; elsewhere it attaches none.

use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ipc::codec::{self, EncodeError, NoRegions, Place, Resolve};
use ipc::core::channel::{self, Gone, MAX_QUEUED_BYTES};
use ipc::core::control::{CONTROL_DESTINATION, Control};
use ipc::core::frame::BadMessage;
use ipc::core::region::HeapMemory;
use ipc::endpoint::{self, Config, Endpoint, Event, Handler, Link, Received, SendError};
use ipc::file::ReadOnlyFile;
use ipc::local::{self, Local};
use ipc::platform_handle::PlatformHandle;
use serde::{Deserialize, Serialize};

/// A file of its own with `bytes` in it, removed when the value goes.
struct Scratch {
    path: PathBuf,
    _dir: base::ScopedTempDir,
}

impl Scratch {
    fn new(bytes: &[u8]) -> Self {
        let dir = base::ScopedTempDir::new("ipc-platform-handle").unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, bytes).unwrap();
        Self { path, _dir: dir }
    }

    fn handle(&self) -> PlatformHandle {
        File::open(&self.path).unwrap().into()
    }
}

/// What the thing a handle stands for holds, read from its start through
/// a descriptor of its own: whose it is, where it can be told.
#[cfg(unix)]
fn bytes_of(handle: PlatformHandle) -> Vec<u8> {
    use std::io::{Read, Seek};
    let mut file = File::from(std::os::fd::OwnedFd::from(handle));
    let mut bytes = Vec::new();
    file.rewind().unwrap();
    file.read_to_end(&mut bytes).unwrap();
    bytes
}

/// An end that attaches handles: keeps each in the order it was given,
/// as the message's handles, by what it was attached as.
#[derive(Default)]
struct Attaching {
    handles: Vec<File>,
    files: usize,
    platform_handles: usize,
}

impl Place for Attaching {
    fn place(&mut self, _: &[u8]) -> Option<u32> {
        None
    }

    fn unplace(&mut self, _: u32) {}

    fn file(&mut self, file: File) -> Option<u32> {
        self.files += 1;
        self.handles.push(file);
        Some(self.handles.len() as u32 - 1)
    }

    fn platform_handle(&mut self, handle: File) -> Option<u32> {
        self.platform_handles += 1;
        self.handles.push(handle);
        Some(self.handles.len() as u32 - 1)
    }
}

/// The other end: the message's handles, each taken once, and only as
/// what `as_files` says.
struct Arrived {
    handles: Vec<Option<File>>,
    as_files: bool,
}

impl Arrived {
    fn take(&mut self, index: u32, as_file: bool) -> Result<File, BadMessage> {
        if as_file != self.as_files {
            return Err(BadMessage::Rejected);
        }
        self.handles
            .get_mut(index as usize)
            .and_then(Option::take)
            .ok_or(BadMessage::UnknownHandle { index })
    }
}

impl Resolve for Arrived {
    fn resolve(&mut self, number: u32, _: u32, _: &mut Vec<u8>) -> Result<(), BadMessage> {
        Err(BadMessage::UnknownRegion { number })
    }

    fn file(&mut self, index: u32) -> Result<File, BadMessage> {
        self.take(index, true)
    }

    fn platform_handle(&mut self, index: u32) -> Result<File, BadMessage> {
        self.take(index, false)
    }
}

#[derive(Serialize, Deserialize)]
struct Carrying {
    name: String,
    handle: PlatformHandle,
    maybe: Option<PlatformHandle>,
    list: Vec<PlatformHandle>,
    after: u32,
}

#[test]
fn a_platform_handle_goes_as_which_handle_it_is_and_the_value_keeps_its_own() {
    let scratch: Vec<Scratch> = [&b"handle"[..], b"maybe", b"first", b"second"]
        .iter()
        .map(|bytes| Scratch::new(bytes))
        .collect();
    let value = Carrying {
        name: "buffers".into(),
        handle: scratch[0].handle(),
        maybe: Some(scratch[1].handle()),
        list: vec![scratch[2].handle(), scratch[3].handle()],
        after: 7,
    };
    let mut attaching = Attaching::default();
    let mut payload = Vec::new();
    codec::encode(&value, &mut attaching, &mut payload).unwrap();
    // A handle each, attached as what it is; the payload holds indices.
    assert_eq!((attaching.platform_handles, attaching.files), (4, 0));
    assert!(payload.len() < 20, "{}", payload.len());
    #[cfg(unix)]
    {
        // The value keeps its own: what was attached is another handle.
        let Carrying { handle: kept, .. } = value;
        assert_eq!(bytes_of(kept), b"handle");
    }

    let mut arrived = Arrived {
        handles: attaching.handles.into_iter().map(Some).collect(),
        as_files: false,
    };
    let back: Carrying = codec::decode(&payload, &mut arrived).unwrap();
    assert_eq!((back.name.as_str(), back.after), ("buffers", 7));
    assert!(
        arrived.handles.iter().all(Option::is_none),
        "each handle taken by its value"
    );
    #[cfg(unix)]
    {
        assert_eq!(bytes_of(back.handle), b"handle");
        assert_eq!(bytes_of(back.maybe.unwrap()), b"maybe");
        let list: Vec<Vec<u8>> = back.list.into_iter().map(bytes_of).collect();
        assert_eq!(list, [b"first".to_vec(), b"second".to_vec()]);
    }
}

#[test]
fn a_file_isnt_read_as_a_platform_handle_nor_one_as_a_file() {
    let scratch = Scratch::new(b"which");
    // A platform handle where the reader takes only files, and a file
    // where it takes only platform handles: each is asked for by its own
    // kind, never the other's.
    let mut attaching = Attaching::default();
    let mut payload = Vec::new();
    codec::encode(&scratch.handle(), &mut attaching, &mut payload).unwrap();
    let mut arrived = Arrived {
        handles: attaching.handles.into_iter().map(Some).collect(),
        as_files: true,
    };
    assert_eq!(
        codec::decode::<PlatformHandle>(&payload, &mut arrived).err(),
        Some(BadMessage::Rejected)
    );

    let mut attaching = Attaching::default();
    let mut payload = Vec::new();
    let file = ReadOnlyFile::open(&scratch.path).unwrap();
    codec::encode(&file, &mut attaching, &mut payload).unwrap();
    assert_eq!((attaching.platform_handles, attaching.files), (0, 1));
    let mut arrived = Arrived {
        handles: attaching.handles.into_iter().map(Some).collect(),
        as_files: false,
    };
    assert_eq!(
        codec::decode::<ReadOnlyFile>(&payload, &mut arrived).err(),
        Some(BadMessage::Rejected)
    );
}

#[test]
fn only_the_codec_sends_a_platform_handle_and_only_from_an_end_that_attaches() {
    let scratch = Scratch::new(b"kept");
    let handle = scratch.handle();
    assert!(serde_json::to_string(&handle).is_err());
    // Read out of anything but a message, a handle is nobody's to give:
    // not even the one another serializer was just refused, to a reader
    // that hands the index straight to the value.
    assert!(serde_json::from_str::<PlatformHandle>("0").is_err());
    let index = serde::de::IntoDeserializer::<serde::de::value::Error>::into_deserializer(0u32);
    assert!(PlatformHandle::deserialize(index).is_err());
    let mut payload = vec![9];
    assert_eq!(
        codec::encode(&handle, &mut NoRegions, &mut payload),
        Err(EncodeError)
    );
    assert_eq!(payload, [9], "left as it was");
    // And none where there is none to give.
    assert_eq!(
        codec::decode::<PlatformHandle>(&[0], &mut NoRegions).err(),
        Some(BadMessage::UnknownHandle { index: 0 })
    );
    #[cfg(unix)]
    assert_eq!(bytes_of(handle), b"kept");
}

// Endpoints over the local platform, turned by hand.

fn config(host: bool, child_attaches_platform_handles: bool) -> Config {
    Config {
        destinations: 1,
        may_attach: host,
        peer_may_attach: !host,
        child_attaches_platform_handles,
        peer_may_open_pipes: false,
        region_limit: 1 << 20,
        ring_limit: 1 << 20,
        ring_spare: 1 << 20,
        pulled_ring_limit: 1 << 20,
        pulled_ring_spare: 1 << 20,
        peer_region_limit: 1 << 20,
        large_regions: None,
        queue_limit: MAX_QUEUED_BYTES,
    }
}

/// What a host is sent; the same shape without handles, for a peer that
/// isn't ours to write by hand.
#[derive(Serialize, Deserialize)]
enum ToHost {
    Handed(Vec<PlatformHandle>),
    Files(Vec<ReadOnlyFile>),
    Connect(ipc::channel_end::ChannelEnd<Local>),
}

#[derive(Serialize)]
enum ToHostShape {
    Handed(Vec<u32>),
    Files(Vec<u32>),
    Connect((u32, u32)),
}

/// Keeps what came in each message, as the bytes each handle stands for
/// (where they can be read) or as how many.
#[derive(Default)]
struct Keeping(Vec<Vec<Vec<u8>>>);

impl Handler<Local> for Keeping {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        let came = match message.decode()? {
            ToHost::Handed(handles) => handles.into_iter().map(read_or_count).collect(),
            ToHost::Files(files) => files.into_iter().map(|_| b"a file".to_vec()).collect(),
            ToHost::Connect(_) => vec![b"an end".to_vec()],
        };
        self.0.push(came);
        Ok(())
    }
}

#[cfg(unix)]
fn read_or_count(handle: PlatformHandle) -> Vec<u8> {
    bytes_of(handle)
}

#[cfg(not(unix))]
fn read_or_count(_: PlatformHandle) -> Vec<u8> {
    b"a handle".to_vec()
}

struct End {
    link: Link<Local>,
    endpoint: Endpoint<Local>,
    keeping: Keeping,
    gone: Option<Gone>,
    woken: Arc<AtomicBool>,
}

impl End {
    fn new(platform: Local, config: Config) -> Self {
        let (link, endpoint) = endpoint::endpoint(platform, config);
        let woken = Arc::new(AtomicBool::new(false));
        let flag = woken.clone();
        link.on_wake(Arc::new(move || flag.store(true, Ordering::SeqCst)));
        Self {
            link,
            endpoint,
            keeping: Keeping::default(),
            gone: None,
            woken,
        }
    }

    /// Turns until there is nothing to do.
    fn settle(&mut self) {
        loop {
            let mut bytes = Vec::new();
            let mut handles = Vec::new();
            let event = if self.woken.swap(false, Ordering::SeqCst) {
                Event::Woken
            } else if let Some(event) = self.link.platform().poll(&mut bytes, &mut handles) {
                event
            } else {
                return;
            };
            if self.gone.is_some() {
                return;
            }
            self.gone = self
                .endpoint
                .turn(event, &bytes, &mut handles, &mut self.keeping);
        }
    }
}

#[test]
fn a_child_that_may_gives_its_host_platform_handles_and_keeps_its_own() {
    let (host_end, child_end) = local::pair(None);
    let mut host = End::new(host_end, config(true, true));
    let mut child = End::new(child_end, config(false, true));
    let a = Scratch::new(b"one");
    let b = Scratch::new(b"two");
    let sent = ToHost::Handed(vec![a.handle(), b.handle()]);
    child.link.send(0, &sent).unwrap();
    host.settle();
    child.settle();
    assert_eq!(host.gone, None);
    assert_eq!(host.keeping.0.len(), 1);
    #[cfg(unix)]
    {
        assert_eq!(host.keeping.0[0], [b"one".to_vec(), b"two".to_vec()]);
        let ToHost::Handed(kept) = sent else {
            unreachable!()
        };
        let kept: Vec<Vec<u8>> = kept.into_iter().map(bytes_of).collect();
        assert_eq!(kept, [b"one".to_vec(), b"two".to_vec()]);
    }
    // And the host still gives its child what a host gives.
    host.link
        .send(0, &ToHost::Handed(vec![a.handle()]))
        .unwrap();
    child.settle();
    assert_eq!(child.gone, None);
    assert_eq!(child.keeping.0.len(), 1);
}

#[test]
fn a_host_gives_its_child_platform_handles_on_any_channel() {
    let (host_end, child_end) = local::pair(None);
    let host = End::new(host_end, config(true, false));
    let mut child = End::new(child_end, config(false, false));
    let scratch = Scratch::new(b"from the host");
    host.link
        .send(0, &ToHost::Handed(vec![scratch.handle()]))
        .unwrap();
    child.settle();
    assert_eq!(child.gone, None);
    #[cfg(unix)]
    assert_eq!(child.keeping.0, [vec![b"from the host".to_vec()]]);
}

#[test]
fn a_child_that_may_not_attaches_none() {
    let (host_end, child_end) = local::pair(None);
    let mut host = End::new(host_end, config(true, false));
    let child = End::new(child_end, config(false, false));
    let scratch = Scratch::new(b"mine");
    assert_eq!(
        child.link.send(0, &ToHost::Handed(vec![scratch.handle()])),
        Err(SendError::Refused)
    );
    // Nor a file, nor on a channel that lets it attach platform handles.
    let child = {
        let (host_end, child_end) = local::pair(None);
        drop(host_end);
        End::new(child_end, config(false, true))
    };
    let file = ReadOnlyFile::open(&scratch.path).unwrap();
    assert_eq!(
        child.link.send(0, &ToHost::Files(vec![file])),
        Err(SendError::Refused)
    );
    host.settle();
    assert_eq!(host.gone, None);
    assert!(host.keeping.0.is_empty());
}

#[test]
fn a_host_that_doesnt_take_them_closes_its_channel() {
    // The child's end says it may, the host's doesn't: the setting is
    // the host's word.
    let (host_end, child_end) = local::pair(None);
    let mut host = End::new(host_end, config(true, false));
    let child = End::new(child_end, config(false, true));
    let scratch = Scratch::new(b"mine");
    child
        .link
        .send(0, &ToHost::Handed(vec![scratch.handle()]))
        .unwrap();
    host.settle();
    assert_eq!(
        host.gone,
        Some(Gone::BadMessage(BadMessage::HandlesNotAllowed))
    );
    assert!(host.keeping.0.is_empty());
    // Nor does it read a value of one there, attached or not.
    let (child, mut host) = rogue(false);
    child
        .send(0, &shape(&ToHostShape::Handed(vec![0])), Vec::new())
        .unwrap();
    host.settle();
    assert_eq!(host.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
}

/// A child that isn't ours, which may attach whatever it likes, and the
/// host's end of its channel, which lets it attach platform handles when
/// `takes_platform_handles` says so.
fn rogue(takes_platform_handles: bool) -> (channel::Sender<Local>, End) {
    let (child_end, host_end) = local::pair(None);
    let (sender, _) = channel::channel(
        child_end,
        channel::Config {
            destinations: 1,
            may_attach: true,
            peer_may_attach: true,
            queue_limit: MAX_QUEUED_BYTES,
        },
    );
    (
        sender,
        End::new(host_end, config(true, takes_platform_handles)),
    )
}

fn shape(value: &ToHostShape) -> Vec<u8> {
    postcard::to_allocvec(value).unwrap()
}

#[test]
fn what_a_child_attaches_is_a_platform_handle_or_its_channel_is_over() {
    let scratch = Scratch::new(b"of the child");
    let file = || local::Handle::File(File::open(&scratch.path).unwrap());
    let region = || local::Handle::Region(Arc::new(HeapMemory::new(64 << 10)));

    // A platform handle it attached is one, whatever it is.
    let (child, mut host) = rogue(true);
    child
        .send(
            0,
            &shape(&ToHostShape::Handed(vec![0, 1])),
            vec![file(), region()],
        )
        .unwrap();
    host.settle();
    assert_eq!(
        host.gone,
        Some(Gone::BadMessage(BadMessage::Rejected)),
        "a region is no handle to hand on"
    );
    let (child, mut host) = rogue(true);
    child
        .send(0, &shape(&ToHostShape::Handed(vec![0])), vec![file()])
        .unwrap();
    host.settle();
    assert_eq!(host.gone, None);
    assert_eq!(host.keeping.0.len(), 1);

    // A file to read: the host would map what the child may write.
    let (child, mut host) = rogue(true);
    child
        .send(0, &shape(&ToHostShape::Files(vec![0])), vec![file()])
        .unwrap();
    host.settle();
    assert_eq!(host.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
    assert!(host.keeping.0.is_empty());

    // A channel's end: a peer only the host gives.
    let (child, mut host) = rogue(true);
    let (end, _other) = local::pair(None);
    child
        .send(
            0,
            &shape(&ToHostShape::Connect((0, 1))),
            vec![local::Handle::End(end)],
        )
        .unwrap();
    host.settle();
    assert_eq!(host.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
    assert!(host.keeping.0.is_empty());

    // A region given to the host, to write or to read: only the host
    // makes them.
    for writable in [true, false] {
        let (child, mut host) = rogue(true);
        let mut payload = Vec::new();
        Control::Granted {
            number: 0,
            len: 64 << 10,
            writable,
        }
        .encode(&mut payload);
        child
            .send(CONTROL_DESTINATION, &payload, vec![region()])
            .unwrap();
        host.settle();
        assert_eq!(host.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
        assert_eq!(host.link.regions(), (0, 0), "nothing of the child's kept");
    }
    let (child, mut host) = rogue(true);
    let mut payload = Vec::new();
    Control::RingGranted {
        number: 0,
        len: 64 << 10,
    }
    .encode(&mut payload);
    child
        .send(CONTROL_DESTINATION, &payload, vec![region()])
        .unwrap();
    host.settle();
    assert_eq!(host.gone, Some(Gone::BadMessage(BadMessage::Rejected)));
    assert_eq!(
        host.link.pulled_rings(),
        (0, 0),
        "nothing of the child's kept"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod process {
    //! A real child gives its host a handle to a file it made: on Linux
    //! the host has the file the child wrote; elsewhere the child
    //! attaches none.

    use std::sync::mpsc;
    use std::thread;

    use ipc::endpoint::{IoLoop, LoopHandle};
    use ipc::platform::{self, Channel};

    use super::*;
    use crate::process_channel::{self as pc, ROLE, SOON, command};

    fn config(host: bool) -> Config {
        Config {
            child_attaches_platform_handles: true,
            ..pc::config(host)
        }
    }

    #[derive(Serialize, Deserialize)]
    enum ToHostOrSaid {
        Handed(PlatformHandle),
        Refused,
    }

    /// The child's side: sends the host a handle to a file of its own
    /// making, or says it couldn't, and waits for the host to go.
    #[test]
    fn child() {
        if std::env::var(ROLE).as_deref() != Ok("hands_over") {
            return;
        }
        thread::spawn(|| {
            thread::sleep(SOON * 3);
            std::process::exit(9);
        });
        let Some(channel) = platform::inherited() else {
            std::process::exit(pc::SETUP);
        };
        let (link, endpoint) = endpoint::endpoint(channel, config(false));
        let (io, handle) = IoLoop::new().unwrap();
        let (over, was_over) = mpsc::channel();
        handle.serve(
            endpoint,
            Waits {
                over,
                io: handle.clone(),
            },
        );
        let scratch = Scratch::new(b"made by the child");
        let said = match link.send(0, &ToHostOrSaid::Handed(scratch.handle())) {
            Ok(()) => 0,
            Err(SendError::Refused) => {
                let _ = link.send(0, &ToHostOrSaid::Refused);
                0
            }
            Err(SendError::Gone(_)) => pc::OTHER,
        };
        io.run();
        let code = match was_over.recv().unwrap() {
            Gone::PeerClosed => said,
            _ => pc::OTHER,
        };
        std::process::exit(code);
    }

    struct Waits {
        over: mpsc::Sender<Gone>,
        io: LoopHandle<Channel>,
    }

    impl Handler<Channel> for Waits {
        fn message(&mut self, _: Received<'_, Channel>) -> Result<(), BadMessage> {
            Err(BadMessage::Rejected)
        }

        fn gone(&mut self, gone: Gone) {
            let _ = self.over.send(gone);
            self.io.stop();
        }
    }

    /// The host's side: what the handle that came stands for holds, or
    /// that the child said it couldn't attach one.
    struct Reads(mpsc::Sender<Result<Vec<u8>, BadMessage>>);

    impl Handler<Channel> for Reads {
        fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
            let came = match message.decode()? {
                ToHostOrSaid::Handed(handle) => Ok(read_or_count(handle)),
                ToHostOrSaid::Refused => Err(BadMessage::Rejected),
            };
            let _ = self.0.send(came);
            Ok(())
        }

        fn gone(&mut self, gone: Gone) {
            if let Gone::BadMessage(bad) = gone {
                let _ = self.0.send(Err(bad));
            }
        }
    }

    #[test]
    fn a_child_gives_its_host_a_platform_handle_where_the_kernel_moves_it() {
        let (mut child, channel) = platform::spawn(&mut command(
            "platform_handle_in_message::process::child",
            "hands_over",
        ))
        .unwrap();
        let (link, endpoint) = endpoint::endpoint(channel, config(true));
        let (io, handle) = IoLoop::new().unwrap();
        let (came, got) = mpsc::channel();
        handle.serve(endpoint, Reads(came));
        let stop = handle.clone();
        let io = thread::spawn(move || io.run());
        let got = got.recv_timeout(SOON).expect("what the child sent");
        if cfg!(target_os = "linux") {
            assert_eq!(got, Ok(b"made by the child".to_vec()));
        } else {
            // It couldn't attach one, and said so on a channel that goes
            // on.
            assert_eq!(got, Err(BadMessage::Rejected));
        }
        link.close();
        stop.stop();
        io.join().unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }
}

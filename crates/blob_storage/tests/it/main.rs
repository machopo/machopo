#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable,
    reason = "tests"
)]

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base::budget::Budget;
use blob_storage::{
    BlobExternalLease, BlobReadStream, BlobStorageConfig, BlobStorageContext, CapabilityError,
    ReadError, RendererId,
};
use bytes::Bytes;
use ipc::data_pipe::{Consumer, Read};
use protocol::BigBuffer;
use protocol::blob::{BlobError, BlobPartWire, WireBlobId};
use tokio::runtime::{Builder, Handle};
use tokio::sync::oneshot;

/// A renderer's share that never runs out, for the tests of the partition's.
fn budget() -> Arc<Budget> {
    Arc::new(Budget::new(u64::MAX))
}

struct TestRuntime {
    handle: Handle,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl TestRuntime {
    fn start() -> Self {
        let (handle_tx, handle_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let thread = thread::spawn(move || {
            let rt = Builder::new_current_thread().build().expect("runtime");
            handle_tx.send(rt.handle().clone()).expect("send handle");
            rt.block_on(async move {
                let _ = stop_rx.await;
            });
        });
        let handle = handle_rx.recv().expect("recv handle");
        Self {
            handle,
            stop: Some(stop_tx),
            thread: Some(thread),
        }
    }

    fn handle(&self) -> Handle {
        self.handle.clone()
    }

    fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().expect("join runtime thread");
        }
    }
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn create(name: &str, contents: &[u8]) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        #[expect(
            clippy::disallowed_methods,
            reason = "test temp-file counter allocates only a handful of paths"
        )]
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "machopo-blob-storage-test-{}-{seq}-{name}",
            std::process::id()
        ));
        let mut file = File::create(&dir).expect("create temp file");
        file.write_all(contents).expect("write temp file");
        file.sync_all().expect("sync temp file");
        Self { path: dir }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct DropSignal {
    dropped: AtomicBool,
    observed_entries: AtomicUsize,
    ctx: Option<BlobStorageContext>,
    mutex: Mutex<bool>,
    cvar: Condvar,
}

impl DropSignal {
    fn new(ctx: Option<BlobStorageContext>) -> (Arc<Self>, BlobExternalLease) {
        let signal = Arc::new(Self {
            dropped: AtomicBool::new(false),
            observed_entries: AtomicUsize::new(usize::MAX),
            ctx,
            mutex: Mutex::new(false),
            cvar: Condvar::new(),
        });
        struct Guard(Arc<DropSignal>);
        impl Drop for Guard {
            fn drop(&mut self) {
                if let Some(ctx) = &self.0.ctx {
                    // Re-entering `BlobStorageContext` verifies the lease is dropped
                    // strictly outside the registry mutex (no self-deadlock).
                    self.0
                        .observed_entries
                        .store(ctx.entry_count(), Ordering::SeqCst);
                }
                self.0.dropped.store(true, Ordering::SeqCst);
                let mut done = self.0.mutex.lock().unwrap();
                *done = true;
                self.0.cvar.notify_all();
            }
        }
        (Arc::clone(&signal), Arc::new(Guard(signal)))
    }

    fn is_dropped(&self) -> bool {
        self.dropped.load(Ordering::SeqCst)
    }

    fn wait_dropped(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut done = self.mutex.lock().unwrap();
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            done = self.cvar.wait_timeout(done, deadline - now).unwrap().0;
        }
        true
    }
}

fn wait_readable(consumer: &mut Consumer, timeout: Duration) -> bool {
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let wake_pair = Arc::clone(&pair);
    consumer.watch(move || {
        let mut ready = wake_pair.0.lock().unwrap();
        *ready = true;
        wake_pair.1.notify_one();
    });
    let deadline = Instant::now() + timeout;
    let mut ready = pair.0.lock().unwrap();
    while !*ready {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        ready = pair.1.wait_timeout(ready, deadline - now).unwrap().0;
    }
    true
}

fn drain_stream(mut stream: BlobReadStream) -> Result<Vec<u8>, Vec<u8>> {
    // Its pipe says how long it is: what its ring across processes is
    // sized by.
    assert_eq!(stream.consumer.expected_len(), Some(stream.expected_len));
    let mut out = Vec::new();
    loop {
        match stream.consumer.read(64) {
            Read::Data(chunk) => out.extend_from_slice(&chunk),
            Read::Empty => assert!(wait_readable(&mut stream.consumer, Duration::from_secs(2))),
            Read::Done => break,
        }
    }
    if u64::try_from(out.len()).ok() == Some(stream.expected_len) {
        Ok(out)
    } else {
        Err(out)
    }
}

fn read_exact_prefix(consumer: &mut Consumer, count: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        match consumer.read(count - out.len()) {
            Read::Data(chunk) => out.extend_from_slice(&chunk),
            Read::Empty => assert!(wait_readable(consumer, Duration::from_secs(2))),
            Read::Done => panic!("unexpected EOF after {} bytes", out.len()),
        }
    }
    out
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while !pred() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    true
}

#[test]
fn bytes_and_file_slice_registration_and_range_reads() {
    let rt = TestRuntime::start();
    let config = BlobStorageConfig {
        pipe_capacity_bytes: 8,
        read_chunk_bytes: 5,
        ..Default::default()
    };
    let ctx = BlobStorageContext::with_config(rt.handle(), config);

    let empty = ctx.register_bytes(Bytes::new()).expect("empty bytes");
    assert!(empty.is_empty());
    assert_eq!(
        drain_stream(ctx.read_range(&empty, 0, 0).expect("empty read")),
        Ok(Vec::new())
    );
    assert_eq!(
        ctx.read_range(&empty, 1, 0).unwrap_err(),
        BlobError::OutOfRange
    );

    let mem = ctx
        .register_bytes(Bytes::from_static(b"abcdefghijklmnopqrstuvwxyz"))
        .expect("register bytes");
    assert_eq!(ctx.total_memory_bytes(), 26);
    assert_eq!(
        drain_stream(ctx.read_range(&mem, 3, 12).expect("range read")),
        Ok(b"defghijklmno".to_vec())
    );
    assert_eq!(
        ctx.read_range(&mem, 20, 7).unwrap_err(),
        BlobError::OutOfRange
    );

    let temp = TempFile::create("slice", b"0123456789ABCDEF");
    let file_lease = ctx
        .register_file(temp.path.clone(), 4, 9, Some(16), None)
        .expect("register file");
    assert_eq!(ctx.total_memory_bytes(), 26);
    assert_eq!(
        drain_stream(ctx.read_range(&file_lease, 2, 6).expect("file range read")),
        Ok(b"6789AB".to_vec())
    );

    // Zero-length read on a non-broken file entry succeeds without touching disk.
    let missing_path = temp.path.with_extension("does-not-exist");
    let missing_file = ctx
        .register_file(missing_path, 0, 10, Some(10), None)
        .expect("register missing file");
    assert_eq!(
        drain_stream(ctx.read_range(&missing_file, 5, 0).expect("zero read")),
        Ok(Vec::new())
    );

    assert_eq!(
        ctx.register_file(temp.path.clone(), u64::MAX - 2, 5, None, None)
            .unwrap_err(),
        BlobError::SizeOverflow
    );

    drop(missing_file);
    drop(file_lease);
    drop(mem);
    drop(empty);
    assert_eq!(ctx.entry_count(), 0);
    assert_eq!(ctx.total_memory_bytes(), 0);
}

#[test]
fn composite_flattening_survives_parent_drop_and_drops_lease_outside_mutex() {
    let rt = TestRuntime::start();
    let config = BlobStorageConfig {
        pipe_capacity_bytes: 12,
        read_chunk_bytes: 4,
        ..Default::default()
    };
    let ctx = BlobStorageContext::with_config(rt.handle(), config);
    let r1 = RendererId(1);

    let mem_lease = ctx
        .register_bytes(Bytes::from_static(b"hello-world"))
        .expect("mem");
    let temp = TempFile::create("composite", b"[[FILE-DATA]]");
    let (drop_sig, ext_lease) = DropSignal::new(Some(ctx.clone()));
    let file_lease = ctx
        .register_file(temp.path.clone(), 2, 9, Some(13), Some(ext_lease))
        .expect("file");

    let host_mem = ctx.export_to_renderer(r1, &mem_lease).expect("export mem");
    let host_file = ctx
        .export_to_renderer(r1, &file_lease)
        .expect("export file");

    ctx.register_from_renderer(
        r1,
        &budget(),
        1,
        vec![
            BlobPartWire::Blob {
                id: host_mem,
                offset: 0,
                len: 6,
            },
            BlobPartWire::Blob {
                id: host_file,
                offset: 5,
                len: 4,
            },
            BlobPartWire::Data(BigBuffer::from(b"!".to_vec())),
        ],
    )
    .expect("register client 1");

    // Nested composition referencing `Client(1)` flattens cleanly.
    ctx.register_from_renderer(
        r1,
        &budget(),
        2,
        vec![
            BlobPartWire::Data(BigBuffer::from(b"<".to_vec())),
            BlobPartWire::Blob {
                id: WireBlobId::Client(1),
                offset: 3,
                len: 8,
            },
            BlobPartWire::Data(BigBuffer::from(b">".to_vec())),
        ],
    )
    .expect("register client 2");

    // Dropping every parent lease and handle keeps `Client(2)` and the external lease alive.
    drop(mem_lease);
    drop(file_lease);
    ctx.drop_renderer_blob(r1, host_mem).expect("drop host mem");
    ctx.drop_renderer_blob(r1, host_file)
        .expect("drop host file");
    ctx.drop_renderer_blob(r1, WireBlobId::Client(1))
        .expect("drop client 1");
    assert!(!drop_sig.is_dropped());

    let stream = ctx
        .read_range_for_renderer(r1, WireBlobId::Client(2), 0, 10)
        .expect("read client 2");
    assert_eq!(drain_stream(stream), Ok(b"<lo-DATA!>".to_vec()));

    // Wait until the finished stream task drops its `ActiveTaskGuard`.
    assert!(wait_until(Duration::from_secs(2), || {
        ctx.active_read_count() == 0
    }));
    assert!(!drop_sig.is_dropped());

    ctx.drop_renderer_blob(r1, WireBlobId::Client(2))
        .expect("drop client 2");
    assert!(drop_sig.is_dropped());
    assert_eq!(drop_sig.observed_entries.load(Ordering::SeqCst), 0);
    assert_eq!(ctx.entry_count(), 0);
    assert_eq!(ctx.total_memory_bytes(), 0);
}

#[test]
fn capability_isolation_namespaces_double_export_and_cross_context() {
    let rt = TestRuntime::start();
    let ctx = BlobStorageContext::new(rt.handle());
    let other_ctx = BlobStorageContext::new(rt.handle());
    // Populate `BlobId(1)` in `other_ctx` so cross-context lease checks cannot pass by missing ID.
    let _other_lease = other_ctx
        .register_bytes(Bytes::from_static(b"other-partition"))
        .expect("other partition blob");
    let r1 = RendererId(1);
    let r2 = RendererId(2);

    assert_eq!(
        ctx.acquire_from_renderer(r1, WireBlobId::Host(0))
            .unwrap_err(),
        CapabilityError::InvalidId
    );
    assert_eq!(
        ctx.acquire_from_renderer(r1, WireBlobId::Client(0))
            .unwrap_err(),
        CapabilityError::InvalidId
    );
    assert_eq!(
        ctx.register_from_renderer(r1, &budget(), 0, Vec::new())
            .unwrap_err(),
        CapabilityError::InvalidId
    );

    ctx.register_from_renderer(
        r1,
        &budget(),
        1,
        vec![BlobPartWire::Data(BigBuffer::from(b"secret"))],
    )
    .expect("register client 1");
    assert_eq!(
        ctx.register_from_renderer(r1, &budget(), 1, Vec::new())
            .unwrap_err(),
        CapabilityError::DuplicateClientId
    );

    let lease = ctx
        .acquire_from_renderer(r1, WireBlobId::Client(1))
        .expect("acquire client 1");
    let raw_id = lease.id().raw();

    // Renderer 1 cannot drop its `Client(1)` registration through `Host(raw_id)`.
    assert_eq!(
        ctx.drop_renderer_blob(r1, WireBlobId::Host(raw_id))
            .unwrap_err(),
        CapabilityError::UnknownBlob
    );
    assert_eq!(
        ctx.acquire_from_renderer(r1, WireBlobId::Host(raw_id))
            .unwrap_err(),
        CapabilityError::UnknownBlob
    );

    // Renderer 2 holds no grant for either namespace.
    assert_eq!(
        ctx.acquire_from_renderer(r2, WireBlobId::Client(1))
            .unwrap_err(),
        CapabilityError::UnknownBlob
    );
    assert_eq!(
        ctx.read_range_for_renderer(r2, WireBlobId::Client(1), 0, 1)
            .unwrap_err(),
        ReadError::Capability(CapabilityError::UnknownBlob)
    );
    assert_eq!(
        ctx.drop_renderer_blob(r2, WireBlobId::Client(1))
            .unwrap_err(),
        CapabilityError::UnknownBlob
    );
    assert_eq!(
        ctx.register_from_renderer(
            r2,
            &budget(),
            1,
            vec![BlobPartWire::Blob {
                id: WireBlobId::Client(1),
                offset: 0,
                len: 1,
            }],
        )
        .unwrap_err(),
        CapabilityError::UnknownBlob
    );

    // Double export to renderer 1 requires two matching `Host` drops, independent of `Client(1)`.
    let h1 = ctx.export_to_renderer(r1, &lease).expect("export 1");
    let h2 = ctx.export_to_renderer(r1, &lease).expect("export 2");
    assert_eq!(h1, h2);
    // Exporting to renderer 2 models cross-origin capability transfer.
    let r2_host = ctx.export_to_renderer(r2, &lease).expect("export r2");
    // Cross-context lease must be rejected.
    assert_eq!(
        other_ctx.export_to_renderer(r1, &lease).unwrap_err(),
        CapabilityError::UnknownBlob
    );
    assert_eq!(
        other_ctx.read_range(&lease, 0, 1).unwrap_err(),
        BlobError::NotReadable
    );
    drop(lease);

    ctx.drop_renderer_blob(r1, h1).expect("drop host 1");
    assert_eq!(
        drain_stream(
            ctx.read_range_for_renderer(r1, h2, 0, 6)
                .expect("still alive after first host drop")
        ),
        Ok(b"secret".to_vec())
    );
    ctx.drop_renderer_blob(r1, h2).expect("drop host 2");
    assert_eq!(
        ctx.drop_renderer_blob(r1, h2).unwrap_err(),
        CapabilityError::UnknownBlob
    );

    // `Client(1)` survived both `Host` drops; once dropped, the alias may be rebound cleanly.
    assert_eq!(
        drain_stream(
            ctx.read_range_for_renderer(r1, WireBlobId::Client(1), 0, 6)
                .expect("client 1 alive")
        ),
        Ok(b"secret".to_vec())
    );
    ctx.drop_renderer_blob(r1, WireBlobId::Client(1))
        .expect("drop client 1");
    assert_eq!(
        ctx.drop_renderer_blob(r1, WireBlobId::Client(1))
            .unwrap_err(),
        CapabilityError::UnknownBlob
    );
    ctx.register_from_renderer(
        r1,
        &budget(),
        1,
        vec![BlobPartWire::Data(BigBuffer::from(b"fresh"))],
    )
    .expect("rebind dropped client alias");
    assert_eq!(
        drain_stream(
            ctx.read_range_for_renderer(r2, r2_host, 0, 6)
                .expect("r2 still holds grant")
        ),
        Ok(b"secret".to_vec())
    );
    assert_eq!(
        drain_stream(
            ctx.read_range_for_renderer(r1, WireBlobId::Client(1), 0, 5)
                .expect("rebound client 1")
        ),
        Ok(b"fresh".to_vec())
    );
}

#[test]
fn limits_broken_propagation_and_conservative_memory_accounting() {
    let rt = TestRuntime::start();
    let config = BlobStorageConfig {
        partition_memory_budget_bytes: 20,
        max_inline_upload_bytes: 16,
        max_blob_items: 3,
        max_blob_byte_length: 25,
        ..Default::default()
    };
    let ctx = BlobStorageContext::with_config(rt.handle(), config);
    let r1 = RendererId(1);

    // Inline payload above cap is a protocol violation and must not bind the alias.
    assert_eq!(
        ctx.register_from_renderer(
            r1,
            &budget(),
            1,
            vec![BlobPartWire::Data(BigBuffer::from(vec![0; 17]))]
        )
        .unwrap_err(),
        CapabilityError::InlinePayloadTooLarge
    );
    assert_eq!(
        ctx.drop_renderer_blob(r1, WireBlobId::Client(1))
            .unwrap_err(),
        CapabilityError::UnknownBlob
    );

    // Exceeding `max_blob_items` creates a zero-byte `Broken(TooManyItems)` entry.
    ctx.register_from_renderer(
        r1,
        &budget(),
        1,
        vec![
            BlobPartWire::Data(BigBuffer::from(b"a")),
            BlobPartWire::Data(BigBuffer::from(b"b")),
            BlobPartWire::Data(BigBuffer::from(b"c")),
            BlobPartWire::Data(BigBuffer::from(b"d")),
        ],
    )
    .expect("broken too many items");
    assert_eq!(ctx.total_memory_bytes(), 0);
    assert_eq!(
        ctx.read_range_for_renderer(r1, WireBlobId::Client(1), 0, 0)
            .unwrap_err(),
        ReadError::Blob(BlobError::TooManyItems)
    );
    // Out-of-range slice against a broken blob is still rejected as a capability error.
    assert_eq!(
        ctx.register_from_renderer(
            r1,
            &budget(),
            2,
            vec![BlobPartWire::Blob {
                id: WireBlobId::Client(1),
                offset: 2,
                len: 3,
            }],
        )
        .unwrap_err(),
        CapabilityError::OutOfRange
    );
    // Valid slice propagates the broken error cleanly.
    ctx.register_from_renderer(
        r1,
        &budget(),
        2,
        vec![BlobPartWire::Blob {
            id: WireBlobId::Client(1),
            offset: 1,
            len: 2,
        }],
    )
    .expect("propagate broken");
    assert_eq!(
        ctx.read_range_for_renderer(r1, WireBlobId::Client(2), 0, 2)
            .unwrap_err(),
        ReadError::Blob(BlobError::TooManyItems)
    );

    // Slice-and-drop-parent keeps charging sliced memory so the budget cannot be bypassed.
    ctx.register_from_renderer(
        r1,
        &budget(),
        3,
        vec![BlobPartWire::Data(BigBuffer::from(vec![7; 10]))],
    )
    .expect("register 10 bytes");
    assert_eq!(ctx.total_memory_bytes(), 10);
    ctx.register_from_renderer(
        r1,
        &budget(),
        4,
        vec![BlobPartWire::Blob {
            id: WireBlobId::Client(3),
            offset: 0,
            len: 10,
        }],
    )
    .expect("slice 10 bytes");
    assert_eq!(ctx.total_memory_bytes(), 20);
    // Browser-internal registration returns `Err(OutOfMemory)` directly.
    assert_eq!(
        ctx.register_bytes(Bytes::from_static(b"x")).unwrap_err(),
        BlobError::OutOfMemory
    );
    // Renderer registration records `Broken(OutOfMemory)`.
    ctx.register_from_renderer(
        r1,
        &budget(),
        5,
        vec![BlobPartWire::Data(BigBuffer::from(b"x"))],
    )
    .expect("broken oom");
    assert_eq!(
        ctx.read_range_for_renderer(r1, WireBlobId::Client(5), 0, 1)
            .unwrap_err(),
        ReadError::Blob(BlobError::OutOfMemory)
    );
    ctx.drop_renderer_blob(r1, WireBlobId::Client(3))
        .expect("drop parent");
    assert_eq!(ctx.total_memory_bytes(), 10);

    // `SizeOverflow` is tested via a file slice so it does not trip the memory budget first.
    let temp = TempFile::create("size-overflow", &[0_u8; 20]);
    let file_lease = ctx
        .register_file(temp.path.clone(), 0, 20, Some(20), None)
        .expect("file does not consume memory budget");
    let host_file = ctx.export_to_renderer(r1, &file_lease).expect("export");
    ctx.register_from_renderer(
        r1,
        &budget(),
        6,
        vec![
            BlobPartWire::Blob {
                id: host_file,
                offset: 0,
                len: 20,
            },
            BlobPartWire::Blob {
                id: host_file,
                offset: 0,
                len: 6,
            },
        ],
    )
    .expect("broken size overflow");
    assert_eq!(
        ctx.read_range_for_renderer(r1, WireBlobId::Client(6), 0, 1)
            .unwrap_err(),
        ReadError::Blob(BlobError::SizeOverflow)
    );

    // Expanding a 2-item composite twice hits `max_blob_items = 3` inside `slice_items`.
    ctx.register_from_renderer(
        r1,
        &budget(),
        7,
        vec![
            BlobPartWire::Blob {
                id: host_file,
                offset: 0,
                len: 2,
            },
            BlobPartWire::Blob {
                id: host_file,
                offset: 2,
                len: 2,
            },
        ],
    )
    .expect("two-item file composite");
    ctx.register_from_renderer(
        r1,
        &budget(),
        8,
        vec![
            BlobPartWire::Blob {
                id: WireBlobId::Client(7),
                offset: 0,
                len: 4,
            },
            BlobPartWire::Blob {
                id: WireBlobId::Client(7),
                offset: 0,
                len: 4,
            },
        ],
    )
    .expect("broken composite expansion too many items");
    assert_eq!(
        ctx.read_range_for_renderer(r1, WireBlobId::Client(8), 0, 1)
            .unwrap_err(),
        ReadError::Blob(BlobError::TooManyItems)
    );

    drop(file_lease);
    ctx.forget_renderer(r1);
    assert_eq!(ctx.entry_count(), 0);
    assert_eq!(ctx.total_memory_bytes(), 0);
}

#[test]
fn file_errors_size_mismatch_and_mid_read_resize_end_short() {
    let rt = TestRuntime::start();
    let config = BlobStorageConfig {
        pipe_capacity_bytes: 4,
        read_chunk_bytes: 4,
        ..Default::default()
    };
    let ctx = BlobStorageContext::with_config(rt.handle(), config);

    let temp = TempFile::create("file-err", b"0123456789ab");
    let missing = ctx
        .register_file(temp.path.with_extension("missing"), 0, 4, Some(4), None)
        .expect("missing");
    assert_eq!(
        drain_stream(ctx.read_range(&missing, 0, 4).expect("start missing")),
        Err(Vec::new())
    );

    let wrong_size = ctx
        .register_file(temp.path.clone(), 0, 4, Some(99), None)
        .expect("wrong size");
    assert_eq!(
        drain_stream(ctx.read_range(&wrong_size, 0, 4).expect("start wrong size")),
        Err(Vec::new())
    );

    let past_eof = ctx
        .register_file(temp.path.clone(), 8, 8, None, None)
        .expect("past eof");
    assert_eq!(
        drain_stream(ctx.read_range(&past_eof, 0, 8).expect("start past eof")),
        Err(b"89ab".to_vec())
    );

    // Wait until chunk 1 fills the 4-byte pipe (proving `open` saw length 12), leaving the
    // task deterministically stalled on chunk 2 before chunk 3 is read, then grow the file so
    // the final-chunk `expected_file_size` re-check drops the stream short of 12 bytes.
    let resize_lease = ctx
        .register_file(temp.path.clone(), 0, 12, Some(12), None)
        .expect("resize file");
    let mut stream = ctx
        .read_range(&resize_lease, 0, 12)
        .expect("start resize stream");
    assert!(wait_readable(&mut stream.consumer, Duration::from_secs(2)));
    let mut file = OpenOptions::new()
        .append(true)
        .open(&temp.path)
        .expect("open append");
    file.write_all(b"EXTRA").expect("append bytes");
    file.sync_all().expect("sync append");
    drop(file);
    let prefix = read_exact_prefix(&mut stream.consumer, 4);
    assert_eq!(prefix, b"0123");
    let mut rest = Vec::new();
    loop {
        match stream.consumer.read(64) {
            Read::Data(chunk) => rest.extend_from_slice(&chunk),
            Read::Empty => assert!(wait_readable(&mut stream.consumer, Duration::from_secs(2))),
            Read::Done => break,
        }
    }
    assert!((prefix.len() + rest.len()) < 12);
}

#[test]
fn backpressure_has_no_hol_blocking_and_enforces_renderer_read_cap() {
    let rt = TestRuntime::start();
    let config = BlobStorageConfig {
        pipe_capacity_bytes: 8,
        read_chunk_bytes: 4,
        max_concurrent_reads_per_renderer: 2,
        ..Default::default()
    };
    let ctx = BlobStorageContext::with_config(rt.handle(), config);
    let r1 = RendererId(1);

    let lease_big = ctx
        .register_bytes(Bytes::from(vec![b'A'; 64]))
        .expect("big");
    let lease_small = ctx
        .register_bytes(Bytes::from(vec![b'B'; 32]))
        .expect("small");
    let host_big = ctx.export_to_renderer(r1, &lease_big).expect("export big");
    let host_small = ctx
        .export_to_renderer(r1, &lease_small)
        .expect("export small");

    let stalled_1 = ctx
        .read_range_for_renderer(r1, host_big, 0, 64)
        .expect("stalled 1");
    let stalled_2 = ctx
        .read_range_for_renderer(r1, host_big, 0, 64)
        .expect("stalled 2");
    assert_eq!(
        ctx.read_range_for_renderer(r1, host_small, 0, 32)
            .unwrap_err(),
        ReadError::Blob(BlobError::TooManyConcurrentReads)
    );

    // Browser-internal reads bypass the per-renderer limit and are not blocked by stalled pipes.
    assert_eq!(
        drain_stream(ctx.read_range(&lease_small, 0, 32).expect("internal read")),
        Ok(vec![b'B'; 32])
    );

    // Dropping a stalled consumer cancels its producer and frees a concurrency slot.
    drop(stalled_1);
    assert!(wait_until(Duration::from_secs(2), || {
        ctx.active_read_count() == 1
    }));
    assert_eq!(
        drain_stream(
            ctx.read_range_for_renderer(r1, host_small, 0, 32)
                .expect("read after cancel")
        ),
        Ok(vec![b'B'; 32])
    );
    drop(stalled_2);
    assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
}

#[test]
fn forget_renderer_releases_exclusive_entries_and_aborts_stalled_reads() {
    let rt = TestRuntime::start();
    let config = BlobStorageConfig {
        pipe_capacity_bytes: 4,
        read_chunk_bytes: 4,
        ..Default::default()
    };
    let ctx = BlobStorageContext::with_config(rt.handle(), config);
    let r1 = RendererId(1);
    let r2 = RendererId(2);

    let temp = TempFile::create("forget", &[b'Z'; 64]);
    let (drop_sig, ext_lease) = DropSignal::new(None);
    let exclusive = ctx
        .register_file(temp.path.clone(), 0, 64, Some(64), Some(ext_lease))
        .expect("exclusive file");
    let r1_exclusive = ctx.export_to_renderer(r1, &exclusive).expect("export r1");
    drop(exclusive);

    let shared = ctx
        .register_bytes(Bytes::from_static(b"shared"))
        .expect("shared");
    let _r1_shared = ctx.export_to_renderer(r1, &shared).expect("export r1");
    let r2_shared = ctx.export_to_renderer(r2, &shared).expect("export r2");
    drop(shared);

    ctx.register_from_renderer(
        r1,
        &budget(),
        9,
        vec![BlobPartWire::Data(BigBuffer::from(b"temp"))],
    )
    .expect("client 9");
    let mut stalled = ctx
        .read_range_for_renderer(r1, r1_exclusive, 0, 64)
        .expect("stalled r1 read");
    assert!(wait_readable(&mut stalled.consumer, Duration::from_secs(2)));
    // Wait briefly so the second chunk is parked inside `producer.write().await`
    // where clearing `cancelled` alone cannot wake the task without `abort()`.
    thread::sleep(Duration::from_millis(30));
    assert_eq!(ctx.total_memory_bytes(), 10);

    ctx.forget_renderer(r1);
    assert!(drop_sig.wait_dropped(Duration::from_secs(2)));
    assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
    drop(stalled);
    assert_eq!(ctx.active_read_count(), 0);
    assert_eq!(ctx.entry_count(), 1);
    assert_eq!(ctx.total_memory_bytes(), 6);
    assert_eq!(
        drain_stream(
            ctx.read_range_for_renderer(r2, r2_shared, 0, 6)
                .expect("r2 unaffected")
        ),
        Ok(b"shared".to_vec())
    );
}

#[test]
fn graceful_shutdown_close_and_dropped_runtime_never_panic() {
    let temp = TempFile::create("shutdown", &[b'S'; 64]);

    // (a) `close()` cancels a stalled file read, drops its external lease, and blocks new reads.
    {
        let rt = TestRuntime::start();
        let config = BlobStorageConfig {
            pipe_capacity_bytes: 4,
            read_chunk_bytes: 4,
            ..Default::default()
        };
        let ctx = BlobStorageContext::with_config(rt.handle(), config);
        let (drop_sig, ext_lease) = DropSignal::new(None);
        let lease = ctx
            .register_file(temp.path.clone(), 0, 64, Some(64), Some(ext_lease))
            .expect("register");
        let _stalled = ctx.read_range(&lease, 0, 64).expect("start stalled");
        drop(lease);

        ctx.close();
        assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
        assert_eq!(ctx.active_read_count(), 0);
        assert!(drop_sig.is_dropped());

        // Post-close renderer registration records a `Broken(ShuttingDown)` alias so teardown
        // `drop_renderer_blob` remains valid.
        let r1 = RendererId(1);
        ctx.register_from_renderer(
            r1,
            &budget(),
            1,
            vec![BlobPartWire::Data(BigBuffer::from(b"late"))],
        )
        .expect("late broken registration");
        assert_eq!(
            ctx.read_range_for_renderer(r1, WireBlobId::Client(1), 0, 4)
                .unwrap_err(),
            ReadError::Blob(BlobError::ShuttingDown)
        );
        ctx.drop_renderer_blob(r1, WireBlobId::Client(1))
            .expect("drop late alias");
        assert_eq!(ctx.entry_count(), 0);
    }

    // (b) Spawning a read after the external runtime has already shut down does not deadlock
    // or panic, and closes the consumer short of `expected_len`.
    {
        let rt = TestRuntime::start();
        let ctx = BlobStorageContext::new(rt.handle());
        let lease = ctx
            .register_bytes(Bytes::from_static(b"after-shutdown"))
            .expect("register");
        rt.shutdown();
        let stream = ctx.read_range(&lease, 0, 14).expect("returns stream");
        assert_eq!(drain_stream(stream), Err(Vec::new()));
        assert_eq!(ctx.active_read_count(), 0);
    }

    // (c) Dropping the external runtime while a file read is stalled releases the guard and lease.
    {
        let rt = TestRuntime::start();
        let config = BlobStorageConfig {
            pipe_capacity_bytes: 4,
            read_chunk_bytes: 4,
            ..Default::default()
        };
        let ctx = BlobStorageContext::with_config(rt.handle(), config);
        let (drop_sig, ext_lease) = DropSignal::new(None);
        let lease = ctx
            .register_file(temp.path.clone(), 0, 64, Some(64), Some(ext_lease))
            .expect("register");
        let _stalled = ctx.read_range(&lease, 0, 64).expect("start stalled");
        drop(lease);

        rt.shutdown();
        assert_eq!(ctx.active_read_count(), 0);
        assert_eq!(ctx.entry_count(), 0);
        assert!(drop_sig.is_dropped());
    }
}

struct SliceReader {
    data: Vec<u8>,
    fail_after: Option<usize>,
    eof_after: Option<usize>,
    overshoot: bool,
}

impl blob_storage::BlobChunkReader for SliceReader {
    fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize, BlobError> {
        let start = usize::try_from(offset).map_err(|_| BlobError::OutOfRange)?;
        if let Some(limit) = self.fail_after
            && start >= limit
        {
            return Err(BlobError::NotReadable);
        }
        if let Some(limit) = self.eof_after
            && start >= limit
        {
            return Ok(0);
        }
        if self.overshoot {
            return Ok(dst.len().saturating_add(1));
        }
        let Some(rest) = self.data.get(start..) else {
            return Ok(0);
        };
        let n = rest.len().min(dst.len());
        dst[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}

#[test]
fn reader_item_streams_slices_composites_errors_and_releases_lease_before_closed_by() {
    let rt = TestRuntime::start();
    let config = BlobStorageConfig {
        pipe_capacity_bytes: 8,
        read_chunk_bytes: 4,
        ..Default::default()
    };
    let ctx = BlobStorageContext::with_config(rt.handle(), config);

    let reader = Arc::new(SliceReader {
        data: b"0123456789abcdefghijklmno".to_vec(),
        fail_after: None,
        eof_after: None,
        overshoot: false,
    });

    // Overflowing offset + len is rejected with SizeOverflow.
    assert_eq!(
        ctx.register_reader(Arc::clone(&reader) as _, u64::MAX, 1, None)
            .unwrap_err(),
        BlobError::SizeOverflow
    );

    // Zero-length reader drops its external lease immediately outside the lock.
    let (zero_sig, zero_lease) = DropSignal::new(None);
    let empty = ctx
        .register_reader(Arc::clone(&reader) as _, 3, 0, Some(zero_lease))
        .expect("register zero-length reader");
    assert!(zero_sig.is_dropped());
    assert_eq!(empty.len(), 0);
    drop(empty);

    // Non-empty offset slice streams across multiple 4-byte chunks without charging memory budget.
    let (sig, ext_lease) = DropSignal::new(None);
    let lease = ctx
        .register_reader(Arc::clone(&reader) as _, 3, 18, Some(ext_lease))
        .expect("register reader slice");
    assert_eq!(ctx.total_memory_bytes(), 0);
    assert_eq!(
        drain_stream(ctx.read_range(&lease, 0, 18).expect("full read")),
        Ok(b"3456789abcdefghijk".to_vec())
    );
    assert_eq!(
        drain_stream(ctx.read_range(&lease, 5, 6).expect("sub-range read")),
        Ok(b"89abcd".to_vec())
    );

    // Composite registration flattens inline bytes with slices of the exported reader blob.
    let r1 = RendererId(1);
    let host_id = ctx.export_to_renderer(r1, &lease).expect("export");
    ctx.register_from_renderer(
        r1,
        &budget(),
        1,
        vec![
            BlobPartWire::Data(BigBuffer::from(b"[".to_vec())),
            BlobPartWire::Blob {
                id: host_id,
                offset: 1,
                len: 4,
            },
            BlobPartWire::Data(BigBuffer::from(b"-".to_vec())),
            BlobPartWire::Blob {
                id: host_id,
                offset: 14,
                len: 4,
            },
            BlobPartWire::Data(BigBuffer::from(b"]".to_vec())),
        ],
    )
    .expect("register composite");
    assert_eq!(ctx.total_memory_bytes(), 3);
    assert_eq!(
        drain_stream(
            ctx.read_range_for_renderer(r1, WireBlobId::Client(1), 0, 11)
                .expect("read composite")
        ),
        Ok(b"[4567-hijk]".to_vec())
    );
    assert!(!sig.is_dropped());
    ctx.forget_renderer(r1);
    drop(lease);
    assert!(sig.is_dropped());

    // Error, premature EOF (`Ok(0)`), and oversized return (`n > dst.len()`) abort short.
    for (name, bad_reader, expected_partial) in [
        (
            "error",
            SliceReader {
                data: b"abcdefghijkl".to_vec(),
                fail_after: Some(4),
                eof_after: None,
                overshoot: false,
            },
            b"abcd".as_slice(),
        ),
        (
            "eof",
            SliceReader {
                data: b"abcdefghijkl".to_vec(),
                fail_after: None,
                eof_after: Some(4),
                overshoot: false,
            },
            b"abcd".as_slice(),
        ),
        (
            "overshoot",
            SliceReader {
                data: b"abcdefghijkl".to_vec(),
                fail_after: None,
                eof_after: None,
                overshoot: true,
            },
            b"".as_slice(),
        ),
    ] {
        let bad = ctx
            .register_reader(Arc::new(bad_reader), 0, 12, None)
            .expect("register bad reader");
        assert_eq!(
            drain_stream(ctx.read_range(&bad, 0, 12).expect("start bad read")),
            Err(expected_partial.to_vec()),
            "case {name} must terminate short"
        );
    }

    // `close()` aborts a stalled reader stream and drops `ext_lease` strictly before `closed_by`.
    for _ in 0..10 {
        let shutdown_ctx = BlobStorageContext::with_config(
            rt.handle(),
            BlobStorageConfig {
                pipe_capacity_bytes: 4,
                read_chunk_bytes: 4,
                ..Default::default()
            },
        );
        let (close_sig, close_lease) = DropSignal::new(None);
        let big_reader = Arc::new(SliceReader {
            data: vec![b'R'; 64],
            fail_after: None,
            eof_after: None,
            overshoot: false,
        });
        let held = shutdown_ctx
            .register_reader(big_reader, 0, 64, Some(close_lease))
            .expect("register stalled reader");
        let _stalled = shutdown_ctx
            .read_range(&held, 0, 64)
            .expect("start stalled reader");
        drop(held);
        shutdown_ctx.close();
        assert!(shutdown_ctx.closed_by(Instant::now() + Duration::from_secs(2)));
        assert_eq!(shutdown_ctx.active_read_count(), 0);
        assert!(close_sig.is_dropped());
    }
}

/// The blobs a renderer makes are charged to its share until no one has
/// them, wherever they went: past its share one is broken though the
/// partition has room, and a blob made of another's is charged to the
/// renderer that made it.
#[test]
fn a_renderers_blobs_are_charged_to_it_until_no_one_has_them() {
    let rt = TestRuntime::start();
    let ctx = BlobStorageContext::new(rt.handle());
    let (r1, r2) = (RendererId(1), RendererId(2));
    let (share1, share2) = (Arc::new(Budget::new(10)), Arc::new(Budget::new(10)));
    let data = |bytes: &[u8]| BlobPartWire::Data(BigBuffer::from(bytes.to_vec()));

    ctx.register_from_renderer(r1, &share1, 1, vec![data(b"abcdef")])
        .expect("client 1");
    assert_eq!(share1.used(), 6);
    ctx.register_from_renderer(r1, &share1, 2, vec![data(b"ghijk")])
        .expect("client 2");
    assert_eq!(
        ctx.read_range_for_renderer(r1, WireBlobId::Client(2), 0, 1)
            .unwrap_err(),
        ReadError::Blob(BlobError::OutOfMemory)
    );
    assert_eq!((share1.used(), ctx.total_memory_bytes()), (6, 6));

    let lease = ctx
        .acquire_from_renderer(r1, WireBlobId::Client(1))
        .expect("r1's blob");
    let given = ctx.export_to_renderer(r2, &lease).expect("given to r2");
    drop(lease);
    assert_eq!((share1.used(), share2.used()), (6, 0));
    ctx.register_from_renderer(
        r2,
        &share2,
        1,
        vec![BlobPartWire::Blob {
            id: given,
            offset: 0,
            len: 4,
        }],
    )
    .expect("r2's slice of it");
    assert_eq!((share1.used(), share2.used()), (6, 4));

    ctx.forget_renderer(r1);
    assert_eq!(share1.used(), 6, "r2 has it");
    ctx.drop_renderer_blob(r2, given).expect("r2 lets go");
    assert_eq!(share1.used(), 0);
    ctx.forget_renderer(r2);
    assert_eq!((share2.used(), ctx.total_memory_bytes()), (0, 0));

    let lease = ctx
        .register_bytes_for(Bytes::from_static(b"0123456789"), &share1)
        .expect("fits r1's share");
    assert_eq!(
        ctx.register_bytes_for(Bytes::from_static(b"x"), &share1)
            .unwrap_err(),
        BlobError::OutOfMemory
    );
    assert_eq!((share1.used(), ctx.total_memory_bytes()), (10, 10));
    drop(lease);
    assert_eq!((share1.used(), ctx.total_memory_bytes()), (0, 0));
}

/// Room for a blob a renderer keeps, still to come, is charged to its
/// share and to the partition's before it comes, and nothing is reserved
/// past either; the blob it is filled with takes the charges over, and
/// room not filled (with fewer bytes or more, or let go of as they come)
/// is given back.
#[test]
fn room_for_a_blob_still_to_come_is_charged_before_it_comes() {
    let rt = TestRuntime::start();
    let ctx = BlobStorageContext::with_config(
        rt.handle(),
        BlobStorageConfig {
            partition_memory_budget_bytes: 16,
            ..BlobStorageConfig::default()
        },
    );
    let share = Arc::new(Budget::new(10));
    let charged = |share: &Budget| (share.used(), ctx.total_memory_bytes());
    assert_eq!(
        ctx.reserve_bytes_for(11, &share).unwrap_err(),
        BlobError::OutOfMemory
    );
    let another = budget();
    let held = ctx.reserve_bytes_for(10, &another).expect("room");
    assert_eq!(held.len(), 10);
    assert_eq!(
        ctx.reserve_bytes_for(7, &share).unwrap_err(),
        BlobError::OutOfMemory
    );
    assert_eq!(charged(&share), (0, 10));
    drop(held);
    assert_eq!(charged(&another), (0, 0));

    // Filled as the bytes come: the blob has the charges.
    let reservation = ctx.reserve_bytes_for(5, &share).expect("room");
    assert_eq!(charged(&share), (5, 5));
    let (mut producer, consumer) = ipc::data_pipe::create(8);
    producer.try_write(Bytes::from_static(b"he")).unwrap();
    let filling = rt.handle().spawn(reservation.fill_from(consumer));
    producer.try_write(Bytes::from_static(b"llo")).unwrap();
    drop(producer);
    let lease = rt.handle().block_on(filling).unwrap().expect("filled");
    assert_eq!(lease.len(), 5);
    assert_eq!(charged(&share), (5, 5));
    assert_eq!(
        drain_stream(ctx.read_range(&lease, 0, 5).unwrap()).unwrap(),
        b"hello"
    );
    drop(lease);
    assert_eq!(charged(&share), (0, 0));

    // Fewer bytes, or more, than were reserved: given back.
    for given in [&b"hell"[..], b"hello!"] {
        let reservation = ctx.reserve_bytes_for(5, &share).expect("room");
        let (mut producer, consumer) = ipc::data_pipe::create(8);
        producer.try_write(Bytes::copy_from_slice(given)).unwrap();
        drop(producer);
        assert_eq!(
            rt.handle()
                .block_on(reservation.fill_from(consumer))
                .unwrap_err(),
            BlobError::NotReadable,
            "{given:?}"
        );
        assert_eq!(charged(&share), (0, 0), "{given:?}");
    }

    // Let go of as the bytes come: given back, and the pipe let go.
    let reservation = ctx.reserve_bytes_for(5, &share).expect("room");
    let (mut producer, consumer) = ipc::data_pipe::create(8);
    producer.try_write(Bytes::from_static(b"he")).unwrap();
    let filling = rt.handle().spawn(reservation.fill_from(consumer));
    filling.abort();
    assert!(wait_until(Duration::from_secs(10), || {
        producer.is_closed() && charged(&share) == (0, 0)
    }));

    // None once it closes.
    ctx.close();
    assert_eq!(
        ctx.reserve_bytes_for(1, &share).unwrap_err(),
        BlobError::ShuttingDown
    );
    rt.shutdown();
}

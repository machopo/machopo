//! Single-threaded background service hosting [`IndexedDbEngine`] (mirrors
//! `StoragePartition`'s `dom_storage` thread lifecycle and `closed_by`
//! deadline shutdown).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Instant;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use protocol::blob::BlobError;
use protocol::indexed_db::{IdbString, IdbTransactionMode};
use site::StorageKey;

use crate::{
    ClientId, ConnectionId, DEFAULT_MAX_IDLE_DBS, DbInstanceId, IdbError, IdbEvent,
    IndexedDbEngine, Reply, RequestId, TransactionId, TxOp,
};

/// Callback receiving outbound IndexedDB replies and lifecycle events from the
/// background thread, addressed by [`ClientId`], with the [`Reply`] of the
/// request an event answers ([`crate::TargetedEvent::reply`]).
pub type OnEvent<R = u64> = Arc<dyn Fn(ClientId, IdbEvent, Option<R>) + Send + Sync>;

/// A request's [`Reply`] rides its command: a command the thread never runs
/// (sent after `close`, or still queued when the thread ends) drops it.
enum Command<R> {
    Databases {
        client: ClientId,
        request: R,
        storage_key: StorageKey,
    },
    Open {
        client: ClientId,
        request: R,
        storage_key: StorageKey,
        name: IdbString,
        version: Option<u64>,
    },
    DeleteDatabase {
        client: ClientId,
        request: R,
        storage_key: StorageKey,
        name: IdbString,
    },
    AckVersionChange {
        client: ClientId,
        connection_id: ConnectionId,
        request_id: RequestId,
    },
    CloseConnection {
        client: ClientId,
        connection_id: ConnectionId,
    },
    BeginTransaction {
        client: ClientId,
        connection_id: ConnectionId,
        transaction: R,
        mode: IdbTransactionMode,
        scope: Vec<i64>,
    },
    SubmitOp {
        client: ClientId,
        transaction_id: TransactionId,
        request: R,
        op: TxOp,
    },
    CommitTransaction {
        client: ClientId,
        transaction_id: TransactionId,
    },
    AbortTransaction {
        client: ClientId,
        transaction_id: TransactionId,
        error: IdbError,
    },
    ForgetClient {
        client: ClientId,
    },
    DeleteForStorageKey {
        storage_key: StorageKey,
        done: Box<dyn FnOnce() + Send>,
    },
    ReadBlobChunk {
        instance_id: DbInstanceId,
        blob_number: i64,
        expected_size: u64,
        offset: u64,
        max_len: usize,
        reply: Sender<Result<Vec<u8>, BlobError>>,
    },
    ReleaseBlob {
        instance_id: DbInstanceId,
        blob_number: i64,
    },
    Flush(Sender<()>),
    Close,
}

struct Shared<R> {
    to_thread: Sender<Command<R>>,
    closed: AtomicBool,
    // Disconnected when the worker thread returns after draining queued work.
    ended: Receiver<()>,
}

/// Cloneable handle to one profile's background IndexedDB thread (Chromium's
/// `content::IndexedDBContextImpl`).
pub struct IndexedDbContext<R = u64> {
    shared: Arc<Shared<R>>,
}

impl<R> Clone for IndexedDbContext<R> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<R: Reply + Send + 'static> IndexedDbContext<R> {
    /// Starts a background IndexedDB service storing files under `dir` (or in
    /// dedicated per-database in-memory SQLite instances when `dir` is `None`).
    #[must_use]
    pub fn new(dir: Option<PathBuf>, on_event: OnEvent<R>) -> Self {
        Self::with_max_idle_dbs(dir, DEFAULT_MAX_IDLE_DBS, on_event)
    }

    /// Like [`Self::new`], overriding the LRU cap on idle file-backed SQLite
    /// connections.
    #[must_use]
    pub fn with_max_idle_dbs(
        dir: Option<PathBuf>,
        max_idle_dbs: usize,
        on_event: OnEvent<R>,
    ) -> Self {
        let (to_thread, rx) = crossbeam_channel::unbounded();
        let (end_tx, ended) = crossbeam_channel::bounded::<()>(0);
        let spawn = thread::Builder::new()
            .name("indexed-db".to_owned())
            .spawn(move || {
                let _end_guard = end_tx;
                run_loop(IndexedDbEngine::new(dir, max_idle_dbs), rx, on_event);
            });
        if let Err(err) = spawn {
            tracing::error!(%err, "failed to spawn indexed-db thread");
        }
        Self {
            shared: Arc::new(Shared {
                to_thread,
                closed: AtomicBool::new(false),
                ended,
            }),
        }
    }

    pub fn databases(&self, client: ClientId, request: R, storage_key: StorageKey) {
        self.send(Command::Databases {
            client,
            request,
            storage_key,
        });
    }

    pub fn open_database(
        &self,
        client: ClientId,
        request: R,
        storage_key: StorageKey,
        name: IdbString,
        version: Option<u64>,
    ) {
        self.send(Command::Open {
            client,
            request,
            storage_key,
            name,
            version,
        });
    }

    pub fn delete_database(
        &self,
        client: ClientId,
        request: R,
        storage_key: StorageKey,
        name: IdbString,
    ) {
        self.send(Command::DeleteDatabase {
            client,
            request,
            storage_key,
            name,
        });
    }

    pub fn ack_version_change(
        &self,
        client: ClientId,
        connection_id: ConnectionId,
        request_id: RequestId,
    ) {
        self.send(Command::AckVersionChange {
            client,
            connection_id,
            request_id,
        });
    }

    pub fn close_connection(&self, client: ClientId, connection_id: ConnectionId) {
        self.send(Command::CloseConnection {
            client,
            connection_id,
        });
    }

    pub fn begin_transaction(
        &self,
        client: ClientId,
        connection_id: ConnectionId,
        transaction: R,
        mode: IdbTransactionMode,
        scope: Vec<i64>,
    ) {
        self.send(Command::BeginTransaction {
            client,
            connection_id,
            transaction,
            mode,
            scope,
        });
    }

    pub fn submit_op(&self, client: ClientId, transaction_id: TransactionId, request: R, op: TxOp) {
        self.send(Command::SubmitOp {
            client,
            transaction_id,
            request,
            op,
        });
    }

    pub fn commit_transaction(&self, client: ClientId, transaction_id: TransactionId) {
        self.send(Command::CommitTransaction {
            client,
            transaction_id,
        });
    }

    pub fn abort_transaction(
        &self,
        client: ClientId,
        transaction_id: TransactionId,
        error: IdbError,
    ) {
        self.send(Command::AbortTransaction {
            client,
            transaction_id,
            error,
        });
    }

    pub fn forget_client(&self, client: ClientId) {
        self.send(Command::ForgetClient { client });
    }

    /// Force-deletes every IndexedDB database, live/retired blob store, and
    /// disk artifact for `storage_key`, invoking `done` after all resulting
    /// abort/close events have been delivered to `on_event` (or immediately if
    /// the background thread is closed).
    pub fn delete_for_storage_key(&self, storage_key: StorageKey, done: Box<dyn FnOnce() + Send>) {
        if self.shared.closed.load(Ordering::Relaxed) {
            done();
            return;
        }
        if let Err(crossbeam_channel::SendError(Command::DeleteForStorageKey { done, .. })) = self
            .shared
            .to_thread
            .send(Command::DeleteForStorageKey { storage_key, done })
        {
            done();
        }
    }

    /// Reads up to `max_len` bytes starting at `offset` from an active blob
    /// lease on the background thread (intended to run from a blocking worker).
    pub fn read_blob_chunk(
        &self,
        instance_id: DbInstanceId,
        blob_number: i64,
        expected_size: u64,
        offset: u64,
        max_len: usize,
    ) -> Result<Vec<u8>, BlobError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(BlobError::ShuttingDown);
        }
        let (reply, rx) = crossbeam_channel::bounded(1);
        if self
            .shared
            .to_thread
            .send(Command::ReadBlobChunk {
                instance_id,
                blob_number,
                expected_size,
                offset,
                max_len,
                reply,
            })
            .is_err()
        {
            return Err(BlobError::ShuttingDown);
        }
        rx.recv().unwrap_or(Err(BlobError::ShuttingDown))
    }

    /// Releases one active reference for `(instance_id, blob_number)` on the
    /// background thread.
    pub fn release_blob(&self, instance_id: DbInstanceId, blob_number: i64) {
        self.send(Command::ReleaseBlob {
            instance_id,
            blob_number,
        });
    }

    /// Blocks until every previously queued command has finished running or the
    /// background thread exits.
    pub fn flush(&self) -> bool {
        let (tx, rx) = crossbeam_channel::bounded(0);
        if self.shared.to_thread.send(Command::Flush(tx)).is_err() {
            return false;
        }
        matches!(rx.recv(), Err(crossbeam_channel::RecvError))
    }

    /// Signals the background thread to stop once queued commands complete.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        let _ = self.shared.to_thread.send(Command::Close);
    }

    /// Returns `true` if the background thread has exited by `deadline`.
    #[must_use]
    pub fn closed_by(&self, deadline: Instant) -> bool {
        matches!(
            self.shared.ended.recv_deadline(deadline),
            Err(RecvTimeoutError::Disconnected)
        )
    }

    fn send(&self, command: Command<R>) {
        if self.shared.closed.load(Ordering::Relaxed) {
            return;
        }
        if self.shared.to_thread.send(command).is_err() {
            tracing::debug!("dropping IndexedDB command after background thread exit");
        }
    }
}

fn run_loop<R: Reply>(
    mut engine: IndexedDbEngine<R>,
    rx: Receiver<Command<R>>,
    on_event: OnEvent<R>,
) {
    let mut events = Vec::new();
    while let Ok(command) = rx.recv() {
        events.clear();
        match command {
            Command::Databases {
                client,
                request,
                storage_key,
            } => engine.databases(client, request, &storage_key, &mut events),
            Command::Open {
                client,
                request,
                storage_key,
                name,
                version,
            } => engine.open_database(client, request, &storage_key, name, version, &mut events),
            Command::DeleteDatabase {
                client,
                request,
                storage_key,
                name,
            } => engine.delete_database(client, request, &storage_key, name, &mut events),
            Command::AckVersionChange {
                client,
                connection_id,
                request_id,
            } => engine.ack_version_change(client, connection_id, request_id, &mut events),
            Command::CloseConnection {
                client,
                connection_id,
            } => engine.close_connection(client, connection_id, &mut events),
            Command::BeginTransaction {
                client,
                connection_id,
                transaction,
                mode,
                scope,
            } => engine.begin_transaction(
                client,
                connection_id,
                transaction,
                mode,
                scope,
                &mut events,
            ),
            Command::SubmitOp {
                client,
                transaction_id,
                request,
                op,
            } => engine.submit_op(client, transaction_id, request, op, &mut events),
            Command::CommitTransaction {
                client,
                transaction_id,
            } => engine.commit_transaction(client, transaction_id, &mut events),
            Command::AbortTransaction {
                client,
                transaction_id,
                error,
            } => engine.abort_transaction(client, transaction_id, error, &mut events),
            Command::ForgetClient { client } => engine.forget_client(client, &mut events),
            Command::DeleteForStorageKey { storage_key, done } => {
                engine.delete_for_storage_key(&storage_key, &mut events);
                for targeted in events.drain(..) {
                    on_event(targeted.client, targeted.event, targeted.reply);
                }
                done();
            }
            Command::ReadBlobChunk {
                instance_id,
                blob_number,
                expected_size,
                offset,
                max_len,
                reply,
            } => {
                let _ = reply.send(engine.read_blob_chunk(
                    instance_id,
                    blob_number,
                    expected_size,
                    offset,
                    max_len,
                ));
            }
            Command::ReleaseBlob {
                instance_id,
                blob_number,
            } => engine.release_blob(instance_id, blob_number),
            Command::Flush(done) => drop(done),
            Command::Close => {
                while let Ok(cmd) = rx.try_recv() {
                    if let Command::DeleteForStorageKey { done, .. } = cmd {
                        done();
                    }
                }
                break;
            }
        }
        for targeted in events.drain(..) {
            on_event(targeted.client, targeted.event, targeted.reply);
        }
    }
}

//! Process-wide renderer transport for browser-managed `Blob` capability
//! grants and per-thread pending `ReadBlob` reply routing.

use std::collections::HashMap;
use std::sync::Arc;

use base::AtomicSequenceNumber;
use dom::{
    BlobData, MAX_REMOTE_BLOB_BYTE_LENGTH, MAX_REMOTE_INLINE_UPLOAD_BYTES, RemoteBlob,
    RemoteBlobId, RemoteBlobPart, RemoteBlobTransport,
};
use ipc::data_pipe::Consumer;
use protocol::blob::{
    BlobClientEvent, BlobError, BlobHostRequest, BlobPartWire, MAX_BLOB_BYTE_LENGTH,
    MAX_INLINE_BLOB_UPLOAD_BYTES, WireBlobId,
};
use protocol::control_channel::BrowserSender;
use protocol::renderer::RendererHostMsg;
use protocol::{BigBuffer, WorkerToken};

const _: () = assert!(MAX_REMOTE_BLOB_BYTE_LENGTH == MAX_BLOB_BYTE_LENGTH);
const _: () = assert!(MAX_REMOTE_INLINE_UPLOAD_BYTES == MAX_INLINE_BLOB_UPLOAD_BYTES);

/// Converts a `dom`-layer remote blob handle identifier to its IPC wire form.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to DOM blob consumers together with RendererBlobTransport"
    )
)]
pub(crate) const fn to_wire_id(id: RemoteBlobId) -> WireBlobId {
    match id {
        RemoteBlobId::Host(raw) => WireBlobId::Host(raw),
        RemoteBlobId::Client(raw) => WireBlobId::Client(raw),
    }
}

/// Converts an IPC wire blob grant identifier into the `dom`-layer form.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to DOM blob consumers together with RendererBlobTransport"
    )
)]
pub(crate) const fn from_wire_id(id: WireBlobId) -> RemoteBlobId {
    match id {
        WireBlobId::Host(raw) => RemoteBlobId::Host(raw),
        WireBlobId::Client(raw) => RemoteBlobId::Client(raw),
    }
}

/// Shared outbound Blob registry transport backed by the renderer process's
/// sequence-ordered [`BrowserSender`].
///
/// Safe to share across the renderer main thread and dedicated worker threads:
/// `register_composite` submits `BlobHostRequest::Register` into `to_browser`
/// before returning the new `Client` alias, and `drop_blob` sends directly from
/// whichever thread drops the final [`RemoteBlob`] clone.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to DOM blob consumers once streaming readers attach"
    )
)]
pub(crate) struct RendererBlobTransport {
    to_browser: BrowserSender,
    next_client_id: AtomicSequenceNumber<u64>,
    next_read_id: AtomicSequenceNumber<u64>,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to DOM blob consumers once streaming readers attach"
    )
)]
impl RendererBlobTransport {
    /// Creates a per-renderer transport sending Blob registry IPC messages on
    /// `to_browser`.
    pub(crate) fn new(to_browser: BrowserSender) -> Self {
        Self {
            to_browser,
            next_client_id: AtomicSequenceNumber::<u64>::starting_at(1),
            next_read_id: AtomicSequenceNumber::<u64>::starting_at(1),
        }
    }

    /// Adopts one browser-exported capability grant into a [`BlobData`].
    pub(crate) fn adopt_host_blob(
        self: &Arc<Self>,
        id: WireBlobId,
        size: u64,
        type_: String,
    ) -> BlobData {
        let transport: Arc<dyn RemoteBlobTransport> = Arc::clone(self) as _;
        BlobData::from_remote(RemoteBlob::new(from_wire_id(id), transport), size, type_)
    }

    /// Sends a streaming range-read request and returns its unique request ID.
    pub(crate) fn request_read(
        &self,
        worker: Option<WorkerToken>,
        id: RemoteBlobId,
        offset: u64,
        len: u64,
    ) -> u64 {
        let request_id = self.next_read_id.get_next();
        let _ = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::Read {
                request_id,
                worker,
                id: to_wire_id(id),
                offset,
                len,
            }));
        request_id
    }
}

impl RemoteBlobTransport for RendererBlobTransport {
    fn register_composite(&self, parts: Vec<RemoteBlobPart>) -> RemoteBlobId {
        let client_id = self.next_client_id.get_next();
        let wire_parts = parts
            .into_iter()
            .map(|part| match part {
                RemoteBlobPart::Data(bytes) => BlobPartWire::Data(BigBuffer::from(bytes)),
                RemoteBlobPart::Blob { id, offset, len } => BlobPartWire::Blob {
                    id: to_wire_id(id),
                    offset,
                    len,
                },
            })
            .collect();
        let _ = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::Register {
                client_id,
                parts: wire_parts,
            }));
        RemoteBlobId::Client(client_id)
    }

    fn drop_blob(&self, id: RemoteBlobId) {
        let _ = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::Drop {
                id: to_wire_id(id),
            }));
    }
}

pub(crate) type BlobReadCallback = Box<dyn FnOnce(Result<u64, BlobError>, Option<Consumer>)>;

/// Per-thread table pairing in-flight [`BlobHostRequest::Read`] IDs with the
/// callback awaiting `BlobClientEvent::ReadStarted`.
#[derive(Default)]
pub(crate) struct PendingBlobReads {
    waiters: HashMap<u64, BlobReadCallback>,
}

impl PendingBlobReads {
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "read consumers register waiters when wired onto ipc::data_pipe"
        )
    )]
    pub(crate) fn insert(&mut self, request_id: u64, callback: BlobReadCallback) {
        self.waiters.insert(request_id, callback);
    }

    /// Delivers an inbound `BlobClientEvent` to its registered waiter, dropping
    /// unmatched replies (such as reads whose requestor already aborted).
    pub(crate) fn dispatch(&mut self, event: BlobClientEvent) {
        let BlobClientEvent::ReadStarted {
            request_id,
            result,
            pipe,
        } = event;
        if let Some(callback) = self.waiters.remove(&request_id) {
            callback(result, pipe);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use dom::BlobComposePart;
    use protocol::blob::WireBlobId;
    use protocol::renderer::RendererMsg;
    use protocol::{DedicatedWorkerToken, WorkerToken};

    use super::*;

    #[test]
    fn transport_registers_before_returning_and_drops_from_other_thread() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into()));
        let host = transport.adopt_host_blob(WireBlobId::Host(5), 12, "text/plain".into());
        let sub = host.slice(2, 8, String::new());
        let composed = BlobData::compose_default(
            &[BlobComposePart::Bytes(b"hi:"), BlobComposePart::Blob(&sub)],
            String::new(),
        );
        let composed_id = match composed.backing() {
            dom::BlobBacking::Remote { handle, .. } => handle.id(),
            other => panic!("expected remote backing, got {other:?}"),
        };
        let RemoteBlobId::Client(expected_client_id) = composed_id else {
            panic!("expected client alias");
        };

        // `Register` must already be queued before dropping on another thread.
        let req_id = transport.request_read(None, composed_id, 1, 4);
        std::thread::spawn(move || {
            drop(composed);
        })
        .join()
        .unwrap();
        drop(sub);
        drop(host);

        let msgs: Vec<BlobHostRequest> = rx
            .try_iter()
            .map(|routed| match routed.msg {
                RendererHostMsg::Blob(req) => req,
                other => panic!("expected blob request, got {other:?}"),
            })
            .collect();
        assert_eq!(msgs.len(), 4);
        assert_eq!(
            msgs[0],
            BlobHostRequest::Register {
                client_id: expected_client_id,
                parts: vec![
                    BlobPartWire::Data(BigBuffer::from(b"hi:".to_vec())),
                    BlobPartWire::Blob {
                        id: WireBlobId::Host(5),
                        offset: 2,
                        len: 6,
                    },
                ],
            }
        );
        assert_eq!(
            msgs[1],
            BlobHostRequest::Read {
                request_id: req_id,
                worker: None,
                id: WireBlobId::Client(expected_client_id),
                offset: 1,
                len: 4,
            }
        );
        assert_eq!(
            msgs[2],
            BlobHostRequest::Drop {
                id: WireBlobId::Client(expected_client_id),
            }
        );
        assert_eq!(
            msgs[3],
            BlobHostRequest::Drop {
                id: WireBlobId::Host(5),
            }
        );
    }

    #[test]
    fn pending_blob_reads_dispatches_and_ignores_unknown_id() {
        let mut pending = PendingBlobReads::default();
        let seen = Rc::new(RefCell::new(None));
        let seen_clone = Rc::clone(&seen);
        pending.insert(
            7,
            Box::new(move |res, pipe| {
                *seen_clone.borrow_mut() = Some((res, pipe.is_some()));
            }),
        );
        pending.dispatch(BlobClientEvent::ReadStarted {
            request_id: 99,
            result: Err(BlobError::NotReadable),
            pipe: None,
        });
        assert!(seen.borrow().is_none());

        let (producer, consumer) = ipc::data_pipe::create(16);
        drop(producer);
        pending.dispatch(BlobClientEvent::ReadStarted {
            request_id: 7,
            result: Ok(0),
            pipe: Some(consumer),
        });
        assert_eq!(*seen.borrow(), Some((Ok(0), true)));
    }

    #[test]
    fn renderer_msg_blob_targets_worker_directly_bypassing_main_thread() {
        let (sender, _compositor, receiver) = crate::channel();
        let worker_token = WorkerToken::Dedicated(DedicatedWorkerToken([42; 16]));
        let worker_tasks = Arc::new(crate::worker_thread::WorkerScheduler::default());
        receiver
            .scheduler
            .add_worker_route(worker_token, Arc::clone(&worker_tasks));

        sender
            .send(
                None,
                RendererMsg::Blob {
                    worker: Some(worker_token),
                    event: BlobClientEvent::ReadStarted {
                        request_id: 3,
                        result: Ok(10),
                        pipe: None,
                    },
                },
            )
            .unwrap();
        assert!(receiver.drain_browser_messages_for_testing().is_empty());
        let task = worker_tasks.try_next(|_| true);
        assert!(matches!(
            task,
            Some(crate::worker_thread::WorkerTask::Browser(msg))
                if matches!(
                    *msg,
                    RendererMsg::Blob {
                        worker: Some(w),
                        event: BlobClientEvent::ReadStarted {
                            request_id: 3,
                            result: Ok(10),
                            pipe: None,
                        },
                    } if w == worker_token
                )
        ));
    }
}

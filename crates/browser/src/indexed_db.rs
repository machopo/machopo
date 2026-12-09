//! Thin browser-side glue attaching [`indexed_db::IndexedDbContext`] to a
//! [`crate::StoragePartition`] and routing outbound [`IdbEvent`]s straight back
//! to each execution context's [`RendererSender`] without hopping through the
//! browser UI thread.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use ::indexed_db::{
    ClientId, ConnectionId, IdbError, IdbEvent, IndexedDbContext, RequestId, TransactionId,
};
use protocol::indexed_db::{IdbClientEvent, IdbHostRequest, IdbWireError, MAX_IPC_PAYLOAD_BYTES};
use protocol::renderer::RendererMsg;
use protocol::{SharedWorkerToken, WorkerToken};
use renderer::RendererSender;
use site::StorageKey;

use crate::Profile;

const DIRNAME: &str = "IndexedDB";
const MAX_SCOPE_STORES: usize = 100_000;
const MAX_ERROR_MESSAGE_BYTES: usize = 512;

#[derive(Clone)]
struct ClientRoute {
    renderer_id: u64,
    worker: Option<WorkerToken>,
    scope_id: u64,
    to_renderer: RendererSender,
}

struct RouterState {
    next_client_id: u64,
    clients: HashMap<ClientId, ClientRoute>,
    shared_workers: HashMap<(u64, SharedWorkerToken), ClientId>,
}

impl Default for RouterState {
    fn default() -> Self {
        Self {
            next_client_id: 1,
            clients: HashMap::new(),
            shared_workers: HashMap::new(),
        }
    }
}

/// Per-`StoragePartition` wrapper owning the background [`IndexedDbContext`]
/// thread and the `ClientId -> RendererSender` return table.
#[derive(Clone)]
pub struct IndexedDbHost {
    context: IndexedDbContext,
    router: Arc<RwLock<RouterState>>,
}

impl IndexedDbHost {
    /// Starts the profile's IndexedDB background thread (persisting under
    /// `<profile>/IndexedDB/` for disk profiles, or purely in memory).
    pub fn new(profile: &Profile) -> Self {
        let dir = profile.dir().map(|path| path.join(DIRNAME));
        let router: Arc<RwLock<RouterState>> = Arc::new(RwLock::new(RouterState::default()));
        let event_router = Arc::clone(&router);
        let context = IndexedDbContext::new(
            dir,
            Arc::new(move |client, event| {
                let Some(wire_event) = to_wire_event(event) else {
                    return;
                };
                let route = {
                    let guard = event_router.read().unwrap_or_else(|e| e.into_inner());
                    guard.clients.get(&client).cloned()
                };
                if let Some(route) = route {
                    let _ = route.to_renderer.send(
                        None,
                        RendererMsg::IndexedDb {
                            worker: route.worker,
                            scope_id: route.scope_id,
                            event: wire_event,
                        },
                    );
                }
            }),
        );
        Self { context, router }
    }

    /// Allocates a browser-side [`ClientId`] bound to one document scope or
    /// worker inside `renderer_id`.
    pub(crate) fn register_client(
        &self,
        renderer_id: u64,
        worker: Option<WorkerToken>,
        scope_id: u64,
        to_renderer: RendererSender,
    ) -> Option<ClientId> {
        let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
        let raw = guard.next_client_id;
        guard.next_client_id = raw.checked_add(1)?;
        let client = ClientId(raw);
        guard.clients.insert(
            client,
            ClientRoute {
                renderer_id,
                worker,
                scope_id,
                to_renderer,
            },
        );
        if let Some(WorkerToken::Shared(token)) = worker {
            guard.shared_workers.insert((renderer_id, token), client);
        }
        Some(client)
    }

    /// Forwards an already-authorized request for `client` using the trusted
    /// `storage_key` resolved on `IoThreadHost`.
    pub(crate) fn dispatch(
        &self,
        client: ClientId,
        storage_key: StorageKey,
        request: IdbHostRequest,
        reply_to: &(Option<WorkerToken>, u64, &RendererSender),
    ) {
        let max_name_units = MAX_IPC_PAYLOAD_BYTES / 2;
        match request {
            IdbHostRequest::Databases { request_id, .. } => {
                self.context
                    .databases(client, RequestId(request_id), storage_key);
            }
            IdbHostRequest::Open {
                request_id,
                name,
                version,
                ..
            } => {
                if name.len() > max_name_units {
                    send_event(
                        reply_to,
                        IdbClientEvent::OpenError {
                            request_id,
                            error: IdbWireError::PayloadTooLarge,
                        },
                    );
                    return;
                }
                self.context.open_database(
                    client,
                    RequestId(request_id),
                    storage_key,
                    name,
                    version,
                );
            }
            IdbHostRequest::DeleteDatabase {
                request_id, name, ..
            } => {
                if name.len() > max_name_units {
                    send_event(
                        reply_to,
                        IdbClientEvent::DeleteError {
                            request_id,
                            error: IdbWireError::PayloadTooLarge,
                        },
                    );
                    return;
                }
                self.context
                    .delete_database(client, RequestId(request_id), storage_key, name);
            }
            IdbHostRequest::AckVersionChange {
                connection_id,
                request_id,
                ..
            } => {
                self.context.ack_version_change(
                    client,
                    ConnectionId(connection_id),
                    RequestId(request_id),
                );
            }
            IdbHostRequest::CloseConnection { connection_id, .. } => {
                self.context
                    .close_connection(client, ConnectionId(connection_id));
            }
            IdbHostRequest::BeginTransaction {
                connection_id,
                transaction_id,
                mode,
                scope,
                ..
            } => {
                if scope.len() > MAX_SCOPE_STORES {
                    send_event(
                        reply_to,
                        IdbClientEvent::TransactionAbort {
                            transaction_id,
                            error: IdbWireError::PayloadTooLarge,
                        },
                    );
                    return;
                }
                self.context.begin_transaction(
                    client,
                    ConnectionId(connection_id),
                    TransactionId(transaction_id),
                    mode,
                    scope,
                );
            }
            IdbHostRequest::CommitTransaction { transaction_id, .. } => {
                self.context
                    .commit_transaction(client, TransactionId(transaction_id));
            }
            IdbHostRequest::AbortTransaction {
                transaction_id,
                error,
                ..
            } => {
                self.context.abort_transaction(
                    client,
                    TransactionId(transaction_id),
                    from_wire_error(error),
                );
            }
            IdbHostRequest::ForgetScope { .. } => {}
        }
    }

    /// Sends an immediate `Abort` reply for factory requests that raced ahead
    /// of loader or worker teardown.
    pub(crate) fn abort_stale_request(
        request: &IdbHostRequest,
        worker: Option<WorkerToken>,
        scope_id: u64,
        to_renderer: &RendererSender,
    ) {
        let event = match request {
            IdbHostRequest::Databases { request_id, .. } => IdbClientEvent::DatabasesResult {
                request_id: *request_id,
                result: Err(IdbWireError::Abort),
            },
            IdbHostRequest::Open { request_id, .. } => IdbClientEvent::OpenError {
                request_id: *request_id,
                error: IdbWireError::Abort,
            },
            IdbHostRequest::DeleteDatabase { request_id, .. } => IdbClientEvent::DeleteError {
                request_id: *request_id,
                error: IdbWireError::Abort,
            },
            IdbHostRequest::BeginTransaction { transaction_id, .. } => {
                IdbClientEvent::TransactionAbort {
                    transaction_id: *transaction_id,
                    error: IdbWireError::Abort,
                }
            }
            IdbHostRequest::AckVersionChange { .. }
            | IdbHostRequest::CloseConnection { .. }
            | IdbHostRequest::CommitTransaction { .. }
            | IdbHostRequest::AbortTransaction { .. }
            | IdbHostRequest::ForgetScope { .. } => return,
        };
        send_event(&(worker, scope_id, to_renderer), event);
    }

    /// Unregisters a single document or worker client and releases its locks.
    pub(crate) fn forget_client(&self, client: ClientId) {
        {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            if let Some(route) = guard.clients.remove(&client)
                && let Some(WorkerToken::Shared(token)) = route.worker
            {
                guard.shared_workers.remove(&(route.renderer_id, token));
            }
        }
        self.context.forget_client(client);
    }

    /// Unregisters a shared worker from either the UI or IO thread.
    pub(crate) fn forget_shared_worker(&self, renderer_id: u64, token: SharedWorkerToken) {
        let client = {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            let client = guard.shared_workers.remove(&(renderer_id, token));
            if let Some(id) = client {
                guard.clients.remove(&id);
            }
            client
        };
        if let Some(client) = client {
            self.context.forget_client(client);
        }
    }

    /// Unregisters every execution context owned by `renderer_id`.
    pub(crate) fn forget_renderer(&self, renderer_id: u64) {
        let doomed: Vec<ClientId> = {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            guard
                .shared_workers
                .retain(|(rid, _), _| *rid != renderer_id);
            let mut ids = Vec::new();
            guard.clients.retain(|id, route| {
                if route.renderer_id == renderer_id {
                    ids.push(*id);
                    false
                } else {
                    true
                }
            });
            ids
        };
        for client in doomed {
            self.context.forget_client(client);
        }
    }

    pub(crate) fn close(&self) {
        self.context.close();
    }

    pub(crate) fn closed_by(&self, deadline: Instant) -> bool {
        self.context.closed_by(deadline)
    }
}

fn send_event(target: &(Option<WorkerToken>, u64, &RendererSender), event: IdbClientEvent) {
    let _ = target.2.send(
        None,
        RendererMsg::IndexedDb {
            worker: target.0,
            scope_id: target.1,
            event,
        },
    );
}

fn to_wire_error(err: IdbError) -> IdbWireError {
    match err {
        IdbError::Security => IdbWireError::Security,
        IdbError::Version => IdbWireError::Version,
        IdbError::Abort => IdbWireError::Abort,
        IdbError::Constraint => IdbWireError::Constraint,
        IdbError::Data => IdbWireError::Data,
        IdbError::InvalidAccess => IdbWireError::InvalidAccess,
        IdbError::InvalidState => IdbWireError::InvalidState,
        IdbError::NotFound => IdbWireError::NotFound,
        IdbError::ReadOnly => IdbWireError::ReadOnly,
        IdbError::Syntax => IdbWireError::Syntax,
        IdbError::TransactionInactive => IdbWireError::TransactionInactive,
        IdbError::PayloadTooLarge => IdbWireError::PayloadTooLarge,
        IdbError::Unknown(msg) => IdbWireError::Unknown(msg),
    }
}

fn from_wire_error(err: IdbWireError) -> IdbError {
    match err {
        IdbWireError::Security => IdbError::Security,
        IdbWireError::Version => IdbError::Version,
        IdbWireError::Abort => IdbError::Abort,
        IdbWireError::Constraint => IdbError::Constraint,
        IdbWireError::Data => IdbError::Data,
        IdbWireError::InvalidAccess => IdbError::InvalidAccess,
        IdbWireError::InvalidState => IdbError::InvalidState,
        IdbWireError::NotFound => IdbError::NotFound,
        IdbWireError::ReadOnly => IdbError::ReadOnly,
        IdbWireError::Syntax => IdbError::Syntax,
        IdbWireError::TransactionInactive => IdbError::TransactionInactive,
        IdbWireError::PayloadTooLarge => IdbError::PayloadTooLarge,
        IdbWireError::Unknown(mut msg) => {
            if msg.len() > MAX_ERROR_MESSAGE_BYTES {
                let mut end = MAX_ERROR_MESSAGE_BYTES;
                while end > 0 && !msg.is_char_boundary(end) {
                    end = end.saturating_sub(1);
                }
                msg.truncate(end);
            }
            IdbError::Unknown(msg)
        }
    }
}

fn to_wire_event(event: IdbEvent) -> Option<IdbClientEvent> {
    Some(match event {
        IdbEvent::DatabasesResult { request_id, result } => IdbClientEvent::DatabasesResult {
            request_id: request_id.0,
            result: result.map_err(to_wire_error),
        },
        IdbEvent::VersionChange {
            connection_id,
            request_id,
            old_version,
            new_version,
        } => IdbClientEvent::VersionChange {
            connection_id: connection_id.0,
            request_id: request_id.0,
            old_version,
            new_version,
        },
        IdbEvent::Blocked {
            request_id,
            old_version,
            new_version,
        } => IdbClientEvent::Blocked {
            request_id: request_id.0,
            old_version,
            new_version,
        },
        IdbEvent::UpgradeNeeded {
            request_id,
            connection_id,
            transaction_id,
            old_version,
            new_version,
            metadata,
        } => IdbClientEvent::UpgradeNeeded {
            request_id: request_id.0,
            connection_id: connection_id.0,
            transaction_id: transaction_id.0,
            old_version,
            new_version,
            metadata,
        },
        IdbEvent::OpenSuccess {
            request_id,
            connection_id,
            metadata,
        } => IdbClientEvent::OpenSuccess {
            request_id: request_id.0,
            connection_id: connection_id.0,
            metadata,
        },
        IdbEvent::OpenError { request_id, error } => IdbClientEvent::OpenError {
            request_id: request_id.0,
            error: to_wire_error(error),
        },
        IdbEvent::DeleteSuccess {
            request_id,
            old_version,
        } => IdbClientEvent::DeleteSuccess {
            request_id: request_id.0,
            old_version,
        },
        IdbEvent::DeleteError { request_id, error } => IdbClientEvent::DeleteError {
            request_id: request_id.0,
            error: to_wire_error(error),
        },
        IdbEvent::OpResult { .. } => return None,
        IdbEvent::TransactionComplete { transaction_id } => IdbClientEvent::TransactionComplete {
            transaction_id: transaction_id.0,
        },
        IdbEvent::TransactionAbort {
            transaction_id,
            error,
        } => IdbClientEvent::TransactionAbort {
            transaction_id: transaction_id.0,
            error: to_wire_error(error),
        },
        IdbEvent::ConnectionClosed { connection_id } => IdbClientEvent::ConnectionClosed {
            connection_id: connection_id.0,
        },
    })
}

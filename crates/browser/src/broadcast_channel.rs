//! Browser-side `BroadcastChannel` message broker (`StoragePartition`-scoped,
//! Chromium's `content::BroadcastChannelService`).
//!
//! All `BroadcastChannel` registrations and broadcasts are handled directly on
//! the browser IO thread without hopping through the UI thread. Channels are
//! partitioned by `(site::StorageKey, name)` (covering 3-tuple third-party
//! storage partitioning and unique `Origin::Opaque` identities) and delivered in
//! strict registration order.
//!
//! Global lock order:
//! `BroadcastChannelService` -> `LiveRendererGate` -> `BlobStorageContext`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use ::blob_storage::{BlobStorageContext, RendererId as BlobRendererId};
use base::budget::Budget;
use protocol::WorkerToken;
use protocol::broadcast_channel::{
    BroadcastChannelEvent, BroadcastWireMessage, MAX_CHANNELS_PER_RENDERER,
};
use protocol::renderer::RendererMsg;
use renderer::RendererSender;
use site::StorageKey;

use crate::bad_message::BadMessageReason;
use crate::storage_partition::{LiveRendererGate, resolve_serialized_blobs};

#[derive(Clone)]
enum DeliverySink {
    Renderer(RendererSender),
    #[cfg(test)]
    Test(crossbeam_channel::Sender<(Option<WorkerToken>, BroadcastChannelEvent)>),
}

impl DeliverySink {
    /// Whether `event` was sent: not to a renderer that has gone, nor one
    /// whose channel refused it.
    fn send(&self, worker: Option<WorkerToken>, event: BroadcastChannelEvent) -> bool {
        match self {
            Self::Renderer(sender) => sender
                .send(None, RendererMsg::BroadcastChannel { worker, event })
                .is_ok(),
            #[cfg(test)]
            Self::Test(tx) => tx.send((worker, event)).is_ok(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ChannelKey {
    storage_key: StorageKey,
    name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Subscriber {
    renderer_id: u64,
    worker: Option<WorkerToken>,
    channel_id: u64,
}

struct RegisteredChannelMeta {
    worker: Option<WorkerToken>,
    key: ChannelKey,
    /// Authoritative ASCII serialization of `key.storage_key.origin()`.
    origin: String,
    opaque_scope: Option<u64>,
}

struct RendererEntry {
    sink: DeliverySink,
    channels: HashMap<u64, RegisteredChannelMeta>,
    /// Browser-minted unique opaque `StorageKey`s for opaque documents in this
    /// renderer that lack a dedicated committed loader (`opaque_scope`).
    opaque_scopes: HashMap<u64, StorageKey>,
}

#[derive(Default)]
struct State {
    renderers: HashMap<u64, RendererEntry>,
    /// Active subscribers per `(StorageKey, name)` in exact creation order.
    buckets: HashMap<ChannelKey, Vec<Subscriber>>,
}

/// Partition-scoped `BroadcastChannel` broker shared by all renderers in a
/// [`crate::StoragePartition`].
#[derive(Clone)]
pub(crate) struct BroadcastChannelService {
    inner: Arc<Mutex<State>>,
    blobs: BlobStorageContext,
    live_renderers: LiveRendererGate,
}

impl BroadcastChannelService {
    pub(crate) fn new(blobs: BlobStorageContext, live_renderers: LiveRendererGate) -> Self {
        Self {
            inner: Arc::new(Mutex::new(State::default())),
            blobs,
            live_renderers,
        }
    }

    pub(crate) fn renderer_started(&self, renderer_id: u64, sender: RendererSender) {
        self.register_sink(renderer_id, DeliverySink::Renderer(sender));
    }

    fn register_sink(&self, renderer_id: u64, sink: DeliverySink) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        state.renderers.insert(
            renderer_id,
            RendererEntry {
                sink,
                channels: HashMap::new(),
                opaque_scopes: HashMap::new(),
            },
        );
    }

    /// Registers a `BroadcastChannel` instance for `renderer_id` under
    /// `(storage_key, name)` (or a browser-minted unique opaque `StorageKey`
    /// when `opaque_scope` is `Some`).
    pub(crate) fn register(
        &self,
        renderer_id: u64,
        channel_id: u64,
        worker: Option<WorkerToken>,
        storage_key: StorageKey,
        opaque_scope: Option<u64>,
        name: String,
    ) -> Result<(), BadMessageReason> {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = state.renderers.get_mut(&renderer_id) else {
            return Ok(());
        };
        if entry.channels.contains_key(&channel_id) {
            return Err(BadMessageReason::InvalidBroadcastChannelRequest);
        }
        if entry.channels.len() >= MAX_CHANNELS_PER_RENDERER {
            return Ok(());
        }
        let effective_key = if let Some(scope) = opaque_scope {
            if let Some(existing) = entry.opaque_scopes.get(&scope) {
                existing.clone()
            } else {
                if entry.opaque_scopes.len() >= MAX_CHANNELS_PER_RENDERER {
                    let referenced: HashSet<u64> = entry
                        .channels
                        .values()
                        .filter_map(|meta| meta.opaque_scope)
                        .collect();
                    entry
                        .opaque_scopes
                        .retain(|key, _| referenced.contains(key));
                }
                if entry.opaque_scopes.len() >= MAX_CHANNELS_PER_RENDERER {
                    return Ok(());
                }
                let minted = StorageKey::first_party(&url::Origin::new_opaque());
                entry.opaque_scopes.insert(scope, minted.clone());
                minted
            }
        } else {
            storage_key
        };

        let origin = effective_key.origin().ascii_serialization();
        let key = ChannelKey {
            storage_key: effective_key,
            name,
        };
        entry.channels.insert(
            channel_id,
            RegisteredChannelMeta {
                worker,
                key: key.clone(),
                origin,
                opaque_scope,
            },
        );
        state.buckets.entry(key).or_default().push(Subscriber {
            renderer_id,
            worker,
            channel_id,
        });
        Ok(())
    }

    /// Broadcasts `message` from `(sender_renderer_id, channel_id)` to every
    /// other subscriber in the same `(StorageKey, name)` bucket in exact
    /// registration order.
    ///
    /// When `local_token` is `Some`, same-renderer recipients receive only
    /// `local_token` (`message: None`) so they can clone the sender's shared
    /// local attachment without redundant IPC copies or blob exports, followed
    /// by [`BroadcastChannelEvent::ReleaseLocalAttachment`] on the same FIFO
    /// control channel (even if `channel_id` is no longer registered, so the
    /// sender's attachment table can never leak).
    pub(crate) fn post_message(
        &self,
        sender_renderer_id: u64,
        charge_to: &Arc<Budget>,
        channel_id: u64,
        local_token: Option<u64>,
        message: BroadcastWireMessage,
    ) -> Result<(), BadMessageReason> {
        // Resolve and validate sender-supplied blobs BEFORE taking the service
        // lock so global lock order (`BroadcastChannelService -> LiveRendererGate
        // -> BlobStorageContext`) is never inverted.
        let resolved_blobs = resolve_serialized_blobs(
            &self.blobs,
            BlobRendererId(sender_renderer_id),
            charge_to,
            &message.blobs,
        )
        .map_err(|_| BadMessageReason::InvalidBroadcastChannelRequest)?;

        let state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(sender_entry) = state.renderers.get(&sender_renderer_id) else {
            return Ok(());
        };
        let sender_sink = sender_entry.sink.clone();
        let Some(meta) = sender_entry.channels.get(&channel_id) else {
            // Channel may have been dropped due to worker exit or hitting
            // `MAX_CHANNELS_PER_RENDERER`; still release any stashed local
            // attachment so the sender renderer never leaks it.
            if let Some(local_token) = local_token {
                sender_sink.send(
                    None,
                    BroadcastChannelEvent::ReleaseLocalAttachment { local_token },
                );
            }
            return Ok(());
        };

        let origin = meta.origin.clone();
        if let Some(subscribers) = state.buckets.get(&meta.key) {
            for &subscriber in subscribers {
                if subscriber.renderer_id == sender_renderer_id
                    && subscriber.channel_id == channel_id
                {
                    continue;
                }
                let Some(target_entry) = state.renderers.get(&subscriber.renderer_id) else {
                    continue;
                };
                if subscriber.renderer_id == sender_renderer_id && local_token.is_some() {
                    target_entry.sink.send(
                        subscriber.worker,
                        BroadcastChannelEvent::Deliver {
                            target_channel_id: subscriber.channel_id,
                            origin: origin.clone(),
                            local_token,
                            message: None,
                        },
                    );
                } else {
                    let data = message.data.clone();
                    let image_bitmaps = message.image_bitmaps.clone();
                    let locked_to_agent_cluster = message.locked_to_agent_cluster;
                    let origin = origin.clone();
                    let target_sink = &target_entry.sink;
                    // Not sent, its grants are taken back.
                    let _sent = self.live_renderers.send_with_blobs(
                        subscriber.renderer_id,
                        &self.blobs,
                        resolved_blobs.as_ref(),
                        |blobs| {
                            target_sink.send(
                                subscriber.worker,
                                BroadcastChannelEvent::Deliver {
                                    target_channel_id: subscriber.channel_id,
                                    origin,
                                    local_token: None,
                                    message: Some(BroadcastWireMessage {
                                        data,
                                        blobs,
                                        image_bitmaps,
                                        locked_to_agent_cluster,
                                    }),
                                },
                            )
                        },
                    );
                }
            }
        }

        if let Some(local_token) = local_token {
            sender_sink.send(
                None,
                BroadcastChannelEvent::ReleaseLocalAttachment { local_token },
            );
        }
        Ok(())
    }

    pub(crate) fn unregister(&self, renderer_id: u64, channel_id: u64) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let removed_key = state
            .renderers
            .get_mut(&renderer_id)
            .and_then(|entry| entry.channels.remove(&channel_id))
            .map(|meta| meta.key);
        if let Some(key) = removed_key {
            remove_subscriber(&mut state.buckets, &key, renderer_id, channel_id);
        }
    }

    pub(crate) fn forget_worker(&self, renderer_id: u64, worker: WorkerToken) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let removed: Vec<(u64, ChannelKey)> = match state.renderers.get_mut(&renderer_id) {
            Some(entry) => {
                let ids: Vec<u64> = entry
                    .channels
                    .iter()
                    .filter_map(|(&id, meta)| (meta.worker == Some(worker)).then_some(id))
                    .collect();
                ids.into_iter()
                    .filter_map(|id| entry.channels.remove(&id).map(|meta| (id, meta.key)))
                    .collect()
            }
            None => return,
        };
        for (channel_id, key) in removed {
            remove_subscriber(&mut state.buckets, &key, renderer_id, channel_id);
        }
    }

    /// Whether `renderer_id` is one the service delivers to.
    #[cfg(test)]
    pub(crate) fn knows_renderer(&self, renderer_id: u64) -> bool {
        let state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        state.renderers.contains_key(&renderer_id)
    }

    pub(crate) fn forget_renderer(&self, renderer_id: u64) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = state.renderers.remove(&renderer_id) else {
            return;
        };
        for (channel_id, meta) in entry.channels {
            remove_subscriber(&mut state.buckets, &meta.key, renderer_id, channel_id);
        }
    }

    pub(crate) fn clear(&self) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        state.renderers.clear();
        state.buckets.clear();
    }
}

fn remove_subscriber(
    buckets: &mut HashMap<ChannelKey, Vec<Subscriber>>,
    key: &ChannelKey,
    renderer_id: u64,
    channel_id: u64,
) {
    let empty = if let Some(subscribers) = buckets.get_mut(key) {
        subscribers.retain(|sub| !(sub.renderer_id == renderer_id && sub.channel_id == channel_id));
        subscribers.is_empty()
    } else {
        false
    };
    if empty {
        buckets.remove(key);
    }
}

#[cfg(test)]
mod tests {
    fn budget() -> Arc<Budget> {
        Arc::new(Budget::new(u64::MAX))
    }

    use bytes::Bytes;
    use crossbeam_channel::Receiver;
    use protocol::BigBuffer;
    use protocol::blob::{BlobDataWire, SerializedBlob, WireBlobId};
    use url::Url;

    use super::*;

    fn test_service() -> (
        BroadcastChannelService,
        BlobStorageContext,
        LiveRendererGate,
        crate::NetworkContext,
    ) {
        let network = crate::NetworkContext::start(crate::NetworkContextParams::default()).unwrap();
        let blobs = BlobStorageContext::new(network.runtime_handle());
        let live = LiveRendererGate::default();
        let service = BroadcastChannelService::new(blobs.clone(), live.clone());
        (service, blobs, live, network)
    }

    fn attach_renderer(
        service: &BroadcastChannelService,
        live: &LiveRendererGate,
        id: u64,
    ) -> Receiver<(Option<WorkerToken>, BroadcastChannelEvent)> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (to_renderer, _to_compositor, _from_browser) = renderer::channel();
        live.register(id, to_renderer);
        service.register_sink(id, DeliverySink::Test(tx));
        rx
    }

    fn origin_key(url: &str) -> StorageKey {
        let parsed = Url::parse(url).unwrap();
        StorageKey::first_party(&parsed.origin())
    }

    fn drain_events(
        rx: &Receiver<(Option<WorkerToken>, BroadcastChannelEvent)>,
    ) -> Vec<(Option<WorkerToken>, BroadcastChannelEvent)> {
        let mut out = Vec::new();
        while let Ok(item) = rx.try_recv() {
            out.push(item);
        }
        out
    }

    #[test]
    fn delivers_in_creation_order_isolates_storage_keys_and_releases_local_tokens() {
        let (service, _blobs, live, _rt) = test_service();
        let rx1 = attach_renderer(&service, &live, 1);
        let rx2 = attach_renderer(&service, &live, 2);

        let key_a = origin_key("https://a.example/");
        let key_b = origin_key("https://b.example/");
        let partitioned_a = StorageKey::of_frame(
            &Url::parse("https://a.example/").unwrap().origin(),
            [&Url::parse("https://b.example/").unwrap().origin()],
        );

        let worker_a = WorkerToken::Dedicated(protocol::DedicatedWorkerToken([7; 16]));
        service
            .register(1, 10, None, key_a.clone(), None, "chat".to_owned())
            .unwrap();
        service
            .register(2, 20, None, key_a.clone(), None, "chat".to_owned())
            .unwrap();
        service
            .register(
                1,
                11,
                Some(worker_a),
                key_a.clone(),
                None,
                "chat".to_owned(),
            )
            .unwrap();
        service
            .register(1, 12, None, key_a.clone(), None, "chat".to_owned())
            .unwrap();
        // Different channel name, different origin, and different partition
        // must never receive messages for `(key_a, "chat")`.
        service
            .register(2, 21, None, key_a.clone(), None, "other".to_owned())
            .unwrap();
        service
            .register(2, 22, None, key_b, None, "chat".to_owned())
            .unwrap();
        service
            .register(2, 23, None, partitioned_a, None, "chat".to_owned())
            .unwrap();

        service
            .post_message(
                1,
                &budget(),
                10,
                Some(99),
                BroadcastWireMessage {
                    data: BigBuffer::from(Bytes::from_static(b"payload")),
                    blobs: Vec::new(),
                    image_bitmaps: Vec::new(),
                    locked_to_agent_cluster: false,
                },
            )
            .unwrap();

        let r1_events = drain_events(&rx1);
        assert_eq!(r1_events.len(), 3);
        assert_eq!(
            r1_events[0],
            (
                Some(worker_a),
                BroadcastChannelEvent::Deliver {
                    target_channel_id: 11,
                    origin: "https://a.example".to_owned(),
                    local_token: Some(99),
                    message: None,
                }
            )
        );
        assert_eq!(
            r1_events[1],
            (
                None,
                BroadcastChannelEvent::Deliver {
                    target_channel_id: 12,
                    origin: "https://a.example".to_owned(),
                    local_token: Some(99),
                    message: None,
                }
            )
        );
        assert_eq!(
            r1_events[2],
            (
                None,
                BroadcastChannelEvent::ReleaseLocalAttachment { local_token: 99 }
            )
        );

        let r2_events = drain_events(&rx2);
        assert_eq!(r2_events.len(), 1);
        assert_eq!(
            r2_events[0],
            (
                None,
                BroadcastChannelEvent::Deliver {
                    target_channel_id: 20,
                    origin: "https://a.example".to_owned(),
                    local_token: None,
                    message: Some(BroadcastWireMessage {
                        data: BigBuffer::from(Bytes::from_static(b"payload")),
                        blobs: Vec::new(),
                        image_bitmaps: Vec::new(),
                        locked_to_agent_cluster: false,
                    }),
                }
            )
        );

        // Removing the worker drops only its channel; renderer 1's window
        // channel 12 still receives broadcasts from renderer 2.
        service.forget_worker(1, worker_a);
        service
            .post_message(2, &budget(), 20, None, BroadcastWireMessage::default())
            .unwrap();
        let after_worker_gone = drain_events(&rx1);
        assert_eq!(after_worker_gone.len(), 2);
        assert!(matches!(
            after_worker_gone[0],
            (
                None,
                BroadcastChannelEvent::Deliver {
                    target_channel_id: 10,
                    ..
                }
            )
        ));
        assert!(matches!(
            after_worker_gone[1],
            (
                None,
                BroadcastChannelEvent::Deliver {
                    target_channel_id: 12,
                    ..
                }
            )
        ));

        // Disconnecting renderer 1 clears all its buckets cleanly.
        service.forget_renderer(1);
        service
            .post_message(2, &budget(), 20, None, BroadcastWireMessage::default())
            .unwrap();
        assert!(drain_events(&rx1).is_empty());
    }

    #[test]
    fn isolates_opaque_scopes_rejects_duplicate_ids_and_cleans_up_channels() {
        let (service, _blobs, live, _rt) = test_service();
        let rx1 = attach_renderer(&service, &live, 1);
        let parent_key = origin_key("https://parent.example/");

        // Two channels in the same opaque scope communicate with `"null"`
        // origin, isolated from both the parent tuple key and another opaque
        // scope.
        service
            .register(1, 1, None, parent_key.clone(), None, "ch".to_owned())
            .unwrap();
        service
            .register(1, 2, None, parent_key.clone(), Some(100), "ch".to_owned())
            .unwrap();
        service
            .register(1, 3, None, parent_key.clone(), Some(100), "ch".to_owned())
            .unwrap();
        service
            .register(1, 4, None, parent_key.clone(), Some(200), "ch".to_owned())
            .unwrap();

        // Duplicate live channel ID is a BadMessage.
        assert_eq!(
            service.register(1, 3, None, parent_key, None, "ch".to_owned()),
            Err(BadMessageReason::InvalidBroadcastChannelRequest)
        );

        service
            .post_message(1, &budget(), 2, Some(5), BroadcastWireMessage::default())
            .unwrap();
        let events = drain_events(&rx1);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            (
                None,
                BroadcastChannelEvent::Deliver {
                    target_channel_id: 3,
                    origin: "null".to_owned(),
                    local_token: Some(5),
                    message: None,
                }
            )
        );
        assert_eq!(
            events[1],
            (
                None,
                BroadcastChannelEvent::ReleaseLocalAttachment { local_token: 5 }
            )
        );

        // Unregistering and posting still releases `local_token`.
        service.unregister(1, 2);
        service
            .post_message(1, &budget(), 2, Some(6), BroadcastWireMessage::default())
            .unwrap();
        let after_unreg = drain_events(&rx1);
        assert_eq!(
            after_unreg,
            vec![(
                None,
                BroadcastChannelEvent::ReleaseLocalAttachment { local_token: 6 }
            )]
        );
    }

    #[test]
    fn fans_out_large_blob_to_multiple_cross_process_renderers_and_conserves_refs() {
        let (service, blobs, live, _rt) = test_service();
        let rx1 = attach_renderer(&service, &live, 1);
        let rx2 = attach_renderer(&service, &live, 2);
        let rx3 = attach_renderer(&service, &live, 3);

        let key = origin_key("https://blobs.example/");
        service
            .register(1, 1, None, key.clone(), None, "b".to_owned())
            .unwrap();
        service
            .register(2, 2, None, key.clone(), None, "b".to_owned())
            .unwrap();
        service
            .register(3, 3, None, key, None, "b".to_owned())
            .unwrap();

        let big = vec![0xABu8; 80 * 1024];
        let blob_wire = SerializedBlob {
            size: big.len() as u64,
            content_type: "application/octet-stream".to_owned(),
            file: None,
            data: BlobDataWire::Data(BigBuffer::from(Bytes::from(big))),
        };
        // The sender made the blob: it is charged to the sender.
        let sender = budget();
        service
            .post_message(
                1,
                &sender,
                1,
                Some(7),
                BroadcastWireMessage {
                    data: BigBuffer::from(Bytes::from_static(b"v8")),
                    blobs: vec![blob_wire],
                    image_bitmaps: Vec::new(),
                    locked_to_agent_cluster: false,
                },
            )
            .unwrap();

        // Sender only gets the attachment release (no local recipients).
        assert_eq!(
            drain_events(&rx1),
            vec![(
                None,
                BroadcastChannelEvent::ReleaseLocalAttachment { local_token: 7 }
            )]
        );

        assert_eq!(sender.used(), 80 * 1024);

        // Both cross-process recipients receive distinct host blob grants.
        for (rid, rx) in [(2u64, &rx2), (3u64, &rx3)] {
            let events = drain_events(rx);
            assert_eq!(events.len(), 1);
            let BroadcastChannelEvent::Deliver {
                message: Some(msg), ..
            } = &events[0].1
            else {
                panic!("expected cross-process Deliver");
            };
            assert_eq!(msg.blobs.len(), 1);
            let BlobDataWire::Blob {
                id: WireBlobId::Host(host_id),
                offset: 0,
                len,
            } = msg.blobs[0].data
            else {
                panic!("expected >64KiB blob promoted to Host grant");
            };
            assert_eq!(len, 80 * 1024);
            // Dropping the host grant on each recipient succeeds cleanly.
            assert!(
                blobs
                    .drop_renderer_blob(BlobRendererId(rid), WireBlobId::Host(host_id))
                    .is_ok()
            );
        }
        // After both recipients drop their host grants, no live blob memory remains.
        assert_eq!(blobs.total_memory_bytes(), 0);
        assert_eq!(sender.used(), 0);
    }

    /// A message the browser doesn't get to a subscriber's renderer (the
    /// channel refused it, or the renderer has gone) takes back the grants
    /// made for it, as that renderer will never let them go; the others
    /// keep theirs.
    #[test]
    fn a_message_not_sent_takes_back_its_grants() {
        let (service, blobs, live, _rt) = test_service();
        let _rx1 = attach_renderer(&service, &live, 1);
        let rx2 = attach_renderer(&service, &live, 2);
        // 3's channel refuses what is sent it.
        let to_renderer = RendererSender::refusing_for_testing();
        live.register(3, to_renderer.clone());
        service.register_sink(3, DeliverySink::Renderer(to_renderer));
        let key = origin_key("https://blobs.example/");
        for renderer in 1..=3 {
            service
                .register(renderer, renderer, None, key.clone(), None, "b".to_owned())
                .unwrap();
        }

        let big = vec![0xABu8; 80 * 1024];
        let sender = budget();
        service
            .post_message(
                1,
                &sender,
                1,
                None,
                BroadcastWireMessage {
                    data: BigBuffer::from(Bytes::from_static(b"v8")),
                    blobs: vec![SerializedBlob {
                        size: big.len() as u64,
                        content_type: String::new(),
                        file: None,
                        data: BlobDataWire::Data(BigBuffer::from(Bytes::from(big))),
                    }],
                    image_bitmaps: Vec::new(),
                    locked_to_agent_cluster: false,
                },
            )
            .unwrap();

        let events = drain_events(&rx2);
        let [
            (
                _,
                BroadcastChannelEvent::Deliver {
                    message: Some(msg), ..
                },
            ),
        ] = &events[..]
        else {
            panic!("{events:?}");
        };
        let BlobDataWire::Blob { id, .. } = msg.blobs[0].data else {
            panic!("expected a grant");
        };
        assert_eq!(sender.used(), 80 * 1024);
        assert!(blobs.drop_renderer_blob(BlobRendererId(2), id).is_ok());
        assert_eq!(blobs.total_memory_bytes(), 0, "no grant to 3 is left");
        assert_eq!(sender.used(), 0);
    }
}

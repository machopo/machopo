//! Host sink for immediate off-thread jobs and transport commands
//! ([`DomSink`]), runtime ID/hook configuration ([`DomRuntimeConfig`]), and
//! unified execution-context teardown ([`Cx::teardown_execution_context`]).
//!
//! `dom` intentionally stays independent of `protocol`: commands emitted here
//! are plain DOM/canvas/webcrypto values that a host (main thread or worker)
//! forwards directly to its thread-local managers or background worker pools
//! through a single-layer `&self` vtable.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use base::AtomicSequenceNumber;
use elise::Gc;

use crate::{
    BroadcastChannelCloseHook, BroadcastChannelCommand, CanvasEncode, Cx, Dom, EventSourceCommand,
    ExecutionContext, ImageBitmapJob, NodeRef, WebSocketCommand, WebSocketIds,
};

/// Host sink receiving immediate off-thread jobs and transport commands from
/// DOM operations ([`Dom::set_sink`]).
///
/// Every method takes `&self` so a host can dispatch directly to thread-local
/// managers or shared worker threads through a single-layer vtable without
/// per-subsystem closure boxes. All methods default to no-ops so hosts and
/// tests only implement the channels they handle.
pub trait DomSink {
    fn submit_crypto(&self, job: webcrypto::CryptoJob) {
        let _ = job;
    }

    fn submit_websocket(&self, command: WebSocketCommand) {
        let _ = command;
    }

    fn submit_event_source(&self, command: EventSourceCommand) {
        let _ = command;
    }

    fn submit_broadcast_channel(&self, command: BroadcastChannelCommand) {
        let _ = command;
    }

    fn submit_canvas_encode(&self, encode: CanvasEncode) {
        let _ = encode;
    }

    fn submit_image_bitmap_job(&self, job: ImageBitmapJob) {
        let _ = job;
    }
}

/// Per-renderer ID allocators and GC-finalizer hooks installed on a [`Dom`]
/// ([`Dom::configure_runtime`]).
///
/// Leaving a field `None` keeps the `Dom`'s current setting (a `Dom`-local
/// sequence starting at `1` for IDs, and no close hook).
#[derive(Default)]
pub struct DomRuntimeConfig {
    /// Per-renderer `WebSocket` identifier generator shared across the main
    /// thread and worker threads on one browser control channel.
    pub websocket_ids: Option<WebSocketIds>,
    /// Per-renderer `BroadcastChannel` identifier counter shared across the
    /// main thread and worker threads on one browser control channel.
    pub broadcast_channel_ids: Option<Arc<AtomicSequenceNumber<u64>>>,
    /// Thread-safe, GC-free unregister hook invoked from
    /// `BroadcastChannelState::drop` when a listener-less channel is collected.
    pub broadcast_channel_close_hook: Option<BroadcastChannelCloseHook>,
}

/// Host-side cleanup identifiers collected by
/// [`Cx::teardown_execution_context`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ContextTeardown {
    /// Assigned IndexedDB scope id cleared from the context, if any (the host
    /// notifies the browser with `ForgetScope`).
    pub idb_scope_id: Option<u64>,
    /// Callback identifiers of hidden internal stream transfer ports closed by
    /// teardown (the host drops its side entries for each).
    pub stream_port_callbacks: Vec<u64>,
}

/// Recording [`DomSink`] for unit and integration tests
/// ([`Dom::install_recording_sink`]).
#[derive(Default)]
pub struct RecordingDomSink {
    crypto_jobs: RefCell<Vec<webcrypto::CryptoJob>>,
    websocket_commands: RefCell<Vec<WebSocketCommand>>,
    event_source_commands: RefCell<Vec<EventSourceCommand>>,
    broadcast_channel_commands: RefCell<Vec<BroadcastChannelCommand>>,
    canvas_encodes: RefCell<Vec<CanvasEncode>>,
    image_bitmap_jobs: RefCell<Vec<ImageBitmapJob>>,
}

impl RecordingDomSink {
    /// Creates an empty recording sink wrapped in `Rc` so callers can pass it
    /// to [`Dom::set_sink`] while keeping a handle to drain recorded items.
    pub fn new() -> Rc<Self> {
        Rc::new(Self::default())
    }

    pub fn take_crypto_jobs(&self) -> Vec<webcrypto::CryptoJob> {
        self.crypto_jobs.take()
    }

    pub fn take_websocket_commands(&self) -> Vec<WebSocketCommand> {
        self.websocket_commands.take()
    }

    pub fn take_event_source_commands(&self) -> Vec<EventSourceCommand> {
        self.event_source_commands.take()
    }

    pub fn take_broadcast_channel_commands(&self) -> Vec<BroadcastChannelCommand> {
        self.broadcast_channel_commands.take()
    }

    pub fn take_canvas_encodes(&self) -> Vec<CanvasEncode> {
        self.canvas_encodes.take()
    }

    pub fn take_image_bitmap_jobs(&self) -> Vec<ImageBitmapJob> {
        self.image_bitmap_jobs.take()
    }
}

impl DomSink for RecordingDomSink {
    fn submit_crypto(&self, job: webcrypto::CryptoJob) {
        self.crypto_jobs.borrow_mut().push(job);
    }

    fn submit_websocket(&self, command: WebSocketCommand) {
        self.websocket_commands.borrow_mut().push(command);
    }

    fn submit_event_source(&self, command: EventSourceCommand) {
        self.event_source_commands.borrow_mut().push(command);
    }

    fn submit_broadcast_channel(&self, command: BroadcastChannelCommand) {
        self.broadcast_channel_commands.borrow_mut().push(command);
    }

    fn submit_canvas_encode(&self, encode: CanvasEncode) {
        self.canvas_encodes.borrow_mut().push(encode);
    }

    fn submit_image_bitmap_job(&self, job: ImageBitmapJob) {
        self.image_bitmap_jobs.borrow_mut().push(job);
    }
}

impl DomSink for Rc<RecordingDomSink> {
    fn submit_crypto(&self, job: webcrypto::CryptoJob) {
        (**self).submit_crypto(job);
    }

    fn submit_websocket(&self, command: WebSocketCommand) {
        (**self).submit_websocket(command);
    }

    fn submit_event_source(&self, command: EventSourceCommand) {
        (**self).submit_event_source(command);
    }

    fn submit_broadcast_channel(&self, command: BroadcastChannelCommand) {
        (**self).submit_broadcast_channel(command);
    }

    fn submit_canvas_encode(&self, encode: CanvasEncode) {
        (**self).submit_canvas_encode(encode);
    }

    fn submit_image_bitmap_job(&self, job: ImageBitmapJob) {
        (**self).submit_image_bitmap_job(job);
    }
}

impl Dom {
    /// Installs the host [`DomSink`] receiving immediate off-thread jobs and
    /// transport commands from DOM operations. Without a sink installed,
    /// submitted commands are silently ignored.
    pub fn set_sink(&mut self, sink: Box<dyn DomSink>) {
        self.changes.sink = Some(sink);
    }

    /// Installs per-renderer ID allocators and GC-finalizer hooks for
    /// `WebSocket` and `BroadcastChannel`.
    pub fn configure_runtime(&mut self, config: DomRuntimeConfig) {
        if let Some(ids) = config.websocket_ids {
            self.changes.websocket_ids = crate::websocket::WebSocketIdSource(ids);
        }
        if let Some(ids) = config.broadcast_channel_ids {
            self.changes.broadcast_channel_ids =
                crate::broadcast_channel::BroadcastChannelIdSource(ids);
        }
        if let Some(hook) = config.broadcast_channel_close_hook {
            self.changes.broadcast_channel_close_hook = Some(hook);
        }
    }

    /// Installs a fresh [`RecordingDomSink`] on this `Dom` and returns a shared
    /// handle for tests to drain recorded commands and jobs.
    pub fn install_recording_sink(&mut self) -> Rc<RecordingDomSink> {
        let sink = RecordingDomSink::new();
        self.set_sink(Box::new(Rc::clone(&sink)));
        sink
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// Idempotently aborts all `DomSink`-backed live transports owned by
    /// `context` (`WebSocket`, `EventSource`, and `BroadcastChannel`), and
    /// lets go of its media elements' players.
    pub fn abort_context_transports(&self, context: Gc<'gc, ExecutionContext>) {
        self.abort_context_websockets(context);
        self.abort_context_event_sources(context);
        self.abort_context_broadcast_channels(context);
        self.abort_context_media(context);
    }

    /// Idempotently aborts all `DomSink`-backed live transports owned by
    /// `document`'s window execution context, if any.
    pub(crate) fn abort_document_transports(&self, document: NodeRef<'gc>) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        let context = self.window_context(window);
        self.abort_context_transports(context);
    }

    /// Single-point teardown for an ending [`ExecutionContext`]: aborts active
    /// `WebSocket`, `EventSource`, and `BroadcastChannel` instances and media
    /// elements' players, clears
    /// rooted IndexedDB state, and closes hidden stream transfer ports.
    ///
    /// Safe to call more than once on the same context; subsequent calls emit
    /// no duplicate commands and return an empty [`ContextTeardown`].
    pub fn teardown_execution_context(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> ContextTeardown {
        self.abort_context_transports(context);
        let idb_scope_id = self.clear_execution_context_indexed_db(context);
        let stream_port_callbacks = self.drain_stream_ports(context);
        ContextTeardown {
            idb_scope_id,
            stream_port_callbacks,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use canvas::bitmap::{ImageBitmapOptions, ImageBitmapSourceData};
    use canvas::export::ImageEncoding;
    use elise::Persistent;

    use super::*;
    use crate::ReferrerPolicy;

    #[test]
    fn submitting_without_sink_is_a_noop() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let win = cx.create_window(doc);
            let ctx = cx.window_context(win);
            let _ = cx.request_crypto(
                ctx,
                webcrypto::CryptoOp::Digest {
                    algorithm: webcrypto::HashAlgorithm::Sha256,
                    data: vec![1, 2, 3],
                },
            );
            cx.submit_websocket_command(WebSocketCommand::Abort { socket_id: 1 });
            cx.submit_event_source_command(EventSourceCommand::Cancel { connection_id: 2 });
            cx.submit_broadcast_channel_command(BroadcastChannelCommand::Unregister {
                channel_id: 3,
            });
            let _ = cx.request_offscreen_canvas_blob(ctx, None, ImageEncoding::Png);
            let _ = cx.request_image_bitmap(
                ctx,
                ImageBitmapSourceData::Encoded {
                    bytes: Arc::new(vec![0u8, 1]),
                    frame_index: 0,
                    origin_clean: true,
                },
                ImageBitmapOptions::default(),
            );
        });
    }

    #[test]
    fn recording_sink_captures_all_six_channels_and_drains() {
        let mut dom = Dom::new();
        let sink = dom.install_recording_sink();

        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let win = cx.create_window(doc);
            let ctx = cx.window_context(win);
            let _ = cx.request_crypto(
                ctx,
                webcrypto::CryptoOp::Digest {
                    algorithm: webcrypto::HashAlgorithm::Sha256,
                    data: b"abc".to_vec(),
                },
            );
            cx.submit_websocket_command(WebSocketCommand::Abort { socket_id: 10 });
            cx.submit_event_source_command(EventSourceCommand::Cancel { connection_id: 20 });
            cx.submit_broadcast_channel_command(BroadcastChannelCommand::Unregister {
                channel_id: 30,
            });
            let _ = cx.request_offscreen_canvas_blob(ctx, None, ImageEncoding::Png);
            let _ = cx.request_image_bitmap(
                ctx,
                ImageBitmapSourceData::Encoded {
                    bytes: Arc::new(vec![9u8]),
                    frame_index: 0,
                    origin_clean: true,
                },
                ImageBitmapOptions::default(),
            );
        });

        assert_eq!(sink.take_crypto_jobs().len(), 1);
        assert!(sink.take_crypto_jobs().is_empty());
        assert_eq!(
            sink.take_websocket_commands(),
            vec![WebSocketCommand::Abort { socket_id: 10 }]
        );
        assert!(sink.take_websocket_commands().is_empty());
        assert_eq!(
            sink.take_event_source_commands(),
            vec![EventSourceCommand::Cancel { connection_id: 20 }]
        );
        assert!(sink.take_event_source_commands().is_empty());
        assert!(matches!(
            sink.take_broadcast_channel_commands().as_slice(),
            [BroadcastChannelCommand::Unregister { channel_id: 30 }]
        ));
        assert!(sink.take_broadcast_channel_commands().is_empty());
        assert_eq!(sink.take_canvas_encodes().len(), 1);
        assert!(sink.take_canvas_encodes().is_empty());
        assert_eq!(sink.take_image_bitmap_jobs().len(), 1);
        assert!(sink.take_image_bitmap_jobs().is_empty());
    }

    #[test]
    fn configure_runtime_applies_id_allocators_and_close_hook() {
        let mut dom = Dom::new();
        let ws_counter = Arc::new(AtomicSequenceNumber::<u64>::starting_at(100));
        let ws_ids = Arc::clone(&ws_counter);
        let bc_counter = Arc::new(AtomicSequenceNumber::<u64>::starting_at(200));
        let dropped: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let dropped_hook = Arc::clone(&dropped);

        dom.configure_runtime(DomRuntimeConfig {
            websocket_ids: Some(Box::new(move || ws_ids.get_next())),
            broadcast_channel_ids: Some(Arc::clone(&bc_counter)),
            broadcast_channel_close_hook: Some(Arc::new(move |id| {
                dropped_hook.lock().unwrap().push(id);
            })),
        });

        // A partial follow-up config leaves previously installed fields intact.
        dom.configure_runtime(DomRuntimeConfig::default());

        let (_win_root, ws_id, bc_id) = dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let win = cx.create_window(doc);
            let ctx = cx.window_context(win);
            let (_, ws_id) = cx.create_websocket(
                ctx,
                "wss://example.test/".to_owned(),
                "https://example.test".to_owned(),
            );
            let (_, bc_id) = cx.create_broadcast_channel(ctx, "ch".to_owned(), true);
            (Persistent::new(cx.gc, win), ws_id, bc_id.unwrap())
        });
        assert_eq!(ws_id, 100);
        assert_eq!(bc_id, 200);

        dom.collect();
        assert_eq!(*dropped.lock().unwrap(), vec![200]);
    }

    #[test]
    fn teardown_execution_context_aborts_transports_clears_idb_and_drains_stream_ports() {
        let mut dom = Dom::new();
        let sink = dom.install_recording_sink();

        let (ctx_root, ws_id, es_id, bc_id) = dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let win = cx.create_window(doc);
            let ctx = cx.window_context(win);

            let (_, ws_id) = cx.create_websocket(
                ctx,
                "wss://example.test/ws".to_owned(),
                "https://example.test".to_owned(),
            );
            let (_, es_id) =
                cx.create_event_source(ctx, "https://example.test/sse".to_owned(), false);
            let (_, bc_id) = cx.create_broadcast_channel(ctx, "room".to_owned(), true);
            let bc_id = bc_id.unwrap();
            cx.submit_event_source_command(EventSourceCommand::Connect {
                connection_id: es_id,
                document: None,
                loader: None,
                url: "https://example.test/sse".to_owned(),
                with_credentials: false,
                last_event_id: String::new(),
                initiator: "https://example.test".to_owned(),
                referrer: None,
                referrer_policy: ReferrerPolicy::Default,
                upgrade_if_insecure: false,
            });
            cx.set_idb_scope_id(ctx, 42);
            let _ = cx.create_stream_port_pair(Some(ctx), 77);
            let _ = cx.create_stream_port_pair(Some(ctx), 88);

            (Persistent::new(cx.gc, ctx), ws_id, es_id, bc_id)
        });
        // Clear initial Connect command before checking teardown commands.
        let _ = sink.take_event_source_commands();

        let first = dom.mutate(|cx| cx.teardown_execution_context(ctx_root.get(cx.gc)));
        assert_eq!(
            first,
            ContextTeardown {
                idb_scope_id: Some(42),
                stream_port_callbacks: vec![77, 88],
            }
        );
        assert_eq!(
            sink.take_websocket_commands(),
            vec![WebSocketCommand::Abort { socket_id: ws_id }]
        );
        assert_eq!(
            sink.take_event_source_commands(),
            vec![EventSourceCommand::Cancel {
                connection_id: es_id,
            }]
        );
        assert!(matches!(
            sink.take_broadcast_channel_commands().as_slice(),
            [BroadcastChannelCommand::Unregister { channel_id }] if *channel_id == bc_id
        ));

        // Second teardown is strictly idempotent.
        let second = dom.mutate(|cx| cx.teardown_execution_context(ctx_root.get(cx.gc)));
        assert_eq!(second, ContextTeardown::default());
        assert!(sink.take_websocket_commands().is_empty());
        assert!(sink.take_event_source_commands().is_empty());
        assert!(sink.take_broadcast_channel_commands().is_empty());
    }

    #[test]
    fn discard_document_aborts_transports_atomically() {
        let mut dom = Dom::new();
        let sink = dom.install_recording_sink();

        let (doc_root, ws_id, es_id, bc_id) = dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let win = cx.create_window(doc);
            let ctx = cx.window_context(win);
            let (_, ws_id) = cx.create_websocket(
                ctx,
                "wss://example.test/ws".to_owned(),
                "https://example.test".to_owned(),
            );
            let (_, es_id) =
                cx.create_event_source(ctx, "https://example.test/sse".to_owned(), false);
            let (_, bc_id) = cx.create_broadcast_channel(ctx, "room".to_owned(), true);
            (Persistent::new(cx.gc, doc), ws_id, es_id, bc_id.unwrap())
        });

        dom.mutate(|cx| cx.discard_document(doc_root.get(cx.gc)));

        assert_eq!(
            sink.take_websocket_commands(),
            vec![WebSocketCommand::Abort { socket_id: ws_id }]
        );
        assert_eq!(
            sink.take_event_source_commands(),
            vec![EventSourceCommand::Cancel {
                connection_id: es_id,
            }]
        );
        assert!(matches!(
            sink.take_broadcast_channel_commands().as_slice(),
            [BroadcastChannelCommand::Unregister { channel_id }] if *channel_id == bc_id
        ));
    }
}

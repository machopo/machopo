//! WHATWG Streams Standard implementation hosted directly on the V8 heap
//! (corresponding to Chromium's `//third_party/blink/renderer/core/streams/`).
//!
//! All exposed instances and internal records (controllers, readers, queues,
//! pending read requests, tee states, and async iterator state) are plain V8
//! objects storing references strictly inside V8 internal fields and branded
//! via per-isolate `v8::Private::for_api` keys. Host-backed byte/text stream
//! sources live in `source` keyed by a 64-bit ID with `v8::Weak::with_finalizer`
//! cleanup and retain strong `v8::Global` roots only while an async remote pull
//! is pending.

mod byte;
pub(crate) mod common;
mod compression_streams;
mod encoding_streams;
mod fetch_body;
mod pipe;
mod queuing;
mod readable;
mod source;
mod transfer;
mod transform;
mod writable;

pub(crate) use common::{StreamsCache, install};
pub(crate) use fetch_body::{
    body_stream_state, disturb_and_lock_body_stream, inspect_readable_stream,
    install_dummy_body_stream, install_request_body_getter, install_response_body_getter,
    start_body_stream_read, stream_to_wasm, tee_body_stream,
};
pub(crate) use source::{
    bind_fetch_response_stream, cancel_fetch_stream, cancel_unbound_fetch_response,
    finish_fetch_stream_pull, finish_remote_blob_pull, install_blob_methods,
};
pub(crate) use transfer::{
    alloc_deserialized_readable, alloc_deserialized_transform, alloc_deserialized_writable,
    deliver_stream_port_message, finish_deserialize_readable, finish_deserialize_writable,
    is_readable_locked, is_writable_locked, prewarm_transfer_interfaces, teardown_stream_port,
    transfer_readable, transfer_transform, transfer_writable, transform_ends,
};

//! WHATWG Streams Standard implementation hosted directly on the V8 heap
//! (corresponding to Chromium's `//third_party/blink/renderer/core/streams/`).
//!
//! All exposed instances and internal records (controllers, readers, queues,
//! pending read requests, tee states, and async iterator state) are plain V8
//! objects storing references strictly inside V8 internal fields and branded
//! via per-isolate `v8::Private::for_api` keys. Rust keeps no long-lived
//! `v8::Global` handle to any JS value or context; only isolate-scoped
//! templates reside in [`StreamsCache`].

mod byte;
pub(crate) mod common;
mod pipe;
mod queuing;
mod readable;
mod transform;
mod writable;

pub(crate) use common::{StreamsCache, install};

//! The channel's copies of a message's bytes, in the trace: a span around
//! each, named by where it copies to or from, with how many bytes
//! (`bytes`), made only when the trace takes `TRACE` spans (one load and a
//! branch otherwise, as Chromium's `TRACE_EVENT` looks at its category's
//! flag first). Whoever counts a path's copies counts these; the rings a
//! pipe's writer makes and lets go are spans of the same kind
//! (`ipc::NewRing`, `ipc::DropRing`), with the ring's length. Its own
//! macro, not the embedder's: this crate stands alone, on `tracing`.

/// A span named `$name` with `bytes = $len` (a `usize`), entered until
/// the value it gives is dropped, if the trace takes `TRACE` spans;
/// `None` otherwise, with nothing made. Bind it to a name: `let _ = …`
/// drops it at once.
macro_rules! copy_span {
    ($name:literal, $len:expr) => {
        if ::tracing::level_enabled!(::tracing::Level::TRACE) {
            let bytes: u64 = ::base::numerics::saturated_cast($len);
            ::core::option::Option::Some(::tracing::trace_span!($name, bytes).entered())
        } else {
            ::core::option::Option::None
        }
    };
}

pub(crate) use copy_span;

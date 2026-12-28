//! Safe classification and byte-level access for V8 `ArrayBuffer`,
//! `SharedArrayBuffer`, `ArrayBufferView`, and `BackingStore` objects
//! (Blink's `DOMArrayBufferBase` / `base::Relaxed_Memcpy` boundary).
//!
//! All raw-pointer atomic access to shared backing stores lives here so
//! `dom_js` stays free of `unsafe` code:
//! - On-heap small `TypedArray`s (`!view.has_buffer()`) are classified
//!   without calling `view.buffer(scope)`, which would allocate on V8's heap.
//! - Detached resizable `ArrayBuffer`s are classified with
//!   `v8::ArrayBuffer::is_resizable_by_user_javascript()`, which reads the
//!   `JSArrayBuffer` bitfield and remains `true` after detach (unlike
//!   `BackingStore::is_resizable_by_user_javascript()`).
//! - Shared backing stores are never dereferenced as `&[u8]`, `&mut [u8]`, or
//!   `&[Cell<u8>]`; every byte is read or written through `AtomicU8` with
//!   `Ordering::Relaxed`.

use std::cell::Cell;
use std::ops::Range;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU8, Ordering};

/// WebIDL classification of an `ArrayBuffer`, `SharedArrayBuffer`, or the
/// underlying buffer of an `ArrayBufferView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferKind {
    /// Underlying buffer is a `SharedArrayBuffer` (`IsSharedArrayBuffer`).
    pub shared: bool,
    /// Underlying buffer is resizable (`ArrayBuffer` with `maxByteLength`) or
    /// growable (`SharedArrayBuffer` with `maxByteLength`) by user JavaScript.
    ///
    /// Note: V8's public `v8::SharedArrayBuffer` header does not expose
    /// `IsResizableByUserJavaScript`, so growable `SharedArrayBuffer`s are
    /// queried via `BackingStore::is_resizable_by_user_javascript()`.
    pub resizable: bool,
    /// Underlying `ArrayBuffer` has been detached (`IsDetachedBuffer`). Always
    /// `false` for `SharedArrayBuffer` and on-heap `TypedArray`s.
    pub detached: bool,
}

/// Classifies a `SharedArrayBuffer`.
pub fn classify_shared_array_buffer(buffer: &v8::SharedArrayBuffer) -> BufferKind {
    BufferKind {
        shared: true,
        resizable: buffer.get_backing_store().is_resizable_by_user_javascript(),
        detached: false,
    }
}

/// Classifies an `ArrayBuffer`, including the uncast handle returned by
/// `v8::ArrayBufferView::buffer()` when the backing buffer is actually a
/// `SharedArrayBuffer`.
pub fn classify_array_buffer(buffer: v8::Local<'_, v8::ArrayBuffer>) -> BufferKind {
    let value: v8::Local<'_, v8::Value> = buffer.into();
    if let Ok(shared) = v8::Local::<v8::SharedArrayBuffer>::try_from(value) {
        return classify_shared_array_buffer(&shared);
    }
    BufferKind {
        shared: false,
        resizable: buffer.is_resizable_by_user_javascript(),
        detached: buffer.was_detached(),
    }
}

/// Classifies an `ArrayBufferView`'s underlying buffer without materializing
/// an `ArrayBuffer` for small on-heap `TypedArray`s.
pub fn classify_view(scope: &v8::PinScope<'_, '_, ()>, view: &v8::ArrayBufferView) -> BufferKind {
    if !view.has_buffer() {
        // On-heap small TypedArrays are never shared, resizable, or detached.
        return BufferKind {
            shared: false,
            resizable: false,
            detached: false,
        };
    }
    let Some(buffer) = view.buffer(scope) else {
        return BufferKind {
            shared: false,
            resizable: false,
            detached: true,
        };
    };
    classify_array_buffer(buffer)
}

/// The bytes of a store that isn't shared, a resizable `ArrayBuffer`'s too,
/// which `BackingStore`'s own `Deref` gives none of: script may shrink it, and
/// V8 then takes the pages away.
///
/// # Safety
///
/// `store` isn't shared, and no script runs while the slice is borrowed: only
/// script resizes a buffer, on the thread of the one isolate that has it.
unsafe fn unshared_bytes(store: &v8::BackingStore) -> &[Cell<u8>] {
    debug_assert!(!store.is_shared(), "a shared store is read atomically");
    // SAFETY: no script runs, so nothing shrinks it, as the caller promises.
    unsafe { store.as_slice_unchecked() }
}

/// Copies `len` bytes starting at `offset` from `store`.
///
/// Returns `None` if `offset + len` overflows or exceeds `store.byte_length()`,
/// or if `len > 0` and `store.data()` is null. Uses relaxed `AtomicU8` loads
/// when `store.is_shared()` so no Rust slice reference aliases shared memory.
pub fn copy_backing_store_bytes(
    store: &v8::BackingStore,
    offset: usize,
    len: usize,
) -> Option<Vec<u8>> {
    let byte_len = store.byte_length();
    let end = offset.checked_add(len)?;
    if end > byte_len {
        return None;
    }
    if len == 0 {
        return Some(Vec::new());
    }
    if !store.is_shared() {
        // SAFETY: as `unshared_bytes` asks: only bytes are read while the
        // slice is borrowed.
        let bytes = unsafe { unshared_bytes(store) };
        return Some(bytes.get(offset..end)?.iter().map(Cell::get).collect());
    }
    let base = store.data()?.as_ptr().cast::<u8>();
    // SAFETY: `offset <= end <= byte_len`, so `base.add(offset)` lies within
    // the backing store's live committed allocation (which cannot be freed
    // while `store` is borrowed, and V8's `BackingStore::GrowInPlace` never
    // moves or shrinks a shared backing store).
    let start = unsafe { base.add(offset) };
    let mut out = vec![0u8; len];
    for (i, dst) in out.iter_mut().enumerate() {
        // SAFETY: `i < len` and `offset + len <= byte_len`, so `start.add(i)`
        // points to a committed byte of `store`. `AtomicU8` has size 1 and
        // alignment 1; relaxed atomic loads avoid constructing `&[u8]` or
        // `&[Cell<u8>]` over memory concurrently mutated by other threads.
        let atom = unsafe { AtomicU8::from_ptr(start.add(i)) };
        *dst = atom.load(Ordering::Relaxed);
    }
    Some(out)
}

/// Writes `src` starting at `offset` into `store`.
///
/// Returns `false` if `offset + src.len()` overflows or exceeds
/// `store.byte_length()`, or if `!src.is_empty()` and `store.data()` is null.
/// Uses relaxed `AtomicU8` stores when `store.is_shared()` so no Rust slice
/// reference aliases shared memory.
pub fn write_backing_store_bytes(store: &v8::BackingStore, offset: usize, src: &[u8]) -> bool {
    let byte_len = store.byte_length();
    let Some(end) = offset.checked_add(src.len()) else {
        return false;
    };
    if end > byte_len {
        return false;
    }
    if src.is_empty() {
        return true;
    }
    if !store.is_shared() {
        // SAFETY: as `unshared_bytes` asks: only bytes are written while the
        // slice is borrowed.
        let bytes = unsafe { unshared_bytes(store) };
        let Some(slice) = bytes.get(offset..end) else {
            return false;
        };
        for (cell, &byte) in slice.iter().zip(src) {
            cell.set(byte);
        }
        return true;
    }
    let Some(data) = store.data() else {
        return false;
    };
    let base = data.as_ptr().cast::<u8>();
    // SAFETY: `offset <= end <= byte_len`, so `base.add(offset)` lies within
    // the backing store's live committed allocation (which cannot be freed
    // while `store` is borrowed, and V8's `BackingStore::GrowInPlace` never
    // moves or shrinks a shared backing store).
    let start = unsafe { base.add(offset) };
    for (i, &byte) in src.iter().enumerate() {
        // SAFETY: `i < src.len()` and `offset + src.len() <= byte_len`, so
        // `start.add(i)` points to a committed byte of `store`. `AtomicU8` has
        // size 1 and alignment 1; relaxed atomic stores avoid constructing
        // `&mut [u8]` or `&[Cell<u8>]` over memory concurrently accessed by
        // other threads.
        let atom = unsafe { AtomicU8::from_ptr(start.add(i)) };
        atom.store(byte, Ordering::Relaxed);
    }
    true
}

/// Fast-path check without a `CallbackScope` (safe under `NoGc` / `InfoNoGc`):
/// returns `Some(view.byte_length())` when `view` is guaranteed unshared,
/// fixed-length, and live.
///
/// Returns `None` for shared, resizable, or zero-length views (including
/// detached or out-of-bounds views over a resizable `ArrayBuffer`, whose
/// `BackingStore` no longer carries the resizable bit) so callers fall back
/// to [`classify_view`] with a scope. For live unshared `ArrayBuffer`s V8
/// mirrors `BackingStore::is_resizable_by_js()` directly onto `JSArrayBuffer`
/// (`wasm-objects.cc` only overrides the bit for shared buffers).
pub fn fixed_unshared_view_byte_length(view: &v8::ArrayBufferView) -> Option<usize> {
    let len = view.byte_length();
    if !view.has_buffer() {
        return Some(len);
    }
    if len == 0 {
        return None;
    }
    let store = view.get_backing_store()?;
    (!store.is_shared() && !store.is_resizable_by_user_javascript()).then_some(len)
}

/// Borrows `view`'s current bytes without allocating on V8's heap (safe under
/// `NoGc` / `InfoNoGc`).
///
/// Small on-heap `TypedArray`s are copied to a stack buffer; off-heap unshared
/// views are lent in place; off-heap shared views are copied atomically into a
/// temporary `Vec<u8>` so `f` never receives a `&[u8]` aliasing shared memory.
pub fn with_view_bytes<R>(view: &v8::ArrayBufferView, f: impl FnOnce(&[u8]) -> R) -> R {
    if view.has_buffer()
        && let Some(store) = view.get_backing_store()
        && store.is_shared()
    {
        let copied = copy_backing_store_bytes(&store, view.byte_offset(), view.byte_length())
            .unwrap_or_default();
        return f(&copied);
    }
    let mut storage = [0u8; v8::TYPED_ARRAY_MAX_SIZE_IN_HEAP];
    f(view.get_contents(&mut storage))
}

/// As [`with_view_bytes`], those of `view`'s bytes that are `range`, of a shared view no
/// more than these being copied. None if there aren't as many.
pub fn with_view_range<R>(
    view: &v8::ArrayBufferView,
    range: Range<usize>,
    f: impl FnOnce(&[u8]) -> R,
) -> Option<R> {
    if view.has_buffer()
        && let Some(store) = view.get_backing_store()
        && store.is_shared()
    {
        if range.end > view.byte_length() {
            return None;
        }
        let start = view.byte_offset().checked_add(range.start)?;
        return copy_backing_store_bytes(&store, start, range.len()).map(|copied| f(&copied));
    }
    let mut storage = [0u8; v8::TYPED_ARRAY_MAX_SIZE_IN_HEAP];
    view.get_contents(&mut storage).get(range).map(f)
}

/// A backing store of `bytes`' own copy. V8's sandbox holds every buffer's
/// bytes, so nothing of ours can be handed over to be one: they are collected
/// outside and copied once, as Blink's `fetch` and `XMLHttpRequest` do.
///
/// V8 allocates it, and ends the process if it can't, after a GC.
pub fn new_backing_store(
    isolate: &mut v8::Isolate,
    bytes: &[u8],
) -> v8::SharedRef<v8::BackingStore> {
    // SAFETY: nothing reads the store before all of it is written, below.
    let store = unsafe {
        v8::ArrayBuffer::new_backing_store_uninitialized(
            isolate,
            bytes.len(),
            v8::BackingStoreOnFailureMode::OutOfMemory,
        )
    }
    .expect("V8 ends the process rather than give none");
    if let Some(data) = store.data() {
        // SAFETY: the store is `bytes.len()` bytes long, new and no one
        // else's, so `bytes` isn't in it.
        unsafe {
            data.cast::<u8>()
                .copy_from_nonoverlapping(NonNull::from(bytes).cast(), bytes.len())
        };
    }
    store.make_shared()
}

/// An `ArrayBuffer` of `bytes`' own copy (`new_backing_store`).
pub fn new_array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: &[u8],
) -> v8::Local<'s, v8::ArrayBuffer> {
    let store = new_backing_store(scope, bytes);
    v8::ArrayBuffer::with_backing_store(scope, &store)
}

/// Allocates a resizable standalone `v8::BackingStore` with initial contents
/// `bytes` and capacity `max_byte_length`.
///
/// Requires an entered `&v8::Isolate` (V8 reads `IsolateGroup::current()` when
/// `V8_ENABLE_SANDBOX` is enabled). Returns `None` if `bytes.len() >
/// max_byte_length`; callers must enforce a policy cap on `max_byte_length`
/// before calling, because V8's `NewResizableBackingStore` aborts on page
/// reservation failure.
pub fn new_resizable_backing_store(
    _isolate: &v8::Isolate,
    bytes: &[u8],
    max_byte_length: usize,
) -> Option<v8::SharedRef<v8::BackingStore>> {
    if bytes.len() > max_byte_length {
        return None;
    }
    let store =
        v8::ArrayBuffer::new_resizable_backing_store(bytes.len(), max_byte_length).make_shared();
    if !write_backing_store_bytes(&store, 0, bytes) {
        return None;
    }
    Some(store)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::*;
    use crate::{ScriptState, V8PerIsolateData};

    fn with_context<R>(f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R) -> R {
        crate::initialize();
        let mut data = V8PerIsolateData::new();
        let state = ScriptState::new(&mut data);
        v8::scope!(let scope, data.isolate());
        let context = v8::Local::new(scope, state.context());
        let scope = &mut v8::ContextScope::new(scope, context);
        f(scope)
    }

    fn eval<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> v8::Local<'s, v8::Value> {
        let code = v8::String::new(scope, source).expect("script string");
        let script = v8::Script::compile(scope, code, None).expect("script compiles");
        script.run(scope).expect("test script succeeds")
    }

    #[test]
    fn a_range_of_a_view_is_of_its_own_bytes() {
        with_context(|scope| {
            // On V8's heap, off it, a part of a buffer, and a part of a shared one.
            for view in [
                "new Uint8Array([10, 11, 12, 13])",
                "new Uint8Array(new Uint8Array([10, 11, 12, 13]).buffer)",
                "new Uint8Array([8, 9, 10, 11, 12, 13, 14]).subarray(2, 6)",
                "(() => {
                    const one = { initial: 1, maximum: 1, shared: true };
                    const all = new Uint8Array(new WebAssembly.Memory(one).buffer);
                    all.set([8, 9, 10, 11, 12, 13, 14]);
                    return all.subarray(2, 6);
                })()",
            ] {
                let value = eval(scope, view);
                let value = v8::Local::<v8::ArrayBufferView>::try_from(value).unwrap();
                let bytes = |range| with_view_range(&value, range, <[u8]>::to_vec);
                assert_eq!(bytes(0..4), Some(vec![10, 11, 12, 13]), "{view}");
                assert_eq!(bytes(1..3), Some(vec![11, 12]), "{view}");
                assert_eq!(bytes(4..4), Some(vec![]), "{view}");
                // The buffer has more, but the view hasn't.
                assert_eq!(bytes(3..5), None, "{view}");
                assert_eq!(bytes(5..5), None, "{view}");
            }
        });
    }

    #[test]
    fn classifies_buffers_and_views_without_materializing_on_heap() {
        with_context(|scope| {
            let fixed_ab = eval(scope, "new ArrayBuffer(8)");
            let fixed_ab = v8::Local::<v8::ArrayBuffer>::try_from(fixed_ab).unwrap();
            assert_eq!(
                classify_array_buffer(fixed_ab),
                BufferKind {
                    shared: false,
                    resizable: false,
                    detached: false,
                }
            );

            let detached_fixed = eval(
                scope,
                "(() => { const b = new ArrayBuffer(8); b.transfer(); return b; })()",
            );
            let detached_fixed = v8::Local::<v8::ArrayBuffer>::try_from(detached_fixed).unwrap();
            assert_eq!(
                classify_array_buffer(detached_fixed),
                BufferKind {
                    shared: false,
                    resizable: false,
                    detached: true,
                }
            );

            let rab = eval(scope, "new ArrayBuffer(8, { maxByteLength: 32 })");
            let rab = v8::Local::<v8::ArrayBuffer>::try_from(rab).unwrap();
            assert_eq!(rab.max_byte_length(), 32);
            assert_eq!(
                classify_array_buffer(rab),
                BufferKind {
                    shared: false,
                    resizable: true,
                    detached: false,
                }
            );

            // Detached resizable ArrayBuffer must stay `resizable: true`.
            let detached_rab = eval(
                scope,
                "(() => { const b = new ArrayBuffer(8, { maxByteLength: 32 }); b.transfer(); return b; })()",
            );
            let detached_rab = v8::Local::<v8::ArrayBuffer>::try_from(detached_rab).unwrap();
            assert_eq!(
                classify_array_buffer(detached_rab),
                BufferKind {
                    shared: false,
                    resizable: true,
                    detached: true,
                }
            );

            // Detached view over a resizable ArrayBuffer also stays `resizable: true`.
            let detached_rab_view = eval(
                scope,
                "(() => { const b = new ArrayBuffer(8, { maxByteLength: 32 }); const v = new Uint8Array(b); b.transfer(); return v; })()",
            );
            let detached_rab_view =
                v8::Local::<v8::ArrayBufferView>::try_from(detached_rab_view).unwrap();
            assert_eq!(
                classify_view(scope, &detached_rab_view),
                BufferKind {
                    shared: false,
                    resizable: true,
                    detached: true,
                }
            );

            // Small TypedArray must not gain a materialized buffer when classified
            // (with `v8_typed_array_max_size_in_heap = 0`, V8 starts it off-heap).
            let small = eval(scope, "new Uint8Array(4)");
            let small = v8::Local::<v8::ArrayBufferView>::try_from(small).unwrap();
            let had_buffer = small.has_buffer();
            assert_eq!(fixed_unshared_view_byte_length(&small), Some(4));
            assert_eq!(
                classify_view(scope, &small),
                BufferKind {
                    shared: false,
                    resizable: false,
                    detached: false,
                }
            );
            assert_eq!(small.has_buffer(), had_buffer);

            let empty_view = eval(scope, "new Uint8Array(0)");
            let empty_view = v8::Local::<v8::ArrayBufferView>::try_from(empty_view).unwrap();
            assert_eq!(
                fixed_unshared_view_byte_length(&empty_view),
                (!empty_view.has_buffer()).then_some(0)
            );
            let live_rab_view = eval(
                scope,
                "new Uint8Array(new ArrayBuffer(8, { maxByteLength: 32 }))",
            );
            let live_rab_view = v8::Local::<v8::ArrayBufferView>::try_from(live_rab_view).unwrap();
            assert_eq!(fixed_unshared_view_byte_length(&live_rab_view), None);
            assert_eq!(fixed_unshared_view_byte_length(&detached_rab_view), None);

            // Fixed and growable SharedArrayBuffer (accessed via Wasm when per-context SAB is off).
            let sab = eval(
                scope,
                "(() => { const SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor; return new SAB(16); })()",
            );
            let sab = v8::Local::<v8::SharedArrayBuffer>::try_from(sab).unwrap();
            assert_eq!(sab.max_byte_length(), 16);
            assert_eq!(
                classify_shared_array_buffer(&sab),
                BufferKind {
                    shared: true,
                    resizable: false,
                    detached: false,
                }
            );

            let sab_view = eval(
                scope,
                "(() => { const SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor; return new Uint8Array(new SAB(16), 2, 4); })()",
            );
            let sab_view = v8::Local::<v8::ArrayBufferView>::try_from(sab_view).unwrap();
            assert_eq!(fixed_unshared_view_byte_length(&sab_view), None);
            assert_eq!(
                classify_view(scope, &sab_view),
                BufferKind {
                    shared: true,
                    resizable: false,
                    detached: false,
                }
            );

            let gsab_view = eval(
                scope,
                "(() => { const SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor; return new DataView(new SAB(8, { maxByteLength: 64 })); })()",
            );
            let gsab_view = v8::Local::<v8::ArrayBufferView>::try_from(gsab_view).unwrap();
            assert_eq!(
                classify_view(scope, &gsab_view),
                BufferKind {
                    shared: true,
                    resizable: true,
                    detached: false,
                }
            );
        });
    }

    #[test]
    fn backing_store_copy_write_bounds_and_resizable_round_trip() {
        with_context(|scope| {
            // Empty backing store (`data()` may be null).
            let empty = v8::ArrayBuffer::new_backing_store(scope, 0).make_shared();
            assert_eq!(copy_backing_store_bytes(&empty, 0, 0), Some(Vec::new()));
            assert_eq!(copy_backing_store_bytes(&empty, 1, 0), None);
            assert_eq!(copy_backing_store_bytes(&empty, 0, 1), None);
            assert_eq!(copy_backing_store_bytes(&empty, usize::MAX, 1), None);
            assert!(write_backing_store_bytes(&empty, 0, &[]));
            assert!(!write_backing_store_bytes(&empty, 1, &[]));
            assert!(!write_backing_store_bytes(&empty, 0, &[1]));
            assert!(!write_backing_store_bytes(&empty, usize::MAX, &[1]));

            // Resizable backing store rejects len > max and preserves bytes + max_byte_length.
            assert!(new_resizable_backing_store(scope, &[1, 2, 3], 2).is_none());
            let store = new_resizable_backing_store(scope, &[10, 20, 30, 40], 128).unwrap();
            assert!(store.is_resizable_by_user_javascript());
            assert_eq!(store.byte_length(), 4);
            assert_eq!(store.max_byte_length(), 128);
            assert_eq!(copy_backing_store_bytes(&store, 1, 2), Some(vec![20, 30]));
            assert!(write_backing_store_bytes(&store, 1, &[99, 88]));
            assert_eq!(
                copy_backing_store_bytes(&store, 0, 4),
                Some(vec![10, 99, 88, 40])
            );
            assert_eq!(copy_backing_store_bytes(&store, 3, 2), None);
            assert!(!write_backing_store_bytes(&store, 3, &[1, 2]));
        });
    }

    #[test]
    fn shared_backing_store_concurrent_atomic_read_write_and_with_view_bytes() {
        with_context(|scope| {
            let store = v8::SharedArrayBuffer::new_backing_store(scope, 64).make_shared();
            assert!(store.is_shared());
            assert_eq!(copy_backing_store_bytes(&store, 65, 0), None);
            assert!(!write_backing_store_bytes(&store, 65, &[]));
            assert_eq!(copy_backing_store_bytes(&store, 0, 0), Some(Vec::new()));
            assert!(write_backing_store_bytes(&store, 0, &[]));

            let sab = v8::SharedArrayBuffer::with_backing_store(scope, &store);
            let global = scope.get_current_context().global(scope);
            let key = v8::String::new(scope, "__sab").unwrap();
            global.set(scope, key.into(), sab.into()).unwrap();
            let view = eval(scope, "new Uint8Array(__sab, 4, 8)");
            let view = v8::Local::<v8::ArrayBufferView>::try_from(view).unwrap();
            assert!(write_backing_store_bytes(
                &store,
                4,
                &[1, 2, 3, 4, 5, 6, 7, 8]
            ));
            let seen = with_view_bytes(&view, <[u8]>::to_vec);
            assert_eq!(seen, vec![1, 2, 3, 4, 5, 6, 7, 8]);

            let writer_store = store.clone();
            let barrier = Arc::new(Barrier::new(2));
            let writer_barrier = barrier.clone();
            let handle = std::thread::spawn(move || {
                writer_barrier.wait();
                let mut payload = [0u8; 64];
                for round in 0u8..200 {
                    payload.fill(round);
                    assert!(write_backing_store_bytes(&writer_store, 0, &payload));
                }
            });
            barrier.wait();
            for _ in 0..200 {
                let snap = copy_backing_store_bytes(&store, 0, 64).unwrap();
                assert_eq!(snap.len(), 64);
            }
            handle.join().unwrap();
            assert_eq!(
                copy_backing_store_bytes(&store, 0, 64).unwrap(),
                vec![199u8; 64]
            );
        });
    }
}

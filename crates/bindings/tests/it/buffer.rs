//! Buffers with bytes of ours (`new_backing_store`, `new_array_buffer`): a
//! copy of all of them, in memory V8 allocated. And that memory, from our
//! allocator in V8's sandbox: zeros when it was used before, and each buffer's
//! its own on many threads.

use std::collections::HashSet;
use std::sync::mpsc;

use bindings::{
    V8PerIsolateData, copy_backing_store_bytes, new_array_buffer, new_backing_store,
    write_backing_store_bytes,
};

/// Bytes with no two neighbours the same, nor any two runs of 251.
fn bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8 ^ 0x5a).collect()
}

#[test]
fn a_new_buffer_has_a_copy_of_all_its_bytes() {
    let mut data = V8PerIsolateData::new();
    let isolate = data.isolate();
    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    // About the allocator's granules (64 bytes) and chunks (1 MiB).
    for len in [0, 1, 7, 63, 64, 65, 4096, (1 << 20) - 1, (1 << 20) + 1] {
        let mut given = bytes(len);
        let buffer = new_array_buffer(scope, &given);
        assert_eq!(buffer.byte_length(), len);
        assert!(!buffer.is_resizable_by_user_javascript());
        // The buffer's own, whatever is done to those given.
        let want = given.clone();
        given.fill(0);
        let store = buffer.get_backing_store();
        assert!(!store.is_shared());
        assert_eq!(copy_backing_store_bytes(&store, 0, len).unwrap(), want);
    }
}

#[test]
fn a_store_outlives_the_buffer_it_is_for() {
    let mut data = V8PerIsolateData::new();
    let isolate = data.isolate();
    let given = bytes(300);
    let store = new_backing_store(isolate, &given);
    {
        v8::scope!(let scope, isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let buffer = v8::ArrayBuffer::with_backing_store(scope, &store);
        assert_eq!(buffer.byte_length(), 300);
    }
    isolate.request_garbage_collection_for_testing(v8::GarbageCollectionType::Full);
    assert_eq!(copy_backing_store_bytes(&store, 0, 300).unwrap(), given);
}

/// Where a store's bytes are.
fn address(store: &v8::BackingStore) -> usize {
    store.data().expect("not empty").addr().get()
}

#[test]
fn a_buffer_is_zeros_where_another_was() {
    let mut data = V8PerIsolateData::new();
    let isolate = data.isolate();
    // Small, a page's, an image's, more than is committed at once.
    for len in [65, 5000, 64 << 10, 777_777, 3 << 20, (9 << 20) + 5] {
        let mut used = HashSet::new();
        let mut again = 0;
        for _ in 0..8 {
            let stores: Vec<_> = (0..3)
                .map(|_| v8::ArrayBuffer::new_backing_store(isolate, len).make_shared())
                .collect();
            for store in &stores {
                assert!(address(store).is_multiple_of(64));
                again += usize::from(!used.insert(address(store)));
                assert_eq!(
                    copy_backing_store_bytes(store, 0, len).unwrap(),
                    vec![0; len]
                );
                assert!(write_backing_store_bytes(store, 0, &vec![0xff; len]));
            }
        }
        assert!(again > 0, "{len}: none was where another had been");
    }
}

#[test]
fn threads_buffers_are_apart_and_any_thread_frees_them() {
    const THREADS: usize = 6;
    let (stores, freed): (Vec<_>, Vec<_>) = (0..THREADS)
        .map(|_| mpsc::sync_channel::<(v8::SharedRef<v8::BackingStore>, u8)>(16))
        .unzip();
    std::thread::scope(|scope| {
        for (index, given) in freed.into_iter().enumerate() {
            // The next thread's to check and free, half of what is made.
            let next = stores[(index + 1) % THREADS].clone();
            scope.spawn(move || {
                let mut data = V8PerIsolateData::new();
                let isolate = data.isolate();
                let mark = 1 + index as u8;
                let check = |(store, mark): (v8::SharedRef<v8::BackingStore>, u8)| {
                    let bytes = copy_backing_store_bytes(&store, 0, store.byte_length()).unwrap();
                    assert!(bytes.iter().all(|&byte| byte == mark), "{mark}");
                };
                let mut kept = Vec::new();
                for round in 0..3000usize {
                    let len = 1 + round * 7919 % if round % 50 == 0 { 3 << 20 } else { 20_000 };
                    let store = v8::ArrayBuffer::new_backing_store(isolate, len).make_shared();
                    assert!(write_backing_store_bytes(&store, 0, &vec![mark; len]));
                    if round % 2 == 0 {
                        // (Full: the other side is as far behind. Its own then.)
                        if let Err(mpsc::TrySendError::Full(store)) = next.try_send((store, mark)) {
                            kept.push(store);
                        }
                    } else {
                        kept.push((store, mark));
                    }
                    if kept.len() > 40 {
                        check(kept.swap_remove(round % 40));
                    }
                    if let Ok(store) = given.try_recv() {
                        check(store);
                    }
                }
                drop(next);
                kept.into_iter().for_each(check);
                given.try_iter().for_each(check);
            });
        }
        drop(stores);
    });
}

#[test]
fn a_buffer_no_shard_has_room_for_is_an_exception() {
    let mut data = V8PerIsolateData::new();
    let isolate = data.isolate();
    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let source = "let thrown;
                  try { new ArrayBuffer(2 ** 32 + 1) } catch (error) { thrown = error }
                  thrown instanceof RangeError && new Uint8Array(2 ** 20).length === 2 ** 20";
    let source = v8::String::new(scope, source).unwrap();
    let script = v8::Script::compile(scope, source, None).unwrap();
    assert!(script.run(scope).unwrap().is_true());
}

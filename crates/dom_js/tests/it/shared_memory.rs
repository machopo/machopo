//! A `SharedArrayBuffer` serialized (HTML's `StructuredSerializeInternal`
//! and `StructuredDeserialize`): shared, its memory the same, from a realm
//! with the cross-origin isolated capability; a `DataCloneError` from
//! another, and for storage, as Chrome has it (its messages).

use crate::conditional_features::page;
use crate::frames::{log, run};

/// `structuredClone` in a cross-origin isolated realm gives a new
/// `SharedArrayBuffer` of the same memory; a history's state, which is
/// stored, can't be one.
#[test]
fn an_isolated_realm_shares_memory_and_stores_none() {
    let mut engine = page(true);
    run(
        &mut engine,
        "const memory = new SharedArrayBuffer(8);
         const copy = structuredClone(memory);
         new Int32Array(copy)[1] = 7;
         log.push(copy instanceof SharedArrayBuffer, copy !== memory, new Int32Array(memory)[1]);
         try { history.pushState(memory, ''); } catch (e) { log.push(e.name, e.message); }",
    );
    assert_eq!(
        log(&mut engine),
        "true / true / 7 / DataCloneError / A SharedArrayBuffer can not be serialized for storage."
    );
}

/// Each `SharedArrayBuffer` of a message is shared as itself: two in one
/// message, each copy of its own memory.
#[test]
fn each_shared_buffer_is_its_own() {
    let mut engine = page(true);
    run(
        &mut engine,
        "const a = new SharedArrayBuffer(4), b = new SharedArrayBuffer(4);
         const [x, y] = structuredClone([a, b]);
         new Int32Array(x)[0] = 3;
         new Int32Array(y)[0] = 9;
         log.push(new Int32Array(a)[0], new Int32Array(b)[0]);",
    );
    assert_eq!(log(&mut engine), "3 / 9");
}

/// A realm without the capability shares no memory: a shared
/// `WebAssembly.Memory`'s buffer, which it has, can't be cloned or posted.
#[test]
fn a_realm_without_the_capability_shares_none() {
    let mut engine = page(false);
    run(
        &mut engine,
        "const memory = new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer;
         for (const share of [() => structuredClone(memory), () => postMessage(memory, '*'),
                              () => new MessageChannel().port1.postMessage(memory)]) {
           try { share(); log.push('shared'); } catch (e) { log.push(e.name, e.message); }
         }",
    );
    let refused = "DataCloneError / SharedArrayBuffer transfer requires self.crossOriginIsolated.";
    assert_eq!(
        log(&mut engine),
        format!("{refused} / {refused} / {refused}")
    );
}

//! Multiple V8 inspector context groups in a single isolate: each local root
//! owns its own context group, default context, and rejection tracking.

use bindings::{ScriptState, V8PerIsolateData};
use serde_json::json;

use crate::devtools_session::Session;

fn register_context(
    data: &mut V8PerIsolateData,
    state: &ScriptState,
    context_group: i32,
    origin: &str,
    frame_id: &str,
) {
    let isolate = data.isolate();
    v8::scope_with_context!(let scope, isolate, state.context());
    let context = scope.get_current_context();
    bindings::devtools::context_created(
        scope,
        context,
        context_group,
        origin,
        Some(frame_id),
        true,
    );
}

#[test]
fn separate_context_groups_have_independent_default_contexts_and_clearing() {
    let mut data = V8PerIsolateData::new();
    let state_a = ScriptState::new(&mut data);
    let state_b = ScriptState::new(&mut data);
    state_a
        .evaluate_classic_script(&mut data, "globalThis.tag = 'root-a';")
        .unwrap();
    state_b
        .evaluate_classic_script(&mut data, "globalThis.tag = 'root-b';")
        .unwrap();

    register_context(&mut data, &state_a, 1, "https://a.test", "frame-a");
    register_context(&mut data, &state_b, 2, "https://b.test", "frame-b");

    let mut session_a = Session::attach_to(&mut data, "session-a", 1);
    let mut session_b = Session::attach_to(&mut data, "session-b", 2);
    session_a.call(&mut data, "Runtime.enable", json!({}));
    session_b.call(&mut data, "Runtime.enable", json!({}));
    let _ = session_a.take_messages();
    let _ = session_b.take_messages();

    // `Runtime.evaluate` without `contextId` uses each group's own default context.
    let eval_a = session_a.call(
        &mut data,
        "Runtime.evaluate",
        json!({ "expression": "tag" }),
    );
    let eval_b = session_b.call(
        &mut data,
        "Runtime.evaluate",
        json!({ "expression": "tag" }),
    );
    assert_eq!(eval_a["result"]["value"], "root-a");
    assert_eq!(eval_b["result"]["value"], "root-b");
    let _ = session_a.take_messages();
    let _ = session_b.take_messages();

    // Clearing context group 1 clears only group 1, leaving group 2 intact.
    bindings::devtools::contexts_cleared(data.isolate(), 1);
    let cleared_a = session_a.take_messages();
    let cleared_b = session_b.take_messages();
    assert!(
        cleared_a
            .iter()
            .any(|msg| msg["method"] == "Runtime.executionContextsCleared"),
        "group 1 session receives executionContextsCleared: {cleared_a:?}"
    );
    assert!(
        !cleared_b
            .iter()
            .any(|msg| msg["method"] == "Runtime.executionContextsCleared"),
        "group 2 session must not be cleared: {cleared_b:?}"
    );

    // Group 2 still evaluates against its default context.
    let eval_b_after = session_b.call(
        &mut data,
        "Runtime.evaluate",
        json!({ "expression": "tag" }),
    );
    assert_eq!(eval_b_after["result"]["value"], "root-b");

    // Re-creating a fresh context in group 1 restores group 1 independently.
    let state_a2 = ScriptState::new(&mut data);
    state_a2
        .evaluate_classic_script(&mut data, "globalThis.tag = 'root-a-2';")
        .unwrap();
    register_context(&mut data, &state_a2, 1, "https://a.test", "frame-a");
    let eval_a2 = session_a.call(
        &mut data,
        "Runtime.evaluate",
        json!({ "expression": "tag" }),
    );
    assert_eq!(eval_a2["result"]["value"], "root-a-2");
    let eval_b_still = session_b.call(
        &mut data,
        "Runtime.evaluate",
        json!({ "expression": "tag" }),
    );
    assert_eq!(eval_b_still["result"]["value"], "root-b");
}

#[test]
fn clearing_one_context_group_keeps_other_groups_reported_rejections() {
    let mut data = V8PerIsolateData::new();
    let state_a = ScriptState::new(&mut data);
    let state_b = ScriptState::new(&mut data);
    register_context(&mut data, &state_a, 1, "https://a.test", "frame-a");
    register_context(&mut data, &state_b, 2, "https://b.test", "frame-b");

    let mut session_a = Session::attach_to(&mut data, "session-a", 1);
    let mut session_b = Session::attach_to(&mut data, "session-b", 2);
    session_a.call(&mut data, "Runtime.enable", json!({}));
    session_b.call(&mut data, "Runtime.enable", json!({}));
    let _ = session_a.take_messages();
    let _ = session_b.take_messages();

    state_a
        .evaluate_classic_script(&mut data, "globalThis.p = Promise.reject(new Error('a'));")
        .unwrap();
    state_b
        .evaluate_classic_script(&mut data, "globalThis.p = Promise.reject(new Error('b'));")
        .unwrap();
    data.perform_microtask_checkpoint();

    let rejected = data.take_rejected_promises();
    assert_eq!(rejected.len(), 2);
    for (index, item) in rejected.into_iter().enumerate() {
        let group = if index == 0 { 1 } else { 2 };
        let isolate = data.isolate();
        v8::scope_with_context!(let scope, isolate, &item.context);
        let context = scope.get_current_context();
        let promise = v8::Local::new(scope, &item.promise);
        let reason = v8::Local::new(scope, &item.reason);
        let id = bindings::devtools::exception_thrown(
            scope,
            context,
            "Uncaught (in promise)",
            "rejected",
            reason,
            "",
            0,
            0,
            None,
            0,
        )
        .unwrap();
        bindings::devtools::rejection_reported(scope, promise, group, id);
    }
    let _ = session_a.take_messages();
    let _ = session_b.take_messages();

    // Clear group 1 only; then attach a late `.catch()` in group 2.
    bindings::devtools::contexts_cleared(data.isolate(), 1);
    state_b
        .evaluate_classic_script(&mut data, "p.catch(() => {});")
        .unwrap();
    data.perform_microtask_checkpoint();

    let events_b = session_b.take_messages();
    assert!(
        events_b
            .iter()
            .any(|msg| msg["method"] == "Runtime.exceptionRevoked"),
        "group 2 rejection must still be revoked after group 1 cleared: {events_b:?}"
    );
}

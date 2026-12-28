//! Of `WebGLQuery` and `WebGLSync`.

use std::time::Duration;

use protocol::webgl::{QueryId, SyncId};

use super::*;

impl Page {
    fn is_done(&self, done: &[(Awaited, u32)]) {
        self.gpu.0.lock().unwrap().done = done.to_vec();
    }
}

#[test]
fn what_a_query_counts() {
    let mut page = Page::with_context_2();
    page.does(
        "var q = gl.createQuery();
         [q, q instanceof WebGLObject, q instanceof WebGLQuery, gl.isQuery(q), gl.isQuery(null)].join()",
        "[object WebGLQuery],true,true,false,false",
        &["CreateQuery { query: QueryId(1) }"],
    );
    page.eval(
        "var other = gl.createQuery();
         var who = query => query === q ? 'q' : query === other ? 'other' : query;
         var [any, about, written] = [gl.ANY_SAMPLES_PASSED, gl.ANY_SAMPLES_PASSED_CONSERVATIVE,
             gl.TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN];
         var current = () => [any, about, written].map(at => who(gl.getQuery(at, gl.CURRENT_QUERY))).join();
         0",
    );
    page.does("current()", ",,", &[]);
    // One of each kind at a time.
    page.does(
        "gl.beginQuery(about, q); gl.beginQuery(written, other); [gl.isQuery(q), current()].join()",
        "true,,q,other",
        &[
            "BeginQuery { target: 36202, query: QueryId(1) }",
            "BeginQuery { target: 35976, query: QueryId(2) }",
        ],
    );
    page.does(
        "gl.beginQuery(any, other); gl.endQuery(any);
         [gl.getError(), gl.getError(), gl.getQuery(any, 1), gl.getError(), current()].join()",
        "1282,0,,1280,,q,other",
        &[],
    );
    page.does(
        "gl.endQuery(about); current()",
        ",,other",
        &["EndQuery { target: 36202 }"],
    );
    page.does("gl.endQuery(about); gl.getError()", "1282", &[]);
    page.does(
        "gl.beginQuery(about, q); gl.deleteQuery(null); gl.deleteQuery(q); [current(), gl.isQuery(q)].join()",
        ",,other,false",
        &[
            "BeginQuery { target: 36202, query: QueryId(1) }",
            "EndQuery { target: 36202 }",
            "DeleteQuery { query: QueryId(1) }",
        ],
    );
    page.does(
        "gl.deleteQuery(other); [current(), gl.getError()].join()",
        ",,,0",
        &[
            "EndQuery { target: 35976 }",
            "DeleteQuery { query: QueryId(2) }",
        ],
    );
    for wrong in [
        "beginQuery(any, null)",
        "beginQuery(any, gl.createBuffer())",
        "getQueryParameter(null, 1)",
        "endQuery()",
    ] {
        let said = page.eval(&format!("gl.{wrong}"));
        assert!(said.starts_with("!TypeError"), "{wrong}: {said}");
    }
}

/// In a task after the one that ended it, at the earliest, and in that nothing changes.
#[test]
fn what_came_of_a_query() {
    let mut page = Page::with_context_2();
    page.eval(
        "var tells = value => `${value?.constructor.name} ${value}`, q = gl.createQuery();
         var result = () => [gl.QUERY_RESULT_AVAILABLE, gl.QUERY_RESULT].map(name =>
             tells(gl.getQueryParameter(q, name))).join(); 0",
    );
    let one = Awaited::Query(QueryId(1));
    page.is_done(&[(one, 1)]);
    page.does(
        "[result(), gl.getError()].join()",
        "undefined null,undefined null,1282",
        &[],
    );
    page.does(
        "gl.beginQuery(gl.ANY_SAMPLES_PASSED, q); gl.endQuery(gl.ANY_SAMPLES_PASSED); result()",
        "Boolean false,Number 0",
        &[
            "BeginQuery { target: 35887, query: QueryId(1) }",
            "EndQuery { target: 35887 }",
        ],
    );
    page.is_done(&[]);
    let asked = "done [Query(QueryId(1))]";
    for _ in 0..2 {
        page.does("result(); result()", "Boolean false,Number 0", &[asked]);
    }
    page.is_done(&[(one, 1)]);
    page.does("result()", "Boolean true,Number 1", &[asked]);
    page.does(
        "[result(), gl.getQueryParameter(q, 1), gl.getError()].join()",
        "Boolean true,Number 1,,1280",
        &[],
    );
}

#[test]
fn what_a_fence_tells() {
    let mut page = Page::with_context_2();
    page.does(
        "var s = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
         [s, s instanceof WebGLObject, s instanceof WebGLSync, gl.isSync(s), gl.isSync(null)].join()",
        "[object WebGLSync],true,true,true,false",
        &["FenceSync { fence: SyncId(1) }"],
    );
    page.does(
        "[gl.fenceSync(1, 0), gl.getError(), gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 1), gl.getError()].join()",
        ",1280,,1281",
        &[],
    );
    page.eval(
        "var parameters = () => ['OBJECT_TYPE', 'SYNC_CONDITION', 'SYNC_FLAGS', 'SYNC_STATUS'].map(name => {
             const value = gl.getSyncParameter(s, gl[name]);
             return ['SYNC_FENCE', 'SYNC_GPU_COMMANDS_COMPLETE', 'SIGNALED', 'UNSIGNALED']
                 .find(name => gl[name] === value) ?? value;
         }).join();
         var wait = (...of) => {
             const value = gl.clientWaitSync(s, ...of);
             return ['ALREADY_SIGNALED', 'TIMEOUT_EXPIRED', 'CONDITION_SATISFIED', 'WAIT_FAILED']
                 .find(name => gl[name] === value);
         }; 0",
    );
    page.is_done(&[]);
    let asked = "done [Fence(SyncId(1))]";
    page.does(
        "[parameters(), wait(0, 0)].join()",
        "SYNC_FENCE,SYNC_GPU_COMMANDS_COMPLETE,0,UNSIGNALED,TIMEOUT_EXPIRED",
        &[asked],
    );
    // Whoever waits for longer is wrong, as is any number that isn't 0 of WebIDL's.
    for (of, error) in [
        ("0, 1", 1282),
        ("0, -1", 1282),
        ("2, 0", 1281),
        ("0, 2 ** 64 - 2048", 1282),
    ] {
        page.does(
            &format!("[wait({of}), gl.getError()].join()"),
            &format!("WAIT_FAILED,{error}"),
            &[],
        );
    }
    page.is_done(&[(Awaited::Fence(SyncId(1)), 1)]);
    page.does(
        "[wait(gl.SYNC_FLUSH_COMMANDS_BIT, 2 ** 64), wait(0, 0.5), gl.getError()].join()",
        "CONDITION_SATISFIED,ALREADY_SIGNALED,0",
        &[asked],
    );
    page.does(
        "parameters()",
        "SYNC_FENCE,SYNC_GPU_COMMANDS_COMPLETE,0,SIGNALED",
        &[],
    );
    page.does(
        "[gl.waitSync(s, 0, gl.TIMEOUT_IGNORED), gl.getError(), gl.waitSync(s, 0, 0), gl.getError(),
          gl.waitSync(s, 1, -1), gl.getError(), gl.getSyncParameter(s, 1), gl.getError()].join()",
        ",0,,1281,,1281,,1280",
        &[],
    );
    page.does(
        "gl.deleteSync(null); gl.deleteSync(s); [gl.isSync(s), wait(0, 0), gl.getError()].join()",
        "false,WAIT_FAILED,1282",
        &["DeleteSync { fence: SyncId(1) }"],
    );
    for wrong in [
        "clientWaitSync(null, 0, 0)",
        "waitSync(gl.createQuery(), 0, 0)",
        "getSyncParameter(null, 1)",
        "fenceSync(1)",
    ] {
        let said = page.eval(&format!("gl.{wrong}"));
        assert!(said.starts_with("!TypeError"), "{wrong}: {said}");
    }
}

/// Those that count on are kept, though the page let go of them.
#[test]
fn queries_that_count_are_kept() {
    let mut page = Page::with_context_2();
    page.eval(
        "gl.beginQuery(gl.ANY_SAMPLES_PASSED, gl.createQuery());
         gl.beginQuery(gl.TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN, gl.createQuery());
         for (let i = 0; i < 100; i++) gl.createQuery(); 0",
    );
    page.told();
    let mut deleted = Vec::new();
    // A GC may free what it found on a thread of its own, after it.
    let end = Instant::now() + Duration::from_secs(30);
    while deleted.len() < 50 && Instant::now() < end {
        page.eval("gc(); gl.isContextLost()");
        deleted.extend(page.told());
    }
    assert!(deleted.len() >= 50, "{deleted:?}");
    for number in 1..=2 {
        let one = format!("DeleteQuery {{ query: QueryId({number}) }}");
        assert!(!deleted.contains(&one), "{one}");
    }
}

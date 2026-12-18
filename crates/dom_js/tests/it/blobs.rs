//! File API's `Blob` from script: its constructor's parts and options,
//! `size`, `type`, `slice()`, and reading its bytes.

use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, ScriptEngine};

/// What `source` pushed to `log`, joined with ` / `, its microtasks and
/// then its tasks run (a read settles in a task).
fn run(source: &str) -> String {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    engine
        .create_window(engine.top_frame(), "https://example.test/", Instant::now())
        .expect("a window");
    let run = |engine: &mut crate::TestEngine, source: &str| {
        engine.run_classic_script(
            engine.top_frame(),
            &ClassicScript {
                source,
                url: "https://example.test/",
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
    };
    run(
        &mut engine,
        "var log = [];
         var error = f => {
             try { f(); return 'no error'; } catch (e) { return e.constructor.name; }
         };",
    );
    run(&mut engine, source);
    engine.perform_microtask_checkpoint();
    engine.run_due_tasks();
    run(
        &mut engine,
        "testRunner.reportHarnessResults(log.join(' / '))",
    );
    engine.take_harness_results().expect("reported")
}

/// Its parts' bytes in order: a string's UTF-8 (lone surrogates U+FFFD),
/// a buffer's or a view's as they were, a blob's, each converted as the
/// parts are iterated (what converting one runs changes what comes
/// after); a string's line endings
/// native with `endings: 'native'`. Its type lowercased, or empty with a
/// character outside U+0020 to U+007E. Parts that aren't an iterable
/// object (a string isn't one), or an `endings` that isn't one, a
/// `TypeError`.
#[test]
fn constructor() {
    // `a\r\nb\rc` with native line endings: `\r\n` on Windows, `\n` elsewhere.
    let native_size = if cfg!(windows) { 7 } else { 5 };
    assert_eq!(
        run("var empty = new Blob();
             log.push(typeof Blob, String(empty), empty.size, JSON.stringify(empty.type));
             var buffer = new Uint8Array([1, 2, 3, 4]).buffer;
             var b = new Blob(['ab', new Uint8Array(buffer, 1, 2), new Blob(['\\u00e9']), buffer, '\\ud800'],
                              {type: 'Text/Plain;Charset=UTF-8'});
             log.push(b.size, b.type);
             b.arrayBuffer().then(bytes => log.push(Array.from(new Uint8Array(bytes)).join()));
             log.push(new Blob(['a\\r\\nb\\rc'], {endings: 'native'}).size,
                      new Blob(['a\\r\\nb\\rc']).size, error(() => new Blob('abc')),
                      new Blob([], {type: 'caf\\u00e9'}).type === '');
             log.push(error(() => new Blob(1)), error(() => new Blob(null)),
                      error(() => new Blob([], {endings: 'Native'})), error(() => Blob([])),
                      error(() => new Blob(window)), error(() => new Blob(document.createElement('div'))));
             var parts = ['a', {toString() { parts.pop(); return 'b'; }}, 'c'];
             new Blob(parts).text().then(text => log.push(text));"),
        format!(
            "function / [object Blob] / 0 / \"\" / 13 / text/plain;charset=utf-8 / {native_size} / 6 / \
             TypeError / true / \
             TypeError / TypeError / TypeError / TypeError / TypeError / TypeError / \
             97,98,2,3,195,169,1,2,3,4,239,191,189 / ab"
        )
    );
}

/// `slice(start, end, contentType)`: from the end if negative, clamped to
/// the blob, rounded and clamped as `[Clamp] long long`; its type none
/// (empty) unless given, normalized.
#[test]
fn slice() {
    assert_eq!(
        run("var b = new Blob(['abcdef'], {type: 'text/plain'});
             var read = blob => blob.text().then(text => log.push(`${text}:${blob.type}`));
             read(b.slice());
             read(b.slice(1, -1, 'A/B'));
             read(b.slice(-2));
             read(b.slice(4, 2));
             read(b.slice(1.5, 3.5));
             read(b.slice(-Infinity, NaN));
             read(b.slice(2).slice(1, 2));
             log.push(b.slice.length);"),
        "0 / abcdef: / bcde:a/b / ef: / : / cd: / : / d:"
    );
}

/// `text()` decodes UTF-8 (a BOM dropped), `arrayBuffer()` and `bytes()`
/// give new buffers each time, of the bytes.
#[test]
fn reading() {
    assert_eq!(
        run(
            "var b = new Blob([new Uint8Array([0xef, 0xbb, 0xbf, 0x68, 0xff])]);
             b.text().then(text => log.push(text, text.length));
             Promise.all([b.arrayBuffer(), b.arrayBuffer()]).then(([one, two]) =>
                 log.push(one instanceof ArrayBuffer, one !== two, one.byteLength));
             b.bytes().then(bytes => log.push(bytes instanceof Uint8Array, bytes.join()));"
        ),
        // Each read in a task of its own, in order: both buffers' before
        // the bytes'.
        "h\u{fffd} / 2 / true / true / 5 / true / 239,187,191,104,255"
    );
}

/// A member returning a promise rejects it where another throws (WebIDL's
/// operations and attributes of promise types): a `this` that isn't one
/// of its interface's, an argument that doesn't convert; its name and
/// `length` as any member's, and a right `this` reads as ever.
#[test]
fn promise_members_reject_what_they_throw() {
    assert_eq!(
        run(
            "var reasons = (...promises) => Promise.allSettled(promises).then(results =>
                 log.push(results.map(r => r.status + ':' + (r.reason && r.reason.name)).join()));
             var sentinel = new RangeError('no');
             reasons(Blob.prototype.text.call({}), Blob.prototype.bytes.call(document),
                     Element.prototype.scrollTo.call(window, 0, 0),
                     Object.getOwnPropertyDescriptor(Animation.prototype, 'ready').get.call({}),
                     Object.getOwnPropertyDescriptor(PromiseRejectionEvent.prototype, 'promise').get.call({}),
                     customElements.whenDefined(),
                     customElements.whenDefined('bad'),
                     new CSSStyleSheet().replace(),
                     window.scrollTo(1),
                     window.scrollTo({ behavior: 'bogus' }),
                     new Blob(['a']).text());
             log.push(Blob.prototype.text.name, Blob.prototype.arrayBuffer.length, window.scrollBy.length,
                      Object.getOwnPropertyDescriptor(Animation.prototype, 'finished').get.name,
                      Object.getOwnPropertyDescriptor(PromiseRejectionEvent.prototype, 'promise').get.name);
             document.createElement('div')
                 .scrollTo({ get left() { throw sentinel; } })
                 .catch(reason => log.push('exact:' + (reason === sentinel)));
             var seen = null;
             var boom = Promise.reject('x');
             window.addEventListener('unhandledrejection', e => {
                 e.preventDefault();
                 seen = e.promise === boom;
                 log.push('event:' + seen);
             });"
        ),
        "text / 0 / 0 / get finished / get promise / exact:true / event:true / \
         rejected:TypeError,rejected:TypeError,rejected:TypeError,rejected:TypeError,\
         rejected:TypeError,rejected:TypeError,rejected:SyntaxError,rejected:TypeError,\
         rejected:TypeError,rejected:TypeError,fulfilled:undefined"
    );
}

/// A read settles in a task of the window's (File API's "read the
/// blob"): after the microtasks queued before it and after the script that
/// asked, not as a microtask of its own.
#[test]
fn a_read_settles_in_a_task() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    engine
        .create_window(engine.top_frame(), "https://example.test/", Instant::now())
        .expect("a window");
    let run = |engine: &mut crate::TestEngine, source: &str| {
        engine.run_classic_script(
            engine.top_frame(),
            &ClassicScript {
                source,
                url: "https://example.test/",
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
    };
    run(
        &mut engine,
        "var log = [];
         new Blob(['a']).text().then(text => log.push('text ' + text));
         Promise.resolve().then(() => log.push('micro'));",
    );
    engine.perform_microtask_checkpoint();
    run(&mut engine, "log.push('before the task')");
    assert!(engine.has_dom_task_due_for(0.0), "the read is a task");
    assert!(engine.run_due_tasks());
    run(
        &mut engine,
        "testRunner.reportHarnessResults(log.join(' / '))",
    );
    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some("micro / before the task / text a")
    );
}

#[test]
fn structured_clone_messaging_performance_detail_and_history_state_preserve_blobs_and_files() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    engine
        .create_window(engine.top_frame(), "https://example.test/", Instant::now())
        .expect("a window");
    let run_script = |engine: &mut crate::TestEngine, source: &str| {
        engine.run_classic_script(
            engine.top_frame(),
            &ClassicScript {
                source,
                url: "https://example.test/",
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
    };
    run_script(
        &mut engine,
        r#"
        try {
        var out = [];
        var blob = new Blob(['hello world'], { type: 'Text/Plain' });
        blob.expando = 42;
        var sliced = blob.slice(2, 7, 'application/octet-stream');
        var empty = new Blob([]);
        var file = new File(['payload!'], 'note.txt', { type: 'text/plain', lastModified: 1700000123456 });
        file.expando = 99;

        var pair = structuredClone([blob, blob]);
        out.push('same=' + (pair[0] === pair[1]) + ',diff=' + (pair[0] !== blob));
        out.push('blob_inst=' + (pair[0] instanceof Blob) + ',not_file=' + (!(pair[0] instanceof File)));
        out.push('expando=' + pair[0].expando + ',type=' + pair[0].type + ',size=' + pair[0].size);

        var clonedFile = structuredClone(file);
        out.push('file_inst=' + (clonedFile instanceof File) + ',diff=' + (clonedFile !== file));
        out.push('file_meta=' + clonedFile.name + ':' + clonedFile.lastModified + ':' + clonedFile.type + ':' + clonedFile.expando);

        var clonedSlice = structuredClone(sliced);
        var clonedEmpty = structuredClone(empty);

        var transferErr = 'none';
        try {
            structuredClone(blob, { transfer: [blob] });
        } catch (e) {
            transferErr = e.name;
        }
        out.push('transfer=' + transferErr);

        var mark = performance.mark('m1', { detail: { b: sliced, f: file } });
        out.push('mark_cache=' + (mark.detail === mark.detail) + ',diff=' + (mark.detail.b !== sliced));
        var measure = performance.measure('ms1', { start: 'm1', detail: file });
        out.push('measure_inst=' + (measure.detail instanceof File) + ',diff=' + (measure.detail !== file));

        history.pushState({ b: blob, f: file }, '');
        var h1 = history.state;
        out.push('hist_cache=' + (h1 === history.state) + ',diff=' + (h1.b !== blob) + ',file=' + (h1.f instanceof File));
        history.replaceState({ s: sliced }, '');
        var h2 = history.state;
        out.push('hist_replace_diff=' + (h2 !== h1));

        var ch = new MessageChannel();
        var portPromise = new Promise(resolve => {
            ch.port2.onmessage = e => Promise.all([e.data.b.text(), e.data.f.text()])
                .then(([bt, ft]) => resolve(bt + '|' + ft + '|' + (e.data.f instanceof File) + '|' + e.data.f.name));
        });
        ch.port1.postMessage({ b: sliced, f: file });

        var winPromise = new Promise(resolve => {
            addEventListener('message', e => Promise.all([e.data.b.text(), e.data.f.text()])
                .then(([bt, ft]) => resolve(bt + '|' + ft + '|' + (e.data.f instanceof File))));
        });
        postMessage({ b: blob, f: file }, '*');

        Promise.all([
            pair[0].text(),
            clonedFile.text(),
            clonedSlice.text(),
            clonedEmpty.text(),
            mark.detail.b.text(),
            measure.detail.text(),
            h1.b.text(),
            h2.s.text(),
            portPromise,
            winPromise,
        ]).then(vals => {
            out.push('texts=' + vals.join('/'));
            testRunner.reportHarnessResults(out.join(';'));
        }, err => {
            testRunner.reportHarnessResults('ERR:' + err);
        });
        } catch (e) {
            testRunner.reportHarnessResults('THROW:' + e + ' @ ' + out.join(';'));
        }
        "#,
    );
    engine.perform_microtask_checkpoint();
    while engine.run_due_tasks() {
        engine.perform_microtask_checkpoint();
    }
    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some(concat!(
            "same=true,diff=true;",
            "blob_inst=true,not_file=true;",
            "expando=undefined,type=text/plain,size=11;",
            "file_inst=true,diff=true;",
            "file_meta=note.txt:1700000123456:text/plain:undefined;",
            "transfer=DataCloneError;",
            "mark_cache=true,diff=true;",
            "measure_inst=true,diff=true;",
            "hist_cache=true,diff=true,file=true;",
            "hist_replace_diff=true;",
            "texts=hello world/payload!/llo w//llo w/payload!/hello world/llo w/llo w|payload!|true|note.txt/hello world|payload!|true"
        ))
    );
}

#[test]
fn cross_process_blob_message_forwards_blob_side_table() {
    let (mut engine, frame, _, router) = crate::remote_message::subframe();
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source: "parent.postMessage({ b: new Blob(['x'], { type: 'text/plain' }) }, '*');",
            url: "https://b.test/",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
    assert!(engine.run_due_tasks());
    let sent = router.0.borrow();
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].message.locked_to_agent_cluster);
    assert_eq!(sent[0].message.blobs.len(), 1);
    assert_eq!(sent[0].message.blobs[0].size(), 1);
    assert_eq!(sent[0].message.blobs[0].type_(), "text/plain");
}

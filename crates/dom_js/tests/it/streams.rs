//! Web Streams integration tests: queuing strategies, default
//! `ReadableStream`, reader/controller, default `tee()`, async iteration
//! (`values()` / `[Symbol.asyncIterator]`), `ReadableStream.from()`,
//! `WritableStream`, `TransformStream`, `pipeTo()`, and `pipeThrough()`.

use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, ScriptEngine};

fn run(source: &str) -> String {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    engine
        .create_window(engine.top_frame(), "https://example.test/", Instant::now())
        .expect("a window");
    let exec = |engine: &mut crate::TestEngine, source: &str| {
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
            },
        );
    };
    exec(
        &mut engine,
        "var log = [];
         var unhandled = [];
         window.addEventListener('unhandledrejection', e => {
             unhandled.push(String(e.reason));
         });
         var errName = f => {
             try { f(); return 'none'; } catch (e) { return e.constructor.name; }
         };
         var rejName = f => {
             try {
                 var p = f();
                 if (!(p instanceof Promise)) return 'not-promise';
                 return p.then(() => 'resolved', e => e.constructor.name);
             } catch (e) {
                 return Promise.resolve('threw:' + e.constructor.name);
             }
         };",
    );
    exec(&mut engine, source);
    engine.perform_microtask_checkpoint();
    engine.run_all_due_tasks();
    engine.perform_microtask_checkpoint();
    exec(
        &mut engine,
        "if (unhandled.length) log.push('UNHANDLED:' + unhandled.join(','));
         testRunner.reportHarnessResults(log.map(String).join(' / '));",
    );
    engine.take_harness_results().expect("reported")
}

#[test]
fn queuing_strategies() {
    assert_eq!(
        run("var b1 = new ByteLengthQueuingStrategy({ highWaterMark: -0 });
             var b2 = new ByteLengthQueuingStrategy({ highWaterMark: { valueOf() { return 16; } } });
             var c1 = new CountQueuingStrategy({ highWaterMark: -0 });
             var c2 = new CountQueuingStrategy({ highWaterMark: NaN });
             log.push(Object.is(b1.highWaterMark, -0), b2.highWaterMark);
             log.push(Object.is(c1.highWaterMark, -0), Number.isNaN(c2.highWaterMark));
             log.push(b1.size === b2.size, b1.size.length, b1.size.name);
             log.push(c1.size === c2.size, c1.size.length, c1.size.name);
             log.push(b1.size({ byteLength: 7 }), b1.size({}), c1.size('anything'));
             var bSizeGet = Object.getOwnPropertyDescriptor(ByteLengthQueuingStrategy.prototype, 'size').get;
             var cSizeGet = Object.getOwnPropertyDescriptor(CountQueuingStrategy.prototype, 'size').get;
             log.push(bSizeGet.call({}) === b1.size, cSizeGet.call(null) === c1.size);
             log.push(errName(() => new b1.size({})), errName(() => new c1.size()));
             log.push(errName(() => ByteLengthQueuingStrategy({ highWaterMark: 1 })));
             log.push(errName(() => CountQueuingStrategy({ highWaterMark: 1 })));
             log.push(errName(() => new ByteLengthQueuingStrategy()));
             log.push(errName(() => new ByteLengthQueuingStrategy({})));
             log.push(errName(() => new CountQueuingStrategy(null)));
             log.push(errName(() => new CountQueuingStrategy({})));
             var bHwmGet = Object.getOwnPropertyDescriptor(ByteLengthQueuingStrategy.prototype, 'highWaterMark').get;
             log.push(errName(() => bHwmGet.call(c1)));"),
        "true / 16 / true / true / true / 1 / size / true / 0 / size / 7 / undefined / 1 / \
         true / true / TypeError / TypeError / TypeError / TypeError / \
         TypeError / TypeError / TypeError / TypeError / TypeError"
    );
}

#[test]
fn default_readable_stream_lifecycle() {
    assert_eq!(
        run("var events = [];
             var ctrl;
             var resolveStart;
             var source = {
                 start(c) {
                     ctrl = c;
                     events.push('start:' + (this === source) + ':' + c.desiredSize);
                     return new Promise(r => { resolveStart = r; });
                 },
                 pull(c) {
                     events.push('pull:' + (this === source) + ':' + c.desiredSize);
                     c.enqueue('a');
                     c.enqueue('b');
                     c.close();
                 },
             };
             var rs = new ReadableStream(source);
             events.push('after-ctor:' + ctrl.desiredSize);
             var reader = rs.getReader();
             var p1 = reader.read();
             var p2 = reader.read();
             var p3 = reader.read();
             resolveStart();
             Promise.all([p1, p2, p3, reader.closed]).then(([r1, r2, r3]) => {
                 log.push(events.join(','));
                 log.push(r1.value + ':' + r1.done, r2.value + ':' + r2.done, r3.value + ':' + r3.done);
                 log.push(ctrl.desiredSize);
             });"),
        "start:true:1,after-ctor:1,pull:true:1 / a:false / b:false / undefined:true / 0"
    );
}

#[test]
fn queue_sizes_and_reentrancy() {
    assert_eq!(
        run("var ctrl;
             var rs = new ReadableStream({ start(c) { ctrl = c; } }, { highWaterMark: 1, size: x => x });
             ctrl.enqueue(0.1);
             ctrl.enqueue(0.2);
             var reader = rs.getReader();
             reader.read();
             var afterFirst = ctrl.desiredSize;
             reader.read();
             var afterSecond = ctrl.desiredSize;
             log.push(afterFirst < 0.85 && afterFirst > 0.75, Object.is(afterSecond, 1));
             // Reentrant close inside size() still rejects invalid size or completes without corrupting queue.
             var ctrl2;
             var rs2 = new ReadableStream(
                 { start(c) { ctrl2 = c; } },
                 { size() { ctrl2.error('boom'); return 1; } }
             );
             log.push(errName(() => ctrl2.enqueue('x')), ctrl2.desiredSize);
             rs2.getReader().closed.catch(e => log.push('closed2:' + e));
             // Invalid size errors stream and throws RangeError synchronously.
             var ctrl3;
             var rs3 = new ReadableStream({ start(c) { ctrl3 = c; } }, { size: () => -1 });
             log.push(errName(() => ctrl3.enqueue('x')), ctrl3.desiredSize);
             rs3.getReader().closed.catch(e => log.push('closed3:' + e.constructor.name));
             // Invalid strategy and source options.
             log.push(errName(() => new ReadableStream({}, { highWaterMark: -1 })));
             log.push(errName(() => new ReadableStream({}, { highWaterMark: NaN })));
             log.push(errName(() => new ReadableStream({ start: 123 })));
             log.push(errName(() => new ReadableStream({ pull: 123 })));
             log.push(errName(() => new ReadableStream({ cancel: 123 })));
             log.push(errName(() => new ReadableStream({ type: 'bytes' })));
             log.push(errName(() => new ReadableStream({ type: 'invalid' })));
             log.push(errName(() => ReadableStream()));
             log.push(errName(() => new ReadableStreamDefaultController()));"),
        "true / true / none / null / RangeError / null / \
         RangeError / RangeError / TypeError / TypeError / TypeError / TypeError / TypeError / \
         TypeError / TypeError / closed2:boom / closed3:RangeError"
    );
}

#[test]
fn fifo_queue_many_chunks() {
    assert_eq!(
        run("var ctrl;
             var rs = new ReadableStream({ start(c) { ctrl = c; } }, { highWaterMark: 200 });
             for (var i = 0; i < 64; i++) ctrl.enqueue(i);
             var reader = rs.getReader();
             var out = [];
             (async () => {
                 for (var i = 0; i < 40; i++) out.push((await reader.read()).value);
                 for (var i = 64; i < 120; i++) ctrl.enqueue(i);
                 ctrl.close();
                 while (true) {
                     var r = await reader.read();
                     if (r.done) break;
                     out.push(r.value);
                 }
                 var ok = out.length === 120 && out.every((v, idx) => v === idx);
                 log.push(ok, out.length, out[0], out[119]);
             })();"),
        "true / 120 / 0 / 119"
    );
}

#[test]
fn reader_lock_cancel_and_brand_checks() {
    assert_eq!(
        run("var canceled = [];
             var rs = new ReadableStream({
                 cancel(reason) { canceled.push(reason); return 'ignored'; }
             });
             var r1 = rs.getReader();
             log.push(rs.locked, errName(() => rs.getReader()), errName(() => rs.getReader({ mode: 'foo' })));
             var pending = r1.read();
             r1.releaseLock();
             r1.releaseLock();
             log.push(rs.locked);
             var r2 = new ReadableStreamDefaultReader(rs);
             var cancelP = r2.cancel('stop');
             var afterCancelRead = r2.read();
             var syncChecks = [
                 errName(() => Object.getOwnPropertyDescriptor(ReadableStream.prototype, 'locked').get.call({})),
                 errName(() => ReadableStream.prototype.getReader.call({})),
                 errName(() => ReadableStream.prototype.tee.call({})),
                 errName(() => ReadableStream.prototype.values.call({})),
                 errName(() => ReadableStreamDefaultReader.prototype.releaseLock.call({})),
                 errName(() => Object.getOwnPropertyDescriptor(ReadableStreamDefaultController.prototype, 'desiredSize').get.call({})),
                 errName(() => ReadableStreamDefaultController.prototype.enqueue.call({}, 1)),
                 errName(() => ReadableStreamDefaultController.prototype.close.call({})),
                 errName(() => ReadableStreamDefaultController.prototype.error.call({})),
             ];
             log.push(syncChecks.every(x => x === 'TypeError'));
             Promise.all([
                 pending.then(() => 'ok', e => 'pending:' + e.constructor.name),
                 cancelP.then(v => 'cancel:' + String(v)),
                 r2.closed.then(() => 'closed2:ok'),
                 afterCancelRead.then(r => 'after:' + r.value + ':' + r.done),
                 rejName(() => ReadableStream.prototype.cancel.call({})),
                 rejName(() => Object.getOwnPropertyDescriptor(ReadableStreamDefaultReader.prototype, 'closed').get.call({})),
                 rejName(() => ReadableStreamDefaultReader.prototype.read.call({})),
                 rejName(() => ReadableStreamDefaultReader.prototype.cancel.call({})),
             ]).then(res => {
                 log.push(canceled.join(','), res.join(','));
             });"),
        "true / TypeError / TypeError / false / true / stop / \
         pending:TypeError,cancel:undefined,closed2:ok,after:undefined:true,TypeError,TypeError,TypeError,TypeError"
    );
}

#[test]
fn start_rejection_errors_stream() {
    assert_eq!(
        run("var rs = new ReadableStream({
                 start() { return Promise.reject(new RangeError('bad-start')); }
             });
             var reader = rs.getReader();
             Promise.all([
                 reader.read().then(() => 'ok', e => 'read:' + e.message),
                 reader.closed.then(() => 'ok', e => 'closed:' + e.message),
             ]).then(res => log.push(res.join(',')));"),
        "read:bad-start,closed:bad-start"
    );
}

#[test]
fn default_tee_branches_cancel_and_patched_globals() {
    assert_eq!(
        run("var i = 0;
             var rs = new ReadableStream({
                 pull(c) {
                     if (i < 3) c.enqueue('c' + i++);
                     else c.close();
                 }
             });
             var origRS = globalThis.ReadableStream;
             var origThen = Promise.prototype.then;
             globalThis.ReadableStream = function() { throw new Error('patched'); };
             var [b1, b2] = rs.tee();
             globalThis.ReadableStream = origRS;
             log.push(rs.locked, b1 instanceof origRS, b2 instanceof origRS);
             var drain = async s => {
                 var r = s.getReader();
                 var out = [];
                 while (true) {
                     var item = await r.read();
                     if (item.done) return out.join(',');
                     out.push(item.value);
                 }
             };
             // Composite cancel reason preserves branch order [r1, r2] even when branch 2 cancels first.
             var cancelReason = null;
             var rs2 = new ReadableStream({
                 cancel(reason) { cancelReason = reason; }
             });
             var [t1, t2] = rs2.tee();
             var pc2 = t2.cancel('second');
             log.push(cancelReason === null);
             var pc1 = t1.cancel('first');
             // Error propagates to both branches.
             var errCtrl;
             var rs3 = new ReadableStream({ start(c) { errCtrl = c; } });
             var [e1, e2] = rs3.tee();
             errCtrl.error('tee-err');
             Promise.all([
                 drain(b1),
                 drain(b2),
                 pc1,
                 pc2,
                 e1.getReader().closed.catch(e => e),
                 e2.getReader().closed.catch(e => e),
             ]).then(([d1, d2, , , er1, er2]) => {
                 Promise.prototype.then = origThen;
                 log.push(d1, d2, cancelReason.join('+'), er1, er2);
             });"),
        "true / true / true / true / c0,c1,c2 / c0,c1,c2 / first+second / tee-err / tee-err"
    );
}

#[test]
fn async_iterator_values_and_serialization() {
    assert_eq!(
        run("log.push(ReadableStream.prototype[Symbol.asyncIterator] === ReadableStream.prototype.values);
             var asyncIterProto = Object.getPrototypeOf(Object.getPrototypeOf(async function*(){}).prototype);
             var rs = new ReadableStream({
                 start(c) { c.enqueue(1); c.enqueue(2); c.close(); }
             });
             var iter = rs.values();
             log.push(Object.getPrototypeOf(Object.getPrototypeOf(iter)) === asyncIterProto, iter.next.length, iter.return.length);
             (async () => {
                 var got = [];
                 for await (var v of iter) got.push(v);
                 log.push('all:' + got.join(','), 'locked:' + rs.locked);

                 var canceledDefault = 0;
                 var rs2 = new ReadableStream({
                     start(c) { c.enqueue('a'); c.enqueue('b'); },
                     cancel() { canceledDefault++; }
                 });
                 for await (var v of rs2) {
                     log.push('break1:' + v);
                     break;
                 }
                 log.push('canceled1:' + canceledDefault, 'locked2:' + rs2.locked);

                 var canceledPrevent = 0;
                 var rs3 = new ReadableStream({
                     start(c) { c.enqueue('a'); c.enqueue('b'); c.close(); },
                     cancel() { canceledPrevent++; }
                 });
                 for await (var v of rs3.values({ preventCancel: true })) {
                     log.push('break2:' + v);
                     break;
                 }
                 var rest = await rs3.getReader().read();
                 log.push('canceled2:' + canceledPrevent, 'rest:' + rest.value);

                 // Serialize concurrent next() and return().
                 var resolvePull;
                 var order = [];
                 var rs4 = new ReadableStream({
                     pull(c) {
                         return new Promise(r => {
                             resolvePull = () => { c.enqueue('first'); r(); };
                         });
                     },
                     cancel() { order.push('cancel'); }
                 });
                 var it4 = rs4.values();
                 var n1 = it4.next().then(r => order.push('n1:' + r.value));
                 var ret = it4.return('done-val').then(r => order.push('ret:' + r.value + ':' + r.done));
                 await Promise.resolve();
                 resolvePull();
                 await Promise.all([n1, ret]);
                 log.push(order.join(','));
                 log.push(await rejName(() => it4.next.call({})));
                 log.push(await rejName(() => it4.return.call({})));

                 // Follow-up pull runs before awaited next() hands control back.
                 var timesPulled = 0;
                 var rs5 = new ReadableStream({
                     pull(c) { c.enqueue(timesPulled++); }
                 });
                 var it5 = rs5.values();
                 await it5.next();
                 await it5.return('end');
                 log.push('pulled:' + timesPulled);
             })();"),
        "true / true / 0 / 1 / all:1,2 / locked:false / break1:a / canceled1:1 / locked2:false / \
         break2:a / canceled2:0 / rest:b / n1:first,cancel,ret:done-val:true / TypeError / TypeError / pulled:2"
    );
}

#[test]
fn readable_stream_from_sources() {
    assert_eq!(
        run("var pulls = 0;
             var lazyIterable = {
                 [Symbol.iterator]() {
                     return {
                         next() {
                             pulls++;
                             if (pulls <= 2) return { value: pulls * 10, done: false };
                             return { value: 'ignored-return', done: true };
                         }
                     };
                 }
             };
             var s1 = ReadableStream.from(lazyIterable);
             var s2 = ReadableStream.from(new Set(['a', 'b']));
             var s3 = ReadableStream.from((async function*() { yield 'x'; yield 'y'; })());
             var closedSync = 0;
             var rejIterable = {
                 [Symbol.iterator]() {
                     return {
                         next() { return { value: Promise.reject('sync-rej'), done: false }; },
                         return() { closedSync++; return { value: undefined, done: true }; }
                     };
                 }
             };
             var s4 = ReadableStream.from(rejIterable);
             var cancelArg;
             var s5 = ReadableStream.from({
                 [Symbol.asyncIterator]() {
                     return {
                         next() { return Promise.resolve({ value: 1, done: false }); },
                         return(r) { cancelArg = r; return Promise.resolve({ value: undefined, done: true }); }
                     };
                 }
             });
             log.push('eager:' + pulls, errName(() => ReadableStream.from(null)), errName(() => ReadableStream.from(42)), errName(() => ReadableStream.from('ab')));
             var drain = async s => {
                 var out = [];
                 for await (var v of s) out.push(v);
                 return out.join(',');
             };
             Promise.all([
                 drain(s1),
                 drain(s2),
                 drain(s3),
                 s4.getReader().read().then(() => 'ok', e => e),
                 s5.cancel('bye'),
             ]).then(([d1, d2, d3, e4]) => {
                 log.push(d1, d2, d3, e4, 'closedSync:' + closedSync, 'cancelArg:' + cancelArg);
             });"),
        "eager:0 / TypeError / TypeError / TypeError / 10,20 / a,b / x,y / sync-rej / closedSync:1 / cancelArg:bye"
    );
}

#[test]
fn cross_realm_isolation() {
    assert_eq!(
        run("document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
             var iframe = document.createElement('iframe');
             document.body.appendChild(iframe);
             var iw = iframe.contentWindow;
             log.push(ReadableStream !== iw.ReadableStream);
             log.push(ByteLengthQueuingStrategy !== iw.ByteLengthQueuingStrategy);
             var pSize = new ByteLengthQueuingStrategy({ highWaterMark: 1 }).size;
             var cSize = new iw.ByteLengthQueuingStrategy({ highWaterMark: 1 }).size;
             log.push(pSize !== cSize);
             var rs = new ReadableStream({ start(c) { c.enqueue(42); c.close(); } });
             var reader = new iw.ReadableStreamDefaultReader(rs);
             var ctrl;
             var rs2 = new ReadableStream({ start(c) { ctrl = c; } });
             var r2 = iw.ReadableStream.prototype.getReader.call(rs2);
             var p2 = r2.read();
             var otherCtrlProto = iw.ReadableStreamDefaultController.prototype;
             otherCtrlProto.close.call(ctrl);
             Promise.all([reader.read(), p2]).then(([r, c]) => {
                 log.push(r.value, r.done, r instanceof iw.Object, c.done, c instanceof iw.Object);
             });"),
        "true / true / true / 42 / false / true / true / true"
    );
}

#[test]
fn writable_stream_lifecycle_and_backpressure() {
    assert_eq!(
        run("var events = [];
             var resolveStart, resolveWrite;
             var sink = {
                 start(c) {
                     events.push('start:' + (this === sink));
                     return new Promise(r => { resolveStart = r; });
                 },
                 write(chunk) {
                     events.push('write:' + (this === sink) + ':' + chunk);
                     if (chunk === 'a') return new Promise(r => { resolveWrite = r; });
                 },
                 close() {
                     events.push('close:' + (this === sink));
                 }
             };
             var ws = new WritableStream(sink, { highWaterMark: 1 });
             var writer = ws.getWriter();
             log.push(ws.locked, writer.desiredSize);
             var readyEvents = [];
             writer.ready.then(() => readyEvents.push('r0'));
             var w1 = writer.write('a');
             log.push(writer.desiredSize);
             writer.ready.then(() => readyEvents.push('r1'));
             var w2 = writer.write('b');
             log.push(writer.desiredSize);
             var cl = writer.close();
             // Zero highWaterMark starts under backpressure until released by close.
             var ws0 = new WritableStream({}, { highWaterMark: 0 });
             var wr0 = ws0.getWriter();
             var r0Settled = false;
             wr0.ready.then(() => { r0Settled = true; }, () => {});
             // Strategy is evaluated before underlyingSink; non-undefined type throws RangeError.
             var order = [];
             log.push(errName(() => new WritableStream(
                 { get start() { order.push('sink'); return undefined; } },
                 { get highWaterMark() { order.push('strategy'); throw new SyntaxError(); } }
             )), order.join(','));
             log.push(errName(() => new WritableStream({ type: 'bytes' })));
             (async () => {
                 await Promise.resolve();
                 log.push('ws0-pending:' + !r0Settled);
                 wr0.releaseLock();
                 resolveStart();
                 await Promise.resolve();
                 await Promise.resolve();
                 resolveWrite();
                 await Promise.all([w1, w2, cl, writer.closed]);
                 log.push(events.join(','), readyEvents.join(','), writer.desiredSize);
             })();"),
        "true / 1 / 0 / -1 / SyntaxError / strategy / RangeError / ws0-pending:true / \
         start:true,write:true:a,write:true:b,close:true / r0,r1 / 0"
    );
}

#[test]
fn writable_stream_abort_and_signal() {
    assert_eq!(
        run("var ctrl1;
             var ws1 = new WritableStream({ start(c) { ctrl1 = c; } });
             var dep = AbortSignal.any([ctrl1.signal]);
             var seen = [];
             ctrl1.signal.addEventListener('abort', () => seen.push('src'));
             dep.addEventListener('abort', () => seen.push('dep'));
             log.push(ctrl1.signal instanceof AbortSignal, ctrl1.signal.aborted);
             var a1 = ws1.abort();
             log.push(ctrl1.signal.aborted, ctrl1.signal.reason instanceof DOMException, ctrl1.signal.reason.name, dep.aborted, seen.join(','));
             // Reentrant abort inside signal's abort listener overrides stored error.
             var ctrl2;
             var e1 = new SyntaxError('first');
             var e2 = new TypeError('second');
             var ws2 = new WritableStream({ start(c) { ctrl2 = c; } });
             var wr2 = ws2.getWriter();
             var innerAbort;
             ctrl2.signal.addEventListener('abort', () => { innerAbort = wr2.abort(e2); });
             var outerAbort = wr2.abort(e1);
             // controller.error() sets desiredSize to null without aborting signal.
             var ctrl3;
             var ws3 = new WritableStream({ start(c) { ctrl3 = c; } });
             var wr3 = ws3.getWriter();
             ctrl3.error('err3');
             log.push(wr3.desiredSize, ctrl3.signal.aborted);
             Promise.all([
                 a1,
                 outerAbort,
                 innerAbort,
                 wr2.closed.catch(e => 'closed2:' + e.message),
                 wr3.closed.catch(e => 'closed3:' + e),
             ]).then(res => log.push(res.slice(3).join(',')));"),
        "true / false / true / true / AbortError / true / src,dep / null / false / closed2:second,closed3:err3"
    );
}

#[test]
fn writable_stream_brand_checks_and_errors() {
    assert_eq!(
        run("var syncChecks = [
                 errName(() => WritableStream()),
                 errName(() => WritableStreamDefaultWriter()),
                 errName(() => new WritableStreamDefaultWriter({})),
                 errName(() => new WritableStreamDefaultController()),
                 errName(() => Object.getOwnPropertyDescriptor(WritableStream.prototype, 'locked').get.call({})),
                 errName(() => WritableStream.prototype.getWriter.call({})),
                 errName(() => Object.getOwnPropertyDescriptor(WritableStreamDefaultWriter.prototype, 'desiredSize').get.call({})),
                 errName(() => WritableStreamDefaultWriter.prototype.releaseLock.call({})),
                 errName(() => Object.getOwnPropertyDescriptor(WritableStreamDefaultController.prototype, 'signal').get.call({})),
                 errName(() => WritableStreamDefaultController.prototype.error.call({})),
             ];
             log.push(syncChecks.every(x => x === 'TypeError'));
             var wsSizeErr = new WritableStream({}, { size() { throw new RangeError('bad-size'); } });
             var wrSizeErr = wsSizeErr.getWriter();
             var pSizeErr = wrSizeErr.write('x');
             var wrRel;
             var wsRel = new WritableStream({}, { size() { wrRel.releaseLock(); return 1; } });
             wrRel = wsRel.getWriter();
             var pRel = wrRel.write('x');
             log.push(errName(() => wrRel.desiredSize));
             var wsWriteFail = new WritableStream({ write() { return Promise.reject('write-boom'); } });
             var wrFail = wsWriteFail.getWriter();
             var pf1 = wrFail.write(1);
             var pf2 = wrFail.write(2);
             Promise.all([
                 rejName(() => WritableStream.prototype.abort.call({})),
                 rejName(() => WritableStream.prototype.close.call({})),
                 rejName(() => Object.getOwnPropertyDescriptor(WritableStreamDefaultWriter.prototype, 'closed').get.call({})),
                 rejName(() => Object.getOwnPropertyDescriptor(WritableStreamDefaultWriter.prototype, 'ready').get.call({})),
                 rejName(() => WritableStreamDefaultWriter.prototype.abort.call({})),
                 rejName(() => WritableStreamDefaultWriter.prototype.close.call({})),
                 rejName(() => WritableStreamDefaultWriter.prototype.write.call({})),
                 pSizeErr.catch(e => 'size:' + e.message),
                 pRel.catch(e => 'rel:' + e.constructor.name),
                 pf1.catch(e => 'f1:' + e),
                 pf2.catch(e => 'f2:' + e),
                 wrFail.closed.catch(e => 'fc:' + e),
             ]).then(res => log.push(res.join(',')));"),
        "true / TypeError / \
         TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,size:bad-size,rel:TypeError,f1:write-boom,f2:write-boom,fc:write-boom"
    );
}

#[test]
fn transform_stream_identity_and_custom() {
    assert_eq!(
        run("var id = new TransformStream();
             var idW = id.writable.getWriter();
             var idR = id.readable.getReader();
             var tCtrl;
             var transformer = {
                 start(c) { tCtrl = c; log.push('ds0:' + c.desiredSize, 'startThis:' + (this === transformer)); },
                 transform(chunk, c) {
                     c.enqueue(chunk.toUpperCase() + ':' + (this === transformer));
                 },
                 flush(c) {
                     c.enqueue('END:' + (this === transformer));
                 }
             };
             var ts = new TransformStream(transformer);
             log.push(ts.writable.getWriter().desiredSize);
             ts.writable.locked;
             var tsR = ts.readable.getReader();
             // Release not used directly here: grab a fresh writer via second TransformStream check.
             log.push(errName(() => new TransformStream({ readableType: 'bytes' })));
             log.push(errName(() => new TransformStream({ writableType: 'bytes' })));
             log.push(errName(() => TransformStream()));
             log.push(errName(() => new TransformStreamDefaultController()));
             (async () => {
                 idW.write('hi');
                 idW.close();
                 var ir1 = await idR.read();
                 var ir2 = await idR.read();
                 log.push(ir1.value, ir2.done);
                 var ts2 = new TransformStream(transformer);
                 var w2 = ts2.writable.getWriter();
                 var r2 = ts2.readable.getReader();
                 var pWrite = w2.write('ok');
                 var pClose = w2.close();
                 var o1 = await r2.read();
                 var o2 = await r2.read();
                 var o3 = await r2.read();
                 await Promise.all([pWrite, pClose]);
                 log.push(o1.value, o2.value, o3.done, tCtrl.desiredSize);
             })();"),
        "ds0:0 / startThis:true / 1 / RangeError / RangeError / TypeError / TypeError / \
         hi / true / ds0:0 / startThis:true / OK:true / END:true / true / 0"
    );
}

#[test]
fn transform_stream_cancel_abort_error_terminate() {
    assert_eq!(
        run("var cancelCalls = [];
             var ts1 = new TransformStream({
                 cancel(r) { cancelCalls.push('c1:' + r); }
             });
             var w1 = ts1.writable.getWriter();
             var pendingW1 = w1.write('blocked');
             var pc1 = ts1.readable.cancel('r-stop');
             var pa1 = w1.abort('w-stop');

             var ts2 = new TransformStream({
                 cancel(r) { cancelCalls.push('c2:' + r); }
             });
             var pa2 = ts2.writable.abort('abort-only');

             var errCtrl;
             var ts3 = new TransformStream({ start(c) { errCtrl = c; } });
             errCtrl.error('t-err');

             var termCtrl;
             var ts4 = new TransformStream({ start(c) { termCtrl = c; } });
             termCtrl.terminate();

             // controller.error() inside readable strategy.size() wins over a later throw.
             var sizeCtrl;
             var firstErrName = errName(() => new TransformStream(
                 { start(c) { sizeCtrl = c; c.enqueue('a'); } },
                 undefined,
                 { size() { sizeCtrl.error(new URIError('first')); throw new Error('second'); } }
             ));

             // controller.terminate() inside flush() lets writer.close() and writer.closed fulfill.
             var ts5 = new TransformStream({ flush(c) { c.terminate(); } });
             var w5 = ts5.writable.getWriter();

             var brandOk = [
                 errName(() => Object.getOwnPropertyDescriptor(TransformStream.prototype, 'readable').get.call({})),
                 errName(() => Object.getOwnPropertyDescriptor(TransformStream.prototype, 'writable').get.call({})),
                 errName(() => Object.getOwnPropertyDescriptor(TransformStreamDefaultController.prototype, 'desiredSize').get.call({})),
                 errName(() => TransformStreamDefaultController.prototype.enqueue.call({}, 1)),
                 errName(() => TransformStreamDefaultController.prototype.error.call({})),
                 errName(() => TransformStreamDefaultController.prototype.terminate.call({})),
             ].every(x => x === 'TypeError');
             log.push(brandOk, firstErrName);
             Promise.all([
                 pc1.catch(e => 'pc1:' + e),
                 pa1.catch(e => 'pa1:' + e),
                 pendingW1.catch(e => 'pw1:' + e),
                 pa2,
                 ts2.readable.getReader().closed.catch(e => 'r2:' + e),
                 ts3.readable.getReader().closed.catch(e => 'r3:' + e),
                 ts3.writable.getWriter().closed.catch(e => 'w3:' + e),
                 ts4.readable.getReader().read().then(r => 'r4:' + r.done),
                 ts4.writable.getWriter().closed.catch(e => 'w4:' + e.constructor.name),
                 w5.close().then(() => 'c5:ok'),
                 w5.closed.then(() => 'wc5:ok'),
                 ts5.readable.getReader().closed.then(() => 'rc5:ok'),
             ]).then(res => log.push(cancelCalls.join(','), res.join(',')));"),
        "true / URIError / c1:r-stop,c2:abort-only / pc1:w-stop,pa1:w-stop,pw1:w-stop,,r2:abort-only,r3:t-err,w3:t-err,r4:true,w4:TypeError,c5:ok,wc5:ok,rc5:ok"
    );
}

#[test]
fn pipe_to_basic_backpressure_and_options() {
    assert_eq!(
        run("var out = [];
             var events = [];
             var releaseWrite;
             var rs = new ReadableStream({
                 start(c) { c.enqueue('a'); c.enqueue('b'); c.close(); }
             });
             var ws = new WritableStream({
                 write(chunk) {
                     out.push(chunk);
                     events.push('w:' + chunk);
                     if (chunk === 'a') {
                         return new Promise(r => { releaseWrite = r; });
                     }
                 },
                 close() { events.push('closed'); }
             });
             var thenCount = 0;
             var origThen = Promise.prototype.then;
             Promise.prototype.then = function(...a) {
                 thenCount++;
                 return origThen.apply(this, a);
             };
             var pipeP = rs.pipeTo(ws);
             Promise.prototype.then = origThen;
             log.push('locked:' + rs.locked + ':' + ws.locked);

             // preventClose waits for in-flight write before releasing destination lock.
             var releasePC;
             var pcClosed = false;
             var rsPC = new ReadableStream({
                 start(c) { c.enqueue(1); c.close(); }
             });
             var wsPC = new WritableStream({
                 write() { return new Promise(r => { releasePC = r; }); },
                 close() { pcClosed = true; }
             });
             var pcDone = false;
             var pPC = rsPC.pipeTo(wsPC, { preventClose: true }).then(() => {
                 pcDone = true;
             });

             // preventAbort preserves writable stream when source errors.
             var abortedPA = false;
             var rsPA = new ReadableStream({ start(c) { c.error('src-err'); } });
             var wsPA = new WritableStream({ abort() { abortedPA = true; } });
             var pPA = rsPA.pipeTo(wsPA, { preventAbort: true }).catch(e => 'pa:' + e);

             // preventCancel preserves readable stream when destination errors.
             var canceledPC = false;
             var rsPK = new ReadableStream({ cancel() { canceledPC = true; } });
             var wsPK = new WritableStream({ start(c) { c.error('dst-err'); } });
             var pPK = rsPK.pipeTo(wsPK, { preventCancel: true }).catch(e => 'pk:' + e);

             // enqueue() must not invoke the destination write() algorithm synchronously.
             var syncCtrl;
             var syncWrite = false;
             new ReadableStream({ start(c) { syncCtrl = c; } }, { highWaterMark: 0 })
                 .pipeTo(new WritableStream({ write() { syncWrite = true; } }));

             // Locked stream and argument validation return rejected promises instead of throwing.
             var rsLocked = new ReadableStream({});
             rsLocked.getReader();
             var wsLocked = new WritableStream({});
             wsLocked.getWriter();

             (async () => {
                 await Promise.resolve();
                 syncCtrl.enqueue('x');
                 var wroteSync = syncWrite;
                 for (var i = 0; i < 4; i++) await Promise.resolve();
                 log.push('before:' + out.join(',') + ':pcDone=' + pcDone + ':wsPCLocked=' + wsPC.locked + ':sync=' + wroteSync);
                 Promise.prototype.then = function(...a) {
                     thenCount++;
                     return origThen.apply(this, a);
                 };
                 releaseWrite();
                 await origThen.call(pipeP, () => {
                     Promise.prototype.then = origThen;
                 });
                 releasePC();
                 await pPC;
                 var errs = await Promise.all([
                     pPA,
                     pPK,
                     rejName(() => ReadableStream.prototype.pipeTo.call({}, new WritableStream())),
                     rejName(() => new ReadableStream().pipeTo()),
                     rejName(() => new ReadableStream().pipeTo({})),
                     rejName(() => rsLocked.pipeTo(new WritableStream())),
                     rejName(() => new ReadableStream().pipeTo(wsLocked)),
                     rejName(() => new ReadableStream().pipeTo(new WritableStream(), { get preventClose() { throw new RangeError('opt'); } })),
                     rejName(() => new ReadableStream().pipeTo(new WritableStream(), { signal: {} })),
                 ]);
                 log.push(
                     events.join(','),
                     'then:' + thenCount,
                     'unlocked:' + rs.locked + ':' + ws.locked + ':' + wsPC.locked,
                     'flags:' + pcClosed + ':' + abortedPA + ':' + canceledPC,
                     errs.join(',')
                 );
             })();"),
        "locked:true:true / before:a:pcDone=false:wsPCLocked=true:sync=false / w:a,w:b,closed / then:0 / unlocked:false:false:false / flags:false:false:false / pa:src-err,pk:dst-err,TypeError,TypeError,TypeError,TypeError,TypeError,RangeError,TypeError"
    );
}

#[test]
fn pipe_to_abort_signal_ordering_and_dependent() {
    assert_eq!(
        run("var order = [];
             var rsCtrl;
             var ac = new AbortController();
             ac.signal.addEventListener('abort', e => {
                 order.push('listener1');
                 // Internal abort algorithm already ran synchronously before this
                 // listener, so erroring source here must not override 'boom',
                 // nor may stopImmediatePropagation() suppress pipeTo shutdown.
                 rsCtrl.error('from-listener');
                 e.stopImmediatePropagation();
             });
             ac.signal.addEventListener('abort', () => {
                 order.push('listener2');
             });
             var rs = new ReadableStream({
                 start(c) { rsCtrl = c; },
                 cancel(r) { order.push('cancel:' + r); }
             });
             var ws = new WritableStream({
                 start(c) {
                     c.signal.addEventListener('abort', () => order.push('ws-signal:' + c.signal.reason));
                 },
                 abort(r) { order.push('abort:' + r); }
             });
             var p = rs.pipeTo(ws, { signal: ac.signal }).catch(e => 'rej:' + e);
             ac.abort('boom');

             // Pre-aborted signal with undefined reason defaults to AbortError and honors preventAbort.
             var acPre = new AbortController();
             acPre.abort();
             var preAborted = false;
             var preCanceled = '';
             var rsPre = new ReadableStream({
                 cancel(r) { preCanceled = r.name; }
             });
             var wsPre = new WritableStream({
                 abort() { preAborted = true; }
             });
             var pPre = rsPre.pipeTo(wsPre, { signal: acPre.signal, preventAbort: true })
                 .catch(e => e.name);

             // Dependent AbortSignal.any forwards abort to an active pipeTo.
             var acDep = new AbortController();
             var dep = AbortSignal.any([acDep.signal]);
             var pDep = new ReadableStream().pipeTo(new WritableStream(), { signal: dep })
                 .catch(e => 'dep:' + e);
             acDep.abort('via-any');

             // Aborting after a completed pipe leaves source/dest unaffected and keeps promise fulfilled.
             var acDone = new AbortController();
             var pDone = new ReadableStream({ start(c) { c.close(); } })
                 .pipeTo(new WritableStream(), { signal: acDone.signal });

             Promise.all([p, pPre, pDep, pDone]).then(res => {
                 acDone.abort('late');
                 log.push(order.join(','), preAborted, preCanceled, res.slice(0, 3).join(','));
             });"),
        "listener1,ws-signal:boom,abort:boom / false / AbortError / rej:boom,AbortError,dep:via-any"
    );
}

#[test]
fn pipe_through_behavior() {
    assert_eq!(
        run("var readOrder = [];
             var ts = new TransformStream({
                 transform(chunk, c) { c.enqueue(chunk * 10); }
             });
             var pair = {
                 get readable() { readOrder.push('readable'); return ts.readable; },
                 get writable() { readOrder.push('writable'); return ts.writable; }
             };
             var opts = {
                 get preventClose() { readOrder.push('preventClose'); return false; }
             };
             var rs = new ReadableStream({
                 start(c) { c.enqueue(2); c.enqueue(3); c.close(); }
             });
             var outStream = rs.pipeThrough(pair, opts);
             log.push(outStream === ts.readable, readOrder.join(','));

             // The internal pipeTo promise must be marked handled so `run()`'s
             // top-level `unhandledrejection` trap sees no rejection.
             var errRs = new ReadableStream({ start(c) { c.error('pipe-through-err'); } });
             var errOut = errRs.pipeThrough(new TransformStream());

             var rsLocked = new ReadableStream({});
             rsLocked.getReader();
             var wsLocked = new WritableStream({});
             wsLocked.getWriter();
             var syncErrs = [
                 errName(() => ReadableStream.prototype.pipeThrough.call({}, new TransformStream())),
                 errName(() => new ReadableStream().pipeThrough()),
                 errName(() => new ReadableStream().pipeThrough(null)),
                 errName(() => new ReadableStream().pipeThrough({ readable: {}, writable: new WritableStream() })),
                 errName(() => new ReadableStream().pipeThrough({ readable: new ReadableStream(), writable: {} })),
                 errName(() => rsLocked.pipeThrough(new TransformStream())),
                 errName(() => new ReadableStream().pipeThrough({ readable: new ReadableStream(), writable: wsLocked })),
             ];
             (async () => {
                 var reader = outStream.getReader();
                 var r1 = await reader.read();
                 var r2 = await reader.read();
                 var r3 = await reader.read();
                 var errMsg = await errOut.getReader().read().catch(e => e);
                 log.push(r1.value, r2.value, r3.done, errMsg, syncErrs.every(x => x === 'TypeError'));
             })();"),
        "true / readable,writable,preventClose / 20 / 30 / true / pipe-through-err / true"
    );
}

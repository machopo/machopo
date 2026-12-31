//! Web Streams integration tests: queuing strategies, default and byte
//! `ReadableStream`, default and BYOB readers/controllers/requests, default
//! and byte `tee()`, async iteration (`values()` / `[Symbol.asyncIterator]`),
//! `ReadableStream.from()`, `WritableStream`, `TransformStream`, `pipeTo()`,
//! and `pipeThrough()`.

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
                nonce: "",
                parser_inserted: false,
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

/// A realm keeps its interfaces' constructors and prototypes in an array the
/// page never sees: accessors the page puts on `Array.prototype` aren't run
/// as they are stored and read back.
#[test]
fn the_realms_interfaces_are_kept_out_of_the_pages_reach() {
    assert_eq!(
        run("var hits = 0;
             for (let i = 0; i < 64; i++) {
                 Object.defineProperty(Array.prototype, i, {
                     get() { hits++; },
                     set(v) { hits++; },
                     configurable: true,
                 });
             }
             var names = 'ByteLengthQueuingStrategy CountQueuingStrategy ReadableStream \
                 ReadableStreamDefaultReader ReadableStreamDefaultController WritableStream \
                 WritableStreamDefaultWriter WritableStreamDefaultController TransformStream \
                 TransformStreamDefaultController ReadableByteStreamController \
                 ReadableStreamBYOBReader ReadableStreamBYOBRequest';
             var functions = 0, same = 0, at = 0;
             while (at < names.length) {
                 var end = names.indexOf(' ', at);
                 if (end < 0) end = names.length;
                 var name = names.slice(at, end);
                 at = end + 1;
                 var first = window[name];
                 if (typeof first === 'function') functions++;
                 if (window[name] === first) same++;
             }
             var c = new CountQueuingStrategy({ highWaterMark: 1 });
             var b = new ByteLengthQueuingStrategy({ highWaterMark: 1 });
             var made = c instanceof CountQueuingStrategy && b instanceof ByteLengthQueuingStrategy
                 && Object.getPrototypeOf(c) === CountQueuingStrategy.prototype;
             // Found again, not made again: what the page did to a prototype stays.
             var read = function () {};
             ReadableStreamDefaultReader.prototype.read = read;
             var kept = new ReadableStream().getReader().read === read;
             for (let i = 0; i < 64; i++) delete Array.prototype[i];
             log.push(hits, functions, same, made, kept);"),
        "0 / 13 / 13 / true / true"
    );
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
             log.push(errName(() => bSizeGet.call({})), errName(() => cSizeGet.call(null)));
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
         TypeError / TypeError / TypeError / TypeError / TypeError / TypeError / \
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
         RangeError / RangeError / TypeError / TypeError / TypeError / none / TypeError / \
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

#[test]
fn byte_stream_byob_transfer_and_views() {
    assert_eq!(
        run("var ctorErrs = [
                 errName(() => new ReadableStream({ type: 'bytes' }, { size() { return 1; } })),
                 errName(() => new ReadableStream({ type: 'bytes', autoAllocateChunkSize: 0 })),
                 errName(() => new ReadableStream({ type: 'bytes' }, { highWaterMark: -1 })),
                 errName(() => new ReadableStream().getReader({ mode: 'byob' })),
                 errName(() => new ReadableStreamBYOBReader(new ReadableStream())),
             ];
             var rs = new ReadableStream({
                 start(c) {
                     c.enqueue(new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]));
                     c.close();
                 },
                 type: 'bytes',
             });
             var reader = rs.getReader({ mode: 'byob' });
             var srcAb = new ArrayBuffer(8);
             var u16 = new Uint16Array(srcAb, 2, 2); // bytes [2..6], 4 bytes

             // Huge autoAllocateChunkSize rejects with RangeError instead of aborting.
             var hugeRs = new ReadableStream({ type: 'bytes', autoAllocateChunkSize: Number.MAX_SAFE_INTEGER });
             var hugeP = hugeRs.getReader().read().then(() => 'ok', e => e.constructor.name);

             // Shared, resizable, detached, zero-length, and non-detachable Wasm buffers are rejected.
             var SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor;
             var sabView = new Uint8Array(new SAB(4));
             var rabView = new Uint8Array(new ArrayBuffer(4, { maxByteLength: 8 }));
             var detAb = new ArrayBuffer(4);
             var detView = new Uint8Array(detAb);
             detAb.transfer();
             var wasmView = new Uint8Array(new WebAssembly.Memory({ initial: 1 }).buffer, 0, 4);

             var enqCtrl;
             var rsEnq = new ReadableStream({ type: 'bytes', start(c) { enqCtrl = c; } });
             var enqErrs = [
                 errName(() => enqCtrl.enqueue(sabView)),
                 errName(() => enqCtrl.enqueue(rabView)),
                 errName(() => enqCtrl.enqueue(detView)),
                 errName(() => enqCtrl.enqueue(wasmView)),
                 errName(() => enqCtrl.enqueue(new Uint8Array(0))),
             ];
             var rRej = rsEnq.getReader({ mode: 'byob' });

             (async () => {
                 var r1 = await reader.read(u16);
                 var detached = srcAb.detached && u16.byteLength === 0;
                 var dv = await reader.read(new DataView(new ArrayBuffer(5), 1, 3));
                 var f32 = await reader.read(new Float32Array(1));
                 var f16 = await reader.read(new Float16Array(1));
                 var sabTouchedMin = false;
                 var rejErrs = await Promise.all([
                     hugeP,
                     rejName(() => rRej.read(sabView, { get min() { sabTouchedMin = true; return 1; } })),
                     rejName(() => rRej.read(rabView)),
                     rejName(() => rRej.read(detView)),
                     rejName(() => rRej.read(wasmView)),
                     rejName(() => rRej.read(new Uint8Array(0))),
                 ]);
                 log.push(
                     ctorErrs.join(','),
                     detached,
                     sabTouchedMin,
                     r1.value.constructor.name + ':' + r1.value.byteOffset + ':' + r1.value.byteLength + ':' + r1.value.buffer.byteLength,
                     dv.value.constructor.name + ':' + dv.value.getUint8(0) + ',' + dv.value.getUint8(1) + ',' + dv.value.getUint8(2),
                     f32.value.constructor.name + ':' + f32.value.byteLength + ':' + f32.done,
                     f16.value.constructor.name + ':' + f16.value.byteLength + ':' + f16.done,
                     enqErrs.join(','),
                     rejErrs.join(',')
                 );
             })();"),
        "RangeError,TypeError,RangeError,TypeError,TypeError / true / false / Uint16Array:2:4:8 / DataView:5,6,7 / Float32Array:4:false / Float16Array:0:true / TypeError,TypeError,TypeError,TypeError,TypeError / RangeError,TypeError,TypeError,TypeError,TypeError,TypeError"
    );
}

#[test]
fn byte_stream_read_min_and_respond_with_new_view() {
    assert_eq!(
        run("// read(view, { min }) accumulates until min elements arrive, leaving unaligned tail queued.
             var ctrl;
             var rs = new ReadableStream({
                 type: 'bytes',
                 start(c) { ctrl = c; }
             });
             var reader = rs.getReader({ mode: 'byob' });
             var pMin = reader.read(new Uint16Array(4), { min: 2 });
             ctrl.enqueue(new Uint8Array([10, 20]));
             ctrl.enqueue(new Uint8Array([30, 40, 50]));
             var pTail = reader.read(new Uint8Array(2));

             // close() with respond(0) completes pending BYOB read with 0-length transferred view.
             var closeCtrl;
             var rsClose = new ReadableStream({
                 type: 'bytes',
                 pull(c) {
                     closeCtrl = c;
                     c.close();
                     c.byobRequest.respond(0);
                 }
             });
             var pClose = rsClose.getReader({ mode: 'byob' }).read(new Uint8Array(4));

             // close() with unaligned partially filled multi-byte descriptor errors stream and throws TypeError.
             var unalignErr = 'none';
             var rsUnalign = new ReadableStream({
                 type: 'bytes',
                 start(c) { ctrl2 = c; }
             });
             var ctrl2;
             var rUnalign = rsUnalign.getReader({ mode: 'byob' });
             var pUnalign = rUnalign.read(new Uint16Array(2));
             ctrl2.byobRequest.view[0] = 99;
             ctrl2.byobRequest.respond(1);
             unalignErr = errName(() => ctrl2.close());

             // respondWithNewView after detaching original byobRequest buffer, plus bounds RangeErrors.
             var rangeErrs = [];
             var rsNew = new ReadableStream({
                 type: 'bytes',
                 pull(c) {
                     var req = c.byobRequest;
                     var oldBuf = req.view.buffer;
                     var replacement = oldBuf.transfer();
                     rangeErrs.push(
                         errName(() => req.respondWithNewView(new Uint8Array(replacement, 2, 1))),
                         errName(() => req.respondWithNewView(new Uint8Array(new ArrayBuffer(9), 1, 1))),
                         errName(() => req.respondWithNewView(new Uint8Array(replacement, 1, 4)))
                     );
                     var out = new Uint8Array(replacement, 1, 2);
                     out.set([7, 8]);
                     req.respondWithNewView(out);
                     c.close();
                 }
             });
             var pNew = rsNew.getReader({ mode: 'byob' }).read(new Uint8Array(new ArrayBuffer(6), 1, 3));

             // Releasing lock while pull() holds byobRequest keeps descriptor as readerType='none' and queues bytes.
             var relCtrl;
             var rsRel = new ReadableStream({
                 type: 'bytes',
                 pull(c) { relCtrl = c; }
             });
             var r1 = rsRel.getReader({ mode: 'byob' });
             var pRel1 = r1.read(new Uint8Array(4)).catch(e => e.constructor.name);
             (async () => {
                 await Promise.resolve();
                 var req = relCtrl.byobRequest;
                 r1.releaseLock();
                 req.view.set([42, 43]);
                 req.respond(2);
                 var r2 = await rsRel.getReader().read();
                 var minRes = await pMin;
                 var tailRes = await pTail;
                 var closeRes = await pClose;
                 var newRes = await pNew;
                 var unalignRej = await pUnalign.catch(e => e.constructor.name);
                 var minErrs = await Promise.all([
                     rejName(() => reader.read(new Uint16Array(2), { min: 0 })),
                     rejName(() => reader.read(new Uint16Array(2), { min: 3 })),
                     pRel1,
                 ]);
                 log.push(
                     Array.from(new Uint8Array(minRes.value.buffer, minRes.value.byteOffset, minRes.value.byteLength)).join(','),
                     Array.from(tailRes.value).join(','),
                     closeRes.done + ':' + closeRes.value.byteLength + ':' + closeRes.value.buffer.byteLength,
                     unalignErr + ':' + unalignRej,
                     rangeErrs.join(','),
                     Array.from(newRes.value).join(',') + ':' + newRes.value.byteOffset,
                     Array.from(r2.value).join(','),
                     minErrs.join(',')
                 );
             })();"),
        "10,20,30,40 / 50 / true:0:4 / TypeError:TypeError / RangeError,RangeError,RangeError / 7,8:1 / 42,43 / TypeError,RangeError,TypeError"
    );
}

#[test]
fn byte_stream_auto_allocate_and_default_reader() {
    assert_eq!(
        run("var sizes = [];
             var invalidated = false;
             var rs = new ReadableStream({
                 type: 'bytes',
                 autoAllocateChunkSize: 6,
                 pull(c) {
                     var req = c.byobRequest;
                     sizes.push(req.view.byteLength);
                     req.view.set([11, 22, 33]);
                     req.respond(3);
                     invalidated = req.view === null && c.byobRequest === null;
                     c.close();
                 }
             });
             var brandOk = [
                 errName(() => new ReadableByteStreamController()),
                 errName(() => new ReadableStreamBYOBRequest()),
                 errName(() => ReadableStreamBYOBReader(rs)),
                 errName(() => ByteLengthQueuingStrategy.prototype.size),
                 errName(() => CountQueuingStrategy.prototype.size),
                 errName(() => Object.getOwnPropertyDescriptor(ReadableByteStreamController.prototype, 'byobRequest').get.call({})),
                 errName(() => Object.getOwnPropertyDescriptor(ReadableByteStreamController.prototype, 'desiredSize').get.call({})),
                 errName(() => ReadableByteStreamController.prototype.close.call({})),
                 errName(() => ReadableByteStreamController.prototype.enqueue.call({}, new Uint8Array(1))),
                 errName(() => ReadableByteStreamController.prototype.error.call({})),
                 errName(() => Object.getOwnPropertyDescriptor(ReadableStreamBYOBRequest.prototype, 'view').get.call({})),
                 errName(() => ReadableStreamBYOBRequest.prototype.respond.call({}, 1)),
                 errName(() => ReadableStreamBYOBRequest.prototype.respondWithNewView.call({}, new Uint8Array(1))),
                 errName(() => ReadableStreamBYOBReader.prototype.releaseLock.call({})),
             ].every(x => x === 'TypeError');
             (async () => {
                 var reader = rs.getReader();
                 var r1 = await reader.read();
                 var r2 = await reader.read();
                 var iframe = document.createElement('iframe');
                 var html = document.createElement('html');
                 var body = document.createElement('body');
                 document.appendChild(html).appendChild(body).appendChild(iframe);
                 var xrs = new iframe.contentWindow.ReadableStream({
                     type: 'bytes',
                     pull(c) {
                         var req = c.byobRequest;
                         req.view.set([88, 89]);
                         req.respond(2);
                         c.close();
                     }
                 });
                 var xr = new ReadableStreamBYOBReader(xrs);
                 var xchunk = await xr.read(new Uint8Array(2));
                 var xres = Array.from(xchunk.value).join(',') + ':' + (xchunk.value instanceof Uint8Array);
                 var asyncBrands = await Promise.all([
                     rejName(() => Object.getOwnPropertyDescriptor(ReadableStreamBYOBReader.prototype, 'closed').get.call({})),
                     rejName(() => ReadableStreamBYOBReader.prototype.cancel.call({})),
                     rejName(() => ReadableStreamBYOBReader.prototype.read.call({}, new Uint8Array(1))),
                 ]);
                 log.push(
                     brandOk,
                     asyncBrands.join(','),
                     sizes.join(','),
                     invalidated,
                     Array.from(r1.value).join(',') + ':' + r1.value.buffer.byteLength,
                     r2.done,
                     xres
                 );
             })();"),
        "true / TypeError,TypeError,TypeError / 6 / true / 11,22,33:6 / true / 88,89:true"
    );
}

#[test]
fn byte_stream_tee_default_and_byob() {
    assert_eq!(
        run("var sent = false;
             var rs = new ReadableStream({
                 type: 'bytes',
                 pull(c) {
                     if (!sent) {
                         sent = true;
                         var req = c.byobRequest;
                         if (req) {
                             req.view.set([5, 6, 7]);
                             req.respond(3);
                         } else {
                             c.enqueue(new Uint8Array([5, 6, 7]));
                         }
                     } else {
                         c.close();
                         if (c.byobRequest) c.byobRequest.respond(0);
                     }
                 }
             });
             var [b1, b2] = rs.tee();

             var cancelReason = null;
             var rsCancel = new ReadableStream({
                 type: 'bytes',
                 cancel(r) { cancelReason = r; }
             });
             var [c1, c2] = rsCancel.tee();
             var pc1Done = false;
             var pc1 = c1.cancel('r1').then(() => { pc1Done = true; });
             (async () => {
                 var byob = b1.getReader({ mode: 'byob' });
                 var def = b2.getReader();
                 var a1 = await byob.read(new Uint8Array(3));
                 a1.value[0] = 99;
                 var d1 = await def.read();
                 var a2 = await byob.read(new Uint8Array(2));
                 var d2 = await def.read();
                 await Promise.resolve();
                 var midCanceled = pc1Done || cancelReason !== null;
                 await c2.cancel('r2');
                 await pc1;
                 log.push(
                     Array.from(a1.value).join(','),
                     Array.from(d1.value).join(','),
                     a2.done + ':' + a2.value.byteLength,
                     d2.done,
                     midCanceled,
                     cancelReason.join(',')
                 );
             })();"),
        "99,6,7 / 5,6,7 / true:0 / true / false / r1,r2"
    );
}

#[test]
fn blob_stream_in_memory_and_descriptors() {
    assert_eq!(
        run("var dStream = Object.getOwnPropertyDescriptor(Blob.prototype, 'stream');
             var dText = Object.getOwnPropertyDescriptor(Blob.prototype, 'textStream');
             log.push(
                 dStream.writable, dStream.enumerable, dStream.configurable,
                 dStream.value.length, dStream.value.name,
                 dText.writable, dText.enumerable, dText.configurable,
                 dText.value.length, dText.value.name,
                 errName(() => new Blob.prototype.stream()),
                 errName(() => new Blob.prototype.textStream()),
                 errName(() => Blob.prototype.stream.call({})),
                 errName(() => Blob.prototype.textStream.call(null))
             );
             var file = new File(['abc'], 'a.txt');
             log.push(file.stream === Blob.prototype.stream, file.stream() !== file.stream());
             var big = new Uint8Array(140000);
             for (var i = 0; i < big.length; i++) big[i] = i & 0xff;
             var blob = new Blob([big]);
             (async () => {
                 var emptyReader = new Blob().stream().getReader();
                 var er = await emptyReader.read();
                 log.push(er.done + ':' + er.value);

                 var emptyByob = new Blob().stream().getReader({ mode: 'byob' });
                 var ebr = await emptyByob.read(new Uint8Array(8));
                 log.push(ebr.done + ':' + ebr.value.byteLength);

                 var sizes = [];
                 var offset = 0;
                 var ok = true;
                 var def = blob.stream().getReader();
                 while (true) {
                     var r = await def.read();
                     if (r.done) break;
                     sizes.push(r.value.byteLength);
                     for (var j = 0; j < r.value.byteLength; j++) {
                         if (r.value[j] !== (offset & 0xff)) ok = false;
                         offset++;
                     }
                 }
                 log.push(sizes.join(','), offset, ok);

                 var sliceReader = blob.slice(10, 70000).stream().getReader();
                 var sliceLen = 0;
                 var firstByte = -1;
                 var lastByte = -1;
                 while (true) {
                     var sr = await sliceReader.read();
                     if (sr.done) break;
                     if (firstByte < 0) firstByte = sr.value[0];
                     lastByte = sr.value[sr.value.byteLength - 1];
                     sliceLen += sr.value.byteLength;
                 }
                 log.push(sliceLen, firstByte, lastByte);

                 var byob = blob.stream().getReader({ mode: 'byob' });
                 var minBuf = new Uint8Array(80000);
                 var mr = await byob.read(minBuf, { min: 70000 });
                 log.push(
                     mr.done,
                     mr.value.byteLength >= 70000,
                     mr.value.buffer.byteLength,
                     mr.value[0],
                     mr.value[69999]
                 );
                 await byob.cancel();

                 var unaligned = new Blob([new Uint8Array([1])]).stream().getReader({ mode: 'byob' });
                 var uErr = await unaligned.read(new Uint16Array(4)).then(() => 'ok', e => e.constructor.name);
                 log.push(uErr);
             })();"),
        "true / true / true / 0 / stream / true / true / true / 0 / textStream / \
         TypeError / TypeError / TypeError / TypeError / true / true / true:undefined / \
         true:0 / 65536,65536,8928 / 140000 / true / 69990 / 10 / 111 / \
         false / true / 80000 / 0 / 111 / TypeError"
    );
}

#[test]
fn blob_text_stream_decoding() {
    assert_eq!(
        run("var origPipeThrough = ReadableStream.prototype.pipeThrough;
             var origThen = Promise.prototype.then;
             ReadableStream.prototype.pipeThrough = () => { throw new Error('tampered pipeThrough'); };
             var readTexts = async blob => {
                 var r = blob.textStream().getReader();
                 var out = [];
                 while (true) {
                     var step = await r.read();
                     if (step.done) break;
                     out.push(step.value);
                 }
                 return out;
             };
             var boundary = new Uint8Array(65540);
             boundary.set([0xef, 0xbb, 0xbf], 0);
             boundary.fill(0x61, 3, 65534);
             boundary.set([0xf0, 0x9f, 0x98, 0x80], 65534);
             boundary.set([0x62, 0x63], 65538);
             var doubleBom = new Uint8Array([0xef, 0xbb, 0xbf, 0xef, 0xbb, 0xbf, 0x7a]);
             var badUtf8 = new Uint8Array([0x68, 0xff, 0x69, 0xe2, 0x82]);
             var latin = new Blob([new Uint8Array([0xc3, 0xa9])], { type: 'text/plain; charset=utf-16le' });
             (async () => {
                 Promise.prototype.then = function(a, b) { return origThen.call(this, a, b); };
                 var empty = await readTexts(new Blob());
                 var bomOnly = await readTexts(new Blob([new Uint8Array([0xef, 0xbb, 0xbf])]));
                 var bChunks = await readTexts(new Blob([boundary]));
                 var joined = bChunks.join('');
                 var db = (await readTexts(new Blob([doubleBom]))).join('');
                 var bad = (await readTexts(new Blob([badUtf8]))).join('');
                 var lat = (await readTexts(latin)).join('');
                 log.push(
                     empty.length,
                     bomOnly.length,
                     bChunks.every(c => c.length > 0),
                     joined.length,
                     joined.slice(65531),
                     db.charCodeAt(0).toString(16) + ':' + db[1],
                     bad,
                     lat
                 );
                 ReadableStream.prototype.pipeThrough = origPipeThrough;
                 Promise.prototype.then = origThen;
             })();"),
        "0 / 0 / true / 65535 / \u{1f600}bc / feff:z / h\u{fffd}i\u{fffd} / \u{e9}"
    );
}

#[test]
fn blob_stream_cross_realm_and_detached_iframe() {
    assert_eq!(
        run("var html = document.createElement('html');
             var body = document.createElement('body');
             var iframe = document.createElement('iframe');
             document.appendChild(html).appendChild(body).appendChild(iframe);
             var iw = iframe.contentWindow;
             var iframeRS = iw.ReadableStream;
             var detachedStream = iw.Blob.prototype.stream;
             var detachedTextStream = iw.Blob.prototype.textStream;
             var detachedBlob = new iw.Blob(['det']);
             iframe.remove();
             var mainBlob = new Blob(['main']);
             var s1 = detachedStream.call(mainBlob);
             var s2 = detachedTextStream.call(mainBlob);
             var s3 = detachedBlob.stream();
             log.push(
                 s1 instanceof ReadableStream,
                 s1 instanceof iframeRS,
                 s2 instanceof ReadableStream,
                 s3 instanceof iframeRS
             );
             (async () => {
                 var b1 = (await s1.getReader().read()).value;
                 var t2 = (await s2.getReader().read()).value;
                 var b3 = (await s3.getReader().read()).value;
                 log.push(
                     new TextDecoder().decode(b1),
                     t2,
                     new TextDecoder().decode(b3)
                 );
             })();"),
        "true / false / true / true / main / main / det"
    );
}

#[test]
fn blob_stream_remote_lazy_async_sync_byob_cancel_error_and_gc() {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::Arc;

    use dom::{BlobData, RemoteBlob, RemoteBlobId, RemoteBlobPart, RemoteBlobTransport};
    use dom_api::{BlobPullResult, BlobReadEvent, StreamSink};

    struct DummyTransport;
    impl RemoteBlobTransport for DummyTransport {
        fn register_composite(&self, _parts: Vec<RemoteBlobPart>) -> Option<RemoteBlobId> {
            Some(RemoteBlobId::Client(1))
        }
        fn drop_blob(&self, _id: RemoteBlobId) {}
    }

    #[derive(Default)]
    struct MockSinkState {
        starts: Vec<(u64, u64, u64)>,
        pulls: Vec<(u64, usize)>,
        cancels: Vec<u64>,
        replies: VecDeque<BlobPullResult>,
        acquired: Vec<(u64, String)>,
        requests: u64,
    }

    struct MockSink(Rc<RefCell<MockSinkState>>);
    impl StreamSink for MockSink {
        fn start_blob_read(&self, _: u64, _: RemoteBlob, _: u64, _: u64, _: bool) {}
        fn start_blob_stream_read(&self, read_id: u64, _: RemoteBlob, offset: u64, len: u64) {
            self.0.borrow_mut().starts.push((read_id, offset, len));
        }
        fn pull_blob_read(&self, read_id: u64, max_bytes: usize) -> BlobPullResult {
            let mut st = self.0.borrow_mut();
            st.pulls.push((read_id, max_bytes));
            st.replies.pop_front().unwrap_or(BlobPullResult::Pending)
        }
        fn cancel_blob_read(&self, read_id: u64) {
            self.0.borrow_mut().cancels.push(read_id);
        }
        fn acquire_test_blob(&self, name: &str) -> Option<u64> {
            let mut state = self.0.borrow_mut();
            state.requests += 1;
            let request_id = state.requests;
            state.acquired.push((request_id, name.to_owned()));
            Some(request_id)
        }
    }

    let state = Rc::new(RefCell::new(MockSinkState::default()));
    let transport: Arc<dyn RemoteBlobTransport> = Arc::new(DummyTransport);
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    engine.set_stream_sink(Box::new(MockSink(Rc::clone(&state))));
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
                nonce: "",
                parser_inserted: false,
            },
        );
        engine.perform_microtask_checkpoint();
    };

    let fulfill_fixtures = |engine: &mut crate::TestEngine| {
        let reqs = std::mem::take(&mut state.borrow_mut().acquired);
        for (req_id, name) in reqs {
            let data = match name.as_str() {
                "remote" => BlobData::from_remote(
                    RemoteBlob::new(RemoteBlobId::Host(1), Arc::clone(&transport)),
                    20,
                    "text/plain".to_owned(),
                ),
                "remote_empty" => BlobData::from_remote(
                    RemoteBlob::new(RemoteBlobId::Host(2), Arc::clone(&transport)),
                    0,
                    String::new(),
                ),
                "broken" => BlobData::broken(16, String::new()),
                other => panic!("unexpected fixture: {other}"),
            };
            engine.test_blob_acquired(req_id, Some(data));
        }
        engine.perform_microtask_checkpoint();
    };

    // Unread remote stream and zero-length remote stream must open zero reads.
    exec(
        &mut engine,
        "var log = [];
         var remote, remoteEmpty, broken;
         testRunner.createTestRemoteBlob('remote').then(b => { remote = b; });
         testRunner.createTestRemoteBlob('remote_empty').then(b => { remoteEmpty = b; });
         testRunner.createTestRemoteBlob('broken').then(b => { broken = b; });",
    );
    fulfill_fixtures(&mut engine);
    exec(
        &mut engine,
        "remote.stream();
         remote.textStream();
         remoteEmpty.stream().getReader().read().then(r => log.push('empty:' + r.done));",
    );
    assert!(state.borrow().starts.is_empty());

    // Sliced remote BYOB read: Pending -> async Chunk -> sync Chunk -> Pending -> Eof.
    state.borrow_mut().replies.extend([
        BlobPullResult::Pending,
        BlobPullResult::Chunk(b"de".to_vec()),
    ]);
    exec(
        &mut engine,
        "var byob = remote.slice(2, 7).stream().getReader({ mode: 'byob' });
         var got = [];
         var p1 = byob.read(new Uint8Array(3)).then(r => {
             got.push(String.fromCharCode(...r.value));
             return byob.read(new Uint8Array(4));
         }).then(r => {
             got.push(String.fromCharCode(...r.value));
             return byob.read(new Uint8Array(4));
         }).then(r => {
             log.push('byob:' + got.join('+') + ':' + r.done + ':' + r.value.byteLength);
         });",
    );
    let read_id_1 = {
        let st = state.borrow();
        assert_eq!(st.starts.len(), 1);
        let id = st.starts[0].0;
        assert_eq!(st.starts[0], (id, 2, 5));
        assert_eq!(st.pulls, vec![(id, 3)]);
        id
    };
    engine.blob_read_event(read_id_1, BlobReadEvent::Chunk(b"abc".to_vec()));
    engine.blob_read_event(read_id_1, BlobReadEvent::Eof);

    // Remote textStream re-pulls transparently across empty decoded BOM/lead-byte chunks.
    exec(
        &mut engine,
        "var tr = remote.textStream().getReader();
         var texts = [];
         (async () => {
             while (true) {
                 var step = await tr.read();
                 if (step.done) break;
                 texts.push(step.value);
             }
             log.push('text:' + texts.length + ':' + texts.join('|'));
         })();",
    );
    let read_id_2 = state.borrow().starts[1].0;
    engine.blob_read_event(read_id_2, BlobReadEvent::Chunk(vec![0xef, 0xbb]));
    engine.blob_read_event(read_id_2, BlobReadEvent::Chunk(vec![0xbf, 0xf0, 0x9f]));
    engine.blob_read_event(read_id_2, BlobReadEvent::Chunk(vec![0x98, 0x80]));
    engine.blob_read_event(read_id_2, BlobReadEvent::Chunk(vec![0xe2, 0x82]));
    engine.blob_read_event(read_id_2, BlobReadEvent::Eof);

    // Cancelling while Pending calls cancel_read and ignores late events.
    exec(
        &mut engine,
        "var cr = remote.stream().getReader();
         var cp = cr.read();",
    );
    let read_id_3 = state.borrow().starts[2].0;
    exec(
        &mut engine,
        "cr.cancel('stop').then(() => log.push('canceled-pending'));",
    );
    assert!(state.borrow().cancels.contains(&read_id_3));
    engine.blob_read_event(read_id_3, BlobReadEvent::Chunk(b"late".to_vec()));

    // Cancelling while idle between chunks calls cancel_read immediately.
    state
        .borrow_mut()
        .replies
        .push_back(BlobPullResult::Chunk(b"x".to_vec()));
    exec(
        &mut engine,
        "var ir = remote.stream().getReader();
         ir.read().then(() => ir.cancel()).then(() => log.push('canceled-idle'));",
    );
    let read_id_4 = state.borrow().starts[3].0;
    assert!(state.borrow().cancels.contains(&read_id_4));

    // Broken and remote-errored stream() / textStream() reject with realm DOMException NotReadableError.
    exec(
        &mut engine,
        "var checkErr = (tag, s) => s.getReader().read().then(
             () => log.push(tag + ':ok'),
             e => log.push(tag + ':' + (e instanceof DOMException) + ':' + e.name)
         );
         checkErr('bb', broken.stream());
         checkErr('bt', broken.textStream());
         checkErr('rb', remote.stream());
         checkErr('rt', remote.textStream());",
    );
    let read_id_5 = state.borrow().starts[4].0;
    let read_id_6 = state.borrow().starts[5].0;
    engine.blob_read_event(read_id_5, BlobReadEvent::Error);
    engine.blob_read_event(read_id_6, BlobReadEvent::Error);

    // Abandoning an idle partially read stream cancels its remote read after GC + prune.
    state
        .borrow_mut()
        .replies
        .push_back(BlobPullResult::Chunk(b"y".to_vec()));
    exec(
        &mut engine,
        "(() => {
             var ar = remote.stream().getReader();
             ar.read();
         })();",
    );
    let read_id_7 = state.borrow().starts[6].0;
    exec(
        &mut engine,
        "gc();
         gc();
         new Blob().stream();",
    );
    assert!(
        state.borrow().cancels.contains(&read_id_7),
        "abandoned remote stream should be cancelled after GC + prune; cancels={:?}",
        state.borrow().cancels
    );

    exec(
        &mut engine,
        "testRunner.reportHarnessResults(log.join(' / '));",
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "empty:true / byob:abc+de:true:0 / text:2:\u{1f600}|\u{fffd} / \
         canceled-pending / canceled-idle / bb:true:NotReadableError / \
         bt:true:NotReadableError / rb:true:NotReadableError / rt:true:NotReadableError"
    );

    // Dropping the engine cancels any remaining in-flight remote stream read.
    exec(
        &mut engine,
        "var dangling = remote.stream().getReader().read();",
    );
    let read_id_8 = state.borrow().starts[7].0;
    assert!(!state.borrow().cancels.contains(&read_id_8));
    drop(engine);
    assert!(state.borrow().cancels.contains(&read_id_8));
}

#[test]
fn fetch_body_getter_descriptors_and_null_cases() {
    assert_eq!(
        run("var reqDesc = Object.getOwnPropertyDescriptor(Request.prototype, 'body');
             var resDesc = Object.getOwnPropertyDescriptor(Response.prototype, 'body');
             for (var d of [reqDesc, resDesc]) {
                 log.push(d.enumerable, d.configurable, typeof d.get, d.set === undefined,
                          d.get.name, d.get.length, 'prototype' in d.get);
             }
             var req = new Request('https://example.test/');
             var res = new Response('hi');
             log.push(errName(() => reqDesc.get.call({})),
                      errName(() => reqDesc.get.call(null)),
                      errName(() => reqDesc.get.call(res)),
                      errName(() => resDesc.get.call({})),
                      errName(() => resDesc.get.call(null)),
                      errName(() => resDesc.get.call(req)));
             log.push(res.body instanceof ReadableStream, res.body === res.body);
             var rs1 = new ReadableStream();
             var rs2 = new ReadableStream();
             log.push(new Response(rs1).body === rs1);
             log.push(new Request('https://example.test/', { method: 'POST', body: rs2, duplex: 'half' }).body === rs2);
             log.push(new Response().body === null,
                      new Response(null).body === null,
                      new Response(null, { status: 204 }).body === null,
                      Response.error().body === null,
                      Response.redirect('https://example.test/r').body === null,
                      req.body === null,
                      new Request('https://example.test/', { method: 'POST' }).body === null);"),
        "true / true / function / true / get body / 0 / false / \
         true / true / function / true / get body / 0 / false / \
         TypeError / TypeError / TypeError / TypeError / TypeError / TypeError / \
         true / true / true / true / \
         true / true / true / true / true / true / true"
    );
}

#[test]
fn fetch_body_request_response_construction_and_move() {
    assert_eq!(
        run("var makeRs = () => new ReadableStream({ start(c) { c.enqueue(new Uint8Array([65, 66])); c.close(); } });
             var rs = makeRs();
             var post = new Request('https://example.test/u', { method: 'POST', body: rs, duplex: 'half' });
             log.push(post.body === rs, post.bodyUsed, rs.locked, post.headers.get('content-type') === null);
             // Missing/invalid duplex, GET/HEAD, keepalive.
             log.push(errName(() => new Request('https://example.test/u', { method: 'POST', body: makeRs() })));
             log.push(errName(() => new Request('https://example.test/u', { method: 'POST', body: makeRs(), duplex: 'full' })));
             log.push(errName(() => new Request('https://example.test/u', { method: 'GET', body: makeRs(), duplex: 'half' })));
             log.push(errName(() => new Request('https://example.test/u', { method: 'HEAD', body: makeRs(), duplex: 'half' })));
             log.push(errName(() => new Request('https://example.test/u', { method: 'POST', body: makeRs(), duplex: 'half', keepalive: true })));
             log.push(errName(() => new Request(post, { keepalive: true })));
             // Locked (not disturbed) vs disturbed stream.
             var locked = makeRs();
             var lr = locked.getReader();
             log.push(errName(() => new Request('https://example.test/u', { method: 'POST', body: locked, duplex: 'half' })));
             log.push(errName(() => new Response(locked)));
             var resLockCheck = new Response(makeRs());
             var rlcReader = resLockCheck.body.getReader();
             log.push(resLockCheck.body.locked, resLockCheck.bodyUsed);
             rlcReader.releaseLock();
             var disturbed = makeRs();
             disturbed.getReader().read();
             log.push(errName(() => new Request('https://example.test/u', { method: 'POST', body: disturbed, duplex: 'half' })));
             log.push(errName(() => new Response(disturbed)));
             // Response stream: no implicit Content-Type, rejects null-body status.
             var resRs = makeRs();
             var res = new Response(resRs);
             log.push(res.body === resRs, res.headers.get('content-type') === null);
             log.push(errName(() => new Response(makeRs(), { status: 204 })),
                      errName(() => new Response(makeRs(), { status: 205 })),
                      errName(() => new Response(makeRs(), { status: 304 })));
             // Init getters mutating lock state after body/input argument conversion must be caught.
             var lateResRs = makeRs();
             log.push(errName(() => new Response(lateResRs, { get status() { lateResRs.getReader(); return 200; } })));
             var lateReqRs = makeRs();
             log.push(errName(() => new Request('https://example.test/u', {
                 method: 'POST',
                 body: lateReqRs,
                 duplex: 'half',
                 get mode() { lateReqRs.getReader(); return 'cors'; }
             })));
             var lateInput = new Request('https://example.test/u', { method: 'POST', body: 'abc' });
             log.push(errName(() => new Request(lateInput, {
                 get mode() { lateInput.body.getReader(); return 'cors'; }
             })));
             // Moving stream body from Request without requiring duplex.
             var moved = new Request(post);
             log.push(post.body !== rs, post.body instanceof ReadableStream, post.body.locked, post.bodyUsed);
             log.push(moved.body === rs, moved.body.locked, moved.bodyUsed);
             log.push(errName(() => new Request(post)));
             // Replacing body on an already-used Request is allowed.
             var fresh = makeRs();
             var replaced = new Request(post, { method: 'POST', body: fresh, duplex: 'half' });
             log.push(replaced.body === fresh, replaced.bodyUsed);
             // Moving an unmaterialized static body installs a disturbed, locked dummy stream on input.
             var sReq = new Request('https://example.test/s', { method: 'POST', body: 'hello' });
             var sMoved = new Request(sReq);
             log.push(sReq.body instanceof ReadableStream, sReq.body.locked, sReq.bodyUsed);
             Promise.all([moved.text(), sMoved.text()]).then(([t1, t2]) => {
                 log.push(t1, t2);
             });"),
        "true / false / false / true / \
         TypeError / TypeError / TypeError / TypeError / TypeError / TypeError / \
         TypeError / TypeError / true / false / TypeError / TypeError / \
         true / true / TypeError / TypeError / TypeError / \
         TypeError / TypeError / TypeError / \
         true / true / true / true / true / false / false / TypeError / \
         true / false / true / true / true / AB / hello"
    );
}

#[test]
fn fetch_body_clone_consume_and_tamper_resistance() {
    assert_eq!(
        run("var enc = s => new TextEncoder().encode(s);
             var chunkedDefault = parts => new ReadableStream({
                 async pull(c) {
                     if (!parts.length) { c.close(); return; }
                     c.enqueue(parts.shift());
                 }
             });
             var chunkedByte = parts => new ReadableStream({
                 type: 'bytes',
                 start(c) {
                     for (var p of parts) c.enqueue(p);
                     c.close();
                 }
             });
             // Clone default stream Response and Request.
             var orig = chunkedDefault([enc('he'), enc('llo')]);
             var r1 = new Response(orig);
             var r2 = r1.clone();
             log.push(r1.body !== orig, r2.body !== orig, r1.body !== r2.body);
             var rqOrig = chunkedByte([enc('by'), enc('te')]);
             var rq1 = new Request('https://example.test/b', { method: 'POST', body: rqOrig, duplex: 'half' });
             var rq2 = rq1.clone();
             log.push(rq1.body !== rqOrig, rq2.body !== rqOrig, rq1.body !== rq2.body);
             // Clone throws TypeError when locked (even with bodyUsed === false) or disturbed.
             var lk = new Response(chunkedDefault([enc('x')]));
             var lkReader = lk.body.getReader();
             var distRes = new Response(chunkedDefault([enc('x')]));
             var distReader = distRes.body.getReader();
             distReader.read().catch(() => {});
             distReader.releaseLock();
             log.push(lk.bodyUsed, errName(() => lk.clone()), errName(() => distRes.clone()));
             lkReader.releaseLock();
             var lkReq = new Request('https://example.test/l', { method: 'POST', body: chunkedDefault([enc('x')]), duplex: 'half' });
             lkReq.body.getReader();
             log.push(errName(() => lkReq.clone()));
             // All 6 consume methods across default, byte, and empty streams.
             var bom = new Uint8Array([0xef, 0xbb, 0xbf, 0x6f, 0x6b, 0xff]);
             var pText = new Response(chunkedDefault([bom.subarray(0, 2), bom.subarray(2)])).text();
             var pJson = new Response(chunkedByte([enc('{\"n\":'), enc('42}')])).json();
             var pAb = new Response(chunkedDefault([new Uint8Array([1, 2]), new Uint8Array([3])])).arrayBuffer();
             var pBytes = new Request('https://example.test/u', { method: 'POST', body: chunkedByte([new Uint8Array([9, 8])]), duplex: 'half' }).bytes();
             var pBlob = new Response(chunkedDefault([enc('blob!')]), { headers: { 'Content-Type': 'Text/Plain' } }).blob();
             var pForm = new Request('https://example.test/f', {
                 method: 'POST',
                 headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
                 body: chunkedDefault([enc('a=1&'), enc('b=two')]),
                 duplex: 'half',
             }).formData();
             var pEmpty = new Response(new ReadableStream({ start(c) { c.close(); } })).text();
             // Byte clone branch supports BYOB reader.
             var byobBranch = rq2.body.getReader({ mode: 'byob' });
             var pByob = byobBranch.read(new Uint8Array(4)).then(r => new TextDecoder().decode(r.value));
             // Non-Uint8Array and detached Uint8Array chunks cancel reader and reject TypeError.
             var detached = new Uint8Array([1, 2, 3]);
             structuredClone(detached, { transfer: [detached.buffer] });
             var badValues = [
                 'str', 123, new Int8Array([1]), new Uint8ClampedArray([1]),
                 new DataView(new ArrayBuffer(1)), new ArrayBuffer(1), detached,
             ];
             var cancels = 0;
             var pBad = Promise.all(badValues.map(v => {
                 var s = new ReadableStream({
                     start(c) { c.enqueue(v); },
                     cancel() { cancels++; return Promise.reject('ignored-cancel-err'); },
                 });
                 return new Response(s).bytes().then(() => 'ok', e => e instanceof TypeError ? 'TE' : String(e));
             }));
             // Rejecting locked / disturbed body via consume methods.
             var pLockedConsume = rejName(() => lkReq.text());
             // Errored stream preserves exact rejection reason without unhandledrejection.
             var sentinel = { tag: 'boom' };
             var pErr = new Response(new ReadableStream({ start(c) { c.error(sentinel); } })).text()
                 .then(() => 'ok', e => e === sentinel);
             // Prototype tampering immunity.
             var origGetReader = ReadableStream.prototype.getReader;
             var origRead = ReadableStreamDefaultReader.prototype.read;
             var origThen = Promise.prototype.then;
             var tamperRes = new Response(chunkedByte([enc('safe')]));
             ReadableStream.prototype.getReader = () => { throw new Error('tampered getReader'); };
             ReadableStreamDefaultReader.prototype.read = () => { throw new Error('tampered read'); };
             Promise.prototype.then = () => { throw new Error('tampered then'); };
             var pSafe = tamperRes.text();
             ReadableStream.prototype.getReader = origGetReader;
             ReadableStreamDefaultReader.prototype.read = origRead;
             Promise.prototype.then = origThen;
             Promise.all([r1.text(), r2.text(), pByob, pText, pJson, pAb, pBytes, pBlob, pForm, pEmpty, pBad, pLockedConsume, pErr, pSafe])
                 .then(async ([t1, t2, byob, text, json, ab, bytes, blob, form, empty, bad, lockedConsume, errSame, safe]) => {
                     log.push(t1, t2, byob, text, json.n, Array.from(new Uint8Array(ab)).join(','),
                              Array.from(bytes).join(','), blob.type, await blob.text(),
                              form.get('a') + ':' + form.get('b'), empty === '',
                              bad.join(','), cancels === badValues.length, lockedConsume, errSame, safe);
                 });"),
        "true / true / true / true / true / true / false / TypeError / TypeError / TypeError / \
         hello / hello / byte / ok\u{fffd} / 42 / 1,2,3 / 9,8 / text/plain / blob! / 1:two / true / \
         TE,TE,TE,TE,TE,TE,TE / true / TypeError / true / safe"
    );
}

#[test]
fn fetch_body_static_lazy_fetch_abort_gc_and_cross_realm() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let sink = crate::fetch::Sink::default();
    engine.set_load_sink(Box::new(sink.clone()));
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
                nonce: "",
                parser_inserted: false,
            },
        );
        engine.perform_microtask_checkpoint();
        engine.run_all_due_tasks();
        engine.perform_microtask_checkpoint();
    };
    exec(
        &mut engine,
        "var log = [];
         // Lazy static body supports BYOB and transitions bodyUsed only once read() starts.
         var sr = new Response('abcd');
         var br = sr.body.getReader({ mode: 'byob' });
         log.push(sr.body.locked, sr.bodyUsed);
         var pLazy = br.read(new Uint8Array(2)).then(async r => {
             log.push(sr.bodyUsed, new TextDecoder().decode(r.value));
             var r2 = await sr.text().then(() => 'ok', e => e.constructor.name);
             log.push(r2);
         });
         // Reading .body after static body was already consumed returns a locked, disturbed closed byte stream.
         var consumed = new Response('gone');
         var pConsumed = consumed.text().then(t => {
             var b = consumed.body;
             var usedBeforeRead = consumed.bodyUsed;
             var same = b === consumed.body;
             var readerErr = 'none';
             try { b.getReader(); } catch (e) { readerErr = e.constructor.name; }
             log.push(t, b instanceof ReadableStream, usedBeforeRead, same, b.locked && readerErr === 'TypeError');
         });
         // fetch(streamReq) rejects TypeError without hitting LoadSink and marks input moved.
         var streamReq = new Request('https://example.test/upload', {
             method: 'POST',
             body: new ReadableStream({ start(c) { c.close(); } }),
             duplex: 'half',
         });
         var pUpload = fetch(streamReq).then(() => 'ok', e => e.constructor.name);
         log.push(streamReq.bodyUsed, streamReq.body.locked);
         // fetch(staticReq) with unlocked, undisturbed materialized .body sends bytes and locks saved ref.
         var staticReq = new Request('https://example.test/static', { method: 'POST', body: 'payload' });
         var savedStream = staticReq.body;
         fetch(staticReq);
         log.push(savedStream.locked, staticReq.body !== savedStream, staticReq.body.locked, staticReq.bodyUsed);
         // Static fetched Response aborted before vs after .body access.
         var ac1 = new AbortController();
         var ac2 = new AbortController();
         var fr1, fr2;
         fetch('https://example.test/a1', { signal: ac1.signal }).then(r => { fr1 = r; });
         fetch('https://example.test/a2', { signal: ac2.signal }).then(r => { fr2 = r; });
         // Cross-realm bad chunk TypeError realm and moved Request dummy stream realm.
         var iframe = document.createElement('iframe');
         document.appendChild(document.createElement('html'))
             .appendChild(document.createElement('body'))
             .appendChild(iframe);
         var iw = iframe.contentWindow;
         var iResParent = new iw.Response(new iw.ReadableStream({ start(c) { iw._ctrl = c; } }));
         var iResChild = new iw.Response(new ReadableStream({ start(c) { c.enqueue('bad'); } }));
         var pParentRealm = Response.prototype.text.call(iResParent).then(() => 'ok', e => e instanceof TypeError);
         iw.eval('window._ctrl.enqueue(\"bad\")');
         var pChildRealm = iResChild.text().then(() => 'ok', e => e instanceof iw.TypeError);
         var iReq = new iw.Request('https://example.test/x', { method: 'POST', body: 'hi' });
         new Request(iReq);
         log.push(iReq.body instanceof iw.ReadableStream, iReq.body.locked, iReq.bodyUsed);
         // XHR.send(stream) stringifies instead of treating ReadableStream as a stream body.
         var xhr = new XMLHttpRequest();
         xhr.open('POST', 'https://example.test/xhr');
         xhr.send(new ReadableStream());",
    );
    let sent = sink.take();
    let fetch_reqs: Vec<dom::FetchRequest> = sent
        .into_iter()
        .filter_map(|s| match s {
            crate::fetch::Sent::Fetch(req, _) => Some(req),
            _ => None,
        })
        .collect();
    assert_eq!(
        fetch_reqs.len(),
        4,
        "upload must not be sent: {fetch_reqs:?}"
    );
    assert_eq!(fetch_reqs[0].url, "https://example.test/static");
    assert_eq!(
        fetch_reqs[0]
            .body
            .as_ref()
            .and_then(dom::BodyData::as_bytes),
        Some(&b"payload"[..])
    );
    assert_eq!(
        fetch_reqs[3]
            .body
            .as_ref()
            .and_then(dom::BodyData::as_bytes),
        Some(&b"[object ReadableStream]"[..])
    );
    let make_ok = |url: &str| {
        Ok(dom_api::FetchedResponse {
            tainting: protocol::network::ResponseTainting::Basic,
            url: url.to_owned(),
            redirected: false,
            status: 200,
            status_text: "OK".to_owned(),
            headers: Vec::new(),
            body: dom_api::FetchedResponseBody::Inline(std::sync::Arc::from(&b"data"[..])),
        })
    };
    engine.fetch_response(fetch_reqs[1].id, make_ok("https://example.test/a1"));
    engine.fetch_response(fetch_reqs[2].id, make_ok("https://example.test/a2"));
    exec(
        &mut engine,
        "ac1.abort('before');
         var pAbort1 = fr1.body.getReader().read().then(() => 'ok', e => e);
         var preStream = fr2.body;
         ac2.abort('after');
         var pAbort2 = fr2.text().then(() => 'ok', e => e);
         Promise.all([pLazy, pConsumed, pUpload, pParentRealm, pChildRealm, pAbort1, pAbort2])
             .then(([_, __, up, pr, cr, a1, a2]) => {
                 log.push(up, pr, cr, a1, a2);
                 testRunner.reportHarnessResults(log.join(' / '));
             });",
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "true / false / true / true / true / true / true / true / true / true / true / \
         gone / true / true / true / true / true / ab / TypeError / \
         TypeError / true / true / before / after"
    );
}

#[test]
fn fetch_body_stream_cycle_collected_by_unified_gc() {
    let mut env = crate::env::Env::window("https://example.test/");
    assert_eq!(
        env.eval(
            "var weakRes, weakResStream, weakReq, weakReqStream, weakKeptStream;
             var keptRes = (() => {
                 var s = new ReadableStream({ start(c) { c.enqueue(new Uint8Array([7])); c.close(); } });
                 s.tag = 'kept';
                 weakKeptStream = new WeakRef(s);
                 return new Response(s);
             })();
             (() => {
                 var holder;
                 var rs = new ReadableStream({ pull() { return holder; } });
                 holder = new Response(rs);
                 weakRes = new WeakRef(holder);
                 weakResStream = new WeakRef(rs);
             })();
             (() => {
                 var holder;
                 var rs = new ReadableStream({ pull() { return holder; } });
                 holder = new Request('https://example.test/gc', { method: 'POST', body: rs, duplex: 'half' });
                 weakReq = new WeakRef(holder);
                 weakReqStream = new WeakRef(rs);
             })();
             0",
        ),
        "0"
    );
    env.checkpoint();
    env.full_gc();
    env.minor_gc();
    env.full_gc();
    assert_eq!(
        env.eval(
            "[keptRes.body === weakKeptStream.deref(), keptRes.body.tag, \
              weakRes.deref(), weakResStream.deref(), \
              weakReq.deref(), weakReqStream.deref()].map(String).join(' / ')"
        ),
        "true / kept / undefined / undefined / undefined / undefined"
    );
}

#[test]
fn fetch_stream_source_sync_async_byob_abort_gc_and_drop() {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use dom_api::{
        FetchedResponse, FetchedResponseBody, StreamPullResult, StreamReadEvent, StreamSink,
    };
    use protocol::network::ResponseTainting;

    #[derive(Default)]
    struct MockFetchState {
        pulls: Vec<(u64, usize)>,
        cancels: Vec<u64>,
        replies: std::collections::HashMap<u64, VecDeque<StreamPullResult>>,
    }

    struct MockFetchSink(Rc<RefCell<MockFetchState>>);
    impl StreamSink for MockFetchSink {
        fn pull_fetch_stream(&self, stream_id: u64, max_bytes: usize) -> StreamPullResult {
            let mut st = self.0.borrow_mut();
            st.pulls.push((stream_id, max_bytes));
            st.replies
                .get_mut(&stream_id)
                .and_then(VecDeque::pop_front)
                .unwrap_or(StreamPullResult::Pending)
        }

        fn cancel_fetch_stream(&self, stream_id: u64) {
            self.0.borrow_mut().cancels.push(stream_id);
        }
    }

    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let load_sink = crate::fetch::Sink::default();
    let stream_state = Rc::new(RefCell::new(MockFetchState::default()));
    engine.set_load_sink(Box::new(load_sink.clone()));
    engine.set_stream_sink(Box::new(MockFetchSink(Rc::clone(&stream_state))));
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
                nonce: "",
                parser_inserted: false,
            },
        );
        engine.perform_microtask_checkpoint();
        engine.run_all_due_tasks();
        engine.perform_microtask_checkpoint();
    };
    let take_ids = |sink: &crate::fetch::Sink| -> Vec<u64> {
        sink.take()
            .into_iter()
            .filter_map(|s| match s {
                crate::fetch::Sent::Fetch(req, _) => Some(req.id),
                _ => None,
            })
            .collect()
    };
    let stream_resp = |tainting: ResponseTainting, status: u16, stream_id: u64| {
        Ok(FetchedResponse {
            tainting,
            url: format!("https://example.test/s{stream_id}"),
            redirected: false,
            status,
            status_text: "OK".to_owned(),
            headers: Vec::new(),
            body: FetchedResponseBody::Stream(stream_id),
        })
    };

    exec(
        &mut engine,
        "var log = [];
         var acIdle = new AbortController();
         var acPending = new AbortController();
         var acPre = new AbortController();
         var acImmortal = new AbortController();
         var sentinel = { reason: 'idle-abort' };
         var rByob, rErr, rIdle, rPending, rCancel, rImmortal, rDangling;
         fetch('/1').then(r => { rByob = r; });
         fetch('/2').then(r => { rErr = r; });
         fetch('/3', { signal: acIdle.signal }).then(r => { rIdle = r; });
         fetch('/4', { signal: acPending.signal }).then(r => { rPending = r; });
         fetch('/5').then(r => { rCancel = r; });
         fetch('/6', { signal: acPre.signal }).catch(() => {});
         fetch('/7', { mode: 'no-cors' });
         fetch('/8', { redirect: 'manual' });
         fetch('/9');
         fetch('/10', { signal: acImmortal.signal }).then(r => { rImmortal = r; void r.body; });
         fetch('/11').then(r => { rDangling = r; });
         acPre.abort('pre');",
    );
    let ids = take_ids(&load_sink);
    assert_eq!(ids.len(), 11);

    stream_state.borrow_mut().replies.insert(
        101,
        VecDeque::from([StreamPullResult::Chunk(b"abc".to_vec())]),
    );
    engine.fetch_response(ids[0], stream_resp(ResponseTainting::Basic, 200, 101));
    engine.fetch_response(ids[1], stream_resp(ResponseTainting::Basic, 200, 102));
    engine.fetch_response(ids[2], stream_resp(ResponseTainting::Basic, 200, 103));
    engine.fetch_response(ids[3], stream_resp(ResponseTainting::Basic, 200, 104));
    engine.fetch_response(ids[4], stream_resp(ResponseTainting::Basic, 200, 105));
    // Unbound streams (already-aborted record, opaque, opaque-redirect, 204) cancel at once.
    engine.fetch_response(ids[5], stream_resp(ResponseTainting::Basic, 200, 106));
    engine.fetch_response(ids[6], stream_resp(ResponseTainting::Opaque, 200, 107));
    engine.fetch_response(ids[7], stream_resp(ResponseTainting::Basic, 302, 108));
    engine.fetch_response(ids[8], stream_resp(ResponseTainting::Basic, 204, 109));
    // Idle response tied to an immortal AbortController; kept rooted until the GC step
    // below so aggressive GC flags (e.g. --gc-interval) do not collect it prematurely.
    engine.fetch_response(ids[9], stream_resp(ResponseTainting::Basic, 200, 110));
    engine.fetch_response(ids[10], stream_resp(ResponseTainting::Basic, 200, 111));
    assert_eq!(stream_state.borrow().cancels, vec![106, 107, 108, 109]);

    // Sync chunk + async BYOB chunk + EOF, network TypeError, idle abort, pending abort, cancel.
    exec(
        &mut engine,
        "var byob = rByob.body.getReader({ mode: 'byob' });
         var pByob = (async () => {
             var a = await byob.read(new Uint8Array(3));
             var b = await byob.read(new Uint8Array(4));
             var c = await byob.read(new Uint8Array(2));
             log.push('byob:' + new TextDecoder().decode(a.value) + '+'
                 + new TextDecoder().decode(b.value) + ':' + c.done + ':' + c.value.byteLength);
         })();
         var pErr = rErr.text().then(
             () => log.push('err:ok'),
             e => log.push('err:' + (e instanceof TypeError) + ':' + e.message)
         );
         acIdle.abort(sentinel);
         var pIdle = rIdle.body.getReader().read().then(
             () => log.push('idle:ok'),
             e => log.push('idle:' + (e === sentinel))
         );
         var pPending = rPending.body.getReader().read().then(
             () => log.push('pend:ok'),
             e => log.push('pend:' + e)
         );
         acPending.abort('mid-pull');
         var pCancel = rCancel.body.cancel('stop').then(() => log.push('canceled'));",
    );
    assert!(stream_state.borrow().cancels.contains(&103));
    assert!(stream_state.borrow().cancels.contains(&104));
    assert!(stream_state.borrow().cancels.contains(&105));
    assert!(!stream_state.borrow().cancels.contains(&110));

    // Late event on aborted pending stream is ignored; deliver async chunk + EOF and error.
    engine.fetch_stream_event(104, StreamReadEvent::Chunk(b"late".to_vec()));
    engine.fetch_stream_event(101, StreamReadEvent::Chunk(b"de".to_vec()));
    engine.fetch_stream_event(101, StreamReadEvent::Eof);
    engine.fetch_stream_event(102, StreamReadEvent::Error);
    // Completed and errored streams do not trigger redundant cancel_stream calls.
    assert!(!stream_state.borrow().cancels.contains(&101));
    assert!(!stream_state.borrow().cancels.contains(&102));

    // Abandon the idle fetch response under a long-lived AbortController, collect it, then prune.
    exec(
        &mut engine,
        "rImmortal = null;
         gc(); gc(); gc();
         new Blob().stream();
         acImmortal.abort('too-late');
         Promise.all([pByob, pErr, pIdle, pPending, pCancel]).then(() => {
             testRunner.reportHarnessResults(log.join(' / '));
         });",
    );
    assert!(
        stream_state.borrow().cancels.contains(&110),
        "abandoned idle fetch stream should cancel after GC + prune under immortal AbortController: {:?}",
        stream_state.borrow().cancels
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "idle:true / pend:mid-pull / canceled / byob:abc+de:true:0 / err:true:Failed to fetch"
    );

    // Dropping the engine cancels any remaining open fetch response stream.
    assert!(!stream_state.borrow().cancels.contains(&111));
    drop(engine);
    assert!(stream_state.borrow().cancels.contains(&111));
}

/// A `fetch()` body that comes after `read()` settles the read's promise
/// as script, with no checkpoint after: the value's `then` getter runs
/// script, and a DOM callback it calls runs no microtasks as it returns
/// (WPT's `response-body-read-task-handling.html`).
#[test]
fn a_fetch_body_that_comes_after_read_settles_its_promise_in_script() {
    use dom_api::{
        FetchedResponse, FetchedResponseBody, StreamPullResult, StreamReadEvent, StreamSink,
    };
    use protocol::network::ResponseTainting;

    /// A body that has nothing yet whenever it is pulled.
    struct Late;
    impl StreamSink for Late {
        fn pull_fetch_stream(&self, _: u64, _: usize) -> StreamPullResult {
            StreamPullResult::Pending
        }

        fn cancel_fetch_stream(&self, _: u64) {}
    }

    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let load_sink = crate::fetch::Sink::default();
    engine.set_load_sink(Box::new(load_sink.clone()));
    engine.set_stream_sink(Box::new(Late));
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
                nonce: "",
                parser_inserted: false,
            },
        );
        engine.perform_microtask_checkpoint();
    };

    exec(
        &mut engine,
        "var log = [];
         var response;
         fetch('/late').then(r => { response = r; });",
    );
    let id = load_sink
        .take()
        .into_iter()
        .find_map(|sent| match sent {
            crate::fetch::Sent::Fetch(request, _) => Some(request.id),
            _ => None,
        })
        .expect("the fetch went out");
    engine.fetch_response(
        id,
        Ok(FetchedResponse {
            tainting: ResponseTainting::Basic,
            url: "https://example.test/late".to_owned(),
            redirected: false,
            status: 200,
            status_text: "OK".to_owned(),
            headers: Vec::new(),
            body: FetchedResponseBody::Stream(1),
        }),
    );
    engine.perform_microtask_checkpoint();
    exec(
        &mut engine,
        "Object.prototype.__defineGetter__('then', () => {
             delete Object.prototype.then;
             var ran = false;
             Promise.resolve().then(() => { ran = true; });
             document.createNodeIterator(document, -1, {
                 acceptNode() { return NodeFilter.FILTER_ACCEPT; }
             }).nextNode();
             log.push('microtasks ran: ' + ran);
             return undefined;
         });
         response.body.getReader().read().then(r => {
             log.push('read: ' + new TextDecoder().decode(r.value));
             testRunner.reportHarnessResults(log.join(' / '));
         });",
    );
    assert_eq!(engine.take_harness_results(), None, "nothing to read yet");

    engine.fetch_stream_event(1, StreamReadEvent::Chunk(b"late".to_vec()));
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "microtasks ran: false / read: late"
    );
}

#[test]
fn encoding_streams_decode_encode_surrogates_bom_and_tamper_resistance() {
    let out = run(
        "(async () => {
         async function collect(rs) {
             var out = [];
             var r = rs.getReader();
             while (true) {
                 var step = await r.read();
                 if (step.done) break;
                 out.push(step.value);
             }
             return out;
         }
         async function feed(ts, chunks) {
             var p = collect(ts.readable);
             var w = ts.writable.getWriter();
             for (var c of chunks) {
                 w.write(c);
             }
             w.close();
             return p;
         }
         // Descriptors, lengths, tags, non-construct calls, and constructor validation.
         log.push(
             TextDecoderStream.length,
             TextEncoderStream.length,
             TextDecoderStream.prototype[Symbol.toStringTag],
             TextEncoderStream.prototype[Symbol.toStringTag]
         );
         var ctorErrs = [];
         for (var fn of [
             () => TextDecoderStream(),
             () => TextEncoderStream(),
             () => new TextDecoderStream('replacement'),
             () => new TextDecoderStream('no-such-label'),
             () => new TextDecoderStream('utf-8', 42),
             () => new TextDecoderStream({ toString() { return {}; } }),
         ]) {
             try { fn(); ctorErrs.push('ok'); } catch (e) { ctorErrs.push(e.constructor.name); }
         }
         log.push(ctorErrs.join(','));
         // Getter attributes and WebIDL brand checks.
         var d0 = new TextDecoderStream();
         var d1 = new TextDecoderStream('UTF-16', { fatal: 1, ignoreBOM: 'yes' });
         var e0 = new TextEncoderStream();
         log.push(d0.encoding, d0.fatal, d0.ignoreBOM, d1.encoding, d1.fatal, d1.ignoreBOM, e0.encoding);
         var brandErrs = 0;
         for (var [proto, prop] of [
             [TextDecoderStream.prototype, 'encoding'],
             [TextDecoderStream.prototype, 'fatal'],
             [TextDecoderStream.prototype, 'ignoreBOM'],
             [TextDecoderStream.prototype, 'readable'],
             [TextDecoderStream.prototype, 'writable'],
             [TextEncoderStream.prototype, 'encoding'],
             [TextEncoderStream.prototype, 'readable'],
             [TextEncoderStream.prototype, 'writable'],
         ]) {
             var get = Object.getOwnPropertyDescriptor(proto, prop).get;
             try { get.call({}); } catch (e) { if (e instanceof TypeError) brandErrs++; }
         }
         log.push(brandErrs);
         // Split 3-byte UTF-8 BOM stripped once when ignoreBOM is false, preserved when true.
         var bomStrip = await feed(new TextDecoderStream(), [
             new Uint8Array([0xEF]),
             new Uint8Array([0xBB]),
             new Uint8Array([]),
             new Uint8Array([0xBF, 0xEF, 0xBB, 0xBF, 0x41]),
         ]);
         var bomKeep = await feed(new TextDecoderStream('utf-8', { ignoreBOM: true }), [
             new Uint8Array([0xEF, 0xBB, 0xBF, 0x42]),
         ]);
         var bomOnly = await feed(new TextDecoderStream(), [
             new Uint8Array([0xEF, 0xBB, 0xBF]),
         ]);
         log.push(bomStrip.length + ':' + bomStrip[0].codePointAt(0) + ':' + bomStrip[0][1]);
         log.push(bomKeep.length + ':' + bomKeep[0].codePointAt(0) + ':' + bomKeep[0][1]);
         log.push(bomOnly.length);
         // SharedArrayBuffer view and split 4-byte UTF-8 + fatal errors (chunk and EOF).
         var sab = new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer;
         new Uint8Array(sab, 0, 4).set([0xF0, 0x9F, 0x98, 0x80]);
         var fromSab = await feed(new TextDecoderStream(), [
             new Uint8Array(sab, 0, 2),
             new Uint8Array(sab, 2, 2),
         ]);
         log.push(fromSab.join('') === '\\u{1F600}');
         // Detached ArrayBuffer and view yield zero chunks without throwing.
         var ab = new ArrayBuffer(2);
         new Uint8Array(ab).set([65, 66]);
         var detachedView = new Uint8Array(ab);
         structuredClone(ab, { transfer: [ab] });
         var fromDetached = await feed(new TextDecoderStream(), [ab, detachedView]);
         log.push(fromDetached.length);
         // Non-buffer chunk, fatal malformed chunk, and fatal incomplete trailing bytes.
         var tdBad = new TextDecoderStream();
         var tdBadW = tdBad.writable.getWriter();
         var tdBadR = tdBad.readable.getReader();
         var badChunkErr = await Promise.all([
             tdBadW.write('not-bytes').then(() => 'ok', e => e.constructor.name),
             tdBadR.read().then(() => 'ok', e => e.constructor.name),
         ]);
         var tdFatal = new TextDecoderStream('utf-8', { fatal: true });
         var tdFatalR = tdFatal.readable.getReader();
         var tdFatalW = tdFatal.writable.getWriter();
         var fatalChunkErr = await Promise.all([
             tdFatalW.write(new Uint8Array([0xFF])).then(() => 'ok', e => e.constructor.name),
             tdFatalR.read().then(() => 'ok', e => e.constructor.name),
         ]);
         var tdEof = new TextDecoderStream('utf-8', { fatal: true });
         var tdEofR = tdEof.readable.getReader();
         var tdEofW = tdEof.writable.getWriter();
         tdEofW.write(new Uint8Array([0xF0, 0x9F]));
         var fatalEofErr = await Promise.all([
             tdEofW.close().then(() => 'ok', e => e.constructor.name),
             tdEofR.read().then(() => 'ok', e => e.constructor.name),
         ]);
         log.push(badChunkErr.join('+'), fatalChunkErr.join('+'), fatalEofErr.join('+'));
         // TextEncoderStream: split surrogate across empty chunk, unpaired high+ASCII, lone low, trailing high at flush.
         var encChunks = await feed(new TextEncoderStream(), [
             '',
             '\\uD83D',
             '',
             '\\uDE00',
             '\\uD83DA',
             '\\uDC00',
             '\\uD800',
         ]);
         var flat = [];
         for (var u of encChunks) {
             if (!(u instanceof Uint8Array) || u.length === 0) throw new Error('bad output chunk');
             flat.push(...u);
         }
         log.push(encChunks.length, flat.join(','));
         // Prototype tampering on TransformStream and Promise.prototype.then must not hijack internals.
         var origTs = globalThis.TransformStream;
         var origEnq = TransformStreamDefaultController.prototype.enqueue;
         var origThen = Promise.prototype.then;
         globalThis.TransformStream = function() { throw new Error('hijacked'); };
         TransformStreamDefaultController.prototype.enqueue = function() { throw new Error('hijacked'); };
         var tamperTd = new TextDecoderStream();
         var tamperTe = new TextEncoderStream();
         var rStream = tamperTe.readable.pipeThrough(tamperTd);
         var tamperedOut = collect(rStream);
         var tw = tamperTe.writable.getWriter();
         tw.write('ok');
         tw.close();
         var tamperedResult = await tamperedOut;
         globalThis.TransformStream = origTs;
         TransformStreamDefaultController.prototype.enqueue = origEnq;
         Promise.prototype.then = origThen;
         log.push(tamperedResult.join(''));
         // Throwing toString() preserves exact error identity; re-entrant cancel inside toString() is safe.
         var sentinel = { tag: 'boom' };
         var teErr = new TextEncoderStream();
         var teErrR = teErr.readable.getReader();
         var teErrW = teErr.writable.getWriter();
         var sameSentinel = await Promise.all([
             teErrW.write({ toString() { throw sentinel; } }).then(() => false, e => e === sentinel),
             teErrR.read().then(() => false, e => e === sentinel),
         ]);
         var teReent = new TextEncoderStream();
         var teReentR = teReent.readable.getReader();
         var teReentW = teReent.writable.getWriter();
         var reentRead = teReentR.read();
         await teReentW.write({ toString() { teReentR.cancel('stop').catch(() => {}); return 'after'; } }).catch(() => {});
         await reentRead.catch(() => {});
         log.push(sameSentinel.join('+'));
         })().catch(e => log.push('ERR:' + e));",
    );
    assert_eq!(
        out,
        "0 / 0 / TextDecoderStream / TextEncoderStream / \
         TypeError,TypeError,RangeError,RangeError,TypeError,TypeError / \
         utf-8 / false / false / utf-16le / true / true / utf-8 / 8 / \
         1:65279:A / 1:65279:B / 0 / true / 0 / \
         TypeError+TypeError / TypeError+TypeError / TypeError+TypeError / \
         4 / 240,159,152,128,239,191,189,65,239,191,189,239,191,189 / ok / true+true"
    );
}

#[test]
fn encoding_streams_cross_realm_detached_and_codec_cleanup() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_window(top, "https://example.test/", Instant::now())
        .expect("a window");
    let exec = |engine: &mut crate::TestEngine, source: &str| {
        engine.run_classic_script(
            top,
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
        engine.perform_microtask_checkpoint();
        engine.run_all_due_tasks();
        engine.perform_microtask_checkpoint();
    };
    assert_eq!(engine.active_transform_codecs(), 0);
    exec(
        &mut engine,
        "var log = [];
         var f = document.createElement('iframe');
         document.appendChild(document.createElement('html'))
             .appendChild(document.createElement('body'))
             .appendChild(f);
         var cw = f.contentWindow;
         var te = new cw.TextEncoderStream();
         var td = new cw.TextDecoderStream();
         var tdErr = new cw.TextDecoderStream('utf-8', { fatal: true });
         var tdBad = new cw.TextDecoderStream();
         var teErr = new cw.TextEncoderStream();
         var cancelStream = new TextDecoderStream();
         var abortStream = new TextEncoderStream();
         var kept = [new TextDecoderStream(), new TextEncoderStream()];
         var pTe = (async () => {
             var w = te.writable.getWriter();
             var wp = w.write('A');
             var res = await te.readable.getReader().read();
             await wp;
             await w.close();
             return (res.constructor === cw.Object) + '/' + (res.value.constructor === cw.Uint8Array);
         })();
         var pTd = (async () => {
             var r = td.readable.getReader();
             var w = td.writable.getWriter();
             var wp = w.write(new Uint8Array([66]));
             f.remove();
             var res = await r.read();
             await wp;
             await w.close();
             return (res.constructor === cw.Object) + '/' + res.value;
         })();
         var pTdErr = (async () => {
             var r = tdErr.readable.getReader();
             var w = tdErr.writable.getWriter();
             var wp = w.write(new Uint8Array([0xFF])).then(() => false, e => e instanceof cw.TypeError);
             await r.read().catch(() => {});
             return await wp;
         })();
         var pTdBad = (async () => {
             var r = tdBad.readable.getReader();
             var w = tdBad.writable.getWriter();
             var wp = w.write({}).then(() => false, e => e instanceof cw.TypeError);
             await r.read().catch(() => {});
             return await wp;
         })();
         var pTeErr = (async () => {
             var r = teErr.readable.getReader();
             var w = teErr.writable.getWriter();
             var wp = w.write({ toString() { return {}; } }).then(() => false, e => e instanceof cw.TypeError);
             await r.read().catch(() => {});
             return await wp;
         })();
         var pCancel = cancelStream.readable.cancel('done');
         var pAbort = abortStream.writable.abort('done');
         var done = Promise.all([pTe, pTd, pTdErr, pTdBad, pTeErr, pCancel, pAbort]).then(vals => {
             testRunner.reportHarnessResults(vals.slice(0, 5).join(' / '));
         });",
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "true/true / true/B / true / true / true"
    );
    // All flushed, cancelled, aborted, and errored codecs were removed eagerly
    // even while their wrappers remain strongly referenced; only `kept` stays live.
    assert_eq!(engine.active_transform_codecs(), 2);
    exec(&mut engine, "kept = null; gc(); gc(); gc();");
    assert_eq!(
        engine.active_transform_codecs(),
        0,
        "abandoned encoding transform codecs should be pruned by GC finalizers"
    );
}

#[test]
fn compression_streams_roundtrip_gzip_headers_and_descriptors() {
    let out = run(
        "var log = [];
         function errName(fn) {
             try { fn(); return 'none'; } catch (e) { return e.constructor.name; }
         }
         async function runStream(stream, chunks) {
             var reader = stream.readable.getReader();
             var writer = stream.writable.getWriter();
             var reading = (async () => {
                 var parts = [];
                 while (true) {
                     var step = await reader.read();
                     if (step.done) break;
                     if (!(step.value instanceof Uint8Array) || step.value.byteLength === 0) {
                         throw new Error('invalid emitted chunk');
                     }
                     parts.push(step.value);
                 }
                 var total = parts.reduce((n, p) => n + p.byteLength, 0);
                 var out = new Uint8Array(total);
                 var off = 0;
                 for (var p of parts) { out.set(p, off); off += p.byteLength; }
                 return out;
             })();
             for (var c of chunks) {
                 writer.write(c);
             }
             await writer.close();
             return await reading;
         }
         function crc32(bytes) {
             var c = 0xFFFFFFFF;
             for (var b of bytes) {
                 c ^= b;
                 for (var k = 0; k < 8; k++) {
                     c = (c >>> 1) ^ (0xEDB88320 & (-(c & 1)));
                 }
             }
             return (c ^ 0xFFFFFFFF) >>> 0;
         }
         function buildGzipWithOptions(extraBytes, nameStr, commentStr, flagsOverride, flipHcrc) {
             var header = [0x1F, 0x8B, 0x08, flagsOverride, 1, 2, 3, 4, 0, 3];
             if (extraBytes !== null) {
                 header.push(extraBytes.length & 0xFF, (extraBytes.length >>> 8) & 0xFF);
                 for (var b of extraBytes) header.push(b);
             }
             if (nameStr !== null) {
                 for (var i = 0; i < nameStr.length; i++) header.push(nameStr.charCodeAt(i));
                 header.push(0);
             }
             if (commentStr !== null) {
                 for (var i = 0; i < commentStr.length; i++) header.push(commentStr.charCodeAt(i));
                 header.push(0);
             }
             if (flagsOverride & 0x02) {
                 var hc = crc32(header) & 0xFFFF;
                 if (flipHcrc) hc ^= 1;
                 header.push(hc & 0xFF, (hc >>> 8) & 0xFF);
             }
             var body = [0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0x07, 0x00]; // raw deflate('hello')
             var sum = crc32([104, 101, 108, 108, 111]);
             var trailer = [
                 sum & 0xFF, (sum >>> 8) & 0xFF, (sum >>> 16) & 0xFF, (sum >>> 24) & 0xFF,
                 5, 0, 0, 0,
             ];
             return new Uint8Array([...header, ...body, ...trailer]);
         }
         async function expectTypeError(stream, chunks) {
             var reader = stream.readable.getReader();
             var writer = stream.writable.getWriter();
             for (var c of chunks) {
                 writer.write(c).catch(() => {});
             }
             writer.close().catch(() => {});
             try {
                 while (!(await reader.read()).done) {}
                 return 'ok';
             } catch (e) {
                 return e instanceof TypeError ? 'TypeError' : e.constructor.name;
             }
         }
         (async () => {
             log.push(
                 CompressionStream.length,
                 DecompressionStream.length,
                 CompressionStream.prototype[Symbol.toStringTag],
                 DecompressionStream.prototype[Symbol.toStringTag]
             );
             var csInst = new CompressionStream('gzip');
             var dsInst = new DecompressionStream('gzip');
             var customErr = { tag: 'fmt' };
             var gotCustom = false;
             try { new CompressionStream({ toString() { throw customErr; } }); } catch (e) { gotCustom = e === customErr; }
             log.push([
                 errName(() => CompressionStream('gzip')),
                 errName(() => DecompressionStream('gzip')),
                 errName(() => new CompressionStream()),
                 errName(() => new DecompressionStream()),
                 errName(() => new CompressionStream('zstd')),
                 errName(() => new DecompressionStream('zstd')),
                 errName(() => Object.getOwnPropertyDescriptor(CompressionStream.prototype, 'readable').get.call(dsInst)),
                 errName(() => Object.getOwnPropertyDescriptor(DecompressionStream.prototype, 'writable').get.call(csInst)),
                 gotCustom,
             ].join(','));
             await csInst.readable.cancel();
             await dsInst.readable.cancel();

             var formats = ['deflate', 'deflate-raw', 'gzip', 'brotli'];
             var big = new Uint8Array(80000);
             for (var i = 0; i < big.length; i++) big[i] = (i * 31) & 0x3F;
             var sample = new TextEncoder().encode('hello streaming compression!');
             var results = [];
             for (var fmt of formats) {
                 var emptyC = await runStream(new CompressionStream(fmt), []);
                 var emptyD = await runStream(new DecompressionStream(fmt), [emptyC]);
                 var multiC = await runStream(new CompressionStream(fmt), [
                     new Uint8Array(0),
                     sample.subarray(0, 10),
                     new Uint8Array(0),
                     sample.subarray(10),
                 ]);
                 var ones = [];
                 for (var j = 0; j < multiC.length; j++) ones.push(multiC.subarray(j, j + 1));
                 var splitD = await runStream(new DecompressionStream(fmt), ones);
                 var bigC = await runStream(new CompressionStream(fmt), [big]);
                 var bigD = await runStream(new DecompressionStream(fmt), [bigC]);
                 var ok = emptyD.length === 0
                     && splitD.length === sample.length
                     && splitD.every((v, idx) => v === sample[idx])
                     && bigC.length < big.length
                     && bigD.length === big.length
                     && bigD.every((v, idx) => v === big[idx]);
                 results.push(fmt + ':' + ok);
             }
             log.push(results.join(','));

             // Gzip optional RFC 1952 fields: FEXTRA + FNAME + FCOMMENT + valid FHCRC split 1 byte at a time.
             var fullGzip = buildGzipWithOptions([1, 2, 3], 'a.txt', 'note', 0x1E, false);
             var gzipOnes = Array.from(fullGzip, b => new Uint8Array([b]));
             var decOpt = new TextDecoder().decode(await runStream(new DecompressionStream('gzip'), gzipOnes));
             // Zero-length FEXTRA with FHCRC also transitions cleanly.
             var zeroExtra = buildGzipWithOptions([], null, null, 0x06, false);
             var decZeroExtra = new TextDecoder().decode(await runStream(new DecompressionStream('gzip'), [zeroExtra]));
             // Bad FHCRC, reserved flag bits, bad CRC32, bad ISIZE, and concatenated second member must reject.
             var badHcrc = buildGzipWithOptions([1, 2, 3], 'a.txt', 'note', 0x1E, true);
             var badReserved = buildGzipWithOptions(null, null, null, 0x20, false);
             var badCrc = fullGzip.slice();
             badCrc[badCrc.length - 8] ^= 0xFF;
             var badIsize = fullGzip.slice();
             badIsize[badIsize.length - 1] ^= 0x01;
             var concatTwo = new Uint8Array(zeroExtra.length * 2);
             concatTwo.set(zeroExtra, 0);
             concatTwo.set(zeroExtra, zeroExtra.length);
             var gzipChecks = [
                 decOpt,
                 decZeroExtra,
                 await expectTypeError(new DecompressionStream('gzip'), [badHcrc]),
                 await expectTypeError(new DecompressionStream('gzip'), [badReserved]),
                 await expectTypeError(new DecompressionStream('gzip'), [badCrc]),
                 await expectTypeError(new DecompressionStream('gzip'), [badIsize]),
                 await expectTypeError(new DecompressionStream('gzip'), [concatTwo]),
             ];
             log.push(gzipChecks.join(','));

             // Tampering with TransformStream and its controller prototype cannot hijack compression streams.
             var origTs = globalThis.TransformStream;
             var origEnq = TransformStreamDefaultController.prototype.enqueue;
             globalThis.TransformStream = function() { throw new Error('hijacked'); };
             TransformStreamDefaultController.prototype.enqueue = function() { throw new Error('hijacked'); };
             var cTamper = await runStream(new CompressionStream('deflate'), [sample]);
             var dTamper = await runStream(new DecompressionStream('deflate'), [cTamper]);
             globalThis.TransformStream = origTs;
             TransformStreamDefaultController.prototype.enqueue = origEnq;
             log.push(new TextDecoder().decode(dTamper));
         })().catch(e => log.push('ERR:' + e));",
    );
    assert_eq!(
        out,
        "1 / 1 / CompressionStream / DecompressionStream / \
         TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,true / \
         deflate:true,deflate-raw:true,gzip:true,brotli:true / \
         hello,hello,TypeError,TypeError,TypeError,TypeError,TypeError / \
         hello streaming compression!"
    );
}

#[test]
fn compression_streams_strict_errors_shared_reject_and_cleanup() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_window(top, "https://example.test/", Instant::now())
        .expect("a window");
    let exec = |engine: &mut crate::TestEngine, source: &str| {
        engine.run_classic_script(
            top,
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
        engine.perform_microtask_checkpoint();
        engine.run_all_due_tasks();
        engine.perform_microtask_checkpoint();
    };
    assert_eq!(engine.active_transform_codecs(), 0);
    exec(
        &mut engine,
        "var f = document.createElement('iframe');
         document.appendChild(document.createElement('html'))
             .appendChild(document.createElement('body'))
             .appendChild(f);
         var cw = f.contentWindow;
         var sab = new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer;
         var kept = [new CompressionStream('brotli'), new DecompressionStream('brotli')];
         async function compressOne(fmt, text) {
             var cs = new CompressionStream(fmt);
             var r = cs.readable.getReader();
             var w = cs.writable.getWriter();
             var parts = [];
             var reading = (async () => {
                 while (true) {
                     var s = await r.read();
                     if (s.done) break;
                     parts.push(...s.value);
                 }
                 return new Uint8Array(parts);
             })();
             w.write(new TextEncoder().encode(text));
             await w.close();
             return await reading;
         }
         async function failsTypeError(ctor, fmt, chunks, errCtor) {
             var s = new ctor(fmt);
             var r = s.readable.getReader();
             var w = s.writable.getWriter();
             for (var c of chunks) w.write(c).catch(() => {});
             w.close().catch(() => {});
             try {
                 while (!(await r.read()).done) {}
                 return false;
             } catch (e) {
                 return e instanceof errCtor;
             }
         }
         (async () => {
             var formats = ['deflate', 'deflate-raw', 'gzip', 'brotli'];
             var badSharedOk = true;
             var emptyTruncOk = true;
             var extraSameChunkOk = true;
             var extraNextChunkOk = true;
             for (var fmt of formats) {
                 var valid = await compressOne(fmt, 'payload');
                 var sharedValid = new Uint8Array(sab, 0, valid.length);
                 sharedValid.set(valid);
                 badSharedOk &&= await failsTypeError(DecompressionStream, fmt, [sharedValid], TypeError);
                 for (var bad of [sab, new Uint8Array(sab), 'text']) {
                     badSharedOk &&= await failsTypeError(CompressionStream, fmt, [bad], TypeError);
                     badSharedOk &&= await failsTypeError(DecompressionStream, fmt, [bad], TypeError);
                 }
                 emptyTruncOk &&= await failsTypeError(DecompressionStream, fmt, [], TypeError);
                 emptyTruncOk &&= await failsTypeError(DecompressionStream, fmt, [new Uint8Array(0)], TypeError);
                 emptyTruncOk &&= await failsTypeError(DecompressionStream, fmt, [valid.subarray(0, valid.length - 1)], TypeError);

                 // Same-chunk trailing junk emits valid decoded payload before rejecting with TypeError.
                 var withPad = new Uint8Array([...valid, 0]);
                 var ds1 = new DecompressionStream(fmt);
                 var r1 = ds1.readable.getReader();
                 var w1 = ds1.writable.getWriter();
                 w1.write(withPad).catch(() => {});
                 var first = await r1.read();
                 var secondErr = await r1.read().then(() => false, e => e instanceof TypeError);
                 extraSameChunkOk &&= !first.done && new TextDecoder().decode(first.value) === 'payload' && secondErr;

                 // Separate-chunk trailing byte and concatenated second member after completion also reject with TypeError.
                 extraNextChunkOk &&= await failsTypeError(DecompressionStream, fmt, [valid, new Uint8Array(0), new Uint8Array([0])], TypeError);
                 extraNextChunkOk &&= await failsTypeError(DecompressionStream, fmt, [valid, valid], TypeError);
             }
             // Raw deflate fed into zlib 'deflate' must reject.
             var rawHello = new Uint8Array([0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0x07, 0x00]);
             var rawInZlib = await failsTypeError(DecompressionStream, 'deflate', [rawHello], TypeError);
             // Zlib stream with FDICT flag set (single chunk and split across first 2 bytes) must reject.
             var fdict = new Uint8Array([0x78, 0xBB, 0x74, 0xEE, 0x09, 0x59, 0x2B, 0xC1, 0x2E, 0x0C, 0x00, 0x74, 0xEE, 0x09, 0x59]);
             var fdictSingle = await failsTypeError(DecompressionStream, 'deflate', [fdict], TypeError);
             var dsFdict = new DecompressionStream('deflate');
             var rFdict = dsFdict.readable.getReader();
             var wFdict = dsFdict.writable.getWriter();
             wFdict.write(fdict.subarray(0, 1)).catch(() => {});
             var fdictWriteErr = wFdict.write(fdict.subarray(1, 2)).then(() => false, e => e instanceof TypeError);
             var fdictReadErr = rFdict.read().then(() => false, e => e instanceof TypeError);
             var fdictSplit = (await fdictWriteErr) && (await fdictReadErr);
             // Standard RFC 7932 brotli rejects non-standard large window (lgwin = 25).
             var largeWinBr = new Uint8Array([17, 25, 20, 0, 2, 72, 101, 108, 108, 111, 32, 87, 111, 114, 108, 100, 3]);
             var rejectLargeWin = await failsTypeError(DecompressionStream, 'brotli', [largeWinBr], TypeError);
             // Cross-realm errors come from the stream's creation realm.
             var crossCsErr = await failsTypeError(cw.CompressionStream, 'gzip', [{}], cw.TypeError);
             var crossDsErr = await failsTypeError(cw.DecompressionStream, 'gzip', [new Uint8Array([0])], cw.TypeError);
             var crossFlushErr = await failsTypeError(cw.DecompressionStream, 'brotli', [], cw.TypeError);
             await new CompressionStream('gzip').readable.cancel();
             await new DecompressionStream('deflate').writable.abort();
             testRunner.reportHarnessResults([
                 badSharedOk, emptyTruncOk, extraSameChunkOk, extraNextChunkOk,
                 rawInZlib, fdictSingle, fdictSplit, rejectLargeWin,
                 crossCsErr, crossDsErr, crossFlushErr,
             ].join(','));
         })();",
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "true,true,true,true,true,true,true,true,true,true,true"
    );
    assert_eq!(engine.active_transform_codecs(), 2);
    exec(&mut engine, "kept = null; gc(); gc(); gc();");
    assert_eq!(
        engine.active_transform_codecs(),
        0,
        "abandoned compression transform codecs should be pruned by GC finalizers"
    );
}

/// A `WebAssembly.compileStreaming()` whose response's stream nothing can
/// go on with any more is given up when a later body is read: V8, told so
/// outside any borrow of the state, may run anything then.
#[test]
fn a_module_whose_stream_is_collected_is_given_up() {
    let mut engine = new_transfer_test_engine();
    exec_and_drain(
        &mut engine,
        "var of = body => new Response(body, { headers: { 'Content-Type': 'application/wasm' } });
         (() => { for (var i = 0; i < 3; i++) {
             WebAssembly.compileStreaming(of(new ReadableStream({
                 start(c) { c.enqueue(new Uint8Array([0, 97, 115, 109])); }
             }))).then(() => 0, () => 0);
         } })();",
    );
    exec_and_drain(&mut engine, "gc(); gc(); gc();");
    exec_and_drain(
        &mut engine,
        "new Response(new ReadableStream({ start(c) { c.close(); } })).text()
             .then(text => testRunner.reportHarnessResults('read ' + text.length));",
    );
    assert_eq!(engine.take_harness_results().expect("reported"), "read 0");
}

fn new_transfer_test_engine() -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_window(top, "https://example.test/", Instant::now())
        .expect("a window");
    engine
}

fn exec_and_drain(engine: &mut crate::TestEngine, source: &str) {
    let top = engine.top_frame();
    engine.run_classic_script(
        top,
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
    for _ in 0..64 {
        engine.perform_microtask_checkpoint();
        engine.port_messages_arrived();
        let ran = engine.run_due_tasks();
        engine.perform_microtask_checkpoint();
        engine.port_messages_arrived();
        if !ran {
            break;
        }
    }
}

#[test]
fn transferable_streams_roundtrip_backpressure_and_ordering() {
    let mut engine = new_transfer_test_engine();
    assert_eq!(engine.active_stream_ports(), 0);
    exec_and_drain(
        &mut engine,
        r#"
        var nextTurn = () => new Promise(r => {
            var c = new MessageChannel();
            c.port1.onmessage = () => { c.port1.close(); c.port2.close(); r(); };
            c.port2.postMessage(0);
        });
        var unhandled = [];
        window.addEventListener('unhandledrejection', e => unhandled.push(String(e.reason)));
        (async () => {
            // 1. structuredClone round-trip for ReadableStream, WritableStream, TransformStream
            //    plus immediate locking and duplicate identity preservation.
            var origRs = new ReadableStream({
                start(c) {
                    var circ = { tag: 'circ' };
                    circ.self = circ;
                    c.enqueue(circ);
                    c.enqueue(new DOMException('note', 'AbortError'));
                    c.enqueue(new TypeError('typed'));
                    c.close();
                }
            });
            var [rsA, rsB] = structuredClone([origRs, origRs], { transfer: [origRs] });
            var rsLockedSync = origRs.locked === true && rsA === rsB && rsA instanceof ReadableStream;
            var rdr = ReadableStream.prototype.getReader.call(rsA);
            var c1 = (await rdr.read()).value;
            var c2 = (await rdr.read()).value;
            var c3 = (await rdr.read()).value;
            var c4 = await rdr.read();
            var rsValuesOk = c1.tag === 'circ' && c1.self === c1
                && c2 instanceof DOMException && c2.name === 'AbortError' && c2.message === 'note'
                && c3 instanceof TypeError && c3.message === 'typed'
                && c4.done === true;

            // Empty ReadableStream closed immediately resolves reader.closed without calling read().
            var emptyRs = new ReadableStream({ start(c) { c.close(); } });
            var emptyClone = structuredClone(emptyRs, { transfer: [emptyRs] });
            await emptyClone.getReader().closed;
            var emptyCloseOk = true;

            // WritableStream round-trip with backpressure (desiredSize = 1; first write resolves
            // while underlying write hangs; second write waits until underlying write completes).
            var written = [];
            var releaseFirst;
            var firstStartedResolve;
            var firstStarted = new Promise(r => { firstStartedResolve = r; });
            var origWsClosedResolve;
            var origWsClosed = new Promise(r => { origWsClosedResolve = r; });
            var hiWs = new WritableStream({}, { highWaterMark: 16 });
            var hiWs2 = structuredClone(hiWs, { transfer: [hiWs] });
            var hiWriter = hiWs2.getWriter();
            var wsInitialDesired = hiWriter.desiredSize === 1;
            await hiWriter.close();

            var origWs = new WritableStream({
                write(chunk) {
                    written.push(chunk);
                    if (chunk === 'one') {
                        firstStartedResolve();
                        return new Promise(r => { releaseFirst = r; });
                    }
                },
                close() { origWsClosedResolve(); }
            });
            var ws2 = structuredClone(origWs, { transfer: [origWs] });
            var wsLockedSync = origWs.locked === true && ws2 instanceof WritableStream;
            var wtr = WritableStream.prototype.getWriter.call(ws2);
            wsInitialDesired = wsInitialDesired && wtr.desiredSize === 1;
            await wtr.write('one');
            await firstStarted;
            var secondResolved = false;
            var secondWrite = wtr.write('two').then(() => { secondResolved = true; });
            await nextTurn();
            var wsBackpressureHeld = !secondResolved;
            releaseFirst();
            await secondWrite;
            await wtr.close();
            await origWsClosed;
            var wsValuesOk = written.join(',') === 'one,two';

            // ReadableStream backpressure: HWM 2 + 1 transferred chunk slot = exactly 3 pulls.
            var pulls = 0;
            var bpCtrl;
            var bpRs = new ReadableStream({
                start(c) { bpCtrl = c; },
                pull(c) { pulls++; c.enqueue(pulls); }
            }, { highWaterMark: 2 });
            var bpRs2 = structuredClone(bpRs, { transfer: [bpRs] });
            await nextTurn();
            var rsPullsBeforeRead = pulls;
            var bpReader = bpRs2.getReader();
            var bpFirst = (await bpReader.read()).value;
            await nextTurn();
            var rsPullsAfterRead = pulls;
            await bpReader.cancel('done');
            var rsBackpressureOk = rsPullsBeforeRead === 3 && bpFirst === 1 && rsPullsAfterRead === 4;

            // 2. Interleaved postMessage ordering with MessagePorts; MessageEvent.ports hides stream ends.
            var ch1 = new MessageChannel();
            var ch2 = new MessageChannel();
            var iRs = new ReadableStream({ start(c) { c.enqueue('from-rs'); c.close(); } });
            var iWsLog = [];
            var iWs = new WritableStream({ write(v) { iWsLog.push(v); } });
            var iTs = new TransformStream({
                transform(chunk, ctrl) { ctrl.enqueue(chunk.toUpperCase()); }
            });
            var origTransformCtor = window.TransformStream;
            window.TransformStream = function() { throw new Error('must not call global TransformStream'); };
            var msgPromise = new Promise(resolve => {
                window.addEventListener('message', e => resolve(e), { once: true });
            });
            window.postMessage(
                { ws: iWs, p2: ch2.port2, ts: iTs, p1: ch1.port2, rs: iRs },
                '*',
                [iRs, ch1.port2, iTs, ch2.port2, iWs]
            );
            var evt = await msgPromise;
            window.TransformStream = origTransformCtor;
            var portsHiddenOk = evt.ports.length === 2
                && evt.ports[0] === evt.data.p1
                && evt.ports[1] === evt.data.p2;
            var p1Msg = new Promise(r => { ch1.port1.onmessage = e => r(e.data); });
            var p2Msg = new Promise(r => { ch2.port1.onmessage = e => r(e.data); });
            evt.ports[0].postMessage('alpha');
            evt.ports[1].postMessage('beta');
            var userPortsOrderOk = (await p1Msg) === 'alpha' && (await p2Msg) === 'beta';
            ch1.port1.close(); ch2.port1.close(); evt.ports[0].close(); evt.ports[1].close();
            var tsBrandOk = evt.data.ts instanceof origTransformCtor;
            var tsW = evt.data.ts.writable.getWriter();
            var tsR = evt.data.ts.readable.getReader();
            tsW.write('hello');
            tsW.close();
            var tsOut = (await tsR.read()).value;
            var tsDone = (await tsR.read()).done;
            var iRsR = evt.data.rs.getReader();
            var iRsOut = (await iRsR.read()).value;
            var iRsDone = (await iRsR.read()).done;
            var iWsW = evt.data.ws.getWriter();
            await iWsW.write('sink');
            await iWsW.close();
            await nextTurn();
            var interleaveStreamsOk = tsBrandOk && tsOut === 'HELLO' && tsDone
                && iRsOut === 'from-rs' && iRsDone && iWsLog.join(',') === 'sink';

            // 3. Prototype tampering immunity (Object.prototype, Promise.prototype.then,
            //    MessagePort.prototype.postMessage, MessageEvent.prototype.data).
            var tamperHits = 0;
            var origPromiseThen = Promise.prototype.then;
            var origPortPost = MessagePort.prototype.postMessage;
            var origEventData = Object.getOwnPropertyDescriptor(MessageEvent.prototype, 'data');
            Promise.prototype.then = function() { tamperHits++; return origPromiseThen.apply(this, arguments); };
            MessagePort.prototype.postMessage = function() { tamperHits++; };
            Object.defineProperty(MessageEvent.prototype, 'data', {
                configurable: true,
                get() { tamperHits++; return null; }
            });
            Object.defineProperty(Object.prototype, 'type', {
                configurable: true,
                get() { tamperHits++; return 'evil'; },
                set() { tamperHits++; }
            });
            Object.defineProperty(Object.prototype, 'value', {
                configurable: true,
                get() { tamperHits++; return 'evil'; },
                set() { tamperHits++; }
            });
            var tRs = new ReadableStream({ type: undefined, start(c) { c.enqueue('safe'); c.close(); } });
            var tRs2 = structuredClone(tRs, { transfer: [tRs] });
            var tRdr = tRs2.getReader();
            var tP1 = tRdr.read();
            var tP2 = tRdr.read();
            var tVal = (await tP1).value;
            var tEnd = (await tP2).done;
            delete Object.prototype.type;
            delete Object.prototype.value;
            Promise.prototype.then = origPromiseThen;
            MessagePort.prototype.postMessage = origPortPost;
            Object.defineProperty(MessageEvent.prototype, 'data', origEventData);
            var tamperOk = tVal === 'safe' && tEnd === true && tamperHits === 0;

            await nextTurn();
            testRunner.reportHarnessResults([
                rsLockedSync, rsValuesOk, emptyCloseOk,
                wsLockedSync, wsInitialDesired, wsBackpressureHeld, wsValuesOk,
                rsBackpressureOk, portsHiddenOk, userPortsOrderOk,
                interleaveStreamsOk, tamperOk, unhandled.length === 0
            ].join(','));
        })().catch(e => testRunner.reportHarnessResults('ERR:' + e));
        "#,
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "true,true,true,true,true,true,true,true,true,true,true,true,true"
    );
    assert_eq!(
        engine.active_stream_ports(),
        0,
        "completed stream transfers should release every hidden port entry"
    );
}

#[test]
fn transferable_streams_atomic_validation_errors_and_cleanup() {
    let mut engine = new_transfer_test_engine();
    assert_eq!(engine.active_stream_ports(), 0);
    exec_and_drain(
        &mut engine,
        r#"
        var nextTurn = () => new Promise(r => {
            var c = new MessageChannel();
            c.port1.onmessage = () => { c.port1.close(); c.port2.close(); r(); };
            c.port2.postMessage(0);
        });
        var unhandled = [];
        window.addEventListener('unhandledrejection', e => unhandled.push(String(e.reason)));
        function isDataClone(fn) {
            try { fn(); return false; } catch (e) { return e instanceof DOMException && e.name === 'DataCloneError'; }
        }
        (async () => {
            // 1. Missing from transfer list throws DataCloneError (never cloned as `{}`).
            var uRs = new ReadableStream();
            var uWs = new WritableStream();
            var uTs = new TransformStream();
            var missingOk = isDataClone(() => structuredClone(uRs))
                && isDataClone(() => structuredClone(uWs))
                && isDataClone(() => structuredClone(uTs))
                && isDataClone(() => structuredClone(uTs.readable, { transfer: [uTs] }))
                && !uRs.locked && !uWs.locked && !uTs.readable.locked && !uTs.writable.locked;

            // 2. Duplicates and TransformStream + member combinations throw atomically.
            var ab = new ArrayBuffer(8);
            var dupOk = isDataClone(() => structuredClone([uRs, ab], { transfer: [ab, uRs, uRs] }))
                && isDataClone(() => structuredClone([uWs, ab], { transfer: [ab, uWs, uWs] }))
                && isDataClone(() => structuredClone([uTs, ab], { transfer: [ab, uTs, uTs] }))
                && isDataClone(() => structuredClone([uTs, uTs.readable, ab], { transfer: [ab, uTs, uTs.readable] }))
                && isDataClone(() => structuredClone([uTs.readable, uTs, ab], { transfer: [ab, uTs.readable, uTs] }))
                && isDataClone(() => structuredClone([uTs, uTs.writable, ab], { transfer: [ab, uTs, uTs.writable] }))
                && isDataClone(() => structuredClone([uTs.writable, uTs, ab], { transfer: [ab, uTs.writable, uTs] }))
                && ab.byteLength === 8 && !uRs.locked && !uWs.locked
                && !uTs.readable.locked && !uTs.writable.locked;

            // 3. Locked streams (including one side of TransformStream or locked mid-serialize by getter)
            //    reject atomically without locking sibling ends or detaching ArrayBuffer.
            var lRs = new ReadableStream(); lRs.getReader();
            var lWs = new WritableStream(); lWs.getWriter();
            var tsLockR = new TransformStream(); tsLockR.readable.getReader();
            var tsLockW = new TransformStream(); tsLockW.writable.getWriter();
            var getterTs = new TransformStream();
            var lockedOk = isDataClone(() => structuredClone([uRs, lRs, ab], { transfer: [uRs, lRs, ab] }))
                && isDataClone(() => structuredClone([uWs, lWs, ab], { transfer: [uWs, lWs, ab] }))
                && isDataClone(() => structuredClone(tsLockR, { transfer: [tsLockR] }))
                && !tsLockR.writable.locked
                && isDataClone(() => structuredClone(tsLockW, { transfer: [tsLockW] }))
                && !tsLockW.readable.locked
                && isDataClone(() => structuredClone(
                    { get lockIt() { getterTs.writable.getWriter(); return 1; } },
                    { transfer: [uRs, ab, getterTs] }
                ))
                && !uRs.locked && !getterTs.readable.locked && ab.byteLength === 8;

            // 4. GenericTransformStream wrappers and storage serialization throw DataCloneError.
            var tds = new TextDecoderStream();
            var tes = new TextEncoderStream();
            var cs = new CompressionStream('gzip');
            var ds = new DecompressionStream('gzip');
            var nonTransferOk = [tds, tes, cs, ds].every(s =>
                isDataClone(() => structuredClone(s)) && isDataClone(() => structuredClone(s, { transfer: [s] }))
            );
            var storageOk = isDataClone(() => history.pushState(uRs, ''))
                && isDataClone(() => history.pushState(uWs, ''))
                && isDataClone(() => history.pushState(uTs, ''));

            // 5. Uncloneable chunk on WritableStream rejects write & closed and aborts original with DataCloneError.
            var origAbortName = '';
            var origAborted = new Promise(r => {
                var ws = new WritableStream({
                    abort(reason) { origAbortName = reason && reason.name; r(); }
                });
                var ws2 = structuredClone(ws, { transfer: [ws] });
                var w = ws2.getWriter();
                window._badWriteCheck = (async () => {
                    var writeErr = await w.write(new WritableStream()).then(() => '', e => e.name);
                    var closedErr = await w.closed.then(() => '', e => e.name);
                    return writeErr === 'DataCloneError' && closedErr === 'DataCloneError';
                })();
            });
            var badWriteOk = (await window._badWriteCheck);
            await origAborted;
            badWriteOk = badWriteOk && origAbortName === 'DataCloneError';

            // 6. Uncloneable cancel reason on ReadableStream rejects with DataCloneError and propagates to source.
            var origCancelName = '';
            var origCanceled = new Promise(r => {
                var rs = new ReadableStream({
                    cancel(reason) { origCancelName = reason && reason.name; r(); }
                });
                var rs2 = structuredClone(rs, { transfer: [rs] });
                window._badCancelCheck = rs2.cancel(Symbol('nope')).then(() => '', e => e.name);
            });
            var badCancelOk = (await window._badCancelCheck) === 'DataCloneError';
            await origCanceled;
            badCancelOk = badCancelOk && origCancelName === 'DataCloneError';

            // 7. Uncloneable abort reason on WritableStream rejects with DataCloneError and propagates to sink.
            var origAbort2Name = '';
            var origAborted2 = new Promise(r => {
                var ws = new WritableStream({
                    abort(reason) { origAbort2Name = reason && reason.name; r(); }
                });
                var ws2 = structuredClone(ws, { transfer: [ws] });
                window._badAbortCheck = ws2.abort(() => {}).then(() => '', e => e.name);
            });
            var badAbortOk = (await window._badAbortCheck) === 'DataCloneError';
            await origAborted2;
            badAbortOk = badAbortOk && origAbort2Name === 'DataCloneError';

            // 8. Source already errored with uncloneable Symbol propagates DataCloneError with no unhandledrejection.
            var erroredSrc = new ReadableStream({ start(c) { c.error(Symbol('boom')); } });
            var erroredClone = structuredClone(erroredSrc, { transfer: [erroredSrc] });
            var preErroredOk = (await erroredClone.getReader().read().then(() => '', e => e.name)) === 'DataCloneError';

            // 9. Transferred stream omitted from `data` still locks source, hides port, and closes unclaimed end.
            var omitRs1 = new ReadableStream();
            structuredClone({}, { transfer: [omitRs1] });
            var omitRs2 = new ReadableStream();
            var omitEvt = new Promise(r => window.addEventListener('message', e => r(e), { once: true }));
            window.postMessage({}, '*', [omitRs2]);
            var omitOk = omitRs1.locked && omitRs2.locked && (await omitEvt).ports.length === 0;

            // 10. Canceling a freshly transferred ReadableStream invokes `pull()` only once before `cancel()`.
            var singlePullEvents = [];
            var singleCancelDone;
            var singleCancelPromise = new Promise(r => { singleCancelDone = r; });
            var singleRs = new ReadableStream({
                pull() { singlePullEvents.push('pull'); },
                cancel(r) { singlePullEvents.push('cancel:' + r); singleCancelDone(); }
            });
            var singleMsg = new Promise(r => window.addEventListener('message', e => r(e.data), { once: true }));
            window.postMessage(singleRs, '*', [singleRs]);
            var singleTransferred = await singleMsg;
            await singleTransferred.cancel('msg');
            await singleCancelPromise;
            var singlePullOk = singlePullEvents.join(',') === 'pull,cancel:msg';

            await nextTurn();
            testRunner.reportHarnessResults([
                missingOk, dupOk, lockedOk, nonTransferOk, storageOk,
                badWriteOk, badCancelOk, badAbortOk, preErroredOk, omitOk,
                singlePullOk, unhandled.length === 0
            ].join(','));
        })();
        "#,
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "true,true,true,true,true,true,true,true,true,true,true,true"
    );
    assert_eq!(
        engine.active_stream_ports(),
        0,
        "all error and omitted-transfer stream ports should be cleaned up"
    );

    // 11. Cross-realm aborted pipeThrough followed by omitted WritableStream transfer does not crash
    //     (equivalent to `streams/piping/crashtests/cross-piping.html` without `window.open()`), and
    //     open transferred streams owned by a child iframe are dropped when the iframe is removed.
    exec_and_drain(
        &mut engine,
        r#"
        var f = document.createElement('iframe');
        document.appendChild(document.createElement('html'))
            .appendChild(document.createElement('body'))
            .appendChild(f);
        var cw = f.contentWindow;
        var src = new ReadableStream();
        var crossW = new cw.WritableStream();
        src.pipeThrough({ readable: src, writable: crossW }, { signal: AbortSignal.abort() });
        window._crossW = crossW;
        "#,
    );
    exec_and_drain(
        &mut engine,
        r#"
        structuredClone(undefined, { transfer: [window._crossW] });
        delete window._crossW;
        "#,
    );
    assert_eq!(engine.active_stream_ports(), 0);
    exec_and_drain(
        &mut engine,
        r#"
        var cw = document.querySelector('iframe').contentWindow;
        var live = new cw.ReadableStream();
        cw._kept = cw.structuredClone(live, { transfer: [live] });
        "#,
    );
    assert_eq!(engine.active_stream_ports(), 2);
    exec_and_drain(&mut engine, "document.querySelector('iframe').remove();");
    assert_eq!(
        engine.active_stream_ports(),
        0,
        "removing an iframe with live transferred streams should drain its stream port entries"
    );
}

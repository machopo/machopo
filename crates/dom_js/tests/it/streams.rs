//! Web Streams Stage 1: queuing strategies, default `ReadableStream`,
//! `ReadableStreamDefaultReader`, `ReadableStreamDefaultController`, default
//! `tee()`, async iteration (`values()` / `[Symbol.asyncIterator]`), and
//! `ReadableStream.from()`.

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

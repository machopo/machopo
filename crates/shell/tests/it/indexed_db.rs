//! End-to-end IndexedDB core tests covering the WebIDL foundation, raw UTF-16
//! names and key comparison, `IDBKeyRange`, open/upgrade/delete coordination,
//! transaction abort and commit semantics, dedicated and shared worker routing,
//! opaque-origin gating, iframe lock release on removal, and GC keepalive.

use std::collections::HashMap;
use std::time::Duration;

use net::test_server::{Route, TestServer};
use shell::headless;

fn report(body: &str) -> String {
    report_with_routes(body, &[])
}

fn report_with_routes(body: &str, extra: &[(&str, Route)]) -> String {
    let page = format!(
        "<!DOCTYPE html><script>\n\
         const report = text => testRunner.reportHarnessResults(String(text));\n\
         const fail = err => report('FAIL: ' + (err && err.stack ? err.stack : err));\n\
         const assert = (cond, msg) => {{ if (!cond) throw new Error(msg || 'assertion failed'); }};\n\
         const assertThrows = (name, fn, msg) => {{\n\
           let threw = null;\n\
           try {{ fn(); }} catch (e) {{ threw = e; }}\n\
           assert(threw !== null, (msg || 'expected throw') + ' (did not throw)');\n\
           assert(threw.name === name, (msg || 'expected ' + name) + ' (got ' + threw.name + ': ' + threw.message + ')');\n\
         }};\n\
         window.addEventListener('unhandledrejection', e => fail(e.reason));\n\
         try {{\n\
         {body}\n\
         }} catch (e) {{ fail(e); }}\n\
         </script>"
    );
    let mut routes: HashMap<String, Route> = extra
        .iter()
        .map(|(path, route)| ((*path).to_owned(), route.clone()))
        .collect();
    routes.insert("/".to_owned(), Route::ok("text/html", page));
    let server = TestServer::start(routes).expect("test server starts");
    headless::run_testharness(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("the page reports")
}

#[test]
fn interfaces_identity_and_version_change_event() {
    assert_eq!(
        report(
            r#"
            assert(self.indexedDB instanceof IDBFactory, 'indexedDB is IDBFactory');
            assert(self.indexedDB === self.indexedDB, 'indexedDB identity is stable');
            const def = new IDBVersionChangeEvent('upgradeneeded');
            assert(def.oldVersion === 0, 'default oldVersion');
            assert(def.newVersion === null, 'default newVersion');
            assert(def.bubbles === false, 'default bubbles');
            assert(def.cancelable === false, 'default cancelable');
            const up = new IDBVersionChangeEvent('upgradeneeded', {
              oldVersion: 2,
              newVersion: 5,
              bubbles: true,
              cancelable: true,
            });
            assert(up.oldVersion === 2 && up.newVersion === 5, 'explicit versions');
            assert(up.bubbles === true && up.cancelable === true, 'explicit flags');
            const del = new IDBVersionChangeEvent('versionchange', {
              oldVersion: 3,
              newVersion: null,
            });
            assert(del.oldVersion === 3 && del.newVersion === null, 'null newVersion');
            const zero = new IDBVersionChangeEvent('versionchange', {
              oldVersion: 3,
              newVersion: 0,
            });
            assert(zero.oldVersion === 3 && zero.newVersion === 0, 'zero newVersion');
            let reads = 0;
            const once = new IDBVersionChangeEvent('versionchange', {
              get newVersion() { reads += 1; return null; },
            });
            assert(once.newVersion === null && reads === 1, 'newVersion getter read once');
            report('PASS');
            "#
        ),
        "PASS"
    );
}

#[test]
fn key_range_and_cmp_semantics() {
    assert_eq!(
        report(
            r#"
            const only = IDBKeyRange.only(42);
            assert(only.lower === 42 && only.upper === 42, 'only bounds');
            assert(!only.lowerOpen && !only.upperOpen, 'only closed');
            assert(only.includes(42) && !only.includes(41), 'only includes');

            const lb = IDBKeyRange.lowerBound('b', true);
            assert(lb.lower === 'b' && lb.upper === undefined, 'lowerBound bounds');
            assert(lb.lowerOpen && lb.upperOpen, 'lowerBound open flags');
            assert(!lb.includes('b') && lb.includes('c'), 'lowerBound includes');

            const ub = IDBKeyRange.upperBound(10, false);
            assert(ub.lower === undefined && ub.upper === 10, 'upperBound bounds');
            assert(ub.lowerOpen && !ub.upperOpen, 'upperBound open flags');
            assert(ub.includes(10) && !ub.includes(11), 'upperBound includes');

            const bd = IDBKeyRange.bound(1, 5, true, false);
            assert(!bd.includes(1) && bd.includes(3) && bd.includes(5) && !bd.includes(6), 'bound includes');

            const eq = IDBKeyRange.bound(2, 2, false, false);
            assert(eq.includes(2), 'equal closed bound includes key');
            assertThrows('DataError', () => IDBKeyRange.bound(5, 1), 'inverted bound');
            assertThrows('DataError', () => IDBKeyRange.bound(2, 2, true, false), 'equal lowerOpen');
            assertThrows('DataError', () => IDBKeyRange.bound(2, 2, false, true), 'equal upperOpen');
            assertThrows('DataError', () => IDBKeyRange.bound(2, 2, true, true), 'equal both open');

            const cached = IDBKeyRange.only([1, 'a']);
            assert(cached.lower === cached.lower, 'lower object cached');
            assert(cached.upper === cached.upper, 'upper object cached');

            assert(indexedDB.cmp(-0, 0) === 0, '-0 equals 0');
            const raw = new Uint8Array([9, 0, 1, 9]);
            const sliceView = new DataView(raw.buffer, 1, 2);
            assert(indexedDB.cmp(sliceView, new Uint8Array([0, 1])) === 0, 'DataView subrange');

            const ordered = [
              -Infinity,
              -1,
              0,
              1,
              Infinity,
              new Date(0),
              new Date(1000),
              '',
              'a',
              '\uD800',
              '\uD834\uDD1E',
              '\uDC00',
              '\uFFFD',
              new ArrayBuffer(0),
              new Uint8Array([0]),
              sliceView,
              new Uint8Array([1]),
              [],
              [0],
              ['a'],
              [new Uint8Array([1])],
            ];
            for (let i = 0; i < ordered.length; i++) {
              assert(indexedDB.cmp(ordered[i], ordered[i]) === 0, 'self cmp at ' + i);
              for (let j = i + 1; j < ordered.length; j++) {
                assert(indexedDB.cmp(ordered[i], ordered[j]) === -1, 'cmp ' + i + ' < ' + j);
                assert(indexedDB.cmp(ordered[j], ordered[i]) === 1, 'cmp ' + j + ' > ' + i);
              }
            }

            const cyclic = [];
            cyclic.push(cyclic);
            const sparse = [1, , 2];
            Object.defineProperty(Array.prototype, 1, { value: 99, configurable: true });
            try {
              assertThrows('DataError', () => indexedDB.cmp(sparse, 0), 'reject sparse array ignoring prototype');
              assertThrows('DataError', () => IDBKeyRange.only(sparse), 'reject sparse array range');
            } finally {
              delete Array.prototype[1];
            }
            const detached = new ArrayBuffer(4);
            structuredClone(detached, { transfer: [detached] });
            const detachedView = new Uint8Array(new ArrayBuffer(4));
            structuredClone(detachedView.buffer, { transfer: [detachedView.buffer] });
            for (const bad of [NaN, new Date(NaN), null, undefined, true, {}, cyclic, sparse, detached, detachedView]) {
              assertThrows('DataError', () => indexedDB.cmp(bad, 0), 'reject invalid key');
              assertThrows('DataError', () => IDBKeyRange.only(bad), 'reject invalid range key');
            }
            report('PASS');
            "#
        ),
        "PASS"
    );
}

#[test]
fn open_upgrade_reopen_databases_and_delete() {
    assert_eq!(
        report(
            r#"
            for (const bad of [0, -1, NaN, Infinity, -Infinity, 0x20000000000000]) {
              assertThrows('TypeError', () => indexedDB.open('bad', bad), 'invalid version ' + bad);
            }

            const openDb = (name, version, onUpgrade) => new Promise((resolve, reject) => {
              const req = version === undefined ? indexedDB.open(name) : indexedDB.open(name, version);
              assert(req instanceof IDBOpenDBRequest && req instanceof IDBRequest, 'request prototype');
              assert(req.readyState === 'pending', 'initially pending');
              assertThrows('InvalidStateError', () => req.result, 'pending result');
              assertThrows('InvalidStateError', () => req.error, 'pending error');
              if (onUpgrade) req.onupgradeneeded = e => onUpgrade(e, req);
              req.onsuccess = () => resolve({ req, db: req.result });
              req.onerror = () => reject(req);
            });

            (async () => {
              const log = [];
              const first = await openDb('alpha', undefined, (e, req) => {
                assert(e instanceof IDBVersionChangeEvent, 'upgrade event type');
                assert(e.oldVersion === 0 && e.newVersion === 1, 'v0->v1');
                assert(req.readyState === 'done', 'done in upgradeneeded');
                assert(req.source === null, 'open request source is null');
                const tx = req.transaction;
                assert(tx instanceof IDBTransaction, 'upgrade tx');
                assert(tx.mode === 'versionchange', 'tx mode');
                assert(tx.durability === 'default', 'tx durability');
                assert(tx.db === req.result, 'tx db matches result');
                const names = req.result.objectStoreNames;
                assert(names instanceof DOMStringList, 'DOMStringList');
                assert(names.length === 0 && names.item(0) === null && !names.contains('x'), 'empty names');
                tx.oncomplete = () => log.push('complete');
                log.push('upgrade');
              });
              assert(first.req.transaction === null, 'tx cleared before success');
              assert(first.db.name === 'alpha' && first.db.version === 1, 'db metadata');
              assert(log.join(',') === 'upgrade,complete', 'event order: ' + log.join(','));
              first.db.close();

              const upgraded = await openDb('alpha', 3, e => {
                assert(e.oldVersion === 1 && e.newVersion === 3, 'v1->v3');
              });
              assert(upgraded.db.version === 3, 'upgraded version');
              upgraded.db.close();

              let versionErr = null;
              try {
                await openDb('alpha', 2);
              } catch (req) {
                assert(req.error === req.error, 'cached DOMException identity');
                versionErr = req.error.name;
              }
              assert(versionErr === 'VersionError', 'expected VersionError, got ' + versionErr);

              const surrogateName = 's\uD800db';
              const maxVer = 0x1fffffffffffff;
              const second = await openDb(surrogateName, maxVer);
              assert(second.db.name === surrogateName && second.db.version === maxVer, 'surrogate + max version');
              second.db.close();

              const list = await indexedDB.databases();
              assert(list.length === 2, 'two databases: ' + JSON.stringify(list));
              assert(list[0].name === 'alpha' && list[0].version === 3, 'first db entry');
              assert(list[1].name === surrogateName && list[1].version === maxVer, 'second db entry');

              const delEvent = await new Promise((resolve, reject) => {
                const req = indexedDB.deleteDatabase('alpha');
                req.onsuccess = e => {
                  assert(req.result === undefined, 'delete result undefined');
                  resolve(e);
                };
                req.onerror = () => reject(req.error);
              });
              assert(delEvent instanceof IDBVersionChangeEvent, 'delete event type');
              assert(delEvent.oldVersion === 3 && delEvent.newVersion === null, 'delete versions');

              const after = await indexedDB.databases();
              assert(after.length === 1 && after[0].name === surrogateName, 'alpha deleted');
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn upgrade_abort_exception_close_and_commit() {
    assert_eq!(
        report(
            r#"
            window.addEventListener('error', e => e.preventDefault());

            const runExplicitAbort = () => new Promise((resolve, reject) => {
              const log = [];
              const req = indexedDB.open('explicit-abort', 1);
              req.onupgradeneeded = () => {
                const db = req.result;
                const tx = req.transaction;
                tx.addEventListener('abort', () => {
                  assert(tx.error === null, 'explicit abort leaves tx.error null');
                  log.push('tx-abort');
                });
                db.addEventListener('abort', () => log.push('db-abort'));
                tx.abort();
              };
              req.onerror = () => {
                assert(req.error.name === 'AbortError', 'explicit abort error: ' + req.error.name);
                assert(log.join(',') === 'tx-abort,db-abort', 'abort bubble order: ' + log.join(','));
                resolve();
              };
              req.onsuccess = () => reject(new Error('explicit abort unexpectedly succeeded'));
            });

            const runThrownUpgrade = () => new Promise((resolve, reject) => {
              let sawTxError = null;
              const req = indexedDB.open('throw-abort', 1);
              req.onupgradeneeded = () => {
                const tx = req.transaction;
                tx.onabort = () => { sawTxError = tx.error ? tx.error.name : 'null'; };
                throw new Error('boom inside upgradeneeded');
              };
              req.onerror = () => {
                assert(sawTxError === 'AbortError', 'thrown tx.error: ' + sawTxError);
                assert(req.error.name === 'AbortError', 'thrown req.error: ' + req.error.name);
                resolve();
              };
              req.onsuccess = () => reject(new Error('thrown upgrade unexpectedly succeeded'));
            });

            const runCloseInUpgrade = () => new Promise((resolve, reject) => {
              const req = indexedDB.open('close-in-upgrade', 2);
              req.onupgradeneeded = () => {
                req.result.close();
              };
              req.onerror = () => {
                assert(req.error.name === 'AbortError', 'close-in-upgrade error: ' + req.error.name);
                resolve();
              };
              req.onsuccess = () => reject(new Error('close-in-upgrade unexpectedly succeeded'));
            });

            const runMicrotaskCommit = () => new Promise((resolve, reject) => {
              let microtaskChecked = false;
              const req = indexedDB.open('microtask-commit', 1);
              req.onupgradeneeded = () => {
                const tx = req.transaction;
                Promise.resolve().then(() => {
                  try {
                    tx.commit();
                    assertThrows('InvalidStateError', () => tx.commit(), 'double commit');
                    assertThrows('InvalidStateError', () => tx.abort(), 'abort after commit');
                    microtaskChecked = true;
                  } catch (e) {
                    reject(e);
                  }
                });
              };
              req.onsuccess = () => {
                req.result.close();
                if (!microtaskChecked) {
                  reject(new Error('microtask commit assertions did not run'));
                  return;
                }
                resolve();
              };
              req.onerror = () => reject(req.error);
            });

            (async () => {
              await runExplicitAbort();
              await runThrownUpgrade();
              await runCloseInUpgrade();
              await runMicrotaskCommit();
              const names = (await indexedDB.databases()).map(d => d.name + '@' + d.version);
              assert(
                names.join(',') === 'close-in-upgrade@2,microtask-commit@1',
                'unexpected persisted set: ' + names.join(',')
              );
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn versionchange_and_blocked_coordination() {
    assert_eq!(
        report(
            r#"
            (async () => {
              const db1 = await new Promise((resolve, reject) => {
                const r = indexedDB.open('coord', 1);
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
              });
              const log = [];
              db1.onversionchange = e => {
                log.push('vc1:' + e.oldVersion + '->' + e.newVersion);
                db1.close();
              };
              const db2 = await new Promise((resolve, reject) => {
                const r = indexedDB.open('coord', 2);
                r.onblocked = () => log.push('blocked1');
                r.onupgradeneeded = e => log.push('up2:' + e.oldVersion + '->' + e.newVersion);
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
              });
              assert(log.join(',') === 'vc1:1->2,up2:1->2', 'unblocked sequence: ' + log.join(','));

              let blockedCount = 0;
              db2.onversionchange = e => {
                log.push('vc2:' + e.oldVersion + '->' + e.newVersion);
              };
              await new Promise((resolve, reject) => {
                const r = indexedDB.deleteDatabase('coord');
                r.onblocked = e => {
                  blockedCount += 1;
                  log.push('blocked2:' + e.oldVersion + '->' + e.newVersion);
                  db2.close();
                };
                r.onsuccess = e => {
                  log.push('del:' + e.oldVersion + '->' + e.newVersion);
                  resolve();
                };
                r.onerror = () => reject(r.error);
              });
              assert(blockedCount === 1, 'blocked fired once: ' + blockedCount);
              assert(
                log.join(',') === 'vc1:1->2,up2:1->2,vc2:2->null,blocked2:2->null,del:2->null',
                'full sequence: ' + log.join(',')
              );
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn database_transaction_validation_errors() {
    assert_eq!(
        report(
            r#"
            const req = indexedDB.open('tx-validate', 1);
            req.onupgradeneeded = () => {
              assertThrows('InvalidStateError', () => req.result.transaction('s'), 'during upgrade');
            };
            req.onsuccess = () => {
              const db = req.result;
              try {
                assertThrows('InvalidAccessError', () => db.transaction([]), 'empty scope');
                assertThrows('TypeError', () => db.transaction('s', 'versionchange'), 'versionchange mode');
                assertThrows('TypeError', () => db.transaction('s', 'invalid'), 'invalid mode');
                assertThrows('TypeError', () => db.transaction('s', 'readonly', { durability: 'invalid' }), 'invalid durability');
                assertThrows('NotFoundError', () => db.transaction('missing'), 'missing store');
                db.close();
                assertThrows('InvalidStateError', () => db.transaction('missing'), 'after close');
                report('PASS');
              } catch (e) {
                fail(e);
              }
            };
            req.onerror = () => fail(req.error);
            "#
        ),
        "PASS"
    );
}

#[test]
fn dedicated_and_shared_worker_coordination() {
    let dedicated = Route::ok(
        "text/javascript",
        r#"
        self.onmessage = () => {
          if (!(self.indexedDB instanceof IDBFactory) || self.indexedDB !== self.indexedDB) {
            self.postMessage('bad-factory');
            return;
          }
          const req = self.indexedDB.open('wdb', 2);
          req.onsuccess = () => {
            const db = req.result;
            db.onversionchange = e => {
              db.close();
              self.postMessage('worker-closed:' + e.oldVersion + '->' + e.newVersion);
            };
            self.postMessage('worker-v' + db.version);
          };
          req.onerror = () => self.postMessage('worker-err:' + req.error.name);
        };
        "#,
    );
    let shared = Route::ok(
        "text/javascript",
        r#"
        self.onconnect = event => {
          const port = event.ports[0];
          port.onmessage = () => {
            const req = self.indexedDB.open('wdb', 3);
            req.onsuccess = async () => {
              const db = req.result;
              const list = await self.indexedDB.databases();
              db.close();
              port.postMessage('shared-v' + list[0].version);
            };
            req.onerror = () => port.postMessage('shared-err:' + req.error.name);
          };
          port.start();
        };
        "#,
    );
    assert_eq!(
        report_with_routes(
            r#"
            (async () => {
              const events = [];
              const db = await new Promise((resolve, reject) => {
                const r = indexedDB.open('wdb', 1);
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
              });
              db.onversionchange = e => {
                events.push('page-closed:' + e.oldVersion + '->' + e.newVersion);
                db.close();
              };

              const w = new Worker('/dedicated.js');
              const workerReady = new Promise(resolve => {
                w.onmessage = e => {
                  events.push(e.data);
                  if (e.data.startsWith('worker-v') || e.data.startsWith('worker-err')) resolve(e.data);
                };
              });
              w.postMessage('go');
              assert((await workerReady) === 'worker-v2', 'dedicated worker opened v2: ' + events);

              const sw = new SharedWorker('/shared.js');
              const sharedDone = new Promise(resolve => {
                sw.port.onmessage = e => resolve(e.data);
              });
              sw.port.start();
              sw.port.postMessage('go');
              assert((await sharedDone) === 'shared-v3', 'shared worker opened v3');
              w.terminate();
              assert(events.includes('page-closed:1->2'), 'page received versionchange');
              assert(events.includes('worker-closed:2->3'), 'worker received versionchange');
              report('PASS');
            })().catch(fail);
            "#,
            &[("/dedicated.js", dedicated), ("/shared.js", shared)],
        ),
        "PASS"
    );
}

#[test]
fn opaque_origin_rejects_access() {
    assert_eq!(
        report(
            r#"
            window.addEventListener('DOMContentLoaded', async () => {
              try {
                const probe = `
                  (async () => {
                    const denied = fn => { try { fn(); return false; } catch (e) { return e.name === 'SecurityError'; } };
                    const a = 'indexedDB' in self && self.indexedDB instanceof IDBFactory;
                    const b = denied(() => self.indexedDB.open('x'));
                    const c = denied(() => self.indexedDB.deleteDatabase('x'));
                    let d = false;
                    try { await self.indexedDB.databases(); } catch (e) { d = e.name === 'SecurityError'; }
                    send(a && b && c && d ? 'OK' : [a, b, c, d].join(','));
                  })();
                `;
                const iframeResult = await new Promise(resolve => {
                  window.addEventListener('message', e => resolve(e.data), { once: true });
                  const frame = document.createElement('iframe');
                  frame.setAttribute('sandbox', 'allow-scripts');
                  frame.srcdoc = '<script>const send = m => parent.postMessage(m, "*");' + probe + '<' + '/script>';
                  document.body.appendChild(frame);
                });
                const workerResult = await new Promise(resolve => {
                  const src = 'const send = m => self.postMessage(m);' + probe;
                  const w = new Worker('data:text/javascript,' + encodeURIComponent(src));
                  w.onmessage = e => { w.terminate(); resolve(e.data); };
                });
                assert(iframeResult === 'OK', 'iframe opaque result: ' + iframeResult);
                assert(workerResult === 'OK', 'worker opaque result: ' + workerResult);
                report('PASS');
              } catch (e) {
                fail(e);
              }
            });
            "#
        ),
        "PASS"
    );
}

#[test]
fn iframe_removal_releases_connection_lock() {
    let holder = Route::ok(
        "text/html",
        r#"<!DOCTYPE html><script>
        const req = indexedDB.open('lockdb', 1);
        req.onsuccess = () => {
          window.__db = req.result;
          window.__db.onversionchange = () => {};
          parent.postMessage('held', '*');
        };
        </script>"#,
    );
    assert_eq!(
        report_with_routes(
            r#"
            window.addEventListener('DOMContentLoaded', async () => {
              try {
                const frame = document.createElement('iframe');
                await new Promise(resolve => {
                  window.addEventListener('message', e => { if (e.data === 'held') resolve(); }, { once: true });
                  frame.src = '/holder.html';
                  document.body.appendChild(frame);
                });
                await new Promise((resolve, reject) => {
                  const req = indexedDB.deleteDatabase('lockdb');
                  req.onblocked = () => frame.remove();
                  req.onsuccess = () => resolve();
                  req.onerror = () => reject(req.error);
                });
                report('PASS');
              } catch (e) {
                fail(e);
              }
            });
            "#,
            &[("/holder.html", holder)],
        ),
        "PASS"
    );
}

#[test]
fn gc_keepalive_for_unreferenced_open_request() {
    assert_eq!(
        report(
            r#"
            let upgraded = false;
            (() => {
              const req = indexedDB.open('gcdb', 1);
              req.onupgradeneeded = () => { upgraded = true; };
              req.onsuccess = () => {
                req.result.close();
                report(upgraded ? 'PASS' : 'FAIL: missing upgrade');
              };
              req.onerror = () => fail(req.error);
            })();
            const churn = [];
            for (let i = 0; i < 2000; i++) churn.push(new Array(64).fill(i));
            "#
        ),
        "PASS"
    );
}

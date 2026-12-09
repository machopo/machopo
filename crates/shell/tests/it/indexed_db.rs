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

#[test]
fn object_store_schema_create_rename_delete_and_identity() {
    assert_eq!(
        report(
            r#"
            (async () => {
              let txStoreRef = null;
              let deletedRef = null;
              const surrogate = 's\uD800store';
              const db = await new Promise((resolve, reject) => {
                const req = indexedDB.open('schema-db', 1);
                req.onupgradeneeded = () => {
                  const d = req.result;
                  const tx = req.transaction;
                  assertThrows('SyntaxError', () => d.createObjectStore('bad1', { keyPath: '3bad' }), 'invalid identifier');
                  assertThrows('SyntaxError', () => d.createObjectStore('bad2', { keyPath: [] }), 'empty keyPath sequence');
                  assertThrows('SyntaxError', () => d.createObjectStore('bad3', { keyPath: 'a..b' }), 'double dot keyPath');
                  assertThrows('InvalidAccessError', () => d.createObjectStore('bad4', { keyPath: '', autoIncrement: true }), 'autoIncrement empty keyPath');
                  assertThrows('InvalidAccessError', () => d.createObjectStore('bad5', { keyPath: ['a'], autoIncrement: true }), 'autoIncrement array keyPath');

                  const books = d.createObjectStore('books', { keyPath: ['org', 'id'] });
                  assert(books instanceof IDBObjectStore, 'instanceof IDBObjectStore');
                  assert(books.name === 'books', 'initial name');
                  assert(books.autoIncrement === false, 'autoIncrement false');
                  assert(books.transaction === tx, 'transaction back-ref');
                  assert(books.indexNames.length === 0, 'empty indexNames');
                  assert(Array.isArray(books.keyPath) && books.keyPath.join(',') === 'org,id', 'array keyPath');
                  assert(books.keyPath === books.keyPath, 'cached keyPath array identity');
                  assert(tx.objectStore('books') === books, 'same-tx objectStore identity');
                  assertThrows('ConstraintError', () => d.createObjectStore('books'), 'duplicate store');

                  const extra = d.createObjectStore(surrogate, { keyPath: null });
                  assert(extra.keyPath === null, 'null keyPath');
                  books.name = 'books'; // self-rename no-op
                  assertThrows('ConstraintError', () => { books.name = surrogate; }, 'rename collision');
                  books.name = 'novels';
                  assert(books.name === 'novels', 'renamed store name');
                  assert(d.objectStoreNames.contains('novels') && !d.objectStoreNames.contains('books'), 'db names updated');
                  assert(tx.objectStoreNames.contains('novels') && !tx.objectStoreNames.contains('books'), 'tx names updated');
                  assert(tx.objectStore('novels') === books, 'identity preserved across rename');
                  txStoreRef = books;

                  const doomed = d.createObjectStore('ephemeral');
                  d.deleteObjectStore('ephemeral');
                  deletedRef = doomed;
                  assertThrows('NotFoundError', () => d.deleteObjectStore('ephemeral'), 'double delete');
                  assertThrows('InvalidStateError', () => { doomed.name = 'revive'; }, 'rename deleted');
                  assertThrows('InvalidStateError', () => doomed.get(1), 'get on deleted');
                  const recreated = d.createObjectStore('ephemeral');
                  assert(recreated !== doomed, 'recreated store has distinct handle');
                };
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });

              assertThrows('InvalidStateError', () => db.createObjectStore('late'), 'create outside upgrade');
              assertThrows('InvalidStateError', () => db.deleteObjectStore('novels'), 'delete outside upgrade');
              assertThrows('TransactionInactiveError', () => { txStoreRef.name = 'x'; }, 'rename on finished upgrade tx');
              assert(deletedRef.name === 'ephemeral', 'deleted store keeps name');
              assert(Array.from({ length: db.objectStoreNames.length }, (_, i) => db.objectStoreNames.item(i)).join('|') === 'ephemeral|novels|' + surrogate, 'sorted UTF-16 names');

              const tx1 = db.transaction('novels', 'readonly');
              const s1a = tx1.objectStore('novels');
              const s1b = tx1.objectStore('novels');
              assert(s1a === s1b, 'same-tx identity in readonly');
              assertThrows('InvalidStateError', () => { s1a.name = 'x'; }, 'rename outside upgrade tx');
              assertThrows('NotFoundError', () => tx1.objectStore('ephemeral'), 'out of tx scope');
              const tx2 = db.transaction(['novels', 'novels'], 'readonly');
              assert(tx2.objectStoreNames.length === 1, 'deduplicated tx scope');
              assert(tx2.objectStore('novels') !== s1a, 'distinct handle per tx');
              await new Promise(r => { tx2.oncomplete = r; });
              assertThrows('InvalidStateError', () => tx2.objectStore('novels'), 'objectStore after finish');
              db.close();
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn object_store_upgrade_abort_reverts_metadata_synchronously() {
    assert_eq!(
        report(
            r#"
            (async () => {
              const db1 = await new Promise((resolve, reject) => {
                const req = indexedDB.open('rename-abort', 1);
                req.onupgradeneeded = () => {
                  const s = req.result.createObjectStore('books', { keyPath: 'id' });
                  s.add({ id: 1, title: 'Dune' });
                };
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });
              db1.close();

              let bookStore = null;
              let createdStore = null;
              let syncChecksPassed = false;
              await new Promise((resolve, reject) => {
                const req = indexedDB.open('rename-abort', 2);
                req.onupgradeneeded = () => {
                  try {
                    const db = req.result;
                    const tx = req.transaction;
                    bookStore = tx.objectStore('books');
                    bookStore.name = 'renamed_books';
                    createdStore = db.createObjectStore('temp');
                    createdStore.name = 'temp_renamed';
                    createdStore.name = 'temp_renamed_again';
                    tx.abort();

                    assert(bookStore.name === 'books', 'existing store reverted synchronously: ' + bookStore.name);
                    assert(createdStore.name === 'temp_renamed_again', 'new store keeps last rename: ' + createdStore.name);
                    assert(createdStore.indexNames.length === 0, 'new store indexNames empty');
                    assert(db.version === 1, 'db.version reverted synchronously: ' + db.version);
                    assert(db.objectStoreNames.length === 1 && db.objectStoreNames.item(0) === 'books', 'db.objectStoreNames reverted');
                    assert(tx.objectStoreNames.length === 1 && tx.objectStoreNames.item(0) === 'books', 'tx.objectStoreNames reverted');
                    syncChecksPassed = true;
                  } catch (e) {
                    reject(e);
                  }
                };
                req.onerror = () => {
                  if (!syncChecksPassed) {
                    reject(new Error('synchronous abort revert checks did not finish'));
                    return;
                  }
                  if (req.error.name !== 'AbortError') {
                    reject(new Error('aborted open error: ' + req.error.name));
                    return;
                  }
                  resolve();
                };
                req.onsuccess = () => reject(new Error('expected abort'));
              });

              const dbReopen = await new Promise((resolve, reject) => {
                const req = indexedDB.open('rename-abort', 1);
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });
              assert(dbReopen.objectStoreNames.length === 1 && dbReopen.objectStoreNames.item(0) === 'books', 'committed schema intact');
              const rec = await new Promise((resolve, reject) => {
                const r = dbReopen.transaction('books', 'readonly').objectStore('books').get(1);
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
              });
              assert(rec && rec.title === 'Dune', 'record intact after aborted upgrade');
              dbReopen.close();
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn object_store_crud_inline_out_of_line_and_compound_keys() {
    assert_eq!(
        report(
            r#"
            const reqP = req => new Promise((resolve, reject) => {
              req.onsuccess = () => resolve({ req, value: req.result });
              req.onerror = () => reject(req.error);
            });
            (async () => {
              const db = await new Promise((resolve, reject) => {
                const req = indexedDB.open('crud-db', 1);
                req.onupgradeneeded = () => {
                  const d = req.result;
                  d.createObjectStore('inline', { keyPath: 'meta.id' });
                  d.createObjectStore('out');
                  d.createObjectStore('compound', { keyPath: ['org', 'id'] });
                  d.createObjectStore('selfkey', { keyPath: '' });
                  d.createObjectStore('strlen', { keyPath: 'label.length' });
                  d.createObjectStore('arrlen', { keyPath: 'tags.length' });
                };
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });

              const wtx = db.transaction(['inline', 'out', 'compound', 'selfkey', 'strlen', 'arrlen'], 'readwrite');
              const inline = wtx.objectStore('inline');
              const p1 = inline.add({ meta: { id: 1 }, v: 'one' });
              assert(p1.source === inline, 'request.source points to IDBObjectStore');
              inline.add({ meta: { id: 2 }, v: 'two' });
              inline.add({ meta: { id: 3 }, v: 'three' });
              inline.put({ meta: { id: 2 }, v: 'TWO' });

              const out = wtx.objectStore('out');
              out.put({ payload: new Uint8Array([1, 2, 3]) }, 'k1');
              assertThrows('DataError', () => out.put('missing-key'), 'out-of-line missing key');
              assertThrows('DataError', () => inline.put({ meta: { id: 9 } }, 9), 'inline with explicit key');
              assertThrows('DataError', () => inline.get(undefined), 'get(undefined)');
              assertThrows('DataError', () => inline.get(null), 'get(null)');
              assertThrows('DataError', () => inline.delete(undefined), 'delete(undefined)');
              assertThrows('TypeError', () => inline.getAll(null, -1), 'negative count');
              assertThrows('TypeError', () => inline.getAll(null, 0x100000000), 'overflow count');
              assertThrows('TypeError', () => inline.getAll(null, NaN), 'NaN count');

              wtx.objectStore('compound').add({ org: 'ac', id: 7, name: 'seven' });
              wtx.objectStore('selfkey').add('hello-key');
              wtx.objectStore('strlen').add({ label: 'abcd' });
              wtx.objectStore('arrlen').add({ tags: ['x', 'y', 'z'] });
              await new Promise((resolve, reject) => { wtx.oncomplete = resolve; wtx.onerror = () => reject(wtx.error); });

              const rtx = db.transaction(['inline', 'out', 'compound', 'selfkey', 'strlen', 'arrlen'], 'readonly');
              const rInline = rtx.objectStore('inline');
              // Readonly check must precede StructuredSerializeForStorage.
              let getterRan = false;
              assertThrows('ReadOnlyError', () => rInline.put({ get x() { getterRan = true; return () => {}; } }), 'readonly before clone');
              assert(!getterRan, 'getter must not run on readonly store');
              assertThrows('ReadOnlyError', () => rInline.delete(1), 'delete on readonly');
              assertThrows('ReadOnlyError', () => rInline.clear(), 'clear on readonly');

              const got2 = await reqP(rInline.get(2));
              assert(got2.value.v === 'TWO' && got2.req.result === got2.value, 'get value and cached identity');
              assert((await reqP(rInline.get(99))).value === undefined, 'missing get');
              assert((await reqP(rInline.getKey(IDBKeyRange.lowerBound(2, true)))).value === 3, 'getKey lowerBound open');
              assert((await reqP(rInline.getKey(99))).value === undefined, 'missing getKey');
              const allLimited = await reqP(rInline.getAll(IDBKeyRange.bound(1, 3), 2));
              assert(allLimited.value.map(x => x.v).join(',') === 'one,TWO', 'getAll count=2');
              assert(allLimited.req.result === allLimited.value, 'getAll cached array identity');
              assert((await reqP(rInline.getAll(null, 0))).value.length === 3, 'getAll count=0 unbounded');
              assert((await reqP(rInline.getAllKeys(IDBKeyRange.bound(1, 3, true, false)))).value.join(',') === '2,3', 'getAllKeys range');
              assert((await reqP(rInline.count())).value === 3, 'count all');
              assert((await reqP(rInline.count(IDBKeyRange.upperBound(2)))).value === 2, 'count upperBound');

              const outVal = (await reqP(rtx.objectStore('out').get('k1'))).value;
              assert(outVal.payload instanceof Uint8Array && outVal.payload.join(',') === '1,2,3', 'Uint8Array roundtrip');
              assert((await reqP(rtx.objectStore('compound').get(['ac', 7]))).value.name === 'seven', 'compound key lookup');
              assert((await reqP(rtx.objectStore('selfkey').get('hello-key'))).value === 'hello-key', 'empty keyPath');
              assert((await reqP(rtx.objectStore('strlen').get(4))).value.label === 'abcd', 'string.length keyPath');
              assert((await reqP(rtx.objectStore('arrlen').get(3))).value.tags.length === 3, 'array.length keyPath');

              const dtx = db.transaction('inline', 'readwrite');
              const dInline = dtx.objectStore('inline');
              dInline.delete(IDBKeyRange.bound(1, 2));
              assert((await reqP(dInline.getAllKeys())).value.join(',') === '3', 'range delete');
              dInline.clear();
              assert((await reqP(dInline.count())).value === 0, 'clear empties store');
              db.close();
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn object_store_auto_increment_key_injection_and_getter_once() {
    assert_eq!(
        report(
            r#"
            const reqP = req => new Promise((resolve, reject) => {
              req.onsuccess = () => resolve(req.result);
              req.onerror = () => reject(req.error);
            });
            (async () => {
              const db = await new Promise((resolve, reject) => {
                const req = indexedDB.open('autogen-db', 1);
                req.onupgradeneeded = () => {
                  const d = req.result;
                  d.createObjectStore('items', { keyPath: 'id', autoIncrement: true });
                  d.createObjectStore('nested', { keyPath: 'a.b.id', autoIncrement: true });
                };
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });

              const tx = db.transaction(['items', 'nested'], 'readwrite');
              const items = tx.objectStore('items');
              const nested = tx.objectStore('nested');

              const rawInput = { name: 'first' };
              const k1 = await reqP(items.add(rawInput));
              assert(k1 === 1, 'first generated key');
              assert(!('id' in rawInput), 'caller input object not mutated');

              let getterCalls = 0;
              let idGetterCalls = 0;
              const k2 = await reqP(items.add({
                get id() { idGetterCalls += 1; return undefined; },
                get name() { getterCalls += 1; return 'once'; },
              }));
              assert(k2 === 2 && getterCalls === 1 && idGetterCalls === 1, 'getters called once: ' + getterCalls + '/' + idGetterCalls);

              const k3 = await reqP(items.add({ id: undefined, name: 'undef-id' }));
              assert(k3 === 3, 'undefined inline key generates key');

              // Duplicate add with preventDefault() keeps transaction alive and preserves next_key.
              await new Promise((resolve, reject) => {
                const dup = items.add({ id: 2, name: 'dup' });
                dup.onerror = e => {
                  assert(dup.error.name === 'ConstraintError', 'dup ConstraintError');
                  e.preventDefault();
                  resolve();
                };
                dup.onsuccess = () => reject(new Error('dup unexpectedly succeeded'));
              });
              assert(await reqP(items.add({ name: 'four' })) === 4, 'next_key intact after prevented ConstraintError');
              assert(await reqP(items.add({ id: 10, name: 'ten' })) === 10, 'explicit numeric key');
              assert(await reqP(items.add({ id: -5, name: 'neg' })) === -5, 'negative numeric key');
              assert(await reqP(items.add({ id: 'str', name: 'str' })) === 'str', 'string key');
              assert(await reqP(items.add({ id: [20], name: 'arr' })) instanceof Array, 'array key');
              assert(await reqP(items.add({ name: 'eleven' })) === 11, 'generator moved to 11 only');

              // Invalid/uninjectable inline values fail synchronously with DataError.
              assertThrows('DataError', () => items.put(42), 'primitive uninjectable');
              assertThrows('DataError', () => items.put({ id: null }), 'null inline key invalid');
              assertThrows('DataError', () => items.put({ id: {} }), 'object inline key invalid');
              assertThrows('DataError', () => nested.put({ a: 42 }), 'primitive intermediate');
              assertThrows('DataError', () => nested.put({ a: undefined }), 'own undefined intermediate');

              // Nested key injection materialized on both get() and getAll().
              assert(await reqP(nested.add({ label: 'deep' })) === 1, 'nested key 1');
              const gotNested = await reqP(nested.get(1));
              assert(gotNested.a.b.id === 1 && gotNested.label === 'deep', 'nested injected on get');
              const allNested = await reqP(nested.getAll());
              assert(allNested.length === 1 && allNested[0].a.b.id === 1, 'nested injected on getAll');
              const gotUndef = await reqP(items.get(3));
              assert(gotUndef.id === 3 && gotUndef.name === 'undef-id', 'undefined slot injected on get');

              // Re-entrant getter aborting transaction fails with TransactionInactiveError.
              const abortTx = db.transaction('items', 'readwrite');
              const abortStore = abortTx.objectStore('items');
              assertThrows(
                'TransactionInactiveError',
                () => abortStore.put({ get boom() { abortTx.abort(); return 1; } }),
                're-entrant abort during serialization'
              );

              // Uncanceled ConstraintError aborts transaction with ConstraintError (not AbortError).
              const errTx = db.transaction('items', 'readwrite');
              const errStore = errTx.objectStore('items');
              errStore.add({ id: 99, name: 'rolled-back' });
              errStore.add({ id: 1, name: 'triggers-abort' });
              const txErrName = await new Promise((resolve, reject) => {
                errTx.onabort = () => resolve(errTx.error ? errTx.error.name : 'null');
                errTx.oncomplete = () => reject(new Error('expected tx abort'));
              });
              assert(txErrName === 'ConstraintError', 'uncanceled error sets tx.error=ConstraintError, got ' + txErrName);
              const check99 = await reqP(db.transaction('items', 'readonly').objectStore('items').get(99));
              assert(check99 === undefined, 'prior write rolled back on uncanceled ConstraintError');

              db.close();
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn object_store_explicit_abort_fails_pending_requests_fifo() {
    assert_eq!(
        report(
            r#"
            (async () => {
              const db = await new Promise((resolve, reject) => {
                const req = indexedDB.open('fifo-abort', 1);
                req.onupgradeneeded = () => req.result.createObjectStore('s');
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });
              const log = [];
              const tx = db.transaction('s', 'readwrite');
              const store = tx.objectStore('s');
              for (const label of ['r1', 'r2', 'r3']) {
                const r = store.put(label, label);
                r.onsuccess = () => log.push(label + ':ok');
                r.onerror = () => log.push(label + ':' + r.error.name);
              }
              tx.abort();
              await new Promise(resolve => {
                tx.onabort = () => {
                  assert(tx.error === null, 'explicit abort keeps tx.error null');
                  log.push('tx-abort');
                  resolve();
                };
              });
              assert(
                log.join(',') === 'r1:AbortError,r2:AbortError,r3:AbortError,tx-abort',
                'abort order: ' + log.join(',')
              );
              const count = await new Promise((resolve, reject) => {
                const r = db.transaction('s', 'readonly').objectStore('s').count();
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
              });
              assert(count === 0, 'aborted writes did not persist');
              db.close();
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn transaction_deactivation_timing_non_upgrade() {
    assert_eq!(
        report(
            r#"
            (async () => {
              const db = await new Promise((resolve, reject) => {
                const req = indexedDB.open('deactivate-db', 1);
                req.onupgradeneeded = () => {
                  const s = req.result.createObjectStore('items');
                  s.put('v1', 1);
                  s.put('v2', 2);
                };
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });

              const tx = db.transaction('items', 'readonly');
              const txDone = new Promise((resolve, reject) => {
                tx.oncomplete = resolve;
                tx.onabort = () => reject(new Error('unexpected abort'));
              });
              const store = tx.objectStore('items');
              let microtaskOk = false;
              let nestedMicrotaskOk = false;
              let chainedValue = null;
              let timeoutThrew = false;

              Promise.resolve().then(() => {
                const r1 = store.get(1);
                microtaskOk = true;
                r1.onsuccess = () => {
                  const r2 = store.get(2);
                  r2.onsuccess = () => { chainedValue = r2.result; };
                };
                return Promise.resolve();
              }).then(() => {
                store.count();
                nestedMicrotaskOk = true;
              });

              await new Promise(resolve => {
                setTimeout(() => {
                  try {
                    store.get(1);
                  } catch (e) {
                    timeoutThrew = e.name === 'TransactionInactiveError';
                  }
                  resolve();
                }, 0);
              });

              await txDone;
              assert(microtaskOk && nestedMicrotaskOk, 'tx remained active throughout microtask checkpoint');
              assert(timeoutThrew, 'tx deactivated after microtask checkpoint');
              assert(chainedValue === 'v2', 'tx reactivated during onsuccess callback');
              db.close();
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

#[test]
fn object_store_shared_readonly_and_worker_roundtrip() {
    let worker = Route::ok(
        "text/javascript",
        r#"
        self.onmessage = () => {
          const req = self.indexedDB.open('worker-crud', 1);
          req.onsuccess = () => {
            const db = req.result;
            const tx = db.transaction('notes', 'readwrite');
            const putReq = tx.objectStore('notes').add({ text: 'from-worker' });
            putReq.onerror = () => self.postMessage('err:' + putReq.error.name);
            tx.oncomplete = () => {
              db.close();
              self.postMessage('written:' + putReq.result);
            };
          };
          req.onerror = () => self.postMessage('open-err:' + req.error.name);
        };
        "#,
    );
    assert_eq!(
        report_with_routes(
            r#"
            (async () => {
              const db = await new Promise((resolve, reject) => {
                const req = indexedDB.open('worker-crud', 1);
                req.onupgradeneeded = () => {
                  const s = req.result.createObjectStore('notes', { keyPath: 'id', autoIncrement: true });
                  s.add({ text: 'seed' });
                };
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });

              // Interleave two readonly transactions (must not deadlock) while a readwrite waits behind them.
              const r1 = db.transaction('notes', 'readonly');
              const r2 = db.transaction('notes', 'readonly');
              const w = db.transaction('notes', 'readwrite');
              const seen = [];
              let r1Done = false;
              let r2Done = false;
              const s1 = r1.objectStore('notes');
              const s2 = r2.objectStore('notes');
              s1.count().onsuccess = e => {
                seen.push('r1a:' + e.target.result);
                if (!r2Done) s1.count().onsuccess = e2 => { seen.push('r1b:' + e2.target.result); };
                r1Done = true;
              };
              s2.count().onsuccess = e => {
                seen.push('r2a:' + e.target.result);
                if (!r1Done) s2.count().onsuccess = e2 => { seen.push('r2b:' + e2.target.result); };
                r2Done = true;
              };
              w.objectStore('notes').add({ text: 'from-page' });
              await new Promise(resolve => { w.oncomplete = resolve; });
              assert(seen.length >= 2 && seen.every(entry => entry.endsWith(':1')), 'readonly txs saw snapshot before write: ' + seen.join(','));

              const worker = new Worker('/w.js');
              const msg = await new Promise(resolve => {
                worker.onmessage = e => resolve(e.data);
                worker.postMessage('go');
              });
              worker.terminate();
              assert(msg === 'written:3', 'worker inserted key 3: ' + msg);

              const all = await new Promise((resolve, reject) => {
                const r = db.transaction('notes', 'readonly').objectStore('notes').getAll();
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
              });
              assert(
                all.map(x => x.id + ':' + x.text).join(',') === '1:seed,2:from-page,3:from-worker',
                'all notes: ' + JSON.stringify(all)
              );
              db.close();
              report('PASS');
            })().catch(fail);
            "#,
            &[("/w.js", worker)],
        ),
        "PASS"
    );
}

#[test]
fn object_store_rejects_unclonable_value_with_data_clone_error() {
    assert_eq!(
        report(
            r#"
            (async () => {
              const db = await new Promise((resolve, reject) => {
                const req = indexedDB.open('clone-err', 1);
                req.onupgradeneeded = () => req.result.createObjectStore('s');
                req.onsuccess = () => resolve(req.result);
                req.onerror = () => reject(req.error);
              });
              const tx = db.transaction('s', 'readwrite');
              const store = tx.objectStore('s');
              assertThrows('DataCloneError', () => store.put(() => {}, 'fn'), 'function unclonable');
              assertThrows('DataCloneError', () => store.put(Symbol('s'), 'sym'), 'symbol unclonable');
              const okVal = await new Promise((resolve, reject) => {
                store.put('still-alive', 'ok');
                const r = store.get('ok');
                r.onsuccess = () => resolve(r.result);
                r.onerror = () => reject(r.error);
              });
              assert(okVal === 'still-alive', 'tx remains usable after DataCloneError');
              db.close();
              report('PASS');
            })().catch(fail);
            "#
        ),
        "PASS"
    );
}

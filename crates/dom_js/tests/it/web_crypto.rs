//! Web Cryptography API (`crypto.subtle`, `SubtleCrypto`, `CryptoKey`) surface,
//! `[SecureContext]` exposure across windows and workers, `digest()` semantics
//! (including argument-order mutations/detaches and immediate submission),
//! placeholder rejection for remaining methods, and lazy cached `CryptoKey`
//! attributes.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, ScriptEngine, WorkerEngine};
use dom_js::V8WorkerEngine;
use webcrypto::{
    CryptoError, CryptoErrorKind, CryptoJob, CryptoResult, KeyAlgorithm, KeyData, KeyUsages,
};

fn new_window(secure: bool, cross_origin_isolated: bool) -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_sandboxed_window(
            top,
            if secure {
                "https://example.test/"
            } else {
                "http://example.test/"
            },
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            cross_origin_isolated,
            secure,
            true,
            None,
        )
        .expect("window");
    eval_script(&mut engine, "var log = [];");
    engine
}

fn eval_script(engine: &mut crate::TestEngine, source: &str) {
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
}

fn drain_crypto_and_tasks(engine: &mut crate::TestEngine) {
    loop {
        engine.perform_microtask_checkpoint();
        let jobs = engine.dom_mut().take_crypto_jobs();
        if !jobs.is_empty() {
            for job in jobs {
                let outcome = webcrypto::execute(job.op);
                engine
                    .dom_mut()
                    .mutate(|cx| cx.crypto_ready(job.id, outcome));
            }
            continue;
        }
        if !engine.run_due_tasks() {
            break;
        }
    }
    engine.perform_microtask_checkpoint();
}

fn read_log(engine: &mut crate::TestEngine) -> String {
    eval_script(engine, "testRunner.reportHarnessResults(log.join(' / '));");
    engine.take_harness_results().expect("reported")
}

#[test]
fn secure_context_gates_subtle_interfaces_on_window() {
    let mut secure = new_window(true, false);
    eval_script(
        &mut secure,
        "log.push('subtle' in crypto);
         log.push(crypto.subtle === crypto.subtle);
         log.push(crypto.subtle instanceof SubtleCrypto);
         log.push(typeof SubtleCrypto);
         log.push(typeof CryptoKey);
         log.push(Object.prototype.toString.call(crypto.subtle));
         try { new SubtleCrypto(); log.push('bad'); } catch (e) { log.push(e.name); }
         try { new CryptoKey(); log.push('bad'); } catch (e) { log.push(e.name); }",
    );
    assert_eq!(
        read_log(&mut secure),
        "true / true / true / function / function / [object SubtleCrypto] / TypeError / TypeError"
    );

    let mut insecure = new_window(false, false);
    eval_script(
        &mut insecure,
        "log.push('subtle' in crypto);
         log.push('SubtleCrypto' in self);
         log.push('CryptoKey' in self);",
    );
    assert_eq!(read_log(&mut insecure), "false / false / false");
}

#[test]
fn secure_context_gates_subtle_interfaces_and_digest_in_workers() {
    struct NoopWorkerHost;
    impl dom_api::WorkerGlobalHost for NoopWorkerHost {
        fn post_to_owner(&self, _: dom::SerializedMessage) {}
        fn close(&self) {}
        fn report_error(&self, _: dom_api::WorkerError) {}
        fn fetch_script(&self, _: &url::Url) -> Option<dom_api::ImportedScript> {
            None
        }
        fn start_fetch(&self, _: &dom::FetchRequest) {}
        fn cancel_fetch(&self, _: u64) {}
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
        fn start_module_fetch(
            &self,
            _: &url::Url,
            _: dom::ScriptCors,
            _: bool,
            _: Option<&url::Url>,
            _: dom::ReferrerPolicy,
        ) -> u64 {
            0
        }
    }

    for kind in [dom::WorkerKind::Dedicated, dom::WorkerKind::Shared] {
        for secure in [true, false] {
            let mut engine = V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
            let tokens = dom::TaskTokens::default();
            engine.set_task_waker(tokens.waker());
            let submitted = Rc::new(RefCell::new(Vec::<CryptoJob>::new()));
            let submitted_sink = Rc::clone(&submitted);
            engine.set_crypto_submitter(Box::new(move |job| submitted_sink.borrow_mut().push(job)));

            let url = url::Url::parse(if secure {
                "https://example.test/w.js"
            } else {
                "http://example.test/w.js"
            })
            .unwrap();
            engine.create_global(
                dom_api::WorkerGlobalParams {
                    url: url.clone(),
                    origin: url.origin(),
                    name: String::new(),
                    time_origin: Instant::now(),
                    user_agent: "Machopo/1".to_owned(),
                    webdriver: false,
                    module: false,
                    cross_origin_isolated: false,
                    is_secure_context: secure,
                    agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
                    referrer_policy: dom::ReferrerPolicy::Default,
                },
                Box::new(NoopWorkerHost),
            );
            let script = if secure {
                "const ok = 'subtle' in crypto && crypto.subtle === crypto.subtle && typeof CryptoKey === 'function';
                 crypto.subtle.digest('SHA-256', new Uint8Array([0x61, 0x62, 0x63])).then((buf) => {
                   const bytes = Array.from(new Uint8Array(buf));
                   testRunner.reportHarnessResults([ok, bytes.length, bytes[0], bytes[31]].join(','));
                 });"
            } else {
                "testRunner.reportHarnessResults(['subtle' in crypto, 'SubtleCrypto' in self, 'CryptoKey' in self].join(','));"
            };
            engine.run_classic_script(&ClassicScript {
                source: script,
                url: url.as_str(),
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
            });
            if secure {
                let jobs: Vec<_> = submitted.borrow_mut().drain(..).collect();
                assert_eq!(jobs.len(), 1, "kind={kind:?} submits immediately");
                for job in jobs {
                    let outcome = webcrypto::execute(job.op);
                    engine.crypto_ready(job.id, outcome);
                }
                for number in tokens.take_due() {
                    engine.run_dom_task(number);
                }
                assert_eq!(
                    engine.take_harness_results().as_deref(),
                    Some("true,32,186,173"),
                    "kind={kind:?}"
                );
            } else {
                assert!(submitted.borrow().is_empty());
                assert_eq!(
                    engine.take_harness_results().as_deref(),
                    Some("false,false,false"),
                    "kind={kind:?}"
                );
            }
        }
    }
}

#[test]
fn digest_computes_hashes_and_handles_buffer_views_and_case() {
    let mut engine = new_window(true, false);
    eval_script(
        &mut engine,
        "function toHex(buf) {
           return Array.from(new Uint8Array(buf), (b) => b.toString(16).padStart(2, '0')).join('');
         }
         const backing = new Uint8Array([0, 0x61, 0x62, 0x63, 0]);
         const slice = backing.subarray(1, 4);
         const view = new DataView(backing.buffer, 1, 3);
         const empty = new Uint8Array(0).buffer;
         Promise.all([
           crypto.subtle.digest('sha-1', slice).then(toHex),
           crypto.subtle.digest({ name: 'Sha-256' }, view).then(toHex),
           crypto.subtle.digest('SHA-384', slice).then(toHex),
           crypto.subtle.digest({ name: 'sha-512' }, slice).then(toHex),
           crypto.subtle.digest('SHA-256', empty).then(toHex),
           crypto.subtle.digest('SHA-256', slice).then((b) => b instanceof ArrayBuffer),
         ]).then((vals) => { log.push(...vals); });",
    );
    drain_crypto_and_tasks(&mut engine);
    assert_eq!(
        read_log(&mut engine),
        concat!(
            "a9993e364706816aba3e25717850c26c9cd0d89d / ",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad / ",
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7 / ",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f / ",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 / ",
            "true"
        )
    );
}

#[test]
fn digest_snapshots_after_algorithm_getter_and_before_return() {
    let mut engine = new_window(true, false);
    eval_script(
        &mut engine,
        "function toHex(buf) {
           return Array.from(new Uint8Array(buf), (b) => b.toString(16).padStart(2, '0')).join('');
         }
         const b1 = new Uint8Array([0xff, 0x62, 0x63]);
         const p1 = crypto.subtle.digest({ get name() { b1[0] = 0x61; return 'SHA-256'; } }, b1).then(toHex);

         const b2 = new Uint8Array([0x61, 0x62, 0x63]);
         const p2 = crypto.subtle.digest('SHA-256', b2).then(toHex);
         b2[0] = 0xff;

         const b3 = new Uint8Array([0x61, 0x62, 0x63]);
         const p3 = crypto.subtle.digest({ get name() { b3.buffer.transfer(); return 'SHA-256'; } }, b3).then(toHex);

         const b4 = new Uint8Array([0x61, 0x62, 0x63]);
         const p4 = crypto.subtle.digest('SHA-256', b4).then(toHex);
         b4.buffer.transfer();

         Promise.all([p1, p2, p3, p4]).then((vals) => { log.push(...vals); });",
    );
    drain_crypto_and_tasks(&mut engine);
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    assert_eq!(
        read_log(&mut engine),
        format!("{abc} / {abc} / {empty} / {abc}")
    );
}

#[test]
fn digest_rejects_invalid_algorithms_args_and_disallowed_buffers_as_promises() {
    let mut engine = new_window(true, true);
    eval_script(
        &mut engine,
        "function errName(fn) {
           try {
             const p = fn();
             if (!(p instanceof Promise)) return 'not-promise';
             return p.then(() => 'resolved', (e) => e.name + (e.message === 'boom' ? ':boom' : ''));
           } catch (e) {
             return 'sync:' + e.name;
           }
         }
         const ok = new Uint8Array([1, 2, 3]);
         const sab = new SharedArrayBuffer(4);
         const rab = new ArrayBuffer(4, { maxByteLength: 8 });
         Promise.all([
           errName(() => crypto.subtle.digest()),
           errName(() => crypto.subtle.digest('SHA-256')),
           errName(() => crypto.subtle.digest('MD5', ok)),
           errName(() => crypto.subtle.digest('\\u017fha-256', ok)),
           errName(() => crypto.subtle.digest(null, ok)),
           errName(() => crypto.subtle.digest(undefined, ok)),
           errName(() => crypto.subtle.digest({}, ok)),
           errName(() => crypto.subtle.digest({ get name() { throw new RangeError('boom'); } }, ok)),
           errName(() => crypto.subtle.digest(Symbol('x'), ok)),
           errName(() => crypto.subtle.digest('SHA-256', 'nope')),
           errName(() => crypto.subtle.digest('SHA-256', sab)),
           errName(() => crypto.subtle.digest('SHA-256', new Uint8Array(sab))),
           errName(() => crypto.subtle.digest('SHA-256', rab)),
           errName(() => crypto.subtle.digest('SHA-256', new Uint8Array(rab))),
         ]).then((vals) => { log.push(...vals); });",
    );
    drain_crypto_and_tasks(&mut engine);
    assert!(engine.dom_mut().take_crypto_jobs().is_empty());
    assert_eq!(
        read_log(&mut engine),
        "TypeError / TypeError / NotSupportedError / NotSupportedError / NotSupportedError / NotSupportedError / TypeError / RangeError:boom / TypeError / TypeError / TypeError / TypeError / TypeError / TypeError"
    );
}

#[test]
fn submitter_fires_synchronously_during_call_and_supports_out_of_order_settlement() {
    let mut engine = new_window(true, false);
    let jobs = Rc::new(RefCell::new(Vec::<CryptoJob>::new()));
    let sink = Rc::clone(&jobs);
    engine
        .dom_mut()
        .set_crypto_submitter(Box::new(move |job| sink.borrow_mut().push(job)));

    eval_script(
        &mut engine,
        "crypto.subtle.digest('SHA-256', new Uint8Array([1])).then((b) => log.push('first:' + new Uint8Array(b).length));
         crypto.subtle.digest('SHA-1', new Uint8Array([2])).then((b) => log.push('second:' + new Uint8Array(b).length));",
    );
    let captured: Vec<_> = jobs.borrow_mut().drain(..).collect();
    assert_eq!(captured.len(), 2);
    assert!(engine.dom_mut().take_crypto_jobs().is_empty());

    // Deliver the second job first and verify each promise maps to its own id.
    for job in captured.into_iter().rev() {
        let outcome = webcrypto::execute(job.op);
        engine
            .dom_mut()
            .mutate(|cx| cx.crypto_ready(job.id, outcome));
    }
    drain_crypto_and_tasks(&mut engine);
    assert_eq!(read_log(&mut engine), "second:20 / first:32");
}

#[test]
fn placeholder_methods_match_webidl_lengths_and_validate_format_and_usages() {
    let mut engine = new_window(true, false);
    eval_script(
        &mut engine,
        "const lengths = [
           'encrypt', 'decrypt', 'sign', 'verify', 'digest',
           'generateKey', 'deriveKey', 'deriveBits',
           'importKey', 'exportKey', 'wrapKey', 'unwrapKey',
         ].map((m) => m + ':' + crypto.subtle[m].length).join(',');
         log.push(lengths);

         let closed = false;
         const badIter = {
           [Symbol.iterator]() {
             return {
               next() { return { done: false, value: 'Encrypt' }; },
               return() { closed = true; return { done: true }; },
             };
           },
         };
         Promise.all([
           crypto.subtle.generateKey('AES-GCM', true, ['encrypt', 'encrypt']).then(() => 'ok', (e) => e.name),
           crypto.subtle.generateKey('AES-GCM', true, 'encrypt').then(() => 'ok', (e) => e.name),
           crypto.subtle.generateKey('AES-GCM', true, {}).then(() => 'ok', (e) => e.name),
           crypto.subtle.generateKey('AES-GCM', true, badIter).then(() => 'ok', (e) => e.name),
           crypto.subtle.importKey('raw', new Uint8Array(16), 'AES-GCM', false, ['decrypt']).then(() => 'ok', (e) => e.name),
           crypto.subtle.importKey('bogus', new Uint8Array(16), 'AES-GCM', false, ['decrypt']).then(() => 'ok', (e) => e.name),
         ]).then((vals) => { log.push(...vals, 'closed:' + closed); });",
    );
    drain_crypto_and_tasks(&mut engine);
    assert_eq!(
        read_log(&mut engine),
        "encrypt:3,decrypt:3,sign:3,verify:4,digest:2,generateKey:3,deriveKey:5,deriveBits:2,importKey:5,exportKey:2,wrapKey:4,unwrapKey:7 / NotSupportedError / TypeError / TypeError / TypeError / NotSupportedError / TypeError / closed:true"
    );
}

#[test]
fn crypto_key_caches_plain_algorithm_and_frozen_canonical_usages_and_settles_errors() {
    let mut engine = new_window(true, false);
    eval_script(
        &mut engine,
        "crypto.subtle.digest('SHA-256', new Uint8Array(0)).then((key) => {
           const a1 = key.algorithm;
           const a2 = key.algorithm;
           const u1 = key.usages;
           const u2 = key.usages;
           a1.name = 'MUTATED';
           log.push(key instanceof CryptoKey);
           log.push(key.type);
           log.push(key.extractable);
           log.push(a1 === a2);
           log.push(!Object.isFrozen(a1));
           log.push(key.algorithm.name + ':' + a2.length);
           log.push(u1 === u2);
           log.push(Object.isFrozen(u1));
           log.push(u1.join(','));
           return Promise.all([
             crypto.subtle.encrypt('AES-GCM', key, new Uint8Array(1)).then(() => 'ok', (e) => e.name),
             crypto.subtle.encrypt('AES-GCM', {}, new Uint8Array(1)).then(() => 'ok', (e) => e.name),
             crypto.subtle.deriveBits('HKDF', key).then(() => 'ok', (e) => e.name),
             crypto.subtle.exportKey('jwk', key).then(() => 'ok', (e) => e.name),
             crypto.subtle.exportKey('invalid', key).then(() => 'ok', (e) => e.name),
           ]);
         }).then((vals) => log.push(...vals));
         crypto.subtle.digest('SHA-256', new Uint8Array(0)).then((v) => log.push('bool:' + v));
         crypto.subtle.digest('SHA-256', new Uint8Array(0)).then((p) => log.push('pair:' + (p.publicKey instanceof CryptoKey) + ':' + (p.privateKey instanceof CryptoKey)));
         crypto.subtle.digest('SHA-256', new Uint8Array(0)).then(() => {}, (e) => log.push('dom:' + e.name));
         crypto.subtle.digest('SHA-256', new Uint8Array(0)).then(() => {}, (e) => log.push('type:' + e.name));",
    );
    let jobs = engine.dom_mut().take_crypto_jobs();
    assert_eq!(jobs.len(), 5);
    let key_data = Arc::new(KeyData::new_secret(
        false,
        KeyAlgorithm::Aes {
            name: "AES-GCM",
            length: 256,
        },
        KeyUsages::UNWRAP_KEY
            .union(KeyUsages::SIGN)
            .union(KeyUsages::ENCRYPT),
        vec![7; 32],
    ));
    let outcomes = [
        Ok(CryptoResult::Key(Arc::clone(&key_data))),
        Ok(CryptoResult::Bool(true)),
        Ok(CryptoResult::KeyPair {
            public_key: Arc::clone(&key_data),
            private_key: key_data,
        }),
        Err(CryptoError::new(CryptoErrorKind::Operation, "failed")),
        Err(CryptoError::new(CryptoErrorKind::Type, "bad type")),
    ];
    for (job, outcome) in jobs.into_iter().zip(outcomes) {
        engine
            .dom_mut()
            .mutate(|cx| cx.crypto_ready(job.id, outcome));
    }
    drain_crypto_and_tasks(&mut engine);
    assert_eq!(
        read_log(&mut engine),
        "true / secret / false / true / true / MUTATED:256 / true / true / encrypt,sign,unwrapKey / NotSupportedError / TypeError / NotSupportedError / NotSupportedError / TypeError / bool:true / pair:true:true / dom:OperationError / type:TypeError"
    );
}

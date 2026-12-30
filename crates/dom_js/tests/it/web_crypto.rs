//! Web Cryptography API (`crypto.subtle`, `SubtleCrypto`, `CryptoKey`) surface,
//! `[SecureContext]` exposure across windows and workers, argument-order
//! mutations/detaches, immediate job submission, symmetric/asymmetric flows,
//! lazy cached `CryptoKey` attributes, and `[Serializable]` cloning.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, ScriptEngine, WorkerEngine};
use dom_js::V8WorkerEngine;
use webcrypto::{
    CryptoError, CryptoErrorKind, CryptoJob, CryptoResult, KeyAlgorithm, KeyData, KeyUsages,
};

fn new_window(
    secure: bool,
    cross_origin_isolated: bool,
) -> (crate::TestEngine, Rc<dom::RecordingDomSink>) {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let sink = engine.dom_mut().install_recording_sink();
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
    (engine, sink)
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
            nonce: "",
            parser_inserted: false,
        },
    );
}

fn drain_crypto_and_tasks(engine: &mut crate::TestEngine, sink: &dom::RecordingDomSink) {
    loop {
        engine.perform_microtask_checkpoint();
        let jobs = sink.take_crypto_jobs();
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
    let (mut secure, _) = new_window(true, false);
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

    let (mut insecure, _) = new_window(false, false);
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
        fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
            dom_api::FetchedScript::default()
        }
        fn start_fetch(&self, _: &dom::FetchRequest) {}
        fn cancel_fetch(&self, _: u64) {}
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
        fn start_module_fetch(
            &self,
            _: &url::Url,
            _: dom::ModuleType,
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
            let submitted = dom::RecordingDomSink::new();
            engine.bind_hosts(dom_api::WorkerHostBundle {
                common: dom_api::CommonThreadHosts {
                    task_waker: Some(tokens.waker()),
                    dom_sink: Some(Box::new(Rc::clone(&submitted))),
                    ..Default::default()
                },
                ..Default::default()
            });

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
                    accept_languages: Default::default(),
                    webdriver: false,
                    module: false,
                    cross_origin_isolated: false,
                    is_secure_context: secure,
                    prohibits_mixed_security_contexts: secure,
                    insecure_requests_policy:
                        site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                    agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
                    referrer_policy: dom::ReferrerPolicy::Default,
                    content_security_policies: std::sync::Arc::default(),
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
                nonce: "",
                parser_inserted: false,
            });
            if secure {
                let jobs = submitted.take_crypto_jobs();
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
                assert!(submitted.take_crypto_jobs().is_empty());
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
    let (mut engine, sink) = new_window(true, false);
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
    drain_crypto_and_tasks(&mut engine, &sink);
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
    let (mut engine, sink) = new_window(true, false);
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
    drain_crypto_and_tasks(&mut engine, &sink);
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    assert_eq!(
        read_log(&mut engine),
        format!("{abc} / {abc} / {empty} / {abc}")
    );
}

#[test]
fn digest_rejects_invalid_algorithms_args_and_disallowed_buffers_as_promises() {
    let (mut engine, sink) = new_window(true, true);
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
    drain_crypto_and_tasks(&mut engine, &sink);
    assert!(sink.take_crypto_jobs().is_empty());
    assert_eq!(
        read_log(&mut engine),
        "TypeError / TypeError / NotSupportedError / NotSupportedError / NotSupportedError / NotSupportedError / TypeError / RangeError:boom / TypeError / TypeError / TypeError / TypeError / TypeError / TypeError"
    );
}

#[test]
fn submitter_fires_synchronously_during_call_and_supports_out_of_order_settlement() {
    struct CryptoRecorder(Rc<RefCell<Vec<CryptoJob>>>);
    impl dom::DomSink for CryptoRecorder {
        fn submit_crypto(&self, job: CryptoJob) {
            self.0.borrow_mut().push(job);
        }
    }

    let (mut engine, previous_sink) = new_window(true, false);
    let jobs = Rc::new(RefCell::new(Vec::<CryptoJob>::new()));
    engine
        .dom_mut()
        .set_sink(Box::new(CryptoRecorder(Rc::clone(&jobs))));

    eval_script(
        &mut engine,
        "crypto.subtle.digest('SHA-256', new Uint8Array([1])).then((b) => log.push('first:' + new Uint8Array(b).length));
         crypto.subtle.digest('SHA-1', new Uint8Array([2])).then((b) => log.push('second:' + new Uint8Array(b).length));",
    );
    let captured: Vec<_> = jobs.borrow_mut().drain(..).collect();
    assert_eq!(captured.len(), 2);
    assert!(previous_sink.take_crypto_jobs().is_empty());

    // Deliver the second job first and verify each promise maps to its own id.
    for job in captured.into_iter().rev() {
        let outcome = webcrypto::execute(job.op);
        engine
            .dom_mut()
            .mutate(|cx| cx.crypto_ready(job.id, outcome));
    }
    drain_crypto_and_tasks(&mut engine, &previous_sink);
    assert_eq!(read_log(&mut engine), "second:20 / first:32");
}

#[test]
fn placeholder_methods_match_webidl_lengths_and_validate_format_and_usages() {
    let (mut engine, sink) = new_window(true, false);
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
           crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, true, ['encrypt', 'encrypt']).then((k) => k instanceof CryptoKey ? 'ok' : 'bad', (e) => e.name),
           crypto.subtle.generateKey({ name: 'UNKNOWN-ALGO' }, true, ['encrypt']).then(() => 'ok', (e) => e.name),
           crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, true, 'encrypt').then(() => 'ok', (e) => e.name),
           crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, true, {}).then(() => 'ok', (e) => e.name),
           crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, true, badIter).then(() => 'ok', (e) => e.name),
           crypto.subtle.importKey('raw', new Uint8Array(16), 'AES-GCM', false, ['decrypt']).then((k) => k instanceof CryptoKey ? 'ok' : 'bad', (e) => e.name),
           crypto.subtle.importKey('bogus', new Uint8Array(16), 'AES-GCM', false, ['decrypt']).then(() => 'ok', (e) => e.name),
         ]).then((vals) => { log.push(...vals, 'closed:' + closed); });",
    );
    drain_crypto_and_tasks(&mut engine, &sink);
    assert_eq!(
        read_log(&mut engine),
        "encrypt:3,decrypt:3,sign:3,verify:4,digest:2,generateKey:3,deriveKey:5,deriveBits:2,importKey:5,exportKey:2,wrapKey:4,unwrapKey:7 / ok / NotSupportedError / TypeError / TypeError / TypeError / ok / TypeError / closed:true"
    );
}

#[test]
fn crypto_key_caches_plain_algorithm_and_frozen_canonical_usages_and_settles_errors() {
    let (mut engine, sink) = new_window(true, false);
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
             crypto.subtle.encrypt('UNKNOWN', key, new Uint8Array(1)).then(() => 'ok', (e) => e.name),
             crypto.subtle.encrypt('UNKNOWN', {}, new Uint8Array(1)).then(() => 'ok', (e) => e.name),
             crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: new Uint8Array(0) }, key).then(() => 'ok', (e) => e.name),
             crypto.subtle.exportKey('jwk', key).then(() => 'ok', (e) => e.name),
             crypto.subtle.exportKey('invalid', key).then(() => 'ok', (e) => e.name),
           ]);
         }).then((vals) => log.push(...vals));
         crypto.subtle.digest('SHA-256', new Uint8Array(0)).then((v) => log.push('bool:' + v));
         crypto.subtle.digest('SHA-256', new Uint8Array(0)).then((p) => log.push('pair:' + (p.publicKey instanceof CryptoKey) + ':' + (p.privateKey instanceof CryptoKey)));
         crypto.subtle.digest('SHA-256', new Uint8Array(0)).then(() => {}, (e) => log.push('dom:' + e.name));
         crypto.subtle.digest('SHA-256', new Uint8Array(0)).then(() => {}, (e) => log.push('type:' + e.name));",
    );
    let jobs = sink.take_crypto_jobs();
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
    drain_crypto_and_tasks(&mut engine, &sink);
    assert_eq!(
        read_log(&mut engine),
        "true / secret / false / true / true / MUTATED:256 / true / true / encrypt,sign,unwrapKey / bool:true / pair:true:true / dom:OperationError / type:TypeError / NotSupportedError / TypeError / InvalidAccessError / InvalidAccessError / TypeError"
    );
}

#[test]
fn symmetric_round_trips_wrap_unwrap_and_kdfs_work_end_to_end() {
    let (mut engine, sink) = new_window(true, true);
    eval_script(
        &mut engine,
        "(async () => {
           const msg = new TextEncoder().encode('hello webcrypto');
           // AES-GCM generate, encrypt, decrypt, and export/import JWK.
           const gcm = await crypto.subtle.generateKey({ name: 'aes-gcm', length: 256 }, true, ['decrypt', 'encrypt']);
           const iv12 = new Uint8Array(12);
           iv12[0] = 7;
           const ct = await crypto.subtle.encrypt({ name: 'AES-GCM', iv: iv12, additionalData: new Uint8Array([1, 2]) }, gcm, msg);
           const pt = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: iv12, additionalData: new Uint8Array([1, 2]) }, gcm, ct);
           log.push('gcm:' + new TextDecoder().decode(pt) + ':' + gcm.usages.join(','));
           const jwk = await crypto.subtle.exportKey('jwk', gcm);
           log.push('jwk:' + jwk.kty + ':' + jwk.alg + ':' + jwk.ext + ':' + !Object.isFrozen(jwk.key_ops));

           // Wrap and unwrap as JWK using AES-GCM, then encrypt with unwrapped key.
           const kek = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 128 }, true, ['wrapKey', 'unwrapKey']);
           const wrappedJwk = await crypto.subtle.wrapKey('jwk', gcm, kek, { name: 'AES-GCM', iv: iv12 });
           const unwrapped = await crypto.subtle.unwrapKey('jwk', wrappedJwk, kek, { name: 'AES-GCM', iv: iv12 }, 'AES-GCM', false, ['decrypt']);
           const pt2 = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: iv12, additionalData: new Uint8Array([1, 2]) }, unwrapped, ct);
           log.push('unwrap:' + new TextDecoder().decode(pt2) + ':' + unwrapped.extractable);

           // HMAC default length (512 for SHA-256, 1024 for SHA-512), sign, and verify.
           const hmac256 = await crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign', 'verify']);
           const hmac512 = await crypto.subtle.generateKey({ name: 'HMAC', hash: { name: 'sha-512' } }, false, ['sign']);
           const sig = await crypto.subtle.sign('HMAC', hmac256, msg);
           const good = await crypto.subtle.verify('HMAC', hmac256, sig, msg);
           const badSig = new Uint8Array(sig);
           badSig[0] ^= 1;
           const bad = await crypto.subtle.verify('HMAC', hmac256, badSig, msg);
           log.push('hmac:' + hmac256.algorithm.length + ':' + hmac512.algorithm.length + ':' + good + ':' + bad);

           // PBKDF2 deriveKey -> AES-CBC encrypt/decrypt.
           const pw = await crypto.subtle.importKey('raw', new TextEncoder().encode('pw'), 'PBKDF2', false, ['deriveKey', 'deriveBits']);
           const derived = await crypto.subtle.deriveKey(
             { name: 'PBKDF2', hash: 'SHA-256', salt: new Uint8Array([1, 2, 3, 4]), iterations: 10 },
             pw,
             { name: 'AES-CBC', length: 128 },
             true,
             ['encrypt', 'decrypt']
           );
           const iv16 = new Uint8Array(16);
           const cbcCt = await crypto.subtle.encrypt({ name: 'AES-CBC', iv: iv16 }, derived, msg);
           const cbcPt = await crypto.subtle.decrypt({ name: 'AES-CBC', iv: iv16 }, derived, cbcCt);
           log.push('pbkdf2:' + new TextDecoder().decode(cbcPt));

           // HKDF accepts empty raw key and rejects exportKey with NotSupportedError before InvalidAccessError.
           const hkdf = await crypto.subtle.importKey('raw', new Uint8Array(0), 'HKDF', false, ['deriveBits']);
           const expErr = await crypto.subtle.exportKey('raw', hkdf).then(() => 'ok', (e) => e.name);
           const zeroBits = await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: new Uint8Array(0) }, hkdf, 0);
           const negErr = await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: new Uint8Array(0) }, hkdf, -8).then(() => 'ok', (e) => e.name);
           const negZeroBits = await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: new Uint8Array(0) }, hkdf, -0.5);
           const nanErr = await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: new Uint8Array(0) }, hkdf, NaN).then(() => 'ok', (e) => e.name);
           log.push('hkdf:' + expErr + ':' + zeroBits.byteLength + ':' + negErr + ':' + negZeroBits.byteLength + ':' + nanErr);
         })().catch((e) => log.push('ERR:' + e.name + ':' + e.message));",
    );
    drain_crypto_and_tasks(&mut engine, &sink);
    assert_eq!(
        read_log(&mut engine),
        "gcm:hello webcrypto:encrypt,decrypt / jwk:oct:A256GCM:true:true / unwrap:hello webcrypto:false / hmac:512:1024:true:false / pbkdf2:hello webcrypto / hkdf:NotSupportedError:0:TypeError:0:TypeError"
    );
}

#[test]
fn import_key_defers_buffer_copy_and_reads_jwk_and_gcm_members_in_webidl_order() {
    let (mut engine, sink) = new_window(true, true);
    eval_script(
        &mut engine,
        "(async () => {
           const raw = new Uint8Array(16);
           raw[0] = 0xff;
           const key = await crypto.subtle.importKey(
             'raw',
             raw,
             { get name() { raw[0] = 0x42; return 'AES-GCM'; } },
             true,
             ['encrypt', 'decrypt']
           );
           const exported = new Uint8Array(await crypto.subtle.exportKey('raw', key));
           log.push('deferred:' + exported[0]);

           const jwkOrder = [];
           const jwk = {};
           for (const prop of ['use', 'kty', 'key_ops', 'k', 'ext', 'alg', 'extra']) {
             Object.defineProperty(jwk, prop, {
               enumerable: true,
               get() {
                 jwkOrder.push(prop);
                 if (prop === 'kty') return 'oct';
                 if (prop === 'k') return 'AQEBAQEBAQEBAQEBAQEBAQ';
                 if (prop === 'ext') return true;
                 if (prop === 'key_ops') return ['encrypt'];
                 if (prop === 'alg') return 'A128GCM';
                 if (prop === 'use') return 'enc';
                 return 'ignored';
               },
             });
           }
           await crypto.subtle.importKey('jwk', jwk, 'AES-GCM', true, ['encrypt']);
           log.push('jwkOrder:' + jwkOrder.join(','));

           const gcmOrder = [];
           const iv = new Uint8Array(12);
           const gcmAlg = {
             get name() { gcmOrder.push('name'); return 'AES-GCM'; },
             get tagLength() { gcmOrder.push('tagLength'); iv[0] = 9; return 128; },
             get iv() { gcmOrder.push('iv'); return iv; },
             get additionalData() { gcmOrder.push('additionalData'); return new Uint8Array(0); },
           };
           const gcmCt = await crypto.subtle.encrypt(gcmAlg, key, new Uint8Array([1]));
           const gcmPt = new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: new Uint8Array([9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]) }, key, gcmCt));
           log.push('gcmOrder:' + gcmOrder.join(',') + ':' + gcmPt[0]);

           const mismatch1 = await crypto.subtle.importKey('jwk', new Uint8Array(16), 'AES-GCM', true, ['encrypt']).then(() => 'ok', (e) => e.name);
           const mismatch2 = await crypto.subtle.importKey('raw', { kty: 'oct' }, 'AES-GCM', true, ['encrypt']).then(() => 'ok', (e) => e.name);
           const sabIv = await crypto.subtle.encrypt({ name: 'AES-GCM', iv: new Uint8Array(new SharedArrayBuffer(12)) }, key, new Uint8Array(1)).then(() => 'ok', (e) => e.name);
           const deferredHashErr = await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'MD5', get info() { log.push('infoRead'); return 'not-a-buf'; }, salt: new Uint8Array(0) }, key, 64).then(() => 'ok', (e) => e.name);
           log.push(mismatch1, mismatch2, sabIv, deferredHashErr);
         })().catch((e) => log.push('ERR:' + e.name + ':' + e.message));",
    );
    drain_crypto_and_tasks(&mut engine, &sink);
    assert_eq!(
        read_log(&mut engine),
        "deferred:66 / jwkOrder:alg,ext,k,key_ops,kty,use / gcmOrder:name,additionalData,iv,tagLength:1 / infoRead / TypeError / TypeError / TypeError / TypeError"
    );
}

#[test]
fn asymmetric_rsa_ec_okp_and_webidl_dictionary_order() {
    let (mut engine, sink) = new_window(true, false);
    eval_script(
        &mut engine,
        "(async () => {
           const rsaOrder = [];
           const exp = new Uint8Array([0, 0, 0]);
           const rsaAlg = {
             get hash() { rsaOrder.push('hash'); exp.set([1, 0, 1]); return 'SHA-256'; },
             get publicExponent() { rsaOrder.push('publicExponent'); return exp; },
             get modulusLength() { rsaOrder.push('modulusLength'); return 2048; },
             get name() { rsaOrder.push('name'); return 'RSA-OAEP'; },
           };
           const rsa = await crypto.subtle.generateKey(rsaAlg, false, ['encrypt', 'decrypt']);
           const ct = await crypto.subtle.encrypt({ name: 'RSA-OAEP', label: new Uint8Array([5]) }, rsa.publicKey, new TextEncoder().encode('ok'));
           const pt = await crypto.subtle.decrypt({ name: 'RSA-OAEP', label: new Uint8Array([5]) }, rsa.privateKey, ct);
           log.push('rsaOrder:' + rsaOrder.join(','));
           log.push('rsa:' + rsa.publicKey.extractable + ':' + rsa.privateKey.extractable + ':' + (rsa.publicKey.algorithm.publicExponent instanceof Uint8Array) + ':' + new TextDecoder().decode(pt));

           const badExp = await crypto.subtle.generateKey({ name: 'RSA-OAEP', modulusLength: 2048, publicExponent: new Int8Array([1, 0, 1]), hash: 'SHA-256' }, false, ['encrypt', 'decrypt']).then(() => 'ok', (e) => e.name);
           const badCurve = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'p-256' }, false, ['sign', 'verify']).then(() => 'ok', (e) => e.name);
           const ec = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, ['deriveBits']);
           const badPub = await crypto.subtle.deriveBits({ name: 'ECDH', public: {} }, ec.privateKey, 128).then(() => 'ok', (e) => e.name);
           const ed = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
           const edSig = await crypto.subtle.sign('Ed25519', ed.privateKey, new Uint8Array([1, 2, 3]));
           const edOk = await crypto.subtle.verify('Ed25519', ed.publicKey, edSig, new Uint8Array([1, 2, 3]));
           const edJwk = await crypto.subtle.exportKey('jwk', ed.publicKey);
           log.push('checks:' + badExp + ':' + badCurve + ':' + badPub + ':' + edOk + ':' + edJwk.alg + ':' + Object.keys(edJwk).length);

           const allOrder = [];
           const fullJwk = {};
           for (const prop of ['y', 'x', 'use', 'qi', 'q', 'p', 'oth', 'n', 'kty', 'key_ops', 'k', 'ext', 'e', 'dq', 'dp', 'd', 'crv', 'alg']) {
             Object.defineProperty(fullJwk, prop, {
               enumerable: true,
               get() { allOrder.push(prop); return undefined; },
             });
           }
           await crypto.subtle.importKey('jwk', fullJwk, 'Ed25519', true, []).catch(() => {});
           log.push('allJwk:' + allOrder.join(','));
         })().catch((e) => log.push('ERR:' + e.name + ':' + e.message));",
    );
    drain_crypto_and_tasks(&mut engine, &sink);
    assert_eq!(
        read_log(&mut engine),
        "rsaOrder:name,modulusLength,publicExponent,hash / rsa:true:false:true:ok / checks:TypeError:NotSupportedError:TypeError:true:Ed25519:6 / allJwk:alg,crv,d,dp,dq,e,ext,k,key_ops,kty,n,oth,p,q,qi,use,x,y"
    );
}

#[test]
fn crypto_key_structured_clone_and_message_channel_preserve_metadata_and_reject_transfer() {
    let (mut engine, sink) = new_window(true, true);
    eval_script(
        &mut engine,
        "(async () => {
           const msg = new TextEncoder().encode('clone secret');
           const iv = new Uint8Array(12);
           iv[3] = 9;
           const aes = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['decrypt', 'encrypt']);
           const clonedAes = structuredClone(aes);
           const ct = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, aes, msg);
           const pt = await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, clonedAes, ct);
           const pair = structuredClone([aes, aes]);
           log.push('aes:' + (clonedAes instanceof CryptoKey) + ':' + (clonedAes !== aes) + ':' + clonedAes.type + ':' + clonedAes.extractable + ':' + (clonedAes.algorithm !== aes.algorithm) + ':' + clonedAes.algorithm.name + ':' + clonedAes.algorithm.length + ':' + Object.isFrozen(clonedAes.usages) + ':' + clonedAes.usages.join(',') + ':' + (pair[0] === pair[1]) + ':' + new TextDecoder().decode(pt));

           const hmac = await crypto.subtle.importKey('raw', new Uint8Array([0x12, 0x34]), { name: 'HMAC', hash: 'SHA-256', length: 12 }, true, ['sign', 'verify']);
           const clonedHmac = structuredClone(hmac);
           const sig = await crypto.subtle.sign('HMAC', hmac, msg);
           const hmacOk = await crypto.subtle.verify('HMAC', clonedHmac, sig, msg);
           log.push('hmac:' + clonedHmac.extractable + ':' + clonedHmac.algorithm.length + ':' + hmacOk);

           const ed = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
           const clonedEd = structuredClone(ed);
           const edSig = await crypto.subtle.sign('Ed25519', clonedEd.privateKey, msg);
           const edOk = await crypto.subtle.verify('Ed25519', ed.publicKey, edSig, msg);
           log.push('ed:' + edOk);

           const received = await new Promise((resolve) => {
             const ch = new MessageChannel();
             ch.port2.onmessage = (ev) => resolve(ev.data);
             ch.port1.postMessage(aes);
           });
           const ptPort = await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, received, ct);
           log.push('port:' + (received !== aes) + ':' + received.extractable + ':' + new TextDecoder().decode(ptPort));

           let transferErr = 'none';
           try {
             structuredClone(aes, { transfer: [aes] });
           } catch (e) {
             transferErr = e.name;
           }
           log.push('transfer:' + transferErr);
         })().catch((e) => log.push('ERR:' + e.name + ':' + e.message));",
    );
    drain_crypto_and_tasks(&mut engine, &sink);
    assert_eq!(
        read_log(&mut engine),
        "aes:true:true:secret:false:true:AES-GCM:256:true:encrypt,decrypt:true:clone secret / hmac:true:12:true / ed:true / port:true:false:clone secret / transfer:DataCloneError"
    );
}

//! WebIDL `BufferSource` rejection of shared (`SharedArrayBuffer`) and
//! resizable (`ArrayBuffer` / `SharedArrayBuffer` with `maxByteLength`)
//! inputs across the six existing web-exposed entry points.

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
         var SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor;
         var errName = f => {
             try { f(); return 'ok'; } catch (e) { return e.name; }
         };
         var makeRab = (len = 8, max = 32) => new ArrayBuffer(len, { maxByteLength: max });
         var makeDetachedRab = () => { const b = makeRab(); b.transfer(); return b; };
         var makeDetachedRabView = () => { const b = makeRab(); const v = new Uint8Array(b); b.transfer(); return v; };
         var makeOobRabView = () => { const b = makeRab(8, 32); const v = new Uint8Array(b, 4); b.resize(0); return v; };
         var makeGsab = (len = 8, max = 32) => new SAB(len, { maxByteLength: max });",
    );
    exec(&mut engine, source);
    engine.perform_microtask_checkpoint();
    engine.run_all_due_tasks();
    engine.perform_microtask_checkpoint();
    exec(
        &mut engine,
        "testRunner.reportHarnessResults(log.join(' / '))",
    );
    engine.take_harness_results().expect("reported")
}

#[test]
fn blob_and_file_reject_shared_views_and_resizable_buffers() {
    let out = run("const sab = new SAB(4);
         const gsab = makeGsab(4, 16);
         const rab = makeRab(4, 16);
         const fixed = new Uint8Array([65, 66]).buffer;
         const detachedFixed = new Uint8Array([67, 68]).buffer;
         detachedFixed.transfer();
         const onHeap = new Uint8Array([69, 70]);

         // Bare SharedArrayBuffer does not match ArrayBuffer in union -> USVString.
         new Blob([sab]).text().then(t => log.push('blob-sab:' + t));
         new Blob([gsab]).text().then(t => log.push('blob-gsab:' + t));
         new File([sab], 'a.txt').text().then(t => log.push('file-sab:' + t));
         new Blob([fixed, detachedFixed, onHeap]).text().then(t => log.push('blob-ok:' + t));

         // Views over SAB/GSAB and resizable ArrayBuffers (including detached) throw TypeError.
         log.push('b-sabv:' + errName(() => new Blob([new Uint8Array(sab)])));
         log.push('b-sabdv:' + errName(() => new Blob([new DataView(sab)])));
         log.push('b-rab:' + errName(() => new Blob([rab])));
         log.push('b-drab:' + errName(() => new Blob([makeDetachedRab()])));
         log.push('b-rabv:' + errName(() => new Blob([new Uint8Array(rab)])));
         log.push('b-drabv:' + errName(() => new Blob([makeDetachedRabView()])));
         log.push('b-oob:' + errName(() => new Blob([makeOobRabView()])));
         log.push('b-gsabv:' + errName(() => new Blob([new Uint8Array(gsab)])));

         log.push('f-sabv:' + errName(() => new File([new Uint8Array(sab)], 'f')));
         log.push('f-rab:' + errName(() => new File([rab], 'f')));
         log.push('f-drab:' + errName(() => new File([makeDetachedRab()], 'f')));
         log.push('f-gsabv:' + errName(() => new File([new DataView(gsab)], 'f')));");
    assert_eq!(
        out,
        concat!(
            "b-sabv:TypeError / b-sabdv:TypeError / b-rab:TypeError / ",
            "b-drab:TypeError / b-rabv:TypeError / b-drabv:TypeError / ",
            "b-oob:TypeError / b-gsabv:TypeError / ",
            "f-sabv:TypeError / f-rab:TypeError / f-drab:TypeError / f-gsabv:TypeError / ",
            "blob-sab:[object SharedArrayBuffer] / ",
            "blob-gsab:[object SharedArrayBuffer] / ",
            "file-sab:[object SharedArrayBuffer] / ",
            "blob-ok:ABEF"
        )
    );
}

#[test]
fn response_request_and_fetch_reject_shared_views_and_resizable_buffers() {
    let out = run(
        "const sab = new SAB(4);
         const gsab = makeGsab(4, 16);
         const rab = makeRab(4, 16);
         const detachedFixed = new Uint8Array([1, 2]).buffer;
         detachedFixed.transfer();

         new Response(sab).text().then(t => log.push('resp-sab:' + t));
         new Response(detachedFixed).arrayBuffer().then(b => log.push('resp-df:' + b.byteLength));
         new Request('https://example.test/', { method: 'POST', body: sab })
             .text()
             .then(t => log.push('req-sab:' + t));

         log.push('r-sabv:' + errName(() => new Response(new Uint8Array(sab))));
         log.push('r-rab:' + errName(() => new Response(rab)));
         log.push('r-drab:' + errName(() => new Response(makeDetachedRab())));
         log.push('r-rabv:' + errName(() => new Response(new Uint8Array(rab))));
         log.push('r-drabv:' + errName(() => new Response(makeDetachedRabView())));
         log.push('r-gsabv:' + errName(() => new Response(new Uint8Array(gsab))));
         log.push('r-fixed:' + errName(() => new Response(new Uint8Array([1, 2, 3]))));

         log.push('q-sabv:' + errName(() => new Request('https://example.test/', { method: 'POST', body: new Uint8Array(sab) })));
         log.push('q-rab:' + errName(() => new Request('https://example.test/', { method: 'POST', body: rab })));
         log.push('q-drab:' + errName(() => new Request('https://example.test/', { method: 'POST', body: makeDetachedRab() })));
         log.push('q-gsabv:' + errName(() => new Request('https://example.test/', { method: 'POST', body: new Uint8Array(gsab) })));

         fetch('https://example.test/', { method: 'POST', body: new Uint8Array(rab) })
             .then(() => log.push('fetch-rab:ok'), e => log.push('fetch-rab:' + e.name));
         fetch('https://example.test/', { method: 'POST', body: new Uint8Array(sab) })
             .then(() => log.push('fetch-sabv:ok'), e => log.push('fetch-sabv:' + e.name));",
    );
    assert_eq!(
        out,
        concat!(
            "r-sabv:TypeError / r-rab:TypeError / r-drab:TypeError / ",
            "r-rabv:TypeError / r-drabv:TypeError / r-gsabv:TypeError / r-fixed:ok / ",
            "q-sabv:TypeError / q-rab:TypeError / q-drab:TypeError / q-gsabv:TypeError / ",
            "resp-sab:[object SharedArrayBuffer] / resp-df:0 / ",
            "req-sab:[object SharedArrayBuffer] / ",
            "fetch-rab:TypeError / fetch-sabv:TypeError"
        )
    );
}

#[test]
fn crypto_get_random_values_rejects_shared_and_resizable_before_body_errors() {
    let out = run("const sab = new SAB(16);
         const gsab = makeGsab(16, 64);
         const rab = makeRab(16, 64);
         const bigRab = new ArrayBuffer(70000, { maxByteLength: 80000 });
         const bigSab = new SAB(70000);

         log.push('sab:' + errName(() => crypto.getRandomValues(new Uint8Array(sab))));
         log.push('rab:' + errName(() => crypto.getRandomValues(new Uint8Array(rab))));
         log.push('drab:' + errName(() => crypto.getRandomValues(makeDetachedRabView())));
         log.push('gsab:' + errName(() => crypto.getRandomValues(new Uint8Array(gsab))));
         log.push('bare-sab:' + errName(() => crypto.getRandomValues(sab)));

         // WebIDL TypeError must precede TypeMismatchError and QuotaExceededError.
         log.push('f32-sab:' + errName(() => crypto.getRandomValues(new Float32Array(sab))));
         log.push('f32-rab:' + errName(() => crypto.getRandomValues(new Float32Array(rab))));
         log.push('dv-gsab:' + errName(() => crypto.getRandomValues(new DataView(gsab))));
         log.push('big-rab:' + errName(() => crypto.getRandomValues(new Uint8Array(bigRab))));
         log.push('big-sab:' + errName(() => crypto.getRandomValues(new Uint8Array(bigSab))));

         // Fixed-length errors stay unchanged.
         log.push('f32-ok:' + errName(() => crypto.getRandomValues(new Float32Array(4))));
         log.push('big-ok:' + errName(() => crypto.getRandomValues(new Uint8Array(70000))));

         // Valid small on-heap, off-heap, empty, and detached fixed views succeed.
         const small = new Uint8Array(8);
         const large = new Uint8Array(128);
         const empty = new Uint8Array(0);
         const df = new ArrayBuffer(8);
         const dfv = new Uint8Array(df);
         df.transfer();
         log.push('same:' + (crypto.getRandomValues(small) === small
             && crypto.getRandomValues(large) === large
             && crypto.getRandomValues(empty) === empty
             && crypto.getRandomValues(dfv) === dfv));");
    assert_eq!(
        out,
        concat!(
            "sab:TypeError / rab:TypeError / drab:TypeError / gsab:TypeError / bare-sab:TypeError / ",
            "f32-sab:TypeError / f32-rab:TypeError / dv-gsab:TypeError / ",
            "big-rab:TypeError / big-sab:TypeError / ",
            "f32-ok:TypeMismatchError / big-ok:QuotaExceededError / same:true"
        )
    );
}

#[test]
fn image_data_rejects_shared_and_resizable_without_overload_fallback() {
    let out = run("const sab = new SAB(16);
         const gsab = makeGsab(16, 64);
         const rab = makeRab(16, 64);
         const drab = makeRab(16, 64);
         const drabClamped = new Uint8ClampedArray(drab);
         drab.transfer();

         // Must match Uint8ClampedArray overload and throw TypeError (not fall back to (sw, sh)).
         log.push('sab:' + errName(() => new ImageData(new Uint8ClampedArray(sab), 2, 2)));
         log.push('rab:' + errName(() => new ImageData(new Uint8ClampedArray(rab), 2, 2)));
         log.push('drab:' + errName(() => new ImageData(drabClamped, 2, 2)));
         log.push('gsab:' + errName(() => new ImageData(new Uint8ClampedArray(gsab), 2, 2)));

         // On-heap small and off-heap fixed Uint8ClampedArrays work with putImageData.
         const small = new Uint8ClampedArray([10, 20, 30, 255]);
         const smallImg = new ImageData(small, 1, 1);
         const offBuf = new ArrayBuffer(128);
         const off = new Uint8ClampedArray(offBuf);
         off.set([40, 50, 60, 255]);
         const offImg = new ImageData(off, 4, 8);
         const canvas = document.createElement('canvas');
         canvas.width = 4;
         canvas.height = 8;
         const ctx = canvas.getContext('2d');
         ctx.putImageData(smallImg, 0, 0);
         const px1 = ctx.getImageData(0, 0, 1, 1).data;
         ctx.putImageData(offImg, 0, 0);
         const px2 = ctx.getImageData(0, 0, 1, 1).data;
         log.push('px1:' + Array.from(px1).join(','));
         log.push('px2:' + Array.from(px2).join(','));

         // Detached fixed-length ImageData still throws InvalidStateError in putImageData.
         offBuf.transfer();
         log.push('put-det:' + errName(() => ctx.putImageData(offImg, 0, 0)));");
    assert_eq!(
        out,
        "sab:TypeError / rab:TypeError / drab:TypeError / gsab:TypeError / px1:10,20,30,255 / px2:40,50,60,255 / put-det:InvalidStateError"
    );
}

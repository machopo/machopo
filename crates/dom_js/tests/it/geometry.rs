//! Geometry Interfaces Level 1 (`DOMRect*`, `DOMPoint*`, `DOMQuad`,
//! `DOMMatrix*`, `WebKitCSSMatrix`): constructors, `from*`, attributes,
//! 2D/3D matrix algebra, `toJSON()`, stringifier precision, and Worker
//! exposure restrictions.

use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, WorkerEngine, WorkerGlobalHost};
use dom_js::V8WorkerEngine;

use crate::env::Env;

/// Minimal no-op host for evaluating scripts inside a dedicated worker realm.
struct DummyWorkerHost;

impl WorkerGlobalHost for DummyWorkerHost {
    fn post_to_owner(&self, _: dom::SerializedMessage) {}
    fn close(&self) {}
    fn report_error(&self, _: dom_api::WorkerError) {}
    fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
        dom_api::FetchedScript {
            script: None,
            csp_violations: Vec::new(),
        }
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

fn eval_in_worker(script: &str) -> String {
    let mut engine = V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    let url = url::Url::parse("https://example.com/worker.js").unwrap();
    engine.create_global(
        dom_api::WorkerGlobalParams {
            url: url.clone(),
            origin: url.origin(),
            name: "geo-worker".to_owned(),
            time_origin: Instant::now(),
            user_agent: "Machopo/1".to_owned(),
            accept_languages: Default::default(),
            webdriver: false,
            module: false,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
            referrer_policy: dom::ReferrerPolicy::Default,
            content_security_policies: std::sync::Arc::default(),
        },
        Box::new(DummyWorkerHost),
    );
    let wrapped = format!(
        "try {{ testRunner.reportHarnessResults(String((function() {{ {script} }})())); }} \
         catch (e) {{ testRunner.reportHarnessResults('threw ' + e); }}"
    );
    engine.run_classic_script(&ClassicScript {
        source: &wrapped,
        url: "https://example.com/worker.js",
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    });
    engine.take_harness_results().unwrap_or_default()
}

/// The constructors and `fromRect`, `DOMRect` a `DOMRectReadOnly` whose
/// own `x`, `y`, `width` and `height` are settable; the values are
/// `unrestricted double`s (NaN and the infinities kept, anything else
/// converted as by `Number()`).
#[test]
fn rects_from_script() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "var log = [];
             const r = new DOMRect(1, '2', -3);
             log.push(r instanceof DOMRectReadOnly, r.x, r.y, r.width, r.height, r.left, r.right);
             r.x = '10'; r.height = Infinity; r.y = NaN;
             log.push(r.x, r.height, r.bottom, r.top);
             const ro = new DOMRectReadOnly(5);
             ro.x = 7;
             log.push(ro.x, ro instanceof DOMRect, typeof Object.getOwnPropertyDescriptor(DOMRectReadOnly.prototype, 'x').set,
                      typeof Object.getOwnPropertyDescriptor(DOMRect.prototype, 'x').set);
             const f = DOMRect.fromRect({ y: 3, width: 4 });
             const g = DOMRectReadOnly.fromRect();
             log.push(f.constructor.name, f.x, f.y, f.width, g.constructor.name, g.height,
                      DOMRect.fromRect({ x: NaN }).x);
             try { DOMRect(); } catch (e) { log.push(e.constructor.name); }
             try { Object.getOwnPropertyDescriptor(DOMRect.prototype, 'x').set.call(ro, 1); }
             catch (e) { log.push(e.constructor.name); }
             log.join(' / ')"
        ),
        "true / 1 / 2 / -3 / 0 / -2 / 1 / 10 / Infinity / NaN / NaN / 5 / false / undefined / function / \
         DOMRect / 0 / 3 / 4 / DOMRectReadOnly / 0 / NaN / TypeError / TypeError"
    );
}

/// `toJSON()`: a plain object with each attribute's value in the
/// interface's order, as Chrome 152 gives (a negative width makes `left`
/// and `right` differ from `x` and `x + width`); `DOMRect` has it from
/// `DOMRectReadOnly`.
#[test]
fn rects_to_json() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "var log = [];
             const j = new DOMRect(1, 2, -3, 4).toJSON();
             log.push(JSON.stringify(j), Object.getPrototypeOf(j) === Object.prototype,
                      JSON.stringify(new DOMRectReadOnly(1, 2, 3, 4)),
                      DOMRect.prototype.hasOwnProperty('toJSON'));
             try { DOMRectReadOnly.prototype.toJSON.call({}); } catch (e) { log.push(e.constructor.name); }
             log.join(' / ')"
        ),
        r#"{"x":1,"y":2,"width":-3,"height":4,"top":2,"right":1,"bottom":6,"left":-2} / true / "#
            .to_owned()
            + r#"{"x":1,"y":2,"width":3,"height":4,"top":2,"right":4,"bottom":6,"left":1} / false / "#
            + "TypeError"
    );
}

/// `DOMPointReadOnly` and `DOMPoint`: constructors, defaults (`w = 1`),
/// `fromPoint`, mutable vs readonly attributes, `matrixTransform`, and `toJSON`.
#[test]
fn points_from_script() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const log = [];
             const p = new DOMPoint();
             log.push(p instanceof DOMPointReadOnly, p.x, p.y, p.z, p.w);
             const p2 = new DOMPoint(1, '2', -3, 4);
             p2.x = 10; p2.y = undefined; p2.z = -Infinity; p2.w = Infinity;
             log.push(p2.x, Number.isNaN(p2.y), p2.z, p2.w);
             const ro = new DOMPointReadOnly(5, 6);
             ro.x = 99;
             log.push(ro.x, ro.y, ro.z, ro.w, ro instanceof DOMPoint,
                      typeof Object.getOwnPropertyDescriptor(DOMPointReadOnly.prototype, 'x').set,
                      typeof Object.getOwnPropertyDescriptor(DOMPoint.prototype, 'x').set);
             const fp = DOMPoint.fromPoint({ x: 3, z: 7 });
             const fro = DOMPointReadOnly.fromPoint({ y: 4, w: 2 });
             log.push(fp.constructor.name, fp.x, fp.y, fp.z, fp.w,
                      fro.constructor.name, fro.x, fro.y, fro.z, fro.w);
             // matrixTransform scales translation by w and validates DOMMatrixInit.
             const tp = new DOMPoint(1, 2, 3, 2).matrixTransform({ m41: 10, m42: 20, m43: 30 });
             log.push(tp instanceof DOMPoint, tp.x, tp.y, tp.z, tp.w);
             const tp2 = new DOMPointReadOnly(5, 4).matrixTransform(new DOMMatrix([2, 0, 0, 2, 10, 10]));
             log.push(tp2.constructor.name, tp2.x, tp2.y, tp2.z, tp2.w);
             try { new DOMPoint().matrixTransform({ is2D: true, m33: 2 }); }
             catch (e) { log.push(e.constructor.name); }
             log.push(JSON.stringify(new DOMPoint(1, 2, 3, 4).toJSON()),
                      DOMPoint.prototype.hasOwnProperty('toJSON'));
             // SVGPoint stays a distinct interface (matching Chrome 152).
             log.push(SVGPoint !== DOMPoint);
             log.join(' / ')"
        ),
        r#"true / 0 / 0 / 0 / 1 / 10 / true / -Infinity / Infinity / 5 / 6 / 0 / 1 / false / undefined / function / DOMPoint / 3 / 0 / 7 / 1 / DOMPointReadOnly / 0 / 4 / 0 / 2 / true / 21 / 42 / 63 / 2 / DOMPoint / 20 / 18 / 0 / 1 / TypeError / {"x":1,"y":2,"z":3,"w":4} / false / true"#
    );
}

/// `DOMQuad`: constructor, `fromRect`, `fromQuad`, `[SameObject]` `p1..p4`,
/// `getBounds` (including negatives, Infinity, NaN), and `toJSON`.
#[test]
fn quads_from_script() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const log = [];
             const q = new DOMQuad({ x: 40, y: 25 }, { x: 180, y: 8 }, { x: 210, y: 150 }, { x: 10, y: 180 });
             log.push(q.p1 === q.p1, q.p2 === q.p2, q.p3 === q.p3, q.p4 === q.p4);
             const b = q.getBounds();
             log.push(b instanceof DOMRect, b !== q.getBounds(), b.x, b.y, b.width, b.height);
             // Mutating p1 updates getBounds().
             q.p1.x = 0;
             log.push(q.getBounds().x, q.getBounds().width);
             // fromRect with negative width/height.
             const qr = DOMQuad.fromRect({ x: 10, y: 20, width: -100, height: -200 });
             const br = qr.getBounds();
             log.push(qr.p2.x, qr.p3.y, br.x, br.y, br.width, br.height);
             // NaN propagation in getBounds.
             const qn = new DOMQuad({ x: NaN, y: 5 }, { x: 10, y: 15 });
             const bn = qn.getBounds();
             log.push(Number.isNaN(bn.x), Number.isNaN(bn.width), bn.y, bn.height);
             // fromQuad copies points (distinct DOMPoint instances).
             const q2 = DOMQuad.fromQuad(q);
             log.push(q2.p1 !== q.p1, q2.p1.x, q2.p4.y);
             // toJSON preserves [SameObject] references and serializes cleanly.
             const j = q.toJSON();
             log.push(j.p1 === q.p1, j.p4 === q.p4, JSON.stringify(new DOMQuad()));
             // Reject non-object dictionary args.
             try { new DOMQuad(1); } catch (e) { log.push(e.constructor.name); }
             try { DOMQuad.fromQuad({ p1: 42 }); } catch (e) { log.push(e.constructor.name); }
             log.join(' / ')"
        ),
        r#"true / true / true / true / true / true / 10 / 8 / 200 / 172 / 0 / 210 / -90 / -180 / -90 / -180 / 100 / 200 / true / true / 0 / 15 / true / 0 / 180 / true / true / {"p1":{"x":0,"y":0,"z":0,"w":1},"p2":{"x":0,"y":0,"z":0,"w":1},"p3":{"x":0,"y":0,"z":0,"w":1},"p4":{"x":0,"y":0,"z":0,"w":1}} / TypeError / TypeError"#
    );
}

/// `DOMMatrixReadOnly` & `DOMMatrix`: constructors, `WebKitCSSMatrix` alias,
/// `fromMatrix` validate-and-fixup, `fromFloat32Array`/`fromFloat64Array`,
/// monotonic `is2D`, and `isIdentity`.
#[test]
fn matrices_construct_and_validate() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const log = [];
             log.push(WebKitCSSMatrix === DOMMatrix, WebKitCSSMatrix.prototype === DOMMatrix.prototype,
                      SVGMatrix !== DOMMatrix);
             const desc = Object.getOwnPropertyDescriptor(self, 'WebKitCSSMatrix');
             log.push(desc.writable, desc.configurable, desc.enumerable);
             const id = new DOMMatrix();
             log.push(id instanceof DOMMatrixReadOnly, id.is2D, id.isIdentity, id.a, id.d, id.m33, id.m44);
             const m6 = new DOMMatrix([2, 0, 0, 2, 10, 10]);
             log.push(m6.is2D, m6.isIdentity, m6.a, m6.e, m6.f);
             const m16 = new DOMMatrix([1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]);
             log.push(m16.is2D, m16.isIdentity);
             // Float32Array / Float64Array constructors and static factories.
             const f32 = DOMMatrixReadOnly.fromFloat32Array(new Float32Array([1, 2, 3, 4, 5, 6]));
             const f64 = DOMMatrix.fromFloat64Array(new Float64Array([1,0,0,0, 0,2,0,0, 0,0,3,0, 4,5,6,1]));
             log.push(f32.constructor.name, f32.is2D, f32.e, f64.constructor.name, f64.is2D, f64.m33, f64.m43);
             // Validate-and-fixup: -0 preservation, is2D normalization, conflict rejection.
             const neg = DOMMatrix.fromMatrix({ c: 0, m21: -0, m13: -0, is2D: true });
             log.push(Object.is(neg.m21, -0), Object.is(neg.m13, 0), neg.is2D);
             const d3 = DOMMatrix.fromMatrix({ m33: -0, is2D: false });
             log.push(Object.is(d3.m33, -0), d3.is2D);
             const nullIs2d = DOMMatrix.fromMatrix({ is2D: null });
             log.push(nullIs2d.is2D);
             for (const bad of [{ a: 1, m11: 2 }, { is2D: true, m33: 0 }, { is2D: true, m14: 1 }]) {
               try { DOMMatrix.fromMatrix(bad); log.push('ok'); }
               catch (e) { log.push(e.constructor.name); }
             }
             for (const badSeq of [[], [1,2,3,4,5], new Float32Array(7)]) {
               try { new DOMMatrix(badSeq); log.push('ok'); }
               catch (e) { log.push(e.constructor.name); }
             }
             // Monotonic is2D on setters.
             const mut = new DOMMatrix();
             mut.m13 = -0;
             const keep1 = mut.is2D;
             mut.m13 = 1;
             const cleared = mut.is2D;
             mut.m13 = 0;
             const staysFalse = mut.is2D;
             log.push(keep1, cleared, staysFalse);
             log.join(' / ')"
        ),
        "true / true / true / true / true / false / true / true / true / 1 / 1 / 1 / 1 / true / false / 2 / 10 / 10 / false / true / DOMMatrixReadOnly / true / 5 / DOMMatrix / false / 3 / 6 / true / true / true / true / false / false / TypeError / TypeError / TypeError / TypeError / TypeError / TypeError / true / false / false"
    );
}

/// 2D and 3D matrix transforms, immutable vs `*Self` methods, inversion
/// (2D fast inverse, 4x4 cofactor inverse, non-invertible all-NaN),
/// `transformPoint`, `toFloat32Array`/`toFloat64Array`, `toJSON`, and
/// ECMAScript-precision `toString`.
#[test]
fn matrices_math_and_serialization() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const log = [];
             // Immutable chaining does not mutate receiver.
             const ro = new DOMMatrixReadOnly([1, 0, 0, 1, 5, 6]);
             const scaled = ro.scale(2).translate(10, 20);
             log.push(ro.a, ro.e, scaled instanceof DOMMatrix, scaled.a, scaled.e, scaled.f, scaled.is2D);
             // Mutable *Self chaining returns `this`.
             const m = new DOMMatrix();
             const ret = m.translateSelf(20, 20).scaleSelf(2).translateSelf(-20, -20);
             log.push(ret === m, m.toString());
             // scale with non-zero originZ clears is2D even when scale is (1,1,1).
             const oz = new DOMMatrix([1, 2, 3, 4, 5, 6]).scale(1, 1, 1, 1, 1, 1);
             log.push(oz.is2D, oz.m11, oz.m42);
             // rotate / rotateFromVector / rotateAxisAngle / skewX / skewY / flipX / flipY.
             const r90 = new DOMMatrix().rotate(90);
             log.push(r90.is2D, r90.a, r90.b, r90.c, r90.d);
             const r3d = new DOMMatrix().rotate(180, 180, 90);
             log.push(r3d.is2D, Math.abs(r3d.m11) < 1e-12, Math.abs(r3d.m12 + 1) < 1e-12);
             const rv = new DOMMatrix().rotateFromVector(0, 1);
             log.push(rv.is2D, rv.a, rv.b);
             const ra2d = new DOMMatrix([1, 1, 1, 1, 1, 1]).rotateAxisAngle(0, 0, 3, 90);
             log.push(ra2d.is2D, ra2d.a, ra2d.c);
             const fx = new DOMMatrix().translate(3, 4).flipX().flipY();
             log.push(fx.a, fx.d, fx.e, fx.f);
             const sk = new DOMMatrix().skewX(45).skewY(45);
             log.push(sk.is2D, Math.abs(sk.m21 - 1) < 1e-12, Math.abs(sk.m12 - 1) < 1e-12);
             // 2D inverse preserves is2D.
             const inv2 = new DOMMatrix().scale(4, -0.5).translate(10, -20).inverse();
             const prod2 = new DOMMatrix().scale(4, -0.5).translate(10, -20).multiply(inv2);
             log.push(inv2.is2D, prod2.is2D, Math.abs(prod2.a - 1) < 1e-12, Math.abs(prod2.e) < 1e-12);
             // 3D inverse via 4x4 cofactor expansion.
             const m3 = new DOMMatrix().rotateAxisAngle(0, 0, 1, -30).scale(10, -0.5, 2.5)
               .rotateAxisAngle(0, 1, 0, 10).translate(10, -20.5, 30.5).rotateAxisAngle(1, 0, 0, 20);
             const prod3 = m3.multiply(m3.inverse());
             const arr3 = prod3.toFloat64Array();
             const maxErr = Math.max(...arr3.map((v, i) => Math.abs(v - (i % 5 === 0 ? 1 : 0))));
             log.push(m3.inverse().is2D, maxErr < 1e-12);
             // Non-invertible becomes all-NaN with is2D = false.
             const sing = new DOMMatrix([1, 1, 1, 1, 1, 1]);
             sing.invertSelf();
             log.push(sing.is2D, sing.isIdentity, Array.from(sing.toFloat32Array()).every(Number.isNaN));
             // Stringifier ECMAScript precision and InvalidStateError on non-finite.
             log.push(new DOMMatrix([1, 0, 0, 1, 0, 1/3]).toString());
             log.push(new DOMMatrix([1, 0, 0, 1, 0, 1/300000000]).toString());
             log.push(new DOMMatrix([1, 0, 0, 1, 0, Number.MAX_VALUE]).toString());
             log.push(new DOMMatrix([1, 0, 0, 1, 0, Number.MIN_VALUE]).toString());
             try { String(sing); log.push('ok'); } catch (e) { log.push(e.name); }
             // toJSON includes all 24 keys.
             const j = new DOMMatrix().toJSON();
             log.push(Object.keys(j).length, j.is2D, j.isIdentity);
             log.join(' / ')"
        ),
        "1 / 5 / true / 2 / 25 / 46 / true / true / matrix(2, 0, 0, 2, -20, -20) / false / 1 / 6 / true / 0 / 1 / -1 / 0 / false / true / true / true / 0 / 1 / true / 1 / -1 / -1 / -1 / 3 / 4 / true / true / true / true / true / true / true / false / true / false / false / true / matrix(1, 0, 0, 1, 0, 0.3333333333333333) / matrix(1, 0, 0, 1, 0, 3.3333333333333334e-9) / matrix(1, 0, 0, 1, 0, 1.7976931348623157e+308) / matrix(1, 0, 0, 1, 0, 5e-324) / InvalidStateError / 24 / true / true"
    );
}

/// Worker exposure rules: all 5 geometry interfaces are exposed in Workers,
/// while `WebKitCSSMatrix`, `DOMMatrix.setMatrixValue`, and
/// `DOMMatrixReadOnly.toString` are Window-only, and string constructor
/// arguments throw `TypeError` in Workers.
#[test]
fn geometry_in_dedicated_worker() {
    assert_eq!(
        eval_in_worker(
            "const log = [];
             log.push('DOMPointReadOnly' in self, 'DOMPoint' in self, 'DOMQuad' in self,
                      'DOMMatrixReadOnly' in self, 'DOMMatrix' in self,
                      'WebKitCSSMatrix' in self);
             log.push('setMatrixValue' in DOMMatrix.prototype,
                      Object.hasOwn(DOMMatrixReadOnly.prototype, 'toString'));
             log.push(String(new DOMMatrix()), String(new DOMMatrixReadOnly()));
             for (const constr of ['DOMMatrix', 'DOMMatrixReadOnly']) {
               for (const arg of ['none', '']) {
                 try { new self[constr](arg); log.push('ok'); }
                 catch (e) { log.push(e.constructor.name); }
               }
             }
             const m = new DOMMatrix([2, 0, 0, 2, 10, 20]);
             const p = m.transformPoint(new DOMPoint(3, 4));
             log.push(p.x, p.y);
             // OffscreenCanvasRenderingContext2D.getTransform() works in Workers too.
             const oc = new OffscreenCanvas(50, 50);
             const ctx = oc.getContext('2d');
             ctx.translate(7, 9);
             ctx.scale(2, 3);
             const tm = ctx.getTransform();
             log.push(tm instanceof DOMMatrix, tm.is2D, tm.a, tm.d, tm.e, tm.f);
             return log.join(' / ');"
        ),
        "true / true / true / true / true / false / false / false / [object DOMMatrix] / [object DOMMatrixReadOnly] / TypeError / TypeError / TypeError / TypeError / 16 / 28 / true / true / 2 / 3 / 7 / 9"
    );
}

/// Phase 2: CSS `<transform-list>` string parsing for `DOMMatrix` /
/// `DOMMatrixReadOnly` constructors and `setMatrixValue()`, including
/// absolute-unit conversion, `calc()`, 3D functions clearing `is2D`,
/// `f64` round-trip precision, and `SyntaxError` rejection of relative units,
/// percentages, CSS-wide keywords, and malformed inputs.
#[test]
fn matrices_css_transform_strings() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const log = [];
             for (const s of ['', 'none', ' none', 'none ', 'NONE', 'none/**/', '/**/none']) {
               const m = new DOMMatrix(s);
               log.push(m.is2D && m.isIdentity);
             }
             // Compound 2D transform list with calc() and rotation cancellation.
             const c = new DOMMatrix('scale(2) translateX(calc(2 * 2.5px)) translateY(5px) rotate(5deg) rotate(-5deg)');
             log.push(c.is2D, Math.abs(c.a - 2) < 1e-12, Math.abs(c.d - 2) < 1e-12,
                      Math.abs(c.e - 10) < 1e-12, Math.abs(c.f - 10) < 1e-12);
             // Absolute units (in, cm, pt, pc).
             const u = new DOMMatrix('translate(1in, 12pt)');
             log.push(u.is2D, u.e, u.f);
             // 3D transform functions clear is2D even when numerically identity.
             const z0 = new DOMMatrix('translateZ(0px)');
             const rz = new DOMMatrix('rotateZ(0deg)');
             const pn = new DOMMatrix('perspective(none)');
             const p100 = new DOMMatrix('perspective(100px)');
             const p0 = new DOMMatrix('perspective(0px)');
             log.push(z0.is2D, rz.is2D, pn.is2D, p100.is2D, p100.m34, p0.m34);
             // f64 precision round-trip via new DOMMatrix(existingMatrix).
             const orig = new DOMMatrix([1, 0, 0, 1, 0, 1/3]);
             const rt = new DOMMatrix(orig);
             log.push(rt.is2D, rt.f === 1/3);
             // setMatrixValue mutates in-place and returns `this`, and can restore is2D.
             const mut = new DOMMatrix('translate3d(1px, 2px, 3px)');
             const was3d = !mut.is2D;
             const ret = mut.setMatrixValue('scale(3, 4)');
             log.push(was3d, ret === mut, mut.is2D, mut.a, mut.d);
             // SyntaxError rejections.
             const bad = [
               ' ', '/**/', '\\0', ';', 'none;', 'inherit', 'initial', 'unset',
               'translateX(5%)', 'translateX(5em)', 'translateX(5rem)', 'translateX(5vw)',
               'translateX(5cqw)', 'scale(sign(1em))', 'scale(sibling-index())',
               'translateX(calc(10px * sign(1em - 10px)))',
               'rotate(calc(5deg * sign(1em - 10px)))',
               'scale(2, 2), translateX(5px)', 'perspective(-10px)', 'translateX (5px)'
             ];
             let syntaxCount = 0;
             for (const s of bad) {
               try { new DOMMatrix(s); }
               catch (e) { if (e.name === 'SyntaxError') syntaxCount++; }
             }
             log.push(syntaxCount === bad.length);
             log.join(' / ')"
        ),
        "true / true / true / true / true / true / true / true / true / true / true / true / true / 96 / 16 / false / false / false / false / -0.01 / -1 / true / true / true / true / true / 3 / 4 / true"
    );
}

/// Phase 2: Structured Clone (`structuredClone`) for all 7 `[Serializable]`
/// geometry types, verifying internal-slot reads (throwing getters ignored),
/// 2D matrix `-0` canonicalization for 3D entries, 3D preservation, and
/// `DataCloneError` on `DOMRectList`.
#[test]
fn geometry_structured_clone() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const log = [];
             // DOMPointReadOnly & DOMPoint
             const pro = new DOMPointReadOnly(1, -0, Infinity, NaN);
             Object.defineProperty(pro, 'x', { get() { throw new Error('getter!'); } });
             const proC = structuredClone(pro);
             log.push(proC !== pro, proC.constructor.name, proC.x, Object.is(proC.y, -0), proC.z, Number.isNaN(proC.w));
             const p = new DOMPoint(5, 6, 7, 8);
             p.custom = 'drop';
             const pC = structuredClone(p);
             log.push(pC.constructor.name, pC.x, pC.w, 'custom' in pC);
             // DOMRectReadOnly & DOMRect
             const rro = new DOMRectReadOnly(1, -0, Infinity, NaN);
             const rroC = structuredClone(rro);
             log.push(rroC.constructor.name, rroC.x, Object.is(rroC.y, -0), rroC.width, Number.isNaN(rroC.height));
             const rC = structuredClone(new DOMRect(10, 20, 30, 40));
             log.push(rC.constructor.name, rC.right, rC.bottom);
             // DOMQuad
             const q = new DOMQuad({ x: 1, y: 2 }, { x: -0, y: 3 }, { x: Infinity }, { x: NaN, w: 9 });
             const qC = structuredClone(q);
             log.push(qC !== q, qC.p1 !== q.p1, qC.p1.x, Object.is(qC.p2.x, -0), qC.p3.x, Number.isNaN(qC.p4.x), qC.p4.w);
             // DOMMatrixReadOnly 2D & DOMMatrix 2D: 3D -0 canonicalized to +0.
             const m2 = new DOMMatrix([1, -0, Infinity, NaN, 5, 6]);
             m2.m13 = -0; m2.m43 = -0;
             Object.defineProperty(m2, 'm11', { get() { throw new Error('getter!'); } });
             const m2C = structuredClone(m2);
             log.push(m2C.constructor.name, m2C.is2D, m2C.m11, Object.is(m2C.m12, -0),
                      m2C.m21, Number.isNaN(m2C.m22), Object.is(m2C.m13, 0), Object.is(m2C.m43, 0));
             // DOMMatrixReadOnly 3D preserves all 16 entries including -0 on 3D slots.
             const m3 = DOMMatrixReadOnly.fromMatrix({ m33: -0, m43: 7, is2D: false });
             const m3C = structuredClone(m3);
             log.push(m3C.constructor.name, m3C.is2D, Object.is(m3C.m33, -0), m3C.m43);
             // DOMRectList throws DataCloneError.
             const list = document.createElement('div').getClientRects();
             try { structuredClone(list); log.push('ok'); }
             catch (e) { log.push(e.name); }
             log.join(' / ')"
        ),
        "true / DOMPointReadOnly / 1 / true / Infinity / true / DOMPoint / 5 / 8 / false / DOMRectReadOnly / 1 / true / Infinity / true / DOMRect / 40 / 60 / true / true / 1 / true / Infinity / true / 9 / DOMMatrix / true / 1 / true / Infinity / true / true / true / DOMMatrixReadOnly / false / true / 7 / DataCloneError"
    );
}

/// Phase 2: `CanvasRenderingContext2D.getTransform()` and
/// `OffscreenCanvasRenderingContext2D.getTransform()`.
#[test]
fn canvas_get_transform() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const log = [];
             const c = document.createElement('canvas');
             const ctx = c.getContext('2d');
             const id = ctx.getTransform();
             log.push(id instanceof DOMMatrix, id.is2D, id.isIdentity, id !== ctx.getTransform());
             ctx.translate(10, 20);
             ctx.scale(2, 3);
             const t1 = ctx.getTransform();
             log.push(t1.a, t1.b, t1.c, t1.d, t1.e, t1.f);
             // Mutating the returned DOMMatrix does not alter context state.
             t1.a = 999;
             log.push(ctx.getTransform().a);
             // save/restore, setTransform(dict) with -0, resetTransform, reset.
             ctx.save();
             ctx.setTransform({ c: 0, m21: -0, e: 5, f: 6 });
             const t2 = ctx.getTransform();
             log.push(Object.is(t2.c, -0), t2.e, t2.f);
             ctx.restore();
             log.push(ctx.getTransform().a, ctx.getTransform().e);
             ctx.resetTransform();
             log.push(ctx.getTransform().isIdentity);
             ctx.translate(4, 5);
             ctx.reset();
             log.push(ctx.getTransform().isIdentity);
             // OffscreenCanvas in Window.
             const oc = new OffscreenCanvas(40, 40);
             const octx = oc.getContext('2d');
             octx.setTransform(1, 2, 3, 4, 5, 6);
             const ot = octx.getTransform();
             log.push(ot instanceof DOMMatrix, ot.a, ot.b, ot.c, ot.d, ot.e, ot.f);
             log.join(' / ')"
        ),
        "true / true / true / true / 2 / 0 / 0 / 3 / 10 / 20 / 2 / true / 5 / 6 / 2 / 10 / true / true / true / 1 / 2 / 3 / 4 / 5 / 6"
    );
}

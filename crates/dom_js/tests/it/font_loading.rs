//! CSS Font Loading Level 3 surface, `#[setlike]` iteration, descriptor
//! validation, `FontFaceSet` state transitions, and `FontFaceSetLoadEvent`.

use std::time::Instant;

use dom::{FontFaceErrorKind, FontFaceLoadStatus, FontFaceSourceKind};
use dom_api::{ClassicScript, EngineSettings, ScriptEngine};

fn new_engine(url: &str) -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    engine
        .create_window(engine.top_frame(), url, Instant::now())
        .expect("a window");
    engine
}

fn eval_script(engine: &mut crate::TestEngine, url: &str, source: &str) {
    engine.run_classic_script(
        engine.top_frame(),
        &ClassicScript {
            source,
            url,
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

fn run(source: &str) -> String {
    let url = "https://example.test/dir/page.html";
    let mut engine = new_engine(url);
    eval_script(&mut engine, url, "var log = [];");
    eval_script(&mut engine, url, source);
    engine.perform_microtask_checkpoint();
    engine.run_due_tasks();
    eval_script(
        &mut engine,
        url,
        "testRunner.reportHarnessResults(log.join(' / '))",
    );
    engine.take_harness_results().expect("reported")
}

fn doc_at(engine: &mut crate::TestEngine, index: usize) -> dom::NodeId {
    engine
        .documents_in_tree_order()
        .get(index)
        .copied()
        .expect("document at index")
}

#[test]
fn document_fonts_is_lazy_and_same_object_and_not_constructible() {
    let url = "https://example.test/";
    let mut engine = new_engine(url);
    let doc = doc_at(&mut engine, 0);
    let before = engine.dom_mut().read(|cx| {
        cx.existing_document_font_face_set(cx.node_by_id(doc).expect("doc"))
            .is_some()
    });
    assert!(!before, "document.fonts should stay unallocated until read");

    eval_script(
        &mut engine,
        url,
        "var res = [];
         res.push(document.fonts === document.fonts);
         res.push(document.fonts instanceof FontFaceSet);
         res.push(document.fonts instanceof EventTarget);
         res.push(document.fonts.size);
         res.push(document.fonts.status);
         try { new FontFaceSet([]); res.push('constructed'); } catch (e) { res.push(e.name); }
         testRunner.reportHarnessResults(res.join(' / '));",
    );
    let after = engine.dom_mut().read(|cx| {
        cx.existing_document_font_face_set(cx.node_by_id(doc).expect("doc"))
            .is_some()
    });
    assert!(after);
    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some("true / true / true / 0 / loaded / TypeError")
    );
}

#[test]
fn font_face_constructor_defaults_and_descriptors_and_omitted_fields() {
    let out = run(r#"
        log.push(FontFace.length);
        const f = new FontFace("MyFont", "url(fonts/a.woff2) format('woff2')");
        log.push(f.family, f.style, f.weight, f.stretch, f.unicodeRange, f.display, f.status);
        log.push(f.loaded === f.loaded);

        const custom = new FontFace('"Lato Width"', "url('/lato.woff2')", {
            style: "oblique 40deg",
            weight: 700,
            stretch: "ultra-expanded",
            unicodeRange: "U+4??",
            display: "fallback",
            ascentOverride: "90%",
        });
        log.push(custom.family, custom.style, custom.weight, custom.stretch, custom.unicodeRange, custom.display);

        // Unimplemented descriptors stay absent for truthful feature detection.
        const omitted = [
            "featureSettings",
            "variationSettings",
            "ascentOverride",
            "descentOverride",
            "lineGapOverride",
            "variant",
        ];
        log.push(omitted.every(k => !(k in FontFace.prototype)));

        // Non-buffer non-string values convert via ToString (here invalid CSS src).
        const numSrc = new FontFace("Num", 123);
        log.push(numSrc.status, numSrc.family);

        // Missing required argument throws TypeError.
        try { new FontFace("OnlyFamily"); log.push("no-throw"); } catch (e) { log.push(e.name); }
    "#);
    assert_eq!(
        out,
        "2 / MyFont / normal / normal / normal / U+0-10FFFF / auto / unloaded / true / \
         Lato Width / oblique 40deg / 700 / ultra-expanded / U+400-4FF / fallback / \
         true / error /  / TypeError"
    );
}

#[test]
fn font_face_resolves_relative_url_against_document_base() {
    let url = "https://example.test/assets/pages/index.html";
    let mut engine = new_engine(url);
    let doc = doc_at(&mut engine, 0);
    eval_script(
        &mut engine,
        url,
        r#"document.fonts.add(new FontFace("Rel", "url(../fonts/rel.woff2)"));"#,
    );
    let resolved = engine.dom_mut().read(|cx| {
        let set = cx.document_font_face_set(cx.node_by_id(doc).expect("doc"));
        let face = cx.font_face_set_item(set, 0).expect("added face");
        assert_eq!(
            cx.font_face_source_kind(face),
            FontFaceSourceKind::CssString
        );
        let rule = cx.font_face_rule(face);
        match &rule.src.as_deref().expect("src")[0] {
            css::FontFaceSource::Url { url, .. } => url.absolute().map(|s| s.as_ref().to_owned()),
            css::FontFaceSource::Local(_) => None,
        }
    });
    assert_eq!(
        resolved.as_deref(),
        Some("https://example.test/assets/fonts/rel.woff2")
    );
}

#[test]
fn font_face_invalid_constructor_sets_empty_descriptors_and_rejects_syntax_error() {
    let out = run(r#"
        const cases = [
            new FontFace("sans-serif", "url(a.woff2)"),
            new FontFace("", "url(a.woff2)"),
            new FontFace("Good", ""),
            new FontFace("Good", "not-a-src"),
            new FontFace("Good", "url(a.woff2)", { weight: "heavy" }),
            new FontFace("Good", "url(a.woff2)", { style: "sideways" }),
            new FontFace("Good", "url(a.woff2)", { stretch: "huge" }),
            new FontFace("Good", "url(a.woff2)", { unicodeRange: "U+ZZZZ" }),
            new FontFace("Good", "url(a.woff2)", { display: "blink" }),
            new FontFace("Good", "url(a.woff2)", { weight: "700 !important" }),
            new FontFace("sans-serif", new Uint8Array([1, 2, 3, 4])),
        ];
        log.push(cases.every(f =>
            f.status === "error"
            && f.family === ""
            && f.style === ""
            && f.weight === ""
            && f.stretch === ""
            && f.unicodeRange === ""
            && f.display === ""
            && f.loaded === f.load()
        ));
        cases[0].loaded.catch(e => log.push(e.constructor.name, e.name));
        // Updating a single descriptor on a failed face writes only that slot.
        cases[1].weight = "600";
        log.push(cases[1].weight, cases[1].family);
    "#);
    assert_eq!(out, "true / 600 /  / DOMException / SyntaxError");
}

#[test]
fn font_face_descriptor_setters_validate_and_serialize() {
    let out = run(r#"
        const f = new FontFace("Init", "url(a.woff2)");
        f.family = '"Updated Family"';
        f.style = "italic";
        f.weight = "300 700";
        f.stretch = "75% 125%";
        f.unicodeRange = "U+00??";
        f.display = "swap";
        log.push(f.family, f.style, f.weight, f.stretch, f.unicodeRange, f.display);

        const bad = [
            () => { f.family = ""; },
            () => { f.family = "   "; },
            () => { f.family = "serif"; },
            () => { f.style = "bogus"; },
            () => { f.weight = "700 !important"; },
            () => { f.stretch = "-10%"; },
            () => { f.unicodeRange = "nope"; },
            () => { f.display = "never"; },
        ];
        log.push(bad.every(fn => {
            try { fn(); return false; } catch (e) { return e.name === "SyntaxError"; }
        }));
        // Failed writes leave prior values untouched.
        log.push(f.family, f.weight, f.display);
    "#);
    assert_eq!(
        out,
        "Updated Family / italic / 300 700 / 75% 125% / U+0-FF / swap / true / Updated Family / 300 700 / swap"
    );
}

#[test]
fn font_face_binary_source_snapshots_view_after_descriptor_getters_and_rejects_disallowed_buffers()
{
    let url = "https://example.test/";
    let mut engine = new_engine(url);
    let doc = doc_at(&mut engine, 0);
    eval_script(
        &mut engine,
        url,
        r#"
        const out = [];
        const raw = new Uint8Array([10, 20, 30, 40, 50, 60]);
        const view = new Uint8Array(raw.buffer, 1, 4);
        const face = new FontFace("Bin", view, {
            get weight() {
                raw[2] = 99;
                return "500";
            }
        });
        // Mutating after construction must not affect the captured snapshot.
        raw[3] = 77;
        out.push(face.status, face.weight);
        // Orphan binary load does not flip document.fonts to loading.
        out.push(document.fonts.status);
        document.fonts.add(face);
        out.push(document.fonts.status);

        // Resizable ArrayBuffer is rejected as non-fixed BufferSource.
        const rab = new ArrayBuffer(8, { maxByteLength: 16 });
        try { new FontFace("Rab", rab); out.push("no-throw"); } catch (e) { out.push(e.name); }
        testRunner.reportHarnessResults(out.join(" / "));
        "#,
    );
    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some("loading / 500 / loaded / loading / TypeError")
    );
    let snapshot = engine.dom_mut().read(|cx| {
        let set = cx.document_font_face_set(cx.node_by_id(doc).expect("doc"));
        let face = cx.font_face_set_item(set, 0).expect("binary face");
        assert_eq!(cx.font_face_source_kind(face), FontFaceSourceKind::Binary);
        let bytes = cx.take_font_face_pending_binary(face);
        assert!(cx.take_font_face_pending_binary(face).is_none());
        bytes
    });
    assert_eq!(snapshot, Some(vec![20, 99, 40, 50]));
}

#[test]
fn font_face_set_setlike_contract_and_iteration() {
    let out = run(r#"
        const proto = FontFaceSet.prototype;
        for (const [name, len] of [["entries", 0], ["keys", 0], ["values", 0], ["forEach", 1], ["has", 1], ["add", 1], ["delete", 1], ["clear", 0]]) {
            const d = Object.getOwnPropertyDescriptor(proto, name);
            if (typeof d.value !== "function" || !d.enumerable || !d.configurable || !d.writable || d.value.length !== len || d.value.name !== name) {
                log.push("bad:" + name + ":" + d.value.name + ":" + d.value.length);
            }
        }
        const iterDesc = Object.getOwnPropertyDescriptor(proto, Symbol.iterator);
        log.push(iterDesc.value === proto.values, iterDesc.enumerable, iterDesc.configurable, iterDesc.writable);
        log.push(proto.keys !== proto.values);
        const sizeDesc = Object.getOwnPropertyDescriptor(proto, "size");
        log.push(typeof sizeDesc.get === "function", sizeDesc.set === undefined, sizeDesc.get.length, sizeDesc.get.name);

        const iter = document.fonts.values();
        const iterProto = Object.getPrototypeOf(iter);
        const baseIterProto = Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()));
        log.push(Object.getPrototypeOf(iterProto) === baseIterProto);
        log.push(iterProto[Symbol.toStringTag]);

        const a = new FontFace("A", "url(a.woff2)");
        const b = new FontFace("B", "url(b.woff2)");
        log.push(document.fonts.add(a) === document.fonts);
        document.fonts.add(b);
        document.fonts.add(a); // duplicate is a no-op keeping order
        log.push(document.fonts.size, document.fonts.has(a), document.fonts.has(b));
        log.push([...document.fonts].map(f => f.family).join(","));
        log.push([...document.fonts.keys()].map(f => f.family).join(","));
        log.push([...document.fonts.values()].map(f => f.family).join(","));
        log.push([...document.fonts.entries()].map(([k, v]) => (k === v ? k.family : "mismatch")).join(","));

        const receiver = { tag: "ctx" };
        const seen = [];
        document.fonts.forEach(function(v, k, s) {
            seen.push(`${this.tag}:${v.family}:${v === k}:${s === document.fonts}`);
        }, receiver);
        log.push(seen.join(";"));

        try { document.fonts.forEach(42); log.push("no-throw"); } catch (e) { log.push(e.name); }
        try { iterProto.next.call({}); log.push("no-throw"); } catch (e) { log.push(e.name); }
    "#);
    assert_eq!(
        out,
        "true / false / true / true / true / true / true / 0 / get size / true / \
         FontFaceSet Iterator / true / 2 / true / true / A,B / A,B / A,B / A,B / \
         ctx:A:true:true;ctx:B:true:true / TypeError / TypeError"
    );
}

#[test]
fn font_face_set_protects_css_connected_entries_and_rejects_cross_document_add() {
    let url = "https://example.test/";
    let mut engine = new_engine(url);
    let doc = doc_at(&mut engine, 0);
    let other_doc = engine
        .dom_mut()
        .mutate(|cx| elise::Persistent::new(cx.gc, cx.create_document(true)));
    let (local_css, foreign_css) = engine.dom_mut().mutate(|cx| {
        let doc_node = cx.node_by_id(doc).expect("doc");
        let mut r1 = css::FontFaceRule::default();
        r1.parse_and_set_descriptor("font-family", "CssLocal", || None);
        r1.parse_and_set_descriptor("src", "url(local.woff2)", || None);
        let f1 =
            cx.create_css_connected_font_face(doc_node, r1, FontFaceLoadStatus::Unloaded, None);
        let set = cx.document_font_face_set(doc_node);
        cx.set_css_connected_font_faces(set, &[f1]);

        let mut r2 = css::FontFaceRule::default();
        r2.parse_and_set_descriptor("font-family", "CssForeign", || None);
        r2.parse_and_set_descriptor("src", "url(foreign.woff2)", || None);
        let f2 = cx.create_css_connected_font_face(
            other_doc.get(cx.gc),
            r2,
            FontFaceLoadStatus::Unloaded,
            None,
        );
        let other_set = cx.document_font_face_set(other_doc.get(cx.gc));
        cx.set_css_connected_font_faces(other_set, &[f2]);
        assert!(matches!(
            cx.font_face_set_add(set, f2),
            dom::FontFaceAddOutcome::CrossDocumentCssConnected
        ));
        (
            elise::Persistent::new(cx.gc, f1),
            elise::Persistent::new(cx.gc, f2),
        )
    });

    eval_script(
        &mut engine,
        url,
        r#"
        const out = [];
        const cssFace = [...document.fonts][0];
        out.push(cssFace.family, cssFace.style, cssFace.weight, cssFace.unicodeRange, cssFace.display);
        const scriptFace = new FontFace("ScriptAdded", "url(s.woff2)");
        document.fonts.add(scriptFace);
        // CSS-connected comes before script-added; re-adding same-doc CSS-connected is a no-op.
        out.push(document.fonts.add(cssFace) === document.fonts);
        out.push([...document.fonts].map(f => f.family).join(","));
        out.push(document.fonts.delete(cssFace));
        out.push(document.fonts.size);
        document.fonts.clear();
        out.push(document.fonts.size, document.fonts.has(cssFace), document.fonts.has(scriptFace));
        testRunner.reportHarnessResults(out.join(" / "));
        "#,
    );
    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some(
            "CssLocal / normal / normal / U+0-10FFFF / auto / true / CssLocal,ScriptAdded / false / 2 / 1 / true / false"
        )
    );

    // Exposing the foreign CSS-connected face via FontFaceSetLoadEvent or a second frame's set
    // lets JS verify `InvalidModificationError` on cross-document `add()`.
    let _ = foreign_css;
    eval_script(
        &mut engine,
        url,
        r#"
        const html = document.createElement("html");
        const frame = document.createElement("iframe");
        html.appendChild(frame);
        document.appendChild(html);
        "#,
    );
    let child_doc = doc_at(&mut engine, 1);
    engine.dom_mut().mutate(|cx| {
        let child_node = cx.node_by_id(child_doc).expect("child doc");
        let mut r = css::FontFaceRule::default();
        r.parse_and_set_descriptor("font-family", "ChildCss", || None);
        r.parse_and_set_descriptor("src", "url(child.woff2)", || None);
        let child_face =
            cx.create_css_connected_font_face(child_node, r, FontFaceLoadStatus::Unloaded, None);
        let child_set = cx.document_font_face_set(child_node);
        cx.set_css_connected_font_faces(child_set, &[child_face]);
    });
    eval_script(
        &mut engine,
        url,
        r#"
        const foreign = [...frames[0].document.fonts][0];
        try {
            document.fonts.add(foreign);
            testRunner.reportHarnessResults("no-throw");
        } catch (e) {
            testRunner.reportHarnessResults(e.name + ":" + document.fonts.delete(foreign));
        }
        "#,
    );
    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some("InvalidModificationError:false")
    );

    // Clearing CSS-connected faces disconnects `local_css` so it can be added as script-owned.
    engine.dom_mut().mutate(|cx| {
        let set = cx.document_font_face_set(cx.node_by_id(doc).expect("doc"));
        let f1 = local_css.get(cx.gc);
        cx.set_css_connected_font_faces(set, &[]);
        assert!(!cx.font_face_is_css_connected(f1));
        assert!(!cx.font_face_set_has(set, f1));
        assert!(matches!(
            cx.font_face_set_add(set, f1),
            dom::FontFaceAddOutcome::Added(_)
        ));
        assert!(cx.font_face_set_delete(set, f1).0);
    });
}

#[test]
fn font_face_set_ready_promise_transitions_and_load_event_and_handlers() {
    let url = "https://example.test/";
    let mut engine = new_engine(url);
    let doc = doc_at(&mut engine, 0);
    eval_script(
        &mut engine,
        url,
        r#"
        var log = [];
        const p1 = document.fonts.ready;
        log.push(p1 === document.fonts.ready);
        p1.then(s => log.push("p1:" + (s === document.fonts)));

        const f = new FontFace("Remote", "url(r.woff2)");
        document.fonts.add(f);
        log.push(document.fonts.status, document.fonts.ready === p1);

        const fl = f.loaded;
        log.push(f.load() === fl, f.status, document.fonts.status);
        const p2 = document.fonts.ready;
        log.push(p2 !== p1, p2 === document.fonts.ready);
        p2.then(s => log.push("p2:" + (s === document.fonts)));

        // Deleting the last loading face schedules the coalesced task; status
        // stays "loading" until that task completes and settles p2.
        log.push(document.fonts.delete(f), document.fonts.status, document.fonts.ready === p2);

        // Deleting an absent face returns false.
        log.push(document.fonts.delete(f));
        globalThis._f = f;
        globalThis._p2 = p2;
        "#,
    );
    engine.run_due_tasks();
    eval_script(
        &mut engine,
        url,
        r#"
        log.push(document.fonts.status);

        // clear() also resolves a pending ready promise on the coalesced task.
        const b = new FontFace("Bin", new Uint8Array([1, 2, 3, 4]));
        document.fonts.add(b);
        const p3 = document.fonts.ready;
        log.push(p3 !== globalThis._p2, document.fonts.status);
        p3.then(s => log.push("p3:" + (s === document.fonts)));
        document.fonts.clear();
        log.push(document.fonts.status);
        globalThis._b = b;
        globalThis._p3 = p3;
        "#,
    );
    engine.run_due_tasks();
    eval_script(
        &mut engine,
        url,
        r#"
        log.push(document.fonts.status);

        // With no layout host attached, valid queries match zero faces.
        log.push(document.fonts.check("16px Remote"));
        document.fonts.load("16px Remote").then(list => log.push("load:" + list.length));

        // FontFaceSetLoadEvent constructor & FrozenArray identity.
        const emptyEv = new FontFaceSetLoadEvent("loading");
        log.push(emptyEv.type, emptyEv.bubbles, emptyEv.cancelable, emptyEv.fontfaces.length, Object.isFrozen(emptyEv.fontfaces));
        const input = [globalThis._f, globalThis._b];
        const ev = new FontFaceSetLoadEvent("loadingdone", { fontfaces: input, bubbles: true });
        log.push(ev.bubbles, ev.fontfaces !== input, ev.fontfaces === ev.fontfaces, ev.fontfaces[0] === globalThis._f, ev.fontfaces[1] === globalThis._b);

        // EventTarget handler attributes round-trip and fire.
        const seen = [];
        document.fonts.onloading = e => seen.push("l:" + e.fontfaces.length);
        document.fonts.onloadingdone = e => seen.push("d:" + e.fontfaces.length);
        document.fonts.onloadingerror = e => seen.push("e:" + e.fontfaces.length);
        document.fonts.dispatchEvent(emptyEv);
        document.fonts.dispatchEvent(ev);
        document.fonts.dispatchEvent(new FontFaceSetLoadEvent("loadingerror", { fontfaces: [globalThis._f] }));
        log.push(seen.join(","));

        // Retain `f` and force GC to verify trace coverage.
        globalThis.kept = { f: globalThis._f, ev, p3: globalThis._p3 };
        gc();
        log.push(globalThis.kept.f.family, globalThis.kept.ev.fontfaces[0] === globalThis._f);
        "#,
    );
    // Also exercise Loaded and NetworkError promise settlement branches.
    engine.dom_mut().mutate(|cx| {
        let doc_node = cx.node_by_id(doc).expect("doc");
        let mut r = css::FontFaceRule::default();
        r.parse_and_set_descriptor("font-family", "NetFail", || None);
        r.parse_and_set_descriptor("src", "url(missing.woff2)", || None);
        let fail = cx.create_css_connected_font_face(
            doc_node,
            r.clone(),
            FontFaceLoadStatus::Error,
            Some(FontFaceErrorKind::NetworkError),
        );
        let ok = cx.create_css_connected_font_face(doc_node, r, FontFaceLoadStatus::Loaded, None);
        let set = cx.document_font_face_set(doc_node);
        cx.set_css_connected_font_faces(set, &[fail, ok]);
    });
    eval_script(
        &mut engine,
        url,
        r#"
        const [fail, ok] = [...document.fonts];
        fail.loaded.catch(e => log.push("fail:" + e.name));
        ok.loaded.then(v => log.push("ok:" + (v === ok)));
        "#,
    );
    engine.perform_microtask_checkpoint();
    eval_script(
        &mut engine,
        url,
        "testRunner.reportHarnessResults(log.join(' / '));",
    );
    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some(
            "true / loaded / true / true / loading / loading / true / true / true / loading / true / \
             false / p1:true / p2:true / loaded / true / loading / loading / p3:true / loaded / \
             true / loading / false / false / 0 / true / \
             true / true / true / true / true / l:0,d:2,e:1 / Remote / true / \
             load:0 / fail:NetworkError / ok:true"
        )
    );
}

#[test]
fn font_face_set_delete_settles_ready_without_rereading_getter() {
    let out = run(r#"
        const b = new FontFace("BinOnly", new Uint8Array([1, 2, 3, 4]));
        document.fonts.add(b);
        const pending = document.fonts.ready;
        pending.then(s => log.push("resolved:" + (s === document.fonts)));
        log.push("deleted:" + document.fonts.delete(b));
    "#);
    assert_eq!(out, "deleted:true / resolved:true");
}

#[test]
fn font_face_set_rejects_css_wide_keywords_and_var_in_load_and_check() {
    let out = run(r#"
        const invalid = ["inherit", "initial", "unset", "revert", "revert-layer", "16px var(--f)", "not-a-font", ""];
        log.push(invalid.every(q => {
            try { document.fonts.check(q); return false; } catch (e) { return e.name === "SyntaxError"; }
        }));
        Promise.all(invalid.map(q =>
            document.fonts.load(q).then(() => "ok", e => e.name)
        )).then(names => log.push(names.every(n => n === "SyntaxError")));
    "#);
    assert_eq!(out, "true / true");
}

#[test]
fn orphan_loading_font_face_survives_gc_until_settled_via_updates() {
    let url = "https://example.test/";
    let mut engine = new_engine(url);
    let doc = doc_at(&mut engine, 0);
    eval_script(
        &mut engine,
        url,
        r#"
        var log = [];
        (() => {
            const orphan = new FontFace("OrphanGc", "url(orphan.ttf)");
            orphan.load().then(face => log.push("settled:" + face.family + ":" + face.status));
        })();
        "#,
    );
    let runtime_id = 4242;
    engine.dom_mut().mutate(|cx| {
        let doc_node = cx.node_by_id(doc).expect("doc");
        let set = cx.document_font_face_set(doc_node);
        // `begin_font_face_load` needs an existing set to attach the root, so
        // allocate one and exercise the explicit active-loading rooting path.
        let mut rule = css::FontFaceRule::default();
        rule.parse_and_set_descriptor("font-family", "RootedOrphan", || None);
        rule.parse_and_set_descriptor("src", "url(rooted.ttf)", || None);
        let face =
            cx.create_css_connected_font_face(doc_node, rule, FontFaceLoadStatus::Loading, None);
        cx.set_font_face_runtime_id(face, runtime_id);
        cx.add_active_loading_font_face(doc_node, face);
        assert!(cx.find_font_face_by_runtime_id(set, runtime_id).is_some());
    });
    eval_script(&mut engine, url, "gc(); gc();");
    let still_rooted = engine.dom_mut().read(|cx| {
        let set = cx
            .existing_document_font_face_set(cx.node_by_id(doc).expect("doc"))
            .expect("set");
        cx.find_font_face_by_runtime_id(set, runtime_id).is_some()
    });
    assert!(still_rooted);
    engine.apply_font_loading_updates(dom_api::FontLoadingUpdates {
        rules_synced: Vec::new(),
        status_changes: vec![dom_api::FontFaceStatusChange {
            document: doc,
            runtime_id,
            status: FontFaceLoadStatus::Loaded,
            rejection: None,
        }],
    });
    let released = engine.dom_mut().read(|cx| {
        let set = cx
            .existing_document_font_face_set(cx.node_by_id(doc).expect("doc"))
            .expect("set");
        cx.find_font_face_by_runtime_id(set, runtime_id).is_none()
    });
    assert!(released, "active-loading GC root must drop once settled");
}

#[test]
fn coalesced_font_loading_batch_guards_mid_cycle_loads_and_nested_wrapper_sync() {
    let url = "https://example.test/";
    let mut engine = new_engine(url);
    let doc = doc_at(&mut engine, 0);
    eval_script(
        &mut engine,
        url,
        r#"
        const root = document.createElement("html");
        const style = document.createElement("style");
        style.textContent = '@media all { @font-face { font-family: Nested; src: url("/n.ttf"); font-style: normal; } }';
        root.appendChild(style);
        document.appendChild(root);
        globalThis._nestedRule = style.sheet.cssRules[0].cssRules[0];
        var log = [];
        document.fonts.onloading = e => log.push("l:" + e.fontfaces.map(f => f.family).join(","));
        document.fonts.onloadingdone = e => log.push("d:" + e.fontfaces.map(f => f.family).join(","));
        "#,
    );
    engine.dom_mut().mutate(|cx| {
        let doc_node = cx.node_by_id(doc).expect("doc");
        let sheets = cx.owner_sheets_in(doc_node);
        let contents = cx.style_sheet_contents(sheets[0]);
        let css::CssRule::Media(media) = &contents.rules()[0] else {
            panic!("expected @media rule");
        };
        let css::CssRule::FontFace(old) = &media.rules[0] else {
            panic!("expected nested @font-face rule");
        };
        let mut updated = (**old).clone();
        updated.parse_and_set_descriptor("font-style", "italic", || None);
        let new = std::sync::Arc::new(updated);
        assert!(cx.replace_document_font_face_rule(doc_node, old, &new));

        // 1. Mid-cycle load started via `note_font_face_started_loading` clears
        //    queued `FLAG_SHOULD_FIRE_DONE` and does not leak into the next cycle.
        let make_face = |family: &str, status: FontFaceLoadStatus| {
            let mut r = css::FontFaceRule::default();
            r.parse_and_set_descriptor("font-family", family, || None);
            r.parse_and_set_descriptor("src", "url(/x.ttf)", || None);
            cx.create_css_connected_font_face(doc_node, r, status, None)
        };
        let set = cx.document_font_face_set(doc_node);
        let f1 = make_face("F1", FontFaceLoadStatus::Loading);
        let f2 = make_face("F2", FontFaceLoadStatus::Loading);
        let f3 = make_face("F3", FontFaceLoadStatus::Loading);
        let _ = cx.note_font_face_started_loading(set, f1);
        let first_batch = cx.take_font_face_set_loading_batch(set).expect("loading");
        assert_eq!(first_batch.len(), 1);
        cx.set_font_face_status(f1, FontFaceLoadStatus::Loaded, None);
        cx.note_font_face_settled(set, f1, true);
        // Starting `f2` before the done step runs clears `FLAG_SHOULD_FIRE_DONE`
        // even without adding `f2` to `set`, and must not push `f2` into `pending_loading`.
        let _ = cx.note_font_face_started_loading(set, f2);
        assert!(cx.take_font_face_set_done_batch(set).is_none());
        cx.set_font_face_status(f2, FontFaceLoadStatus::Loaded, None);
        cx.note_font_face_settled(set, f2, true);
        let done = cx.take_font_face_set_done_batch(set).expect("done");
        assert_eq!(done.loaded.len(), 2);

        // Next cycle's `loading` batch contains only `f3`, not leaked `f2`.
        let _ = cx.note_font_face_started_loading(set, f3);
        let next_batch = cx.take_font_face_set_loading_batch(set).expect("next");
        assert_eq!(next_batch.len(), 1);
        assert_eq!(cx.font_face_descriptor(next_batch[0], "font-family"), "F3");

        // 2. If `set_css_connected_font_faces` inserts a loading face while `done`
        //    is pending, `take_font_face_set_done_batch` still defers completion.
        cx.set_font_face_status(f3, FontFaceLoadStatus::Loaded, None);
        cx.note_font_face_settled(set, f3, true);
        let css_loading = make_face("CssBusy", FontFaceLoadStatus::Loading);
        cx.set_css_connected_font_faces(set, &[css_loading]);
        assert!(cx.take_font_face_set_done_batch(set).is_none());
    });
    eval_script(
        &mut engine,
        url,
        "testRunner.reportHarnessResults(globalThis._nestedRule.style.fontStyle);",
    );
    assert_eq!(engine.take_harness_results().as_deref(), Some("italic"));
}

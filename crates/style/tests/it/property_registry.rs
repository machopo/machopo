//! Integration tests for CSS Properties and Values API Level 1 (`@property`,
//! `CSS.registerProperty()`, Shadow DOM merging, `@layer` precedence, viewport
//! unit dynamic invalidation, URL resolution, `getComputedStyle` enumeration,
//! and 4-thread `StylePool` parallel parity).

use std::sync::Arc;

use computed_style::{LengthPercentage, Size};
use css::{PropertyRegistration, UrlContext};
use dom::{NodeKind, NodeRef, names};
use gfx::{SizeF, SystemColors};
use style::StylePool;
use style_resolver::{computed_value_with_registry, custom_property_names_with_registry};

use crate::{Page, attach_shadow};

fn px(v: f32) -> Size {
    Size::Px(v)
}

#[test]
fn env_in_a_registered_property_is_substituted_and_computed() {
    let mut page = Page::new(
        "<style>
           @property --x { syntax: '<length>'; inherits: false; initial-value: 20px; }
           @property --bad { syntax: '<length>'; inherits: false; initial-value: env(a, 1px); }
           div { font-size: 10px; width: var(--x) }
           #a { --x: env(safe-area-inset-top, 9px) }
           #b { --x: env(unknown, 3em) }
           #c { --x: env(unknown) }
         </style>
         <div id=a></div><div id=b></div><div id=c></div>",
    );
    assert_eq!(page.style("a").box_data.width, px(0.0));
    assert_eq!(page.style("b").box_data.width, px(30.0));
    // Invalid at computed-value time: its initial value.
    assert_eq!(page.style("c").box_data.width, px(20.0));
    assert!(page.engine.property_registry().get("--bad").is_none());
}

#[test]
fn at_property_layers_js_override_and_dynamic_removal() {
    let mut page = Page::new(
        "<style id=s1>
           @layer a, b;
           @layer b {
             @property --x { syntax: '<length>'; inherits: false; initial-value: 20px; }
           }
           @layer a {
             @property --x { syntax: '<length>'; inherits: false; initial-value: 10px; }
           }
           #p { --x: 50px; }
           #c { width: var(--x); }
         </style>
         <div id=p><div id=c></div></div>",
    );
    // `@layer b` beats `@layer a`; `inherits: false` keeps `#c` at initial `20px`.
    assert_eq!(page.style("c").box_data.width, px(20.0));
    assert_eq!(
        computed_value_with_registry(
            &page.style("c"),
            "--x",
            page.engine.property_registry(),
            SizeF::default(),
            &SystemColors::DEFAULT,
        )
        .as_deref(),
        Some("20px")
    );
    let names =
        custom_property_names_with_registry(&page.style("c"), page.engine.property_registry());
    assert!(names.iter().any(|n| n == "--x"));

    // Removing `<style id=s1>` unregisters `--x` and restyles `#c` immediately.
    page.with("s1", |cx, s1| cx.remove(s1));
    page.recalc();
    assert!(page.engine.property_registry().is_empty());
    assert_eq!(page.style("c").box_data.width, Size::Auto);

    // Re-adding a `<style>` with `@property` and overriding via JS `register_custom_property`:
    let reg_js = Arc::new(
        PropertyRegistration::new("--x", "<length>", true, Some("77px"), None)
            .expect("valid registration"),
    );
    let doc_root = page.document.clone();
    page.dom.mutate(|cx| {
        let doc = doc_root.get(cx.gc);
        assert!(cx.register_custom_property(doc, reg_js));
    });
    page.recalc();
    assert_eq!(page.engine.property_registry().len(), 1);
    assert_eq!(
        computed_value_with_registry(
            &page.style("c"),
            "--x",
            page.engine.property_registry(),
            SizeF::default(),
            &SystemColors::DEFAULT,
        )
        .as_deref(),
        Some("77px")
    );
}

#[test]
fn shadow_dom_at_property_registers_globally_and_clears_on_host_removal() {
    let mut page = Page::with_shadows(
        "<style>
           #outside { --shadow-len: calc(2px + 3px); width: var(--shadow-len); }
         </style>
         <div id=host></div>
         <div id=outside></div>",
        &[(
            "host",
            "<style>
               @property --shadow-len {
                 syntax: '<length>';
                 inherits: false;
                 initial-value: 0px;
               }
               #inside { --shadow-len: calc(4px + 6px); width: var(--shadow-len); }
             </style>
             <div id=inside></div>",
        )],
    );

    assert_eq!(
        computed_value_with_registry(
            &page.style("outside"),
            "--shadow-len",
            page.engine.property_registry(),
            SizeF::default(),
            &SystemColors::DEFAULT,
        )
        .as_deref(),
        Some("5px")
    );
    assert_eq!(page.style("outside").box_data.width, px(5.0));
    assert_eq!(page.style("inside").box_data.width, px(10.0));

    // Removing the shadow host drops the shadow `@property` and restores `#outside`
    // to raw unregistered token text `calc(2px + 3px)`.
    page.with("host", |cx, host| cx.remove(host));
    page.recalc();
    assert!(page.engine.property_registry().is_empty());
    assert_eq!(
        computed_value_with_registry(
            &page.style("outside"),
            "--shadow-len",
            page.engine.property_registry(),
            SizeF::default(),
            &SystemColors::DEFAULT,
        )
        .as_deref(),
        Some("calc(2px + 3px)")
    );
}

#[test]
fn viewport_units_and_cross_sheet_url_resolution() {
    let mut page = Page::parsed(
        "<style>
           @property --vw { syntax: '<length>'; inherits: false; initial-value: 10vw; }
           @property --vi { syntax: '<length>'; inherits: false; initial-value: 10vi; }
           @property --vb { syntax: '<length>'; inherits: false; initial-value: 10vb; }
           @property --img { syntax: '<url>'; inherits: false; initial-value: url(init.png); }
           #a { width: var(--vw); height: var(--vb); }
           #b { --unreg: url(rel.png); }
         </style>
         <div id=a></div><div id=b></div>",
    );
    page.set_viewport(SizeF::new(400.0, 200.0), 1.0);
    page.set_url_context(Some(UrlContext::new(
        url::Url::parse("https://example.test/doc/page.html").expect("valid url"),
        "https://example.test/doc/page.html",
    )));
    page.recalc();

    assert_eq!(page.style("a").box_data.width, px(40.0));
    assert_eq!(page.style("a").box_data.height, px(20.0));
    assert_eq!(
        computed_value_with_registry(
            &page.style("a"),
            "--vi",
            page.engine.property_registry(),
            SizeF::new(400.0, 200.0),
            &SystemColors::DEFAULT,
        )
        .as_deref(),
        Some("40px")
    );

    // Viewport resize invalidates elements referencing viewport-unit registered properties.
    page.set_viewport(SizeF::new(800.0, 500.0), 1.0);
    page.recalc();
    assert_eq!(page.style("a").box_data.width, px(80.0));
    assert_eq!(page.style("a").box_data.height, px(50.0));

    // External sheet `--img: var(--unreg)` must resolve `rel.png` against the external
    // sheet's URL (`sub/ext.css`), NOT the document's URL (`doc/page.html`).
    let ext_ctx = UrlContext::of_sheet(
        url::Url::parse("https://example.test/sub/ext.css").expect("valid url"),
    );
    let ext_contents = Arc::new(css::StyleSheetContents::parse(
        "#b { --img: var(--unreg); }",
        Some(ext_ctx),
    ));
    let doc_root = page.document.clone();
    page.dom.mutate(|cx| {
        let doc = doc_root.get(cx.gc);
        let sheet = cx.create_style_sheet(doc, ext_contents, "", false);
        let at = cx.adopted_style_sheets(doc).len();
        cx.set_adopted_style_sheet(doc, at, sheet);
    });
    page.recalc();
    assert_eq!(
        computed_value_with_registry(
            &page.style("b"),
            "--img",
            page.engine.property_registry(),
            SizeF::new(800.0, 500.0),
            &SystemColors::DEFAULT,
        )
        .as_deref(),
        Some("url(\"https://example.test/sub/rel.png\")")
    );
}

#[test]
fn parallel_style_pool_matches_single_threaded_with_at_property() {
    let mut html = String::from(
        "<style>
           @property --gap { syntax: '<length>'; inherits: true; initial-value: 8px; }
           @property --local { syntax: '<length>'; inherits: false; initial-value: 4px; }
           @property --accent { syntax: '<color>'; inherits: false; initial-value: currentcolor; }
           #root { --gap: 2em; --local: 20px; font-size: 10px; color: rgb(10, 20, 30); }
           .item { margin-left: var(--gap); padding-left: var(--local); border-top-color: var(--accent); }
           .override { --local: calc(1em + 6px); }
           .plain { display: block; padding-top: 2px; }
         </style>
         <div id=root>",
    );
    for i in 0..80 {
        let cls = match i % 3 {
            0 => "item",
            1 => "item override",
            _ => "plain",
        };
        html.push_str(&format!(
            "<div id=n{i} class=\"{cls}\"><span>x</span></div>"
        ));
    }
    html.push_str("</div>");

    fn collect_all<'gc>(
        cx: &dom::Cx<'_, 'gc>,
        token: &dom::LocalToken,
        node: NodeRef<'gc>,
        out: &mut Vec<(String, Option<Arc<computed_style::ComputedStyle>>)>,
    ) {
        if cx.kind(node) == NodeKind::Element {
            let id = cx
                .attribute_value_by_id(node, names::ID)
                .map(|v| v.borrow().to_string())
                .unwrap_or_default();
            out.push((id, cx.computed_style(node, token).cloned()));
        }
        let mut child = cx.first_child(node);
        while let Some(c) = child {
            collect_all(cx, token, c, out);
            child = cx.next_sibling(c);
        }
    }

    let mut s_all = Vec::new();
    {
        let mut serial = Page::parsed(&html);
        serial.set_viewport(SizeF::new(800.0, 600.0), 1.0);
        serial.recalc();
        let s_doc = serial.document.clone();
        let s_tok = &serial.token;
        serial
            .dom
            .read(|cx| collect_all(cx, s_tok, s_doc.get(cx.gc), &mut s_all));
    }

    let mut parallel = Page::parsed(&html);
    parallel.set_viewport(SizeF::new(800.0, 600.0), 1.0);
    parallel.engine.set_pool(Some(Arc::new(StylePool::new(4))));
    parallel.engine.set_parallel_threshold_for_testing(4);
    parallel.recalc();
    assert!(parallel.engine.parallel_elements_for_testing() > 0);

    let mut p_all = Vec::new();
    let p_doc = parallel.document.clone();
    let p_tok = &parallel.token;
    parallel
        .dom
        .read(|cx| collect_all(cx, p_tok, p_doc.get(cx.gc), &mut p_all));

    assert_eq!(s_all.len(), p_all.len());
    for ((sid, ss), (pid, ps)) in s_all.iter().zip(p_all.iter()) {
        assert_eq!(sid, pid);
        assert_eq!(ss, ps, "parallel diverged from serial on element #{sid}");
    }
    // Sanity-check computed values on the parallel result as well.
    assert_eq!(
        parallel.style("n0").surround.margin.left,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(20.0))
    );
    assert_eq!(
        parallel.style("n0").surround.padding.left,
        LengthPercentage::Px(4.0)
    );
    assert_eq!(
        parallel.style("n1").surround.padding.left,
        LengthPercentage::Px(16.0)
    );

    // Attach a shadow root dynamically after parallel recalc to ensure registry refresh works.
    parallel.with("root", |cx, root| {
        attach_shadow(
            cx,
            root,
            "<style>@property --local { syntax: '<length>'; inherits: false; initial-value: 99px; }</style><slot></slot>",
        );
    });
    parallel.recalc();
    assert_eq!(
        parallel.style("n0").surround.padding.left,
        LengthPercentage::Px(99.0)
    );
}

#[test]
fn at_property_keyframes_transitions_var_propagation_and_redeclaration() {
    let mut page = Page::new(
        "<style id=s>
           @property --len { syntax: '<length>'; inherits: true; initial-value: 100px; }
           @property --local { syntax: '<length>'; inherits: false; initial-value: 10px; }
           @property --angle { syntax: '<angle>'; inherits: false; initial-value: 0deg; }
           @keyframes grow {
             from { --len: 100px; --local: 20px; --angle: 0deg; }
             to   { --len: 200px; --local: 60px; --angle: 180deg; }
           }
           @keyframes grow-neutral {
             to { --local: 60px; }
           }
           #parent {
             animation: grow 1000ms linear;
             width: var(--len);
             height: var(--local);
             background: linear-gradient(var(--angle), black, white);
           }
           #child {
             width: var(--len);
             height: var(--local);
           }
           #imp {
             --len: 77px !important;
             animation: grow 1000ms -500ms linear paused;
             width: var(--len);
           }
           #neutral {
             animation: grow-neutral 1000ms -500ms linear paused;
           }
           #trans {
             --len: 10px !important;
             transition: --len 1000ms linear;
             width: var(--len);
           }
           #trans.end {
             --len: 90px !important;
           }
         </style>
         <style id=s2> </style>
         <div id=parent><div id=child></div></div>
         <div id=imp></div>
         <div id=neutral></div>
         <div id=trans></div>",
    );

    let tick = |page: &mut Page, now: f64| {
        let doc = page.document.clone();
        page.dom.mutate(|cx| {
            cx.start_pending_animations(doc.get(cx.gc));
            cx.tick_animations(doc.get(cx.gc), now);
        });
        page.recalc();
    };
    let css_val = |page: &mut Page, id: &str, prop: &str| {
        let style = page.style(id);
        computed_value_with_registry(
            &style,
            prop,
            page.engine.property_registry(),
            SizeF::new(800.0, 600.0),
            &SystemColors::DEFAULT,
        )
        .unwrap_or_default()
    };

    // Start pending animation at t = 0 and advance to t = 500ms (50%).
    tick(&mut page, 0.0);
    tick(&mut page, 500.0);

    // Parent gets interpolated values AND `var()`-dependent standard properties
    // (`width`, `height`, `background-image` gradient angle).
    assert_eq!(css_val(&mut page, "parent", "--len"), "150px");
    assert_eq!(css_val(&mut page, "parent", "--local"), "40px");
    assert_eq!(css_val(&mut page, "parent", "--angle"), "90deg");
    assert_eq!(page.style("parent").box_data.width, px(150.0));
    assert_eq!(page.style("parent").box_data.height, px(40.0));
    assert_eq!(
        css_val(&mut page, "parent", "background-image"),
        "linear-gradient(90deg, rgb(0, 0, 0), rgb(255, 255, 255))"
    );

    // Child inherits `--len` (`inherits: true`) every frame, while `--local`
    // (`inherits: false`) stays at its initial `10px`.
    assert_eq!(page.style("child").box_data.width, px(150.0));
    assert_eq!(page.style("child").box_data.height, px(10.0));

    // Author `!important` beats CSS animation (`LEVEL_ANIMATION < LEVEL_AUTHOR_IMPORTANT`).
    assert_eq!(css_val(&mut page, "imp", "--len"), "77px");
    assert_eq!(page.style("imp").box_data.width, px(77.0));

    // Advance to t = 750ms (75%): both parent and inherited child update.
    tick(&mut page, 750.0);
    assert_eq!(page.style("parent").box_data.width, px(175.0));
    assert_eq!(page.style("child").box_data.width, px(175.0));
    assert_eq!(
        css_val(&mut page, "parent", "background-image"),
        "linear-gradient(135deg, rgb(0, 0, 0), rgb(255, 255, 255))"
    );

    // Redeclaring `@property --local` in a separate `<style>` sheet keeps
    // `#neutral`'s `@keyframes` `Arc` and base `ComputedStyle` identical, so
    // only `KeyframeSource::property_registry_generation` invalidates the
    // cached implicit-0% keyframe (`10px -> 60px` at 50% = `35px` becomes
    // `30px -> 60px` at 50% = `45px`).
    assert_eq!(css_val(&mut page, "neutral", "--local"), "35px");
    page.with("s2", |cx, style_el| {
        if let Some(text) = cx.first_child(style_el) {
            cx.set_data(
                text,
                "@property --local { syntax: '<length>'; inherits: false; initial-value: 30px; }",
            );
        }
    });
    page.recalc();
    assert_eq!(css_val(&mut page, "neutral", "--local"), "45px");
    assert_eq!(page.style("child").box_data.height, px(30.0));

    // CSS transition (`LEVEL_TRANSITION`) beats author `!important` (`LEVEL_AUTHOR_IMPORTANT`)
    // so `width: var(--len)` follows the interpolated custom property (`10px -> 90px` at 50% = `50px`).
    assert_eq!(page.style("trans").box_data.width, px(10.0));
    page.with("trans", |cx, el| cx.set_attribute(el, "class", "end"));
    tick(&mut page, 1000.0);
    tick(&mut page, 1500.0);
    assert_eq!(css_val(&mut page, "trans", "--len"), "50px");
    assert_eq!(page.style("trans").box_data.width, px(50.0));
}

#[test]
fn cross_animation_keyframe_var_convergence() {
    use animation::{KeyframeLike, OneOrList, ScriptKeyframes, Timing, process_keyframes};
    use computed_style::{EasingFunction, FillMode, PlaybackDirection};

    let mut page = Page::new(
        "<style>
           @property --test { syntax: '<number>'; inherits: false; initial-value: 0; }
           @property --self-test { syntax: '<number>'; inherits: false; initial-value: 0; }
           @property --static { syntax: '<number>'; inherits: false; initial-value: 0; }
           @property --animated { syntax: '<number>'; inherits: false; initial-value: 0; }
           #target { --static: 100; }
         </style>
         <div id=target></div>",
    );

    let make_anim = |id: u64, prop: &str, values: &[&str], hold_time: f64| {
        let mut kf = KeyframeLike::default();
        kf.properties.push((
            prop.to_owned(),
            OneOrList::List(values.iter().map(|s| (*s).to_owned()).collect()),
        ));
        let declared = process_keyframes(ScriptKeyframes::PropertyIndexed(kf)).expect("keyframes");
        let effect = Arc::new(animation::KeyframeEffect::declared_only(Arc::new(
            animation::DeclaredKeyframes {
                keyframes: declared,
            },
        )));
        let timing = Timing {
            delay: 0.0,
            end_delay: 0.0,
            fill: FillMode::Both,
            iteration_start: 0.0,
            iterations: 1.0,
            duration: 100.0,
            direction: PlaybackDirection::Normal,
            easing: EasingFunction::Linear,
        };
        let mut events = Vec::new();
        let mut anim =
            animation::Animation::idle(id, Some(id), effect, timing, animation::Owner::Script);
        anim.global_order = id;
        anim.control(0.0, &mut events, |pb, at, end, notices| {
            pb.set_current_time(hold_time, at, end, notices);
            Ok(())
        })
        .expect("seek");
        anim
    };

    let a_test = make_anim(1, "--test", &["var(--static)", "var(--animated)"], 25.0);
    let a_ref = make_anim(2, "--animated", &["200", "300"], 25.0);
    let doc_root = page.document.clone();
    let target_style = page.style("target");
    page.with("target", |cx, el| {
        let doc = doc_root.get(cx.gc);
        cx.put_animation(doc, Some((el, None)), a_test, || target_style.clone());
        cx.put_animation(doc, Some((el, None)), a_ref, || target_style.clone());
    });
    page.recalc();

    let read_test = |page: &mut Page| {
        let style = page.style("target");
        computed_value_with_registry(
            &style,
            "--test",
            page.engine.property_registry(),
            SizeF::new(800.0, 600.0),
            &SystemColors::DEFAULT,
        )
        .unwrap_or_default()
    };
    // lerp(100, lerp(200, 300, 0.25), 0.25) = 131.25
    assert_eq!(read_test(&mut page), "131.25");

    // Seek referenced animation to 75% (`--animated = 275`) -> lerp(100, 275, 0.25) = 143.75.
    page.with("target", |cx, el| {
        let doc = doc_root.get(cx.gc);
        let mut events = Vec::new();
        cx.with_animation(doc, 2, Some(el), |anim, _| {
            anim.control(0.0, &mut events, |pb, at, end, notices| {
                pb.set_current_time(75.0, at, end, notices);
                Ok(())
            })
            .expect("seek");
        });
        cx.animations_changed(el);
    });
    page.recalc();
    assert_eq!(read_test(&mut page), "143.75");

    // An animation's own keyframe declaration (`--animated: 500`, `LEVEL_ANIMATION`)
    // stays ahead of another animation's cross-animation override (`--animated: 275`,
    // `LEVEL_ANIMATION`) when cascading that keyframe.
    let mut self_kf = KeyframeLike::default();
    self_kf.properties.push((
        "--animated".to_owned(),
        OneOrList::List(vec!["500".into(), "500".into()]),
    ));
    self_kf.properties.push((
        "--self-test".to_owned(),
        OneOrList::List(vec!["var(--animated)".into(), "var(--animated)".into()]),
    ));
    let self_declared =
        process_keyframes(ScriptKeyframes::PropertyIndexed(self_kf)).expect("self keyframes");
    let self_effect = Arc::new(animation::KeyframeEffect::declared_only(Arc::new(
        animation::DeclaredKeyframes {
            keyframes: self_declared,
        },
    )));
    let self_timing = Timing {
        delay: 0.0,
        end_delay: 0.0,
        fill: FillMode::Both,
        iteration_start: 0.0,
        iterations: 1.0,
        duration: 100.0,
        direction: PlaybackDirection::Normal,
        easing: EasingFunction::Linear,
    };
    let mut self_events = Vec::new();
    let mut a_self = animation::Animation::idle(
        3,
        Some(3),
        self_effect,
        self_timing,
        animation::Owner::Script,
    );
    a_self.global_order = 3;
    a_self
        .control(0.0, &mut self_events, |pb, at, end, notices| {
            pb.set_current_time(50.0, at, end, notices);
            Ok(())
        })
        .expect("seek");
    let target_style = page.style("target");
    page.with("target", |cx, el| {
        let doc = doc_root.get(cx.gc);
        cx.put_animation(doc, Some((el, None)), a_self, || target_style.clone());
    });
    page.recalc();
    let self_val = {
        let style = page.style("target");
        computed_value_with_registry(
            &style,
            "--self-test",
            page.engine.property_registry(),
            SizeF::new(800.0, 600.0),
            &SystemColors::DEFAULT,
        )
        .unwrap_or_default()
    };
    assert_eq!(self_val, "500");
}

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
    Size::LengthPercentage(LengthPercentage::Px(v))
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

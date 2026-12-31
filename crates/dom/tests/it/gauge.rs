//! The numbers of a `<meter>` and a `<progress>`, clamped as HTML has them;
//! which region a meter's value is in; their UA shadow trees, whose value is
//! as long as its part of the bar and follows the attributes.

use dom::{Cx, Dom, GaugeRegion, NodeRef, QualName};

/// An element of the name in a document's body, with the attributes.
fn gauge<'gc>(
    cx: &Cx<'_, 'gc>,
    name: &'static str,
    attributes: &[(&'static str, &str)],
) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    let html = cx.create_element(document, QualName::html("html"));
    cx.append_child(document, html).unwrap();
    let body = cx.create_element(document, QualName::html("body"));
    cx.append_child(html, body).unwrap();
    let element = cx.create_element(document, QualName::html(name));
    for (name, value) in attributes {
        cx.set_attribute(element, name, value);
    }
    cx.append_child(body, element).unwrap();
    element
}

#[test]
fn a_meters_numbers_are_clamped() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let numbers = |attributes: &[(&'static str, &str)]| {
            let meter = cx.meter(gauge(cx, "meter", attributes));
            [
                meter.min,
                meter.max,
                meter.value,
                meter.low,
                meter.high,
                meter.optimum,
            ]
        };
        // None of them: 0 to 1, the optimum in the middle.
        assert_eq!(numbers(&[]), [0.0, 1.0, 0.0, 0.0, 1.0, 0.5]);
        assert_eq!(
            numbers(&[("min", "2"), ("max", "10"), ("value", "4")]),
            [2.0, 10.0, 4.0, 2.0, 10.0, 6.0]
        );
        // Each in the range, `high` not below `low`, the maximum not below
        // the minimum.
        assert_eq!(
            numbers(&[
                ("max", "10"),
                ("value", "11"),
                ("low", "-1"),
                ("high", "12"),
                ("optimum", "20"),
            ]),
            [0.0, 10.0, 10.0, 0.0, 10.0, 10.0]
        );
        assert_eq!(
            numbers(&[("max", "10"), ("value", "-3"), ("low", "6"), ("high", "4")]),
            [0.0, 10.0, 0.0, 6.0, 6.0, 5.0]
        );
        assert_eq!(
            numbers(&[("min", "5"), ("max", "3"), ("value", "9")]),
            [5.0, 5.0, 5.0, 5.0, 5.0, 5.0]
        );
        assert_eq!(
            numbers(&[("value", "x"), ("max", "y")])[..3],
            [0.0, 1.0, 0.0]
        );
    });
}

#[test]
fn a_meters_value_is_in_a_region() {
    use GaugeRegion::*;
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let region = |value: &str, optimum: &str| {
            cx.meter(gauge(
                cx,
                "meter",
                &[
                    ("max", "10"),
                    ("low", "3"),
                    ("high", "7"),
                    ("value", value),
                    ("optimum", optimum),
                ],
            ))
            .region()
        };
        // The boundaries belong to the better one.
        for (optimum, regions) in [
            (
                "1",
                [Optimum, Optimum, Suboptimum, Suboptimum, EvenLessGood],
            ),
            ("5", [Suboptimum, Optimum, Optimum, Optimum, Suboptimum]),
            ("3", [Suboptimum, Optimum, Optimum, Optimum, Suboptimum]),
            ("7", [Suboptimum, Optimum, Optimum, Optimum, Suboptimum]),
            (
                "9",
                [EvenLessGood, Suboptimum, Suboptimum, Optimum, Optimum],
            ),
        ] {
            let got = ["2", "3", "5", "7", "8"].map(|value| region(value, optimum));
            assert_eq!(got, regions, "optimum {optimum}");
        }
    });
}

/// The value in `element`'s UA shadow tree: its pseudo-element, and its
/// inline style.
fn value<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> (String, String) {
    let mut at = cx.user_agent_shadow_root(element).expect("its tree");
    for _ in 0..3 {
        at = cx.first_child(at).expect("a part");
        assert!(cx.next_sibling(at).is_none(), "the only one");
    }
    let pseudo = cx.shadow_pseudo_id(at).expect("a pseudo-element");
    let style = cx.get_attribute(at, "style").expect("its style");
    (pseudo.to_str().into_owned(), style.to_str().into_owned())
}

#[test]
fn a_meters_tree_follows_its_attributes() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let meter = gauge(cx, "meter", &[]);
        cx.create_scheduled_shadow_trees();
        let check = |id: &str, percentage: &str| {
            let style = format!("inline-size: {percentage}%; block-size: 100%");
            assert_eq!(
                value(cx, meter),
                (format!("-webkit-meter-{id}-value"), style)
            );
        };
        check("optimum", "0");
        for (name, number, id, percentage) in [
            ("value", "0.25", "optimum", "25"),
            ("max", "0.5", "optimum", "50"),
            ("min", "0.125", "optimum", "33.33333333333333"),
            ("low", "0.3", "suboptimum", "33.33333333333333"),
            ("high", "0.305", "even-less-good", "33.33333333333333"),
            ("optimum", "0.302", "suboptimum", "33.33333333333333"),
            ("value", "9", "suboptimum", "100"),
        ] {
            cx.set_attribute(meter, name, number);
            check(id, percentage);
        }
        cx.remove_attribute(meter, "value");
        check("suboptimum", "0");
        cx.remove_attribute(meter, "optimum");
        check("even-less-good", "0");
        // A range wider than a double can be.
        for (name, number) in [("min", "-1e308"), ("max", "1e308"), ("value", "0")] {
            cx.set_attribute(meter, name, number);
        }
        assert_eq!(value(cx, meter).1, "inline-size: 50%; block-size: 100%");
        // No range at all.
        cx.set_attribute(meter, "max", "-1e308");
        assert_eq!(value(cx, meter).1, "inline-size: 0%; block-size: 100%");
    });
}

#[test]
fn a_progress_bars_tree_follows_its_attributes() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let progress = gauge(cx, "progress", &[]);
        cx.create_scheduled_shadow_trees();
        let check = |position: Option<f64>, percentage: &str| {
            assert_eq!(cx.progress_position(progress), position);
            let style = format!("inline-size: {percentage}%; block-size: 100%");
            assert_eq!(
                value(cx, progress),
                ("-webkit-progress-value".to_owned(), style)
            );
        };
        // Indeterminate: none of the bar.
        check(None, "0");
        cx.set_attribute(progress, "value", "0.5");
        check(Some(0.5), "50");
        cx.set_attribute(progress, "max", "2");
        check(Some(0.25), "25");
        // Not a positive maximum: 1.
        cx.set_attribute(progress, "max", "-2");
        check(Some(0.5), "50");
        cx.set_attribute(progress, "value", "3");
        check(Some(1.0), "100");
        // Neither is a number, but there is one.
        for number in ["-1", "x"] {
            cx.set_attribute(progress, "value", number);
            check(Some(0.0), "0");
        }
        cx.remove_attribute(progress, "value");
        check(None, "0");
        // Not an SVG element of the name.
        let other = cx.create_element(
            cx.document_of(progress),
            QualName {
                namespace: Some("http://www.w3.org/2000/svg"),
                ..QualName::html("progress")
            },
        );
        assert!(!cx.is_progress(other));
    });
}

//! `OffscreenCanvas` through the typed dispatch table (`visit_typed`),
//! including detached-canvas error ordering that cannot yet be triggered from
//! JavaScript directly without transfer.

use std::rc::Rc;

use dom::{ObjectRef, ObjectRoot};
use dom_api::{ApiError, ExceptionName, MemberKind};
use elise::Persistent;

use crate::{Arg, Ret, TestDom, This, call_on};

fn page() -> TestDom {
    let dom = TestDom::new();
    let window = dom.read(|cx| {
        let document = cx.create_document(true);
        Persistent::new(cx.gc, cx.create_window(document))
    });
    *dom.1.current_window.borrow_mut() = Some(window);
    dom
}

fn new_offscreen(dom: &mut TestDom, width: f64, height: f64) -> Rc<ObjectRoot> {
    match call_on(
        dom,
        This::None,
        "OffscreenCanvas",
        "constructor",
        MemberKind::Constructor,
        &[Arg::Number(width), Arg::Number(height)],
    )
    .0
    .expect("construct OffscreenCanvas")
    {
        Ret::Object(object) => Rc::new(object),
        other => panic!("expected Object, got {other:?}"),
    }
}

fn method(
    dom: &mut TestDom,
    this: &Rc<ObjectRoot>,
    interface: &str,
    name: &str,
    args: &[Arg],
) -> Result<Ret, ApiError> {
    call_on(
        dom,
        This::Object(this.clone()),
        interface,
        name,
        MemberKind::Method,
        args,
    )
    .0
}

fn assert_dom_error(result: Result<Ret, ApiError>, expected: ExceptionName) -> String {
    match result {
        Err(ApiError::Dom(exception)) => {
            assert_eq!(exception.name, expected, "unexpected error: {exception:?}");
            exception.message.to_string()
        }
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

fn assert_type_error(result: Result<Ret, ApiError>) {
    match result {
        Err(ApiError::Type(_)) => {}
        other => panic!("expected TypeError, got {other:?}"),
    }
}

#[test]
fn detached_offscreen_canvas_error_ordering_and_sources() {
    let mut dom = page();
    let live = new_offscreen(&mut dom, 8.0, 6.0);
    // Primitive options are ignored without throwing; unsupported enum ids return null.
    assert!(matches!(
        method(
            &mut dom,
            &live,
            "OffscreenCanvas",
            "getContext",
            &[Arg::Str("webgl")]
        ),
        Ok(Ret::Null)
    ));
    let ctx = match method(
        &mut dom,
        &live,
        "OffscreenCanvas",
        "getContext",
        &[Arg::Str("2d"), Arg::Number(42.0)],
    )
    .expect("getContext('2d', 42)")
    {
        Ret::Object(object) => Rc::new(object),
        other => panic!("expected 2d context, got {other:?}"),
    };
    assert_type_error(method(
        &mut dom,
        &live,
        "OffscreenCanvas",
        "getContext",
        &[Arg::Str("unknown")],
    ));

    // Plain EventTarget (not an OffscreenCanvas) is rejected as a CanvasImageSource.
    let plain_target =
        dom.read(|cx| Rc::new(cx.root_object(ObjectRef::EventTarget(cx.create_event_target()))));
    assert_type_error(method(
        &mut dom,
        &ctx,
        "OffscreenCanvasRenderingContext2D",
        "drawImage",
        &[
            Arg::Object(plain_target),
            Arg::Number(0.0),
            Arg::Number(0.0),
        ],
    ));

    // Detached OffscreenCanvas:
    // - unknown contextId still throws TypeError (enum validation runs first)
    // - valid contextId ("2d" and unsupported "webgl") throws InvalidStateError
    // - convertToBlob() rejects with InvalidStateError (distinct from zero-size IndexSizeError)
    // - drawImage(detached, ...) throws InvalidStateError mentioning detached
    // - width/height read as 0 and setters are no-ops
    let detached = new_offscreen(&mut dom, 10.0, 12.0);
    dom.mutate(|cx| {
        let ObjectRef::EventTarget(target) = detached.get(cx.gc) else {
            panic!("expected EventTarget");
        };
        cx.set_offscreen_canvas_detached(target);
    });
    assert_type_error(method(
        &mut dom,
        &detached,
        "OffscreenCanvas",
        "getContext",
        &[Arg::Str("not-a-context")],
    ));
    assert_dom_error(
        method(
            &mut dom,
            &detached,
            "OffscreenCanvas",
            "getContext",
            &[Arg::Str("2d")],
        ),
        ExceptionName::InvalidState,
    );
    assert_dom_error(
        method(
            &mut dom,
            &detached,
            "OffscreenCanvas",
            "getContext",
            &[Arg::Str("webgl")],
        ),
        ExceptionName::InvalidState,
    );
    assert_dom_error(
        method(&mut dom, &detached, "OffscreenCanvas", "convertToBlob", &[]),
        ExceptionName::InvalidState,
    );
    assert_dom_error(
        method(
            &mut dom,
            &detached,
            "OffscreenCanvas",
            "transferToImageBitmap",
            &[],
        ),
        ExceptionName::InvalidState,
    );
    assert_dom_error(
        method(
            &mut dom,
            &detached,
            "OffscreenCanvas",
            "getContext",
            &[Arg::Str("bitmaprenderer")],
        ),
        ExceptionName::InvalidState,
    );
    // `createImageBitmap(detached)` rejects with `InvalidStateError`.
    let window = dom.1.current_window.borrow().as_ref().unwrap().clone();
    let window_obj = dom.read(|cx| Rc::new(cx.root_object(ObjectRef::Window(window.get(cx.gc)))));
    assert_dom_error(
        method(
            &mut dom,
            &window_obj,
            "Window",
            "createImageBitmap",
            &[Arg::Object(detached.clone())],
        ),
        ExceptionName::InvalidState,
    );
    let draw_msg = assert_dom_error(
        method(
            &mut dom,
            &ctx,
            "OffscreenCanvasRenderingContext2D",
            "drawImage",
            &[
                Arg::Object(detached.clone()),
                Arg::Number(0.0),
                Arg::Number(0.0),
            ],
        ),
        ExceptionName::InvalidState,
    );
    assert!(
        draw_msg.contains("detached"),
        "expected detached message, got {draw_msg:?}"
    );

    call_on(
        &mut dom,
        This::Object(detached.clone()),
        "OffscreenCanvas",
        "width",
        MemberKind::Setter,
        &[Arg::Number(50.0)],
    )
    .0
    .expect("width setter on detached is no-op");
    call_on(
        &mut dom,
        This::Object(detached.clone()),
        "OffscreenCanvas",
        "height",
        MemberKind::Setter,
        &[Arg::Number(60.0)],
    )
    .0
    .expect("height setter on detached is no-op");
    assert!(matches!(
        call_on(
            &mut dom,
            This::Object(detached.clone()),
            "OffscreenCanvas",
            "width",
            MemberKind::Getter,
            &[],
        )
        .0,
        Ok(Ret::F64(0.0))
    ));
    assert!(matches!(
        call_on(
            &mut dom,
            This::Object(detached),
            "OffscreenCanvas",
            "height",
            MemberKind::Getter,
            &[],
        )
        .0,
        Ok(Ret::F64(0.0))
    ));

    // Zero-size and oversized convertToBlob error distinction.
    let zero_w = new_offscreen(&mut dom, 0.0, 4.0);
    assert_dom_error(
        method(&mut dom, &zero_w, "OffscreenCanvas", "convertToBlob", &[]),
        ExceptionName::IndexSize,
    );
    let zero_h = new_offscreen(&mut dom, 4.0, 0.0);
    assert_dom_error(
        method(&mut dom, &zero_h, "OffscreenCanvas", "convertToBlob", &[]),
        ExceptionName::IndexSize,
    );
    let huge = new_offscreen(&mut dom, 100_000.0, 100_000.0);
    assert_dom_error(
        method(&mut dom, &huge, "OffscreenCanvas", "convertToBlob", &[]),
        ExceptionName::Encoding,
    );

    // Zero-size drawImage source throws InvalidStateError with zero-size message.
    let zero_msg = assert_dom_error(
        method(
            &mut dom,
            &ctx,
            "OffscreenCanvasRenderingContext2D",
            "drawImage",
            &[Arg::Object(zero_w), Arg::Number(0.0), Arg::Number(0.0)],
        ),
        ExceptionName::InvalidState,
    );
    assert!(
        !zero_msg.contains("detached"),
        "expected empty canvas message, got {zero_msg:?}"
    );
}

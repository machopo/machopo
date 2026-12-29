//! How a page's context is lost, and when it has another in its place.

use std::time::Duration;

use super::*;

/// `restoreContext` and `loseContext` are wrong where there is nothing to do for them.
const WRONG: [u32; 1] = [gl::INVALID_OPERATION];
const AT_ONCE: Option<Duration> = Some(Duration::ZERO);
const IN_A_SECOND: Option<Duration> = Some(Duration::from_secs(1));

/// One that the GPU process lost, which its page has heard.
fn lost(loss: Loss) -> Context {
    let (mut context, gpu) = context();
    gpu.process().loss = Some(loss);
    assert!(context.is_lost_now());
    assert_eq!(context.take_loss(), Some(loss));
    errors(&mut context);
    context
}

fn wanted(may_take_place: bool) -> Option<Wanted> {
    Some(Wanted {
        version: WebGlVersion::One,
        size: Size::new(3, 4),
        buffer: ATTRIBUTES.drawing_buffer(),
        may_take_place,
    })
}

fn take_due(context: &mut Context) -> Option<Wanted> {
    context.take_due(Size::new(3, 4))
}

/// Whoever finds out has the page told, once.
#[test]
fn a_loss_is_told_once() {
    let (mut context, gpu) = context();
    assert_eq!(context.take_loss(), None);
    gpu.process().loss = Some(Loss::TooMany);
    assert_eq!(context.take_loss(), None, "nobody knows of it yet");
    context.show();
    // It lets go of what the GPU process has of it at once.
    assert_eq!(Arc::strong_count(&gpu.0), 1);
    assert_eq!(context.take_loss(), Some(Loss::TooMany));
    context.is_lost_now();
    context.lose(Loss::Gpu);
    assert_eq!(context.take_loss(), None);

    // An answer that doesn't come is the GPU's doing, if it isn't known whose it is.
    let (mut context, gpu) = super::context();
    gpu.process().loss = Some(Loss::TooMany);
    context.wait(|_| None::<()>);
    assert_eq!(context.take_loss(), Some(Loss::TooMany));
    let (mut context, _) = super::context();
    context.wait(|_| None::<()>);
    assert_eq!(context.take_loss(), Some(Loss::Gpu));
}

/// The page loses it, hears so, and has another when it says, if it wanted one by then.
#[test]
fn a_page_loses_its_context_and_has_it_back() {
    let (mut context, gpu) = context();
    assert_eq!(context.want_back(), None);
    assert_eq!(errors(&mut context), WRONG, "it isn't lost");

    context.lose_by_page();
    assert!(context.is_lost());
    assert_eq!(Arc::strong_count(&gpu.0), 1);
    context.lose_by_page();
    context.lose_by_page();
    assert_eq!(errors(&mut context), [gl::CONTEXT_LOST_WEBGL, WRONG[0]]);
    assert_eq!(context.take_loss(), Some(Loss::Page));

    // Not before the page heard of it, nor if it doesn't want another.
    assert_eq!(context.want_back(), None);
    assert_eq!(errors(&mut context), WRONG);
    assert_eq!(context.heard_of_loss(false), None);
    assert_eq!(context.want_back(), None);
    assert_eq!(errors(&mut context), WRONG);
    assert_eq!(context.heard_of_loss(true), None, "it says when");
    assert_eq!(context.has_room(), None, "it waits for no room");
    assert_eq!(take_due(&mut context), None);

    assert_eq!(context.want_back(), AT_ONCE);
    assert_eq!(context.want_back(), None, "it is about to be tried");
    assert_eq!(errors(&mut context), NONE);
    assert_eq!(take_due(&mut context), wanted(true));
    assert_eq!(take_due(&mut context), None);
    // It can't be: the page may try again.
    assert_eq!(context.cant_restore(NoContext::Failed), None);
    assert_eq!(errors(&mut context), WRONG);
    assert_eq!(context.want_back(), AT_ONCE);

    // One that is lost already isn't the page's to lose, though it didn't know.
    let (mut context, gpu) = super::context();
    gpu.process().loss = Some(Loss::Gpu);
    context.lose_by_page();
    assert_eq!(errors(&mut context), [gl::CONTEXT_LOST_WEBGL, WRONG[0]]);
    assert_eq!(context.take_loss(), Some(Loss::Gpu));
}

/// What the GPU lost is there again without the page asking for it, once it can be.
#[test]
fn what_the_gpu_lost_is_tried_each_second() {
    let mut context = lost(Loss::Gpu);
    assert_eq!(context.heard_of_loss(true), IN_A_SECOND);
    for _ in 0..3 {
        assert_eq!(take_due(&mut context), wanted(true));
        assert_eq!(context.cant_restore(NoContext::Failed), IN_A_SECOND);
    }
    assert_eq!(context.has_room(), None);
    assert_eq!(context.want_back(), None, "it is about to be tried");
    assert_eq!(take_due(&mut context), wanted(true));
    assert_eq!(context.want_back(), AT_ONCE, "a page needn't wait");
    assert_eq!(errors(&mut context), NONE);

    let mut context = lost(Loss::Gpu);
    assert_eq!(context.heard_of_loss(false), None);
    assert_eq!(context.want_back(), None);
    assert_eq!(context.cant_restore(NoContext::Failed), None);
    assert_eq!(errors(&mut context), NONE, "it isn't the page's doing");
}

/// One that lost its place has another once there is room, and takes nobody's.
#[test]
fn what_there_was_no_room_for_waits_for_some() {
    let mut context = lost(Loss::TooMany);
    assert_eq!(
        context.has_room(),
        None,
        "nobody knows that the page wants it"
    );
    assert_eq!(context.heard_of_loss(true), AT_ONCE);
    assert_eq!(context.has_room(), None, "it is about to be tried");
    assert_eq!(take_due(&mut context), wanted(false));
    assert_eq!(context.cant_restore(NoContext::Failed), None);
    assert_eq!(take_due(&mut context), None);
    assert_eq!(context.has_room(), AT_ONCE);
    assert_eq!(take_due(&mut context), wanted(false));
    assert_eq!(errors(&mut context), NONE);

    let mut context = lost(Loss::TooMany);
    assert_eq!(context.heard_of_loss(false), None);
    assert_eq!((context.has_room(), context.want_back()), (None, None));
    assert_eq!(errors(&mut context), NONE);
}

/// It is as a new one, and what was made before is another's.
#[test]
fn one_that_is_back_is_as_new() {
    let (mut context, _) = context();
    let buffer = context.create_buffer();
    context.enable_extension("EXT_sRGB");
    context.pixel_store(gl::UNPACK_ALIGNMENT, 1);
    assert!(context.set_drawing_buffer_color_space(PredefinedColorSpace::DisplayP3));
    context.lose_by_page();
    let while_lost = context.create_buffer();
    context.set_unpack_color_space(PredefinedColorSpace::DisplayP3);
    context.heard_of_loss(true);
    context.want_back();
    let size = take_due(&mut context).unwrap().size;
    let gpu = Fake::default();
    let created = Created {
        has_astc_hdr: true,
        ..created()
    };
    context.restore(Box::new(gpu.clone()), created, size);
    assert!(!context.is_lost_now());
    assert_eq!(errors(&mut context), NONE);
    assert_eq!(context.size(), size);
    assert_eq!(context.attributes(), Some(ATTRIBUTES));
    assert!(context.has_astc_hdr() && !context.has_extension(Extension::ExtSrgb));
    let aligned = context.parameter(gl::UNPACK_ALIGNMENT);
    assert_eq!(aligned, Parameter::Number(4));
    for buffer in [&buffer, &while_lost] {
        assert!(!context.bind_buffer(gl::ARRAY_BUFFER, Some(buffer)));
        assert_eq!(errors(&mut context), WRONG);
        assert!(!context.is_buffer(buffer) && !context.delete_buffer(buffer));
        assert_eq!(errors(&mut context), WRONG);
    }
    drop((buffer, while_lost));
    let buffer = context.create_buffer();
    assert!(context.bind_buffer(gl::ARRAY_BUFFER, Some(&buffer)));
    context.send();
    // Nothing of what was before is told it, but for what the canvas's colors are.
    let of_both = [
        context.drawing_buffer_color_space(),
        context.unpack_color_space(),
    ];
    assert_eq!(of_both, [PredefinedColorSpace::DisplayP3; 2]);
    let told = [
        "DrawingBufferColorSpace(DisplayP3)",
        "CreateBuffer { buffer: BufferId(1) }",
        "BindBuffer { target: 34962, buffer: Some(BufferId(1)) }",
    ];
    assert_eq!(gpu.told(), told);

    // Only what is lost is due, wanted or in need of room.
    let nothing = (None, None, None, None);
    let context = &mut context;
    let all = (
        context.take_loss(),
        context.heard_of_loss(true),
        context.has_room(),
        context.cant_restore(NoContext::Failed),
    );
    assert_eq!(all, nothing);
    assert_eq!(take_due(context), None);
}

/// One whose site has none for now isn't tried again by itself, nor is it wrong: its page may
/// ask.
#[test]
fn what_is_blocked_is_only_tried_as_its_page_asks() {
    for loss in [Loss::Gpu, Loss::TooMany] {
        let mut context = lost(loss);
        assert!(context.heard_of_loss(true).is_some());
        assert!(take_due(&mut context).is_some());
        assert_eq!(context.cant_restore(NoContext::Blocked), None);
        assert_eq!(take_due(&mut context), None);
        assert_eq!(context.want_back(), AT_ONCE);
        assert!(take_due(&mut context).is_some());
        assert_eq!(errors(&mut context), NONE);
    }
    let (mut context, _) = context();
    context.lose_by_page();
    errors(&mut context);
    context.heard_of_loss(true);
    context.want_back();
    assert!(take_due(&mut context).is_some());
    assert_eq!(context.cant_restore(NoContext::Blocked), None);
    assert_eq!(errors(&mut context), NONE);
    assert_eq!(context.want_back(), AT_ONCE);
}

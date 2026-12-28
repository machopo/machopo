//! What a vertex shader gives, written to buffers: `WebGLTransformFeedback`.

use dom::{WebGlActiveInfo, WebGlBinding, WebGlObjectKind};
use elise::Gc;
use webgl::object::{Buffer, Program};

use super::{ApiCx, ApiError, Context, Object, buffer_of, program_of, transform_feedback_of};

pub(crate) fn create_transform_feedback<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let feedback = cx.with_webgl(this, webgl::Context::create_transform_feedback);
    Ok(cx.create_webgl_object(WebGlObjectKind::TransformFeedback(feedback)))
}

pub(crate) fn delete_transform_feedback<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    feedback: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = feedback {
        let feedback = transform_feedback_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_transform_feedback(feedback)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_transform_feedback<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    feedback: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(feedback.is_some_and(|feedback| {
        let feedback = transform_feedback_of(cx, feedback);
        cx.with_webgl(this, |context| context.is_transform_feedback(feedback))
    }))
}

pub(crate) fn bind_transform_feedback<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let feedback = object.map(|object| transform_feedback_of(cx, object));
    if cx.with_webgl(this, |context| {
        context.bind_transform_feedback(target, feedback)
    }) {
        cx.set_webgl_bound(this, WebGlBinding::TransformFeedback, object);
    }
    Ok(())
}

pub(crate) fn begin_transform_feedback<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    mode: u32,
) -> Result<(), ApiError> {
    let (program, buffers) = used(cx, this);
    cx.with_webgl(this, |context| {
        context.begin_transform_feedback(mode, program, &buffers);
    });
    Ok(())
}

pub(crate) fn resume_transform_feedback<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<(), ApiError> {
    let (program, buffers) = used(cx, this);
    cx.with_webgl(this, |context| {
        context.resume_transform_feedback(program, &buffers);
    });
    Ok(())
}

/// The program that `this` has in use, and what there is for it to write to.
fn used<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> (Option<&'gc Program>, Vec<Option<&'gc Buffer>>) {
    let program = cx.webgl_bound(this, WebGlBinding::Program);
    let count = cx.with_webgl(this, |context| context.feedback_bindings());
    let buffers = (0..count).map(|index| {
        let buffer = cx.webgl_feedback_buffer(this, index)?;
        Some(buffer_of(cx, buffer))
    });
    let buffers = buffers.collect();
    (program.map(|program| program_of(cx, program)), buffers)
}

pub(crate) fn transform_feedback_varyings<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    names: &[String],
    mode: u32,
) -> Result<(), ApiError> {
    let program = program_of(cx, program);
    cx.with_webgl(this, |context| {
        context.transform_feedback_varyings(program, names, mode);
    });
    Ok(())
}

pub(crate) fn get_transform_feedback_varying<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    index: u32,
) -> Result<Option<Gc<'gc, WebGlActiveInfo>>, ApiError> {
    let program = program_of(cx, program);
    let info = cx.with_webgl(this, |context| {
        context.transform_feedback_varying(program, index)
    });
    Ok(info.map(|info| cx.create_webgl_active_info(info)))
}

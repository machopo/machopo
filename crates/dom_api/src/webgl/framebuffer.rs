//! What a page draws to instead of its canvas, and what it reads of what is drawn.

use std::ops::Range;

use dom::{WebGlBinding, WebGlObjectKind};
use elise::Gc;
use webgl::{Area, ArrayKind, Attached, ClearValues, Command, Parameter, ReadBack, gl};

use super::webgl2::slice;
use super::{
    ApiCx, ApiError, Context, Object, draw, draw_by, framebuffer_of, is_2, renderbuffer_of, run,
    texture_of,
};
use crate::typed::{NumberListTaken, NumberVec, OpFront, ViewTaken, WebGlParameterRet};

pub(crate) fn create_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let framebuffer = cx.with_webgl(this, webgl::Context::create_framebuffer);
    Ok(cx.create_webgl_object(WebGlObjectKind::Framebuffer(framebuffer)))
}

pub(crate) fn delete_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    framebuffer: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = framebuffer {
        let framebuffer = framebuffer_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_framebuffer(framebuffer)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    framebuffer: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(framebuffer.is_some_and(|framebuffer| {
        let framebuffer = framebuffer_of(cx, framebuffer);
        cx.with_webgl(this, |context| context.is_framebuffer(framebuffer))
    }))
}

pub(crate) fn bind_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let framebuffer = object.map(|object| framebuffer_of(cx, object));
    if cx.with_webgl(this, |context| {
        context.bind_framebuffer(target, framebuffer)
    }) {
        if target != gl::READ_FRAMEBUFFER {
            cx.set_webgl_bound(this, WebGlBinding::DrawFramebuffer, object);
        }
        if target != gl::DRAW_FRAMEBUFFER {
            cx.set_webgl_bound(this, WebGlBinding::ReadFramebuffer, object);
        }
    }
    Ok(())
}

pub(crate) fn check_framebuffer_status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
) -> Result<u32, ApiError> {
    Ok(cx.with_webgl(this, |context| context.framebuffer_status(target)))
}

pub(crate) fn framebuffer_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachment: u32,
    renderbuffer_target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let renderbuffer = object.map(|object| renderbuffer_of(cx, object));
    let is_attached = cx.with_webgl(this, |context| {
        context.framebuffer_renderbuffer(target, attachment, renderbuffer_target, renderbuffer)
    });
    if is_attached {
        attach(cx, this, target, attachment, object);
    }
    Ok(())
}

pub(crate) fn framebuffer_texture_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachment: u32,
    texture_target: u32,
    object: Option<Object<'gc>>,
    level: i32,
) -> Result<(), ApiError> {
    let texture = object.map(|object| texture_of(cx, object));
    let is_attached = cx.with_webgl(this, |context| {
        context.framebuffer_texture_2d(target, attachment, texture_target, texture, level)
    });
    if is_attached {
        attach(cx, this, target, attachment, object);
    }
    Ok(())
}

pub(crate) fn framebuffer_texture_layer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachment: u32,
    object: Option<Object<'gc>>,
    level: i32,
    layer: i32,
) -> Result<(), ApiError> {
    let texture = object.map(|object| texture_of(cx, object));
    let is_attached = cx.with_webgl(this, |context| {
        context.framebuffer_texture_layer(target, attachment, texture, level, layer)
    });
    if is_attached {
        attach(cx, this, target, attachment, object);
    }
    Ok(())
}

/// Which framebuffer calls about `target` are about.
fn binding_of(target: u32) -> WebGlBinding {
    if target == gl::READ_FRAMEBUFFER {
        WebGlBinding::ReadFramebuffer
    } else {
        WebGlBinding::DrawFramebuffer
    }
}

/// Whether `attachment` is the two for depths and for stencils: WebGL 1 has it for one of
/// its own.
fn is_both<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, attachment: u32) -> bool {
    attachment == gl::DEPTH_STENCIL_ATTACHMENT && is_2(cx, this)
}

/// The framebuffer that is bound to `target` has `object` at `attachment`.
fn attach<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachment: u32,
    object: Option<Object<'gc>>,
) {
    if let Some(framebuffer) = cx.webgl_bound(this, binding_of(target)) {
        if is_both(cx, this, attachment) {
            cx.set_webgl_part(framebuffer, gl::DEPTH_ATTACHMENT, object);
            cx.set_webgl_part(framebuffer, gl::STENCIL_ATTACHMENT, object);
        } else {
            cx.set_webgl_part(framebuffer, attachment, object);
        }
    }
}

pub(crate) fn get_framebuffer_attachment_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachment: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    if !cx.with_webgl(this, |context| {
        context.may_ask_of_attachment(target, attachment)
    }) {
        return Ok(WebGlParameterRet::Value(Parameter::None));
    }
    let framebuffer = cx.webgl_bound(this, binding_of(target));
    let at = |attachment| framebuffer.and_then(|it| cx.webgl_part(it, attachment));
    let (object, is_alike) = if is_both(cx, this, attachment) {
        let object = at(gl::DEPTH_ATTACHMENT);
        let is_alike = match (object, at(gl::STENCIL_ATTACHMENT)) {
            (Some(depth), Some(stencil)) => Gc::ptr_eq(depth, stencil),
            (None, None) => true,
            _ => false,
        };
        (object, is_alike)
    } else {
        (at(attachment), true)
    };
    let attached = match object {
        _ if !is_alike => Attached::Unlike,
        None => Attached::Nothing,
        Some(object) if name == gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME => {
            return Ok(WebGlParameterRet::Object(object));
        }
        Some(object) => match cx.webgl_object_kind(object) {
            WebGlObjectKind::Texture(_) => Attached::Texture,
            _ => Attached::Renderbuffer,
        },
    };
    let parameter = cx.with_webgl(this, |context| {
        context.attachment_parameter(target, attachment, name, attached)
    });
    Ok(WebGlParameterRet::Value(parameter))
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn blit_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    from_x0: i32,
    from_y0: i32,
    from_x1: i32,
    from_y1: i32,
    to_x0: i32,
    to_y0: i32,
    to_x1: i32,
    to_y1: i32,
    mask: u32,
    filter: u32,
) -> Result<(), ApiError> {
    let command = Command::BlitFramebuffer {
        from: [from_x0, from_y0, from_x1, from_y1],
        to: [to_x0, to_y0, to_x1, to_y1],
        mask,
        filter,
    };
    draw(cx, this, &command);
    Ok(())
}

pub(crate) fn invalidate_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachments: NumberVec<u32>,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        context.invalidate_framebuffer(target, &attachments, None);
    });
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn invalidate_sub_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachments: NumberVec<u32>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        context.invalidate_framebuffer(target, &attachments, Some([x, y, width, height]));
    });
    Ok(())
}

pub(crate) fn read_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    buffer: u32,
) -> Result<(), ApiError> {
    run(cx, this, &Command::ReadBuffer { buffer });
    Ok(())
}

/// `clearBufferfv` and those like it. (`clearBufferfi` has nothing of its own: it fills
/// nothing that is seen.)
macro_rules! clear_buffers {
    ($($name:ident: $kind:ident of $number:ty;)*) => {$(
        pub(crate) fn $name<'gc, O: OpFront>(
            op: &mut O,
            cx: &ApiCx<'_, 'gc>,
            this: Context<'gc>,
            buffer: u32,
            index: i32,
            list: &NumberListTaken<O::Any, $number>,
            offset: u32,
        ) -> Result<(), ApiError> {
            // The list may be all the memory that a page has: no more of it is read.
            let count = webgl::values_to_clear(buffer);
            let values = list.part(op, slice(offset.into(), count));
            draw_by(cx, this, |context| {
                context.clear_buffer(buffer, index, &values, ClearValues::$kind);
            });
            Ok(())
        }
    )*};
}

clear_buffers! {
    clear_buffer_fv: Floats of f32;
    clear_buffer_iv: Integers of i32;
    clear_buffer_uiv: Unsigned of u32;
}

pub(crate) fn create_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let renderbuffer = cx.with_webgl(this, webgl::Context::create_renderbuffer);
    Ok(cx.create_webgl_object(WebGlObjectKind::Renderbuffer(renderbuffer)))
}

pub(crate) fn delete_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    renderbuffer: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = renderbuffer {
        let renderbuffer = renderbuffer_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_renderbuffer(renderbuffer)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    renderbuffer: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(renderbuffer.is_some_and(|renderbuffer| {
        let renderbuffer = renderbuffer_of(cx, renderbuffer);
        cx.with_webgl(this, |context| context.is_renderbuffer(renderbuffer))
    }))
}

pub(crate) fn bind_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let renderbuffer = object.map(|object| renderbuffer_of(cx, object));
    if cx.with_webgl(this, |context| {
        context.bind_renderbuffer(target, renderbuffer)
    }) {
        cx.set_webgl_bound(this, WebGlBinding::Renderbuffer, object);
    }
    Ok(())
}

pub(crate) fn get_renderbuffer_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let parameter = cx.with_webgl(this, |context| context.renderbuffer_parameter(target, name));
    Ok(WebGlParameterRet::Value(parameter))
}

pub(crate) fn get_internalformat_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    format: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let parameter = cx.with_webgl(this, |context| {
        context.internal_format_parameter(target, format, name)
    });
    Ok(WebGlParameterRet::Value(parameter))
}

// What a page reads.

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn read_pixels<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: u32,
    kind: u32,
    array: Option<(ArrayKind, Range<usize>)>,
) -> Result<Vec<ReadBack>, ApiError> {
    let area = Area {
        x,
        y,
        width,
        height,
        format,
        kind,
    };
    Ok(cx.with_webgl(this, |context| context.read_pixels(area, array)))
}

/// `readPixels` to an array from one of its elements on.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn read_pixels_from<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: u32,
    kind: u32,
    array: &ViewTaken<O::Any>,
    offset: i64,
) -> Result<Vec<ReadBack>, ApiError> {
    let bytes = array.bytes(op, slice(offset, 0));
    let array = bytes.map(|bytes| (array.kind, bytes));
    read_pixels(cx, this, x, y, width, height, format, kind, array)
}

/// `readPixels` to the buffer that is bound for that.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn read_pixels_to_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: u32,
    kind: u32,
    offset: i64,
) -> Result<(), ApiError> {
    let area = Area {
        x,
        y,
        width,
        height,
        format,
        kind,
    };
    cx.with_webgl(this, |context| context.read_pixels_to_buffer(area, offset));
    Ok(())
}

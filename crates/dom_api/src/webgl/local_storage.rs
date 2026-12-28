//! `WEBGL_shader_pixel_local_storage`: what a page's fragment shaders keep of each pixel from
//! one draw to the next. The framebuffer that has it keeps the textures alive that it is of.

use dom::{WebGlBinding, WebGlExtension};
use elise::Gc;
use webgl::{ClearValues, Parameter, gl};

use super::extension::OfContext;
use super::webgl2::slice;
use super::{ApiCx, ApiError, Object, texture_of};
use crate::typed::{NumberListTaken, NumberVec, OpFront, WebGlParameterRet};

type This<'gc> = Gc<'gc, WebGlExtension>;

/// `isCoherent`.
pub(crate) fn is_coherent<'gc>(cx: &ApiCx<'_, 'gc>, this: This<'gc>) -> Result<bool, ApiError> {
    let this = this.context(cx);
    Ok(this.is_some_and(|this| cx.with_webgl(this, |context| context.has_coherent_planes())))
}

/// `framebufferTexturePixelLocalStorageWEBGL`.
pub(crate) fn set_plane_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: This<'gc>,
    plane: i32,
    object: Option<Object<'gc>>,
    level: i32,
    layer: i32,
    usage: u32,
) -> Result<(), ApiError> {
    if let Some(this) = this.context(cx) {
        let texture = object.map(|object| texture_of(cx, object));
        let is_set = cx.with_webgl(this, |context| {
            context.set_plane_texture(plane, texture, level, layer, usage)
        });
        let framebuffer = cx.webgl_bound(this, WebGlBinding::DrawFramebuffer);
        if let Some(framebuffer) = framebuffer.filter(|_| is_set) {
            cx.set_webgl_part(framebuffer, plane.cast_unsigned(), object);
        }
    }
    Ok(())
}

/// `framebufferPixelLocalClearValuefvWEBGL` and those like it.
macro_rules! clear_values {
    ($($name:ident: $kind:ident of $number:ty;)*) => {$(
        pub(crate) fn $name<'gc, O: OpFront>(
            op: &mut O,
            cx: &ApiCx<'_, 'gc>,
            this: This<'gc>,
            plane: i32,
            list: &NumberListTaken<O::Any, $number>,
            offset: u32,
        ) -> Result<(), ApiError> {
            if let Some(this) = this.context(cx) {
                // No more of the list is read.
                let values = list.part(op, slice(offset.into(), webgl::PLANE_VALUES));
                cx.with_webgl(this, |context| {
                    context.set_plane_clear_value(plane, &values, ClearValues::$kind);
                });
            }
            Ok(())
        }
    )*};
}

clear_values! {
    set_plane_clear_value_fv: Floats of f32;
    set_plane_clear_value_iv: Integers of i32;
    set_plane_clear_value_uiv: Unsigned of u32;
}

/// `beginPixelLocalStorageWEBGL`.
pub(crate) fn begin<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: This<'gc>,
    loads: NumberVec<u32>,
) -> Result<(), ApiError> {
    if let Some(this) = this.context(cx) {
        cx.with_webgl(this, |context| context.begin_local_storage(&loads));
    }
    Ok(())
}

/// `endPixelLocalStorageWEBGL`.
pub(crate) fn end<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: This<'gc>,
    stores: NumberVec<u32>,
) -> Result<(), ApiError> {
    if let Some(this) = this.context(cx) {
        cx.with_webgl(this, |context| context.finish_local_storage(&stores));
    }
    Ok(())
}

/// `pixelLocalStorageBarrierWEBGL`.
pub(crate) fn barrier<'gc>(cx: &ApiCx<'_, 'gc>, this: This<'gc>) -> Result<(), ApiError> {
    if let Some(this) = this.context(cx) {
        cx.with_webgl(this, webgl::Context::local_storage_barrier);
    }
    Ok(())
}

/// `getFramebufferPixelLocalStorageParameterWEBGL`.
pub(crate) fn plane_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: This<'gc>,
    plane: i32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let Some(this) = this.context(cx) else {
        return Ok(WebGlParameterRet::Value(Parameter::None));
    };
    if name != gl::PIXEL_LOCAL_TEXTURE_NAME {
        let parameter = cx.with_webgl(this, |context| context.plane_parameter(plane, name));
        return Ok(WebGlParameterRet::Value(parameter));
    }
    let framebuffer = cx.webgl_bound(this, WebGlBinding::DrawFramebuffer);
    let object = framebuffer.and_then(|it| cx.webgl_part(it, plane.cast_unsigned()));
    let texture = object.map(|object| texture_of(cx, object));
    let is_it = cx.with_webgl(this, |context| context.is_plane_of(plane, texture));
    Ok(match object {
        Some(object) if is_it => WebGlParameterRet::Object(object),
        _ => WebGlParameterRet::Value(Parameter::None),
    })
}

//! What `WebGL2RenderingContext` has and WebGL 1's hasn't. (Those that WebGL 1 has by an
//! extension are in [`super::extension`].)

use dom::{WebGlBinding, WebGlUnitBinding};
use webgl::{Command, Plain, ReadBack, Slice, UniformKind, gl};

use super::texture::Lent;
use super::{
    ApiCx, ApiError, Context, Location, Object, buffer_binding, buffer_of, draw, fail,
    object_or_null, program_of, set_uniform,
};
use crate::DomStr;
use crate::typed::{NumberListTaken, NumberVec, OpFront, ViewTaken, WebGlParameterRet};

// Buffers.

/// Which elements of an array a page means that says from which one on, and how many. One
/// before the first is as wrong as one beyond the last.
pub(super) fn slice(offset: i64, length: u32) -> Slice {
    let offset = u64::try_from(offset).unwrap_or(u64::MAX);
    Slice { offset, length }
}

/// `bufferData` of a part of an array.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn buffer_data<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    source: &ViewTaken<O::Any>,
    usage: u32,
    offset: i64,
    length: u32,
) -> Result<(), ApiError> {
    let data = Lent::new(op, source, slice(offset, length));
    cx.with_webgl(this, |context| {
        let done = data.all(|data| context.buffer_data(target, data, usage));
        done.unwrap_or_else(|| context.fail(gl::INVALID_VALUE));
    });
    Ok(())
}

/// `bufferSubData` of a part of an array.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn buffer_sub_data<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    to: i64,
    source: &ViewTaken<O::Any>,
    offset: i64,
    length: u32,
) -> Result<(), ApiError> {
    let data = Lent::new(op, source, slice(offset, length));
    cx.with_webgl(this, |context| {
        let done = data.all(|data| context.buffer_sub_data(target, to, data));
        done.unwrap_or_else(|| context.fail(gl::INVALID_VALUE));
    });
    Ok(())
}

/// `getBufferSubData`: what is in a buffer, into a part of an array.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn get_buffer_sub_data<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    from: i64,
    destination: &ViewTaken<O::Any>,
    offset: i64,
    length: u32,
) -> Result<Vec<ReadBack>, ApiError> {
    let bound = buffer_binding(target).and_then(|at| cx.webgl_bound(this, at));
    let buffer = bound.map(|bound| buffer_of(cx, bound));
    let to = destination.bytes(op, slice(offset, length));
    Ok(cx.with_webgl(this, |context| {
        context.read_buffer(target, from, buffer, to)
    }))
}

/// Where there is something bound that `getParameter` gives.
pub(crate) enum Binding {
    OfContext(WebGlBinding),
    /// Of the unit that is active.
    OfUnit(WebGlUnitBinding),
}

/// Which has the one that `getParameter` gives for `name`, which WebGL 1 doesn't know.
pub(crate) fn binding_called(name: u32) -> Option<Binding> {
    Some(Binding::OfContext(match name {
        // What is bound to them is called as they are.
        gl::COPY_READ_BUFFER => WebGlBinding::CopyReadBuffer,
        gl::COPY_WRITE_BUFFER => WebGlBinding::CopyWriteBuffer,
        gl::PIXEL_PACK_BUFFER_BINDING => WebGlBinding::PixelPackBuffer,
        gl::PIXEL_UNPACK_BUFFER_BINDING => WebGlBinding::PixelUnpackBuffer,
        gl::TRANSFORM_FEEDBACK_BINDING => WebGlBinding::TransformFeedback,
        gl::TRANSFORM_FEEDBACK_BUFFER_BINDING => WebGlBinding::TransformFeedbackBuffer,
        gl::UNIFORM_BUFFER_BINDING => WebGlBinding::UniformBuffer,
        gl::READ_FRAMEBUFFER_BINDING => WebGlBinding::ReadFramebuffer,
        gl::SAMPLER_BINDING => return Some(Binding::OfUnit(WebGlUnitBinding::Sampler)),
        gl::TEXTURE_BINDING_2D_ARRAY => return Some(Binding::OfUnit(WebGlUnitBinding::Layers)),
        gl::TEXTURE_BINDING_3D => return Some(Binding::OfUnit(WebGlUnitBinding::Volume)),
        _ => return None,
    }))
}

// Uniforms that are in buffers, and the buffers that what is drawn is written to.

/// `bindBufferBase`.
pub(crate) fn bind_buffer_base<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    index: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let buffer = object.map(|object| buffer_of(cx, object));
    if cx.with_webgl(this, |context| {
        context.bind_buffer_base(target, index, buffer)
    }) {
        set_indexed_buffer(cx, this, target, index, object);
    }
    Ok(())
}

/// `bindBufferRange`.
pub(crate) fn bind_buffer_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    index: u32,
    object: Option<Object<'gc>>,
    offset: i64,
    size: i64,
) -> Result<(), ApiError> {
    let buffer = object.map(|object| buffer_of(cx, object));
    if cx.with_webgl(this, |context| {
        context.bind_buffer_range(target, index, buffer, offset, size)
    }) {
        set_indexed_buffer(cx, this, target, index, object);
    }
    Ok(())
}

/// `this` has `buffer` bound to `target` as its `index`th, and as the one that `bindBuffer`
/// binds.
fn set_indexed_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    index: u32,
    buffer: Option<Object<'gc>>,
) {
    if target == gl::UNIFORM_BUFFER {
        cx.set_webgl_uniform_buffer(this, index, buffer);
        cx.set_webgl_bound(this, WebGlBinding::UniformBuffer, buffer);
    } else {
        cx.set_webgl_feedback_buffer(this, index, buffer);
        cx.set_webgl_bound(this, WebGlBinding::TransformFeedbackBuffer, buffer);
    }
}

/// `getIndexedParameter`.
pub(crate) fn get_indexed_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    name: u32,
    index: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    // Wrong if there isn't that one, which has none then.
    let bound = match name {
        gl::UNIFORM_BUFFER_BINDING => {
            cx.with_webgl(this, |context| context.has_uniform_binding(index));
            cx.webgl_uniform_buffer(this, index)
        }
        gl::TRANSFORM_FEEDBACK_BUFFER_BINDING => {
            cx.with_webgl(this, |context| context.has_feedback_binding(index));
            cx.webgl_feedback_buffer(this, index)
        }
        _ => {
            let parameter = cx.with_webgl(this, |context| context.indexed_parameter(name, index));
            return Ok(WebGlParameterRet::Value(parameter));
        }
    };
    Ok(object_or_null(cx, this, bound))
}

/// `getUniformIndices`.
pub(crate) fn get_uniform_indices<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    names: &[String],
) -> Result<Option<Vec<f64>>, ApiError> {
    let program = program_of(cx, program);
    let indices = cx.with_webgl(this, |context| context.uniform_indices(program, names));
    Ok(indices.map(|indices| indices.into_iter().map(f64::from).collect()))
}

/// `getActiveUniforms`.
pub(crate) fn get_active_uniforms<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    indices: NumberVec<u32>,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let program = program_of(cx, program);
    let parameter = cx.with_webgl(this, |context| {
        context.active_uniforms(program, &indices, name)
    });
    Ok(WebGlParameterRet::Value(parameter))
}

/// `getUniformBlockIndex`.
pub(crate) fn get_uniform_block_index<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    name: &str,
) -> Result<u32, ApiError> {
    let program = program_of(cx, program);
    Ok(cx.with_webgl(this, |context| context.uniform_block_index(program, name)))
}

/// `getActiveUniformBlockParameter`.
pub(crate) fn get_active_uniform_block_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    index: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let program = program_of(cx, program);
    let parameter = cx.with_webgl(this, |context| {
        context.uniform_block_parameter(program, index, name)
    });
    Ok(WebGlParameterRet::Value(parameter))
}

/// `getActiveUniformBlockName`.
pub(crate) fn get_active_uniform_block_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    index: u32,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let program = program_of(cx, program);
    let name = cx.with_webgl(this, |context| context.uniform_block_name(program, index));
    Ok(name.map(DomStr::fresh))
}

/// `uniformBlockBinding`.
pub(crate) fn uniform_block_binding<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    index: u32,
    binding: u32,
) -> Result<(), ApiError> {
    let program = program_of(cx, program);
    cx.with_webgl(this, |context| {
        context.uniform_block_binding(program, index, binding);
    });
    Ok(())
}

// Shaders and what they read.

/// `getFragDataLocation`.
pub(crate) fn get_frag_data_location<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    name: &str,
) -> Result<i32, ApiError> {
    let program = program_of(cx, program);
    Ok(cx.with_webgl(this, |context| context.output_location(program, name)))
}

/// `uniform`'s members that take a list, of which a page may mean a part.
macro_rules! uniform_lists {
    ($($name:ident: $kind:ident of $number:ty;)*) => {$(
        pub(crate) fn $name<'gc, O: OpFront>(
            op: &mut O,
            cx: &ApiCx<'_, 'gc>,
            this: Context<'gc>,
            location: Option<Location<'gc>>,
            list: &NumberListTaken<O::Any, $number>,
            offset: u32,
            length: u32,
        ) -> Result<(), ApiError> {
            let values = list.part(op, slice(offset.into(), length));
            set_uniform(cx, this, location, UniformKind::$kind, false, &values);
            Ok(())
        }
    )*};
}

uniform_lists! {
    uniform_1fv: Float1 of f32;
    uniform_2fv: Float2 of f32;
    uniform_3fv: Float3 of f32;
    uniform_4fv: Float4 of f32;
    uniform_1iv: Int1 of i32;
    uniform_2iv: Int2 of i32;
    uniform_3iv: Int3 of i32;
    uniform_4iv: Int4 of i32;
    uniform_1uiv: Uint1 of u32;
    uniform_2uiv: Uint2 of u32;
    uniform_3uiv: Uint3 of u32;
    uniform_4uiv: Uint4 of u32;
}

macro_rules! matrix_lists {
    ($($name:ident $kind:ident;)*) => {$(
        #[expect(clippy::too_many_arguments, reason = "WebGL's")]
        pub(crate) fn $name<'gc, O: OpFront>(
            op: &mut O,
            cx: &ApiCx<'_, 'gc>,
            this: Context<'gc>,
            location: Option<Location<'gc>>,
            is_transposed: bool,
            list: &NumberListTaken<O::Any, f32>,
            offset: u32,
            length: u32,
        ) -> Result<(), ApiError> {
            let values = list.part(op, slice(offset.into(), length));
            set_uniform(cx, this, location, UniformKind::$kind, is_transposed, &values);
            Ok(())
        }
    )*};
}

matrix_lists! {
    uniform_matrix_2fv Matrix2;
    uniform_matrix_3fv Matrix3;
    uniform_matrix_4fv Matrix4;
    uniform_matrix_2x3fv Matrix2x3;
    uniform_matrix_3x2fv Matrix3x2;
    uniform_matrix_2x4fv Matrix2x4;
    uniform_matrix_4x2fv Matrix4x2;
    uniform_matrix_3x4fv Matrix3x4;
    uniform_matrix_4x3fv Matrix4x3;
}

/// `vertexAttribI4iv`.
pub(crate) fn vertex_attrib_i4iv<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    index: u32,
    values: NumberVec<i32>,
) -> Result<(), ApiError> {
    match values.first_chunk() {
        Some(&[x, y, z, w]) => {
            let plain = Plain::VertexAttribI4i { index, x, y, z, w };
            cx.with_webgl(this, |context| context.plain(plain));
        }
        None => fail(cx, this, gl::INVALID_VALUE),
    }
    Ok(())
}

/// `vertexAttribI4uiv`.
pub(crate) fn vertex_attrib_i4uiv<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    index: u32,
    values: NumberVec<u32>,
) -> Result<(), ApiError> {
    match values.first_chunk() {
        Some(&[x, y, z, w]) => {
            let plain = Plain::VertexAttribI4ui { index, x, y, z, w };
            cx.with_webgl(this, |context| context.plain(plain));
        }
        None => fail(cx, this, gl::INVALID_VALUE),
    }
    Ok(())
}

/// `vertexAttribIPointer`: whole numbers, that a shader has as such.
pub(crate) fn vertex_attrib_i_pointer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    index: u32,
    size: i32,
    kind: u32,
    stride: i32,
    offset: i64,
) -> Result<(), ApiError> {
    super::set_attribute_pointer(cx, this, index, false, offset, |offset| {
        Command::VertexAttribIPointer {
            index,
            size,
            kind,
            stride,
            offset,
        }
    });
    Ok(())
}

/// `drawRangeElements`.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn draw_range_elements<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    mode: u32,
    start: u32,
    end: u32,
    count: i32,
    kind: u32,
    offset: i64,
) -> Result<(), ApiError> {
    if let Some(offset) = cx.with_webgl(this, |context| context.offset(offset)) {
        let command = Command::DrawRangeElements {
            mode,
            start,
            end,
            count,
            kind,
            offset,
        };
        draw(cx, this, &command);
    }
    Ok(())
}

//! What `WebGL2RenderingContext` has and WebGL 1's hasn't. (Those that WebGL 1 has by an
//! extension are in [`super::extension`].)

use webgl::{Command, Plain, Slice, UniformKind, gl};

use super::{ApiCx, ApiError, Context, Location, Object, draw, fail, program_of, set_uniform};
use crate::typed::{NumberListTaken, NumberVec, OpFront};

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
            let values = list.part(op, Slice { offset, length });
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
            let values = list.part(op, Slice { offset, length });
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

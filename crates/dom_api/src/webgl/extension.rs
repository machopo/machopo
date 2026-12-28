//! What a page has beyond WebGL (`getExtension`): the functions of each extension that has
//! some, which are of the context that the page got it of. The numbers that an extension
//! brings are a context's own members' to check, in the `webgl` crate.

use dom::WebGlExtension;
use webgl::List;
use webgl::object::VertexArray;

use super::{
    ApiCx, ApiError, Command, Context, DomStr, Gc, Object, draw, draw_by, shader_of,
    vertex_array_of,
};
use crate::typed::NumberVec;

type This<'gc> = Gc<'gc, WebGlExtension>;

/// What has functions of a context: that itself, or an extension of it, which has none once
/// the context was lost and does nothing from then on.
pub(crate) trait OfContext<'gc> {
    fn context(self, cx: &ApiCx<'_, 'gc>) -> Option<Context<'gc>>;
}

impl<'gc> OfContext<'gc> for Context<'gc> {
    #[inline(always)]
    fn context(self, _: &ApiCx<'_, 'gc>) -> Option<Self> {
        Some(self)
    }
}

impl<'gc> OfContext<'gc> for This<'gc> {
    fn context(self, cx: &ApiCx<'_, 'gc>) -> Option<Context<'gc>> {
        cx.webgl_extension_context(self)
    }
}

/// `getSupportedExtensions`.
pub(crate) fn supported<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Option<Vec<dom::DomString>>, ApiError> {
    Ok(cx.with_webgl(this, |context| {
        let names = context.supported_extensions()?;
        Some(names.map(Into::into).collect())
    }))
}

/// `getExtension`.
pub(crate) fn get<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    name: &str,
) -> Result<Option<This<'gc>>, ApiError> {
    let extension = cx.with_webgl(this, |context| context.enable_extension(name));
    Ok(extension.map(|extension| cx.webgl_extension(this, extension)))
}

// `WEBGL_compressed_texture_…`.

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn compressed_tex_image_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    internal_format: u32,
    width: i32,
    height: i32,
    border: i32,
    blocks: &[u8],
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        context.compressed_tex_image_2d(
            target,
            level,
            internal_format,
            width,
            height,
            border,
            blocks,
        );
    });
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn compressed_tex_sub_image_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: u32,
    blocks: &[u8],
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        context.compressed_tex_sub_image_2d(target, level, x, y, width, height, format, blocks);
    });
    Ok(())
}

/// `getSupportedProfiles`.
pub(crate) fn astc_profiles<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: This<'gc>,
) -> Result<Vec<dom::DomString>, ApiError> {
    let has_hdr = this
        .context(cx)
        .is_some_and(|this| cx.with_webgl(this, |context| context.has_astc_hdr()));
    let hdr = has_hdr.then_some("hdr");
    Ok(["ldr"].into_iter().chain(hdr).map(Into::into).collect())
}

// `ANGLE_instanced_arrays`, and WebGL 2.

pub(crate) fn draw_arrays_instanced<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl OfContext<'gc>,
    mode: u32,
    first: i32,
    count: i32,
    instances: i32,
) -> Result<(), ApiError> {
    let command = Command::DrawArraysInstanced {
        mode,
        first,
        count,
        instances,
    };
    if let Some(this) = this.context(cx) {
        draw(cx, this, &command);
    }
    Ok(())
}

pub(crate) fn draw_elements_instanced<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl OfContext<'gc>,
    mode: u32,
    count: i32,
    kind: u32,
    offset: i64,
    instances: i32,
) -> Result<(), ApiError> {
    if let Some(this) = this.context(cx)
        && let Some(offset) = cx.with_webgl(this, |context| context.offset(offset))
    {
        let command = Command::DrawElementsInstanced {
            mode,
            count,
            kind,
            offset,
            instances,
        };
        draw(cx, this, &command);
    }
    Ok(())
}

// `WEBGL_multi_draw`.

/// Its functions: each has a list of every kind, with where in that the first draw's is. The
/// GPU process has where each begins first.
macro_rules! multi_draws {
    ($($name:ident($($argument:ident),*) as [$($list:ident $start:ident),*] by $kind:expr;)*) => {$(
        #[expect(clippy::too_many_arguments, reason = "WebGL's")]
        pub(crate) fn $name<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: This<'gc>,
            mode: u32,
            $($argument: multi_draws!(@ $argument),)*
            count: i32,
        ) -> Result<(), ApiError> {
            let lists = [$(List { numbers: &$list, start: $start }),*];
            if let Some(this) = this.context(cx) {
                draw_by(cx, this, |context| {
                    context.multi_draw(mode, $kind, &lists, count);
                });
            }
            Ok(())
        }
    )*};
    (@ kind) => { u32 };
    (@ firsts) => { NumberVec<i32> };
    (@ offsets) => { NumberVec<i32> };
    (@ counts) => { NumberVec<i32> };
    (@ instances) => { NumberVec<i32> };
    (@ $start:ident) => { u32 };
}

multi_draws! {
    multi_draw_arrays(firsts, firsts_start, counts, counts_start)
        as [firsts firsts_start, counts counts_start] by None;
    multi_draw_elements(counts, counts_start, kind, offsets, offsets_start)
        as [offsets offsets_start, counts counts_start] by Some(kind);
    multi_draw_arrays_instanced(
        firsts, firsts_start, counts, counts_start, instances, instances_start
    ) as [firsts firsts_start, counts counts_start, instances instances_start] by None;
    multi_draw_elements_instanced(
        counts, counts_start, kind, offsets, offsets_start, instances, instances_start
    ) as [offsets offsets_start, counts counts_start, instances instances_start] by Some(kind);
}

// `WEBGL_draw_buffers`, and WebGL 2.

pub(crate) fn draw_buffers<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl OfContext<'gc>,
    buffers: NumberVec<u32>,
) -> Result<(), ApiError> {
    if let Some(this) = this.context(cx) {
        cx.with_webgl(this, |context| context.draw_buffers(&buffers));
    }
    Ok(())
}

// `OES_vertex_array_object`, and WebGL 2.

pub(crate) fn create_vertex_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl OfContext<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let this = this.context(cx);
    let array = match this {
        Some(this) => cx.with_webgl(this, webgl::Context::create_vertex_array),
        None => VertexArray::of_none(),
    };
    Ok(cx.create_webgl_vertex_array(this, array))
}

pub(crate) fn delete_vertex_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl OfContext<'gc>,
    array: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = array
        && let Some(this) = this.context(cx)
    {
        let array = vertex_array_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_vertex_array(array)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_vertex_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl OfContext<'gc>,
    array: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(array.zip(this.context(cx)).is_some_and(|(array, this)| {
        let array = vertex_array_of(cx, array);
        cx.with_webgl(this, |context| context.is_vertex_array(array))
    }))
}

pub(crate) fn bind_vertex_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: impl OfContext<'gc>,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let array = object.map(|object| vertex_array_of(cx, object));
    if let Some(this) = this.context(cx)
        && cx.with_webgl(this, |context| context.bind_vertex_array(array))
    {
        cx.set_webgl_vertex_array(this, object);
    }
    Ok(())
}

// `WEBGL_debug_shaders`.

pub(crate) fn translated_shader_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: This<'gc>,
    shader: Object<'gc>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let shader = shader_of(cx, shader);
    let source = this
        .context(cx)
        .and_then(|this| cx.with_webgl(this, |context| context.translated_source(shader)));
    Ok(source.map(DomStr::fresh))
}

// `WEBGL_lose_context`, which a page has also once the context was lost.

pub(crate) fn lose_context<'gc>(cx: &ApiCx<'_, 'gc>, this: This<'gc>) -> Result<(), ApiError> {
    if let Some(this) = this.context(cx) {
        cx.with_webgl(this, webgl::Context::lose_by_page);
    }
    Ok(())
}

pub(crate) fn restore_context<'gc>(cx: &ApiCx<'_, 'gc>, this: This<'gc>) -> Result<(), ApiError> {
    if let Some(this) = this.context(cx) {
        let time = cx.with_webgl(this, webgl::Context::want_back);
        cx.restore_webgl_after(this, time);
    }
    Ok(())
}

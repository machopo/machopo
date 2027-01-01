//! Textures, what a page fills them with, and how they are read.

use std::convert::Infallible;
use std::ops::Range;

use canvas::bitmap::{ImageBitmapOptions, ImageBitmapSourceData, PremultiplyAlpha};
use dom::{ImageForCanvas, NodeRef, SvgForCanvas, WebGlObjectKind, WebGlUnitBinding};
use gfx::PredefinedColorSpace;
use media::LeftPixels;
use webgl::{Array, ArrayKind, Blocks, By, Image, Pixels, Place, Slice, Source, Unpack, Video, gl};

use super::webgl2::slice;
use super::{ApiCx, ApiError, Context, Object, fail, sampler_of, texture_of};
use crate::typed::{ImageBitmapSourceParam, OpFront, ViewTaken, WebGlParameterRet};
use crate::{DomException, ExceptionName};

/// What a page means of an array of its own: it is read where it is, as it is sent.
pub(super) struct Lent<'a, O: OpFront> {
    op: &'a mut O,
    array: &'a ViewTaken<O::Any>,
    /// Which of its bytes. None if there aren't as many.
    bytes: Option<Range<usize>>,
}

impl<'a, O: OpFront> Lent<'a, O> {
    pub(super) fn new(op: &'a mut O, array: &'a ViewTaken<O::Any>, which: Slice) -> Self {
        let bytes = array.bytes(op, which);
        Self { op, array, bytes }
    }

    /// `f` of all that is meant. None if there isn't as much.
    pub(super) fn all<T>(self, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
        let len = self.size()?;
        self.lend(len, f)
    }
}

impl<O: OpFront> Array for Lent<'_, O> {
    fn kind(&self) -> ArrayKind {
        self.array.kind
    }

    fn size(&self) -> Option<usize> {
        self.bytes.as_ref().map(Range::len)
    }

    fn lend<T>(self, len: usize, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
        let Range { start, end } = self.bytes?;
        let end = start.checked_add(len).filter(|last| *last <= end)?;
        self.op.with_view_range(self.array.view, start..end, f)
    }
}

pub(crate) fn create_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let texture = cx.with_webgl(this, webgl::Context::create_texture);
    Ok(cx.create_webgl_object(WebGlObjectKind::Texture(texture)))
}

pub(crate) fn delete_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    texture: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = texture {
        let texture = texture_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_texture(texture)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    texture: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(texture.is_some_and(|texture| {
        let texture = texture_of(cx, texture);
        cx.with_webgl(this, |context| context.is_texture(texture))
    }))
}

pub(crate) fn bind_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let texture = object.map(|object| texture_of(cx, object));
    let unit = cx.with_webgl(this, |context| {
        let is_bound = context.bind_texture(target, texture);
        is_bound.then(|| context.active_unit())
    });
    if let Some(unit) = unit {
        let at = match target {
            gl::TEXTURE_2D => WebGlUnitBinding::Flat,
            gl::TEXTURE_2D_ARRAY => WebGlUnitBinding::Layers,
            gl::TEXTURE_3D => WebGlUnitBinding::Volume,
            _ => WebGlUnitBinding::Cube,
        };
        cx.set_webgl_bound_in(this, unit, at, object);
    }
    Ok(())
}

pub(crate) fn pixel_store_i<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    name: u32,
    value: i32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| context.pixel_store(name, value));
    Ok(())
}

pub(crate) fn get_tex_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let parameter = cx.with_webgl(this, |context| context.tex_parameter(target, name));
    Ok(WebGlParameterRet::Value(parameter))
}

// What a page fills them with.

/// Which pixels a function without layers sets.
fn flat(target: u32, level: i32, [width, height]: [i32; 2]) -> Place {
    Place {
        target,
        level,
        size: [width, height, 1],
        is_deep: false,
    }
}

/// The same of one with layers.
fn deep(target: u32, level: i32, size: [i32; 3]) -> Place {
    Place {
        target,
        level,
        size,
        is_deep: true,
    }
}

/// `texImage2D` and those like it: a function for each kind of thing that has the pixels.
macro_rules! tex_images {
    ($($name:ident($($argument:ident: $kind:ty),*) = $image:expr, $by:expr;)*) => {$(
        pub(crate) mod $name {
            use super::*;

            /// Those of an array: null has none.
            #[expect(clippy::too_many_arguments, reason = "WebGL's")]
            pub(crate) fn in_array<'gc, O: OpFront>(
                op: &mut O,
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                $($argument: $kind,)*
                pixels: Option<&ViewTaken<O::Any>>,
            ) -> Result<(), ApiError> {
                match pixels {
                    Some(pixels) => in_array_from(op, cx, this, $($argument,)* pixels, 0),
                    None => {
                        let pixels = Pixels::<Infallible>::None;
                        cx.with_webgl(this, |context| context.tex_image($image, $by, pixels));
                        Ok(())
                    }
                }
            }

            /// Those from one of its elements on.
            #[expect(clippy::too_many_arguments, reason = "WebGL's")]
            pub(crate) fn in_array_from<'gc, O: OpFront>(
                op: &mut O,
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                $($argument: $kind,)*
                pixels: &ViewTaken<O::Any>,
                offset: i64,
            ) -> Result<(), ApiError> {
                let pixels = Pixels::In(Lent::new(op, pixels, slice(offset, 0)));
                cx.with_webgl(this, |context| context.tex_image($image, $by, pixels));
                Ok(())
            }

            /// Those in the buffer that is bound for that.
            #[expect(clippy::too_many_arguments, reason = "WebGL's")]
            pub(crate) fn in_buffer<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                $($argument: $kind,)*
                offset: i64,
            ) -> Result<(), ApiError> {
                let pixels = Pixels::<Infallible>::InBuffer(offset);
                cx.with_webgl(this, |context| context.tex_image($image, $by, pixels));
                Ok(())
            }

            /// Those of an image, of which a page says how large a part it means.
            #[expect(clippy::too_many_arguments, reason = "WebGL's")]
            pub(crate) fn of_source<'gc, O: OpFront>(
                op: &mut O,
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                $($argument: $kind,)*
                source: ImageBitmapSourceParam<'gc>,
            ) -> Result<(), ApiError> {
                fill_with(op, cx, this, $image, $by, false, source)
            }
        }
    )*};
}

tex_images! {
    tex_image_2d(
        target: u32,
        level: i32,
        internal_format: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        kind: u32
    ) = Image {
        place: flat(target, level, [width, height]),
        format,
        kind,
    }, By::TexImage { internal_format, border };
    tex_sub_image_2d(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32
    ) = Image {
        place: flat(target, level, [width, height]),
        format,
        kind,
    }, By::TexSubImage { at: [x, y, 0] };
    tex_image_3d(
        target: u32,
        level: i32,
        internal_format: i32,
        width: i32,
        height: i32,
        depth: i32,
        border: i32,
        format: u32,
        kind: u32
    ) = Image {
        place: deep(target, level, [width, height, depth]),
        format,
        kind,
    }, By::TexImage { internal_format, border };
    tex_sub_image_3d(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        z: i32,
        width: i32,
        height: i32,
        depth: i32,
        format: u32,
        kind: u32
    ) = Image {
        place: deep(target, level, [width, height, depth]),
        format,
        kind,
    }, By::TexSubImage { at: [x, y, z] };
}

/// `texImage2D` of all of an image.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn tex_image_2d_of<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    internal_format: i32,
    format: u32,
    kind: u32,
    source: ImageBitmapSourceParam<'gc>,
) -> Result<(), ApiError> {
    let image = Image {
        place: flat(target, level, [0; 2]),
        format,
        kind,
    };
    let by = By::TexImage {
        internal_format,
        border: 0,
    };
    fill_with(op, cx, this, image, by, true, source)
}

/// `texSubImage2D` of all of an image.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn tex_sub_image_2d_of<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    x: i32,
    y: i32,
    format: u32,
    kind: u32,
    source: ImageBitmapSourceParam<'gc>,
) -> Result<(), ApiError> {
    let image = Image {
        place: flat(target, level, [0; 2]),
        format,
        kind,
    };
    let by = By::TexSubImage { at: [x, y, 0] };
    fill_with(op, cx, this, image, by, true, source)
}

/// Has a texture have `source` as `image`, which is of its size if it `is_whole`: unless
/// there is something wrong, or nothing in it yet.
fn fill_with<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    mut image: Image,
    by: By,
    is_whole: bool,
    source: ImageBitmapSourceParam<'gc>,
) -> Result<(), ApiError> {
    if !cx.with_webgl(this, |context| context.takes_sources()) {
        return Ok(());
    }
    let video = match source {
        ImageBitmapSourceParam::Node(node) if cx.is_video(node) => Some(cx.video_size(node)),
        _ => None,
    };
    let svg = match source {
        ImageBitmapSourceParam::Node(node) if cx.is_img(node) => match cx.image_for_canvas(node) {
            ImageForCanvas::Svg(svg) => Some((node, svg)),
            _ => None,
        },
        _ => None,
    };
    let data = match &svg {
        Some((_, svg)) if !svg.origin_clean => return Err(of_another_origin(IMG_MESSAGE)),
        Some((img, svg)) => {
            let Some(size) = svg_size(cx, *img, svg)? else {
                fill_with_nothing(cx, this, image, by);
                return Ok(());
            };
            crate::canvas::svg_bitmap_source(cx, *img, svg, size)
        }
        None => crate::canvas::snapshot_bitmap_source(op, cx, source, None).ok(),
    };
    let Some(mut data) = data else {
        // A video that has no picture yet leaves the texture as it is, in Blink.
        if video.flatten().is_none_or(|size| size.is_empty()) {
            fail(cx, this, gl::INVALID_VALUE);
        }
        return Ok(());
    };
    if !data.origin_clean() {
        let message = match source {
            ImageBitmapSourceParam::ImageBitmap(_) => {
                "The ImageBitmap contains cross-origin data, and may not be loaded."
            }
            _ if video.is_some() => {
                "The video element contains cross-origin data, and may not be loaded."
            }
            ImageBitmapSourceParam::Node(node) if cx.is_img(node) => IMG_MESSAGE,
            _ => "Tainted canvases may not be loaded.",
        };
        return Err(of_another_origin(message));
    }
    let unpack = cx.with_webgl(this, |context| context.takes_source(&image, by));
    let Some(mut unpack) = unpack else {
        return Ok(());
    };
    // Taking its pixels is when that may be found out.
    let other = match source {
        ImageBitmapSourceParam::Node(node) => cx.webgl_context(node),
        ImageBitmapSourceParam::Offscreen(canvas) => cx.webgl_context(canvas),
        _ => None,
    };
    if other.is_some_and(|other| cx.with_webgl(other, |context| context.is_lost())) {
        fail(cx, this, gl::INVALID_OPERATION);
        return Ok(());
    }
    if let ImageBitmapSourceData::Pixels {
        data: pixels,
        size,
        premultiplied,
        ..
    } = &mut data
    {
        if let ImageBitmapSourceParam::ImageBitmap(_) = source {
            // It is as its page had it made.
            unpack = Unpack {
                is_flipped: false,
                is_premultiplied: *premultiplied,
                ..unpack
            };
        } else if video.is_some() {
            // No picture has alpha: it is the same either way.
            *premultiplied = unpack.is_premultiplied;
            // It is as large as its pixels are many, and not as it is shown.
            if let Some(decoded) = pixels.decoded {
                *size = (decoded.width, decoded.height);
            }
        }
    }
    // Nothing else has one: an `ImageBitmap` of a video has pixels of its own.
    if let ImageBitmapSourceData::Pixels { data, .. } = &data
        && let Some(video) = left_video(data)
    {
        let mut image = image;
        if is_whole {
            let size = video.rotation.turned(video.size);
            image.place.size = [size.width.cast_signed(), size.height.cast_signed(), 1];
        }
        if cx.with_webgl(this, |context| {
            context.tex_image_of_video(&image, by, &video)
        }) {
            return Ok(());
        }
    }
    // What the GPU process has for a canvas stays there, as it does for an `ImageBitmap` of
    // one: always of sRGB, and multiplied by its alpha.
    if let ImageBitmapSourceData::Pixels {
        data,
        size: (width, height),
        ..
    } = &data
        && data.is_on_gpu()
    {
        let mut image = image;
        if is_whole {
            image.place.size = [width.cast_signed(), height.cast_signed(), 1];
        }
        if cx.with_webgl(this, |context| {
            context.tex_image_of_canvas(&image, by, data, &unpack)
        }) {
            return Ok(());
        }
    }
    let is_of_file = match source {
        ImageBitmapSourceParam::Node(node) => video.is_some() || cx.is_img(node),
        _ => false,
    };
    let options = ImageBitmapOptions {
        premultiply_alpha: if unpack.is_premultiplied {
            PremultiplyAlpha::Premultiply
        } else {
            PremultiplyAlpha::None
        },
        color_space: if is_of_file && unpack.keeps_files_colors {
            // As they are decoded.
            PredefinedColorSpace::Srgb
        } else {
            unpack.color_space
        },
        ..Default::default()
    };
    let document = cx.webgl_document(this);
    let bitmap = cx.lend_frame_layout(document, |layout| layout.image_bitmap(data, options));
    let bitmap = bitmap.flatten();
    let pixels = bitmap.as_ref().and_then(|bitmap| {
        let (width, height) = bitmap.size;
        let side = |side| i32::try_from(side).ok();
        Some((side(width)?, side(height)?, bitmap.image.pixels()?))
    });
    let Some((width, height, pixels)) = pixels else {
        fail(cx, this, gl::INVALID_VALUE);
        return Ok(());
    };
    if is_whole {
        image.place.size = [width, height, 1];
    }
    let source = Source {
        width,
        height,
        pixels: &pixels,
        is_flipped: unpack.is_flipped,
    };
    cx.with_webgl(this, |context| context.tex_image_of(image, by, source));
    Ok(())
}

/// The picture that `image` is, for the GPU to make a texture of it.
fn left_video(image: &gfx::ImageData) -> Option<Video<'_>> {
    let picture = media::left_picture(image)?;
    Some(Video {
        image,
        size: picture.size,
        rotation: picture.rotation,
        color_space: picture.color_space,
        planes: match picture.pixels {
            LeftPixels::InMemory(planes) => Some(planes.map(|plane| plane.rows().collect())),
            LeftPixels::OnGpu(_) => None,
        },
    })
}

const IMG_MESSAGE: &str = "The image element contains cross-origin data, and may not be loaded.";

fn of_another_origin(message: &str) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::Security,
        message: message.into(),
    })
}

/// How large a texture of `svg`, which is `img`'s, is: as the element, whatever the file says.
/// None if neither says how large it is: it isn't what an `<img>` is then (Blink's
/// `TexImageHelperHTMLImageElement`, and Khronos' tests).
fn svg_size<'gc>(
    cx: &ApiCx<'_, 'gc>,
    img: NodeRef<'gc>,
    svg: &SvgForCanvas,
) -> Result<Option<(u32, u32)>, ApiError> {
    use dom::names::local::{HEIGHT, WIDTH};
    let size = (
        crate::image::width(cx, img)?,
        crate::image::height(cx, img)?,
    );
    let is_given = |name| cx.attribute_value_by_id(img, name).is_some();
    let default = if is_given(WIDTH) || is_given(HEIGHT) {
        crate::canvas::size_f(size)
    } else {
        gfx::SizeF::default()
    };
    let is_some = !svg.natural.concrete_size(default).is_empty();
    Ok(is_some.then_some(size))
}

/// Has a texture be of no size, for an image that is of none: an error besides.
fn fill_with_nothing<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, mut image: Image, by: By) {
    let is_taken = cx.with_webgl(this, |context| {
        if context.takes_source(&image, by).is_none() {
            return false;
        }
        if !image.place.is_deep {
            image.place.size = [0, 0, 1];
            let internal_format = match by {
                By::TexImage {
                    internal_format, ..
                } => internal_format,
                By::TexSubImage { .. } => image.format.cast_signed(),
            };
            let by = By::TexImage {
                internal_format,
                border: 0,
            };
            context.tex_image(image, by, Pixels::<Infallible>::None);
        }
        true
    });
    if is_taken {
        fail(cx, this, gl::INVALID_VALUE);
    }
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn copy_tex_image_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    internal_format: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    border: i32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        let place = flat(target, level, [width, height]);
        context.copy_tex_image(place, internal_format, [x, y], border);
    });
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn copy_tex_sub_image_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    to_x: i32,
    to_y: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        let place = flat(target, level, [width, height]);
        context.copy_tex_sub_image(place, [to_x, to_y, 0], [x, y]);
    });
    Ok(())
}

/// `copyTexSubImage3D`: to one layer.
#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn copy_tex_sub_image_3d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    to_x: i32,
    to_y: i32,
    to_z: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        let place = deep(target, level, [width, height, 1]);
        context.copy_tex_sub_image(place, [to_x, to_y, to_z], [x, y]);
    });
    Ok(())
}

/// `compressedTexImage2D` and those like it, by where the blocks are.
macro_rules! compressed_tex_images {
    ($($name:ident($($argument:ident: $kind:ty),*) = |$context:ident, $blocks:ident| $f:expr;)*) => {$(
        pub(crate) mod $name {
            use super::*;

            #[expect(clippy::too_many_arguments, reason = "WebGL's")]
            pub(crate) fn in_array<'gc, O: OpFront>(
                op: &mut O,
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                $($argument: $kind,)*
                blocks: &ViewTaken<O::Any>,
            ) -> Result<(), ApiError> {
                in_array_from(op, cx, this, $($argument,)* blocks, 0, 0)
            }

            /// Those from one of its elements on, and of how many: all others, if 0.
            #[expect(clippy::too_many_arguments, reason = "WebGL's")]
            pub(crate) fn in_array_from<'gc, O: OpFront>(
                op: &mut O,
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                $($argument: $kind,)*
                blocks: &ViewTaken<O::Any>,
                offset: u32,
                length: u32,
            ) -> Result<(), ApiError> {
                let $blocks = Blocks::In(Lent::new(op, blocks, slice(offset.into(), length)));
                cx.with_webgl(this, |$context| $f);
                Ok(())
            }

            /// So many bytes in the buffer that is bound for that.
            #[expect(clippy::too_many_arguments, reason = "WebGL's")]
            pub(crate) fn in_buffer<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                $($argument: $kind,)*
                size: i32,
                offset: i64,
            ) -> Result<(), ApiError> {
                let $blocks = Blocks::<Infallible>::InBuffer { size, offset };
                cx.with_webgl(this, |$context| $f);
                Ok(())
            }
        }
    )*};
}

compressed_tex_images! {
    compressed_tex_image_2d(
        target: u32,
        level: i32,
        internal_format: u32,
        width: i32,
        height: i32,
        border: i32
    ) = |context, blocks| {
        let place = flat(target, level, [width, height]);
        context.compressed_tex_image(place, internal_format, border, blocks);
    };
    compressed_tex_sub_image_2d(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32
    ) = |context, blocks| {
        let place = flat(target, level, [width, height]);
        context.compressed_tex_sub_image(place, [x, y, 0], format, blocks);
    };
    compressed_tex_image_3d(
        target: u32,
        level: i32,
        internal_format: u32,
        width: i32,
        height: i32,
        depth: i32,
        border: i32
    ) = |context, blocks| {
        let place = deep(target, level, [width, height, depth]);
        context.compressed_tex_image(place, internal_format, border, blocks);
    };
    compressed_tex_sub_image_3d(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        z: i32,
        width: i32,
        height: i32,
        depth: i32,
        format: u32
    ) = |context, blocks| {
        let place = deep(target, level, [width, height, depth]);
        context.compressed_tex_sub_image(place, [x, y, z], format, blocks);
    };
}

// How they are read, if not as they say themselves.

pub(crate) fn create_sampler<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let sampler = cx.with_webgl(this, webgl::Context::create_sampler);
    Ok(cx.create_webgl_object(WebGlObjectKind::Sampler(sampler)))
}

pub(crate) fn delete_sampler<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sampler: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = sampler {
        let sampler = sampler_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_sampler(sampler)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_sampler<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sampler: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(sampler.is_some_and(|sampler| {
        let sampler = sampler_of(cx, sampler);
        cx.with_webgl(this, |context| context.is_sampler(sampler))
    }))
}

pub(crate) fn bind_sampler<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    unit: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let sampler = object.map(|object| sampler_of(cx, object));
    if cx.with_webgl(this, |context| context.bind_sampler(unit, sampler))
        && let Ok(unit) = usize::try_from(unit)
    {
        cx.set_webgl_bound_in(this, unit, WebGlUnitBinding::Sampler, object);
    }
    Ok(())
}

pub(crate) fn sampler_parameter_i<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sampler: Object<'gc>,
    name: u32,
    value: i32,
) -> Result<(), ApiError> {
    let sampler = sampler_of(cx, sampler);
    cx.with_webgl(this, |context| {
        context.sampler_parameter_i(sampler, name, value);
    });
    Ok(())
}

pub(crate) fn sampler_parameter_f<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sampler: Object<'gc>,
    name: u32,
    value: f32,
) -> Result<(), ApiError> {
    let sampler = sampler_of(cx, sampler);
    cx.with_webgl(this, |context| {
        context.sampler_parameter_f(sampler, name, value);
    });
    Ok(())
}

pub(crate) fn get_sampler_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sampler: Object<'gc>,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let sampler = sampler_of(cx, sampler);
    let parameter = cx.with_webgl(this, |context| context.sampler_parameter(sampler, name));
    Ok(WebGlParameterRet::Value(parameter))
}

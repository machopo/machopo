//! A context's textures, and what a page fills them with (Blink's `WebGLTexture`).

use std::cell::Cell;
use std::convert::Infallible;

use gfx::PredefinedColorSpace;
use protocol::webgl::{Data, Extension, Numbers, Part, PixelStoreParams, Texels, TextureId};

use crate::formats::{ArrayKind, Formats, is_depth};
use crate::object::Object;
use crate::parameter::{Kind, offset_of};
use crate::pixels::{Change, Layout, Piece, Rows, from_rgba, premultiply};
use crate::{Command, Context, Parameter, gl};

/// A `WebGLTexture`.
pub struct Texture {
    object: Object,
    /// The target that it was first bound to, which stays its own.
    target: Cell<Option<u32>>,
}

impl Texture {
    pub(crate) fn object(&self) -> &Object {
        &self.object
    }

    pub(crate) fn id(&self) -> TextureId {
        TextureId(self.object.number)
    }

    pub(crate) fn target(&self) -> Option<u32> {
        self.target.get()
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

/// How textures are bound: which, by their numbers, as the DOM's objects keep them.
#[derive(Default)]
pub(crate) struct Units {
    /// Whose textures a page binds and changes.
    active: usize,
    /// Those of each till the last that had one, in the order of [`Units::index`].
    units: Vec<[Option<TextureId>; 4]>,
}

impl Units {
    /// Where a unit has the texture of `target`, if there are such ones.
    fn index(target: u32) -> Option<usize> {
        Some(match target {
            gl::TEXTURE_2D => 0,
            gl::TEXTURE_CUBE_MAP => 1,
            gl::TEXTURE_3D => 2,
            gl::TEXTURE_2D_ARRAY => 3,
            _ => return None,
        })
    }

    fn bound(&self, target: u32) -> Option<TextureId> {
        *self.units.get(self.active)?.get(Self::index(target)?)?
    }

    fn bind(&mut self, target: u32, texture: Option<TextureId>) {
        if self.units.len() <= self.active {
            let len = self.active.saturating_add(1);
            self.units.resize(len, [None; 4]);
        }
        let unit = self.units.get_mut(self.active);
        if let Some(bound) = unit.and_then(|unit| unit.get_mut(Self::index(target)?)) {
            *bound = texture;
        }
    }

    fn unbind(&mut self, texture: TextureId) {
        for bound in self.units.iter_mut().flatten() {
            if *bound == Some(texture) {
                *bound = None;
            }
        }
    }
}

/// How a page has the pixels in its arrays (`pixelStorei`).
#[derive(Clone, Copy)]
pub(crate) struct PixelStore {
    /// Those that it reads.
    pub(crate) pack: PixelStoreParams,
    /// Those that a texture is to have, in its buffers too.
    pub(crate) unpack: PixelStoreParams,
    /// It has a texture's last row first, for which OpenGL has the first at the bottom.
    pub(crate) is_flipped: bool,
    /// Its pixels are to be multiplied by their alpha.
    is_premultiplied: bool,
    /// Whether an image is taken as the browser shows it.
    pub(crate) colorspace_conversion: u32,
}

impl Default for PixelStore {
    fn default() -> Self {
        let params = PixelStoreParams {
            alignment: 4,
            row_length: 0,
            image_height: 0,
            skip_pixels: 0,
            skip_rows: 0,
            skip_images: 0,
        };
        Self {
            pack: params,
            unpack: params,
            is_flipped: false,
            is_premultiplied: false,
            colorspace_conversion: gl::BROWSER_DEFAULT_WEBGL,
        }
    }
}

impl PixelStore {
    /// The one of OpenGL's numbers that `name` is.
    fn number(&mut self, name: u32, is_2: bool) -> Option<&mut i32> {
        let Self { pack, unpack, .. } = self;
        Some(match name {
            gl::PACK_ALIGNMENT => &mut pack.alignment,
            gl::UNPACK_ALIGNMENT => &mut unpack.alignment,
            _ if !is_2 => return None,
            gl::PACK_ROW_LENGTH => &mut pack.row_length,
            gl::PACK_SKIP_PIXELS => &mut pack.skip_pixels,
            gl::PACK_SKIP_ROWS => &mut pack.skip_rows,
            gl::UNPACK_IMAGE_HEIGHT => &mut unpack.image_height,
            gl::UNPACK_ROW_LENGTH => &mut unpack.row_length,
            gl::UNPACK_SKIP_IMAGES => &mut unpack.skip_images,
            gl::UNPACK_SKIP_PIXELS => &mut unpack.skip_pixels,
            gl::UNPACK_SKIP_ROWS => &mut unpack.skip_rows,
            _ => return None,
        })
    }

    /// How a texture's pixels are where the page has them: of one without layers, nothing
    /// about these counts.
    fn unpack_params(&self, is_deep: bool) -> PixelStoreParams {
        let params = self.unpack;
        if is_deep {
            return params;
        }
        PixelStoreParams {
            image_height: 0,
            skip_images: 0,
            ..params
        }
    }
}

/// Which pixels of a texture a page sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub target: u32,
    pub level: i32,
    /// Across, down and in layers.
    pub size: [i32; 3],
    /// It is of those that have layers, by a function for these: else there is one.
    pub is_deep: bool,
}

/// The same, and as what it has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image {
    pub place: Place,
    pub format: u32,
    /// How the parts of a pixel are: WebGL's `type`.
    pub kind: u32,
}

/// Which of WebGL's functions sets them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// `texImage2D` and `texImage3D`: they are all that the texture's level has.
    TexImage { internal_format: i32, border: i32 },
    /// `texSubImage2D` and `texSubImage3D`: they are from a place in it on.
    TexSubImage { at: [i32; 3] },
}

/// Where a page has pixels for a texture, or the blocks that they are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pixels<A> {
    /// Nowhere: they are 0.
    None,
    In(A),
    /// In the buffer that is bound for that, from so many bytes on.
    InBuffer(i64),
}

/// An array of a page's, from where it means on.
pub trait Array {
    fn kind(&self) -> ArrayKind;
    /// How many bytes are meant: all from there on, if the page doesn't say. None if there
    /// aren't as many.
    fn size(&self) -> Option<usize>;
    /// `f` of the first `len` of them. None if there aren't as many.
    fn lend<T>(self, len: usize, f: impl FnOnce(&[u8]) -> T) -> Option<T>;
}

/// Where a page has none: what it gives is in a buffer.
impl Array for Infallible {
    fn kind(&self) -> ArrayKind {
        match *self {}
    }

    fn size(&self) -> Option<usize> {
        match *self {}
    }

    fn lend<T>(self, _: usize, _: impl FnOnce(&[u8]) -> T) -> Option<T> {
        match self {}
    }
}

/// The one format that a page may give a texture's pixels as in an array but not as an image.
const RGB10_A2UI: i32 = gl::RGB10_A2UI.cast_signed();

/// An image that a page gives a texture, rather than an array (`TexImageSource`).
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    pub width: i32,
    pub height: i32,
    /// Of RGBA, a byte each, one after another with nothing between them: the top row is the
    /// first. Their alpha is as [`Unpack`] says.
    pub pixels: &'a [u8],
    /// The texture's first row is the image's last.
    pub is_flipped: bool,
}

/// How a page wants what it gives a texture to be taken (`pixelStorei`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unpack {
    pub is_flipped: bool,
    /// Its colors are to be multiplied by its alpha, and else not to be.
    pub is_premultiplied: bool,
    /// Its colors are to stand for those of this one.
    pub color_space: PredefinedColorSpace,
    /// But those of a file, which an image or a video is of, are to be as they are in it.
    pub keeps_files_colors: bool,
}

impl Context {
    /// `createTexture`.
    pub fn create_texture(&mut self) -> Texture {
        let delete = |number| Command::DeleteTexture {
            texture: TextureId(number),
        };
        let texture = Texture {
            object: Object::new(self, delete),
            target: Cell::new(None),
        };
        self.run(&Command::CreateTexture {
            texture: texture.id(),
        });
        texture
    }

    /// `deleteTexture`. Whether it is deleted now, and wasn't: no unit has it any more, and
    /// nor has the framebuffer that is bound.
    pub fn delete_texture(&mut self, texture: &Texture) -> bool {
        let is_deleted = self.delete(&texture.object);
        if is_deleted {
            self.units.unbind(texture.id());
        }
        is_deleted
    }

    /// `isTexture`: it is none before it is bound for the first time.
    pub fn is_texture(&self, texture: &Texture) -> bool {
        self.has(&texture.object) && texture.target.get().is_some()
    }

    /// Which of its units a page's calls are about (`activeTexture`), from 0 on.
    pub fn active_unit(&self) -> usize {
        self.units.active
    }

    /// `activeTexture`. Whether there is that one.
    pub(crate) fn set_active_unit(&mut self, unit: u32) -> bool {
        let count = usize::try_from(self.limits.max_combined_texture_image_units).unwrap_or(0);
        let index = unit.checked_sub(gl::TEXTURE0);
        let index = index.and_then(|index| usize::try_from(index).ok());
        let Some(index) = index.filter(|index| *index < count) else {
            self.fail(gl::INVALID_ENUM);
            return false;
        };
        self.units.active = index;
        true
    }

    /// `bindTexture`. Whether `target` has `texture` now, in the unit that is active.
    pub fn bind_texture(&mut self, target: u32, texture: Option<&Texture>) -> bool {
        if let Some(texture) = texture
            && !self.may_use(&texture.object, gl::INVALID_OPERATION)
        {
            return false;
        }
        if !self.is_texture_target(target) {
            self.fail(gl::INVALID_ENUM);
            return false;
        }
        if let Some(texture) = texture {
            if texture.target().is_some_and(|first| first != target) {
                self.fail(gl::INVALID_OPERATION);
                return false;
            }
            texture.target.set(Some(target));
        }
        let texture = texture.map(Texture::id);
        self.units.bind(target, texture);
        self.run(&Command::BindTexture { target, texture });
        !self.is_lost()
    }

    /// Whether a texture can be bound to `target`.
    fn is_texture_target(&self, target: u32) -> bool {
        match target {
            gl::TEXTURE_2D | gl::TEXTURE_CUBE_MAP => true,
            _ => self.is_2() && is_deep(target),
        }
    }

    /// Whether there is a texture to change that is bound to `target`, which is wrong if
    /// not: OpenGL has one for where there is none.
    pub(crate) fn has_texture(&mut self, target: u32) -> bool {
        let error = if !self.is_texture_target(target) {
            gl::INVALID_ENUM
        } else if self.units.bound(target).is_none() {
            gl::INVALID_OPERATION
        } else {
            return !self.is_lost();
        };
        self.fail(error);
        false
    }

    /// The same for `texStorage2D`, and for `texStorage3D` if it `is_deep`.
    pub(crate) fn may_have_storage(&mut self, target: u32, is_deep: bool) -> bool {
        self.has_texture(if self::is_deep(target) == is_deep {
            target
        } else {
            0
        })
    }

    /// As [`has_texture`](Self::has_texture), one with an image that `place` names: a cube
    /// has six.
    pub(crate) fn has_image(&mut self, place: &Place) -> bool {
        self.has_texture(match place.target {
            target if is_deep(target) == place.is_deep => match target {
                gl::TEXTURE_CUBE_MAP_POSITIVE_X..=gl::TEXTURE_CUBE_MAP_NEGATIVE_Z => {
                    gl::TEXTURE_CUBE_MAP
                }
                // All of its images at once.
                gl::TEXTURE_CUBE_MAP => 0,
                target => target,
            },
            _ => 0,
        })
    }

    /// As [`has_image`](Self::has_image), one that a page may fill: from the buffer that is
    /// bound for that, or if there is none from what it has itself.
    pub(crate) fn may_fill(&mut self, place: &Place, is_from_buffer: bool) -> bool {
        self.has_pixel_buffer(|bound| bound.unpack, is_from_buffer) && self.has_image(place)
    }

    /// What a page is told a texture's `name` as, and a sampler's, if `texParameteri` sets
    /// it: else that is wrong. ANGLE has more.
    pub(crate) fn tex_parameter_kind(&mut self, name: u32) -> Option<Kind> {
        Some(match name {
            gl::TEXTURE_MAG_FILTER
            | gl::TEXTURE_MIN_FILTER
            | gl::TEXTURE_WRAP_S
            | gl::TEXTURE_WRAP_T => Kind::Enum,
            gl::TEXTURE_COMPARE_FUNC | gl::TEXTURE_COMPARE_MODE | gl::TEXTURE_WRAP_R
                if self.is_2() =>
            {
                Kind::Enum
            }
            gl::DEPTH_STENCIL_TEXTURE_MODE => {
                return self
                    .needs(Extension::WebglStencilTexturing)
                    .then_some(Kind::Enum);
            }
            gl::TEXTURE_BASE_LEVEL | gl::TEXTURE_MAX_LEVEL if self.is_2() => Kind::Number,
            gl::TEXTURE_MAX_LOD | gl::TEXTURE_MIN_LOD if self.is_2() => Kind::Float,
            gl::TEXTURE_MAX_ANISOTROPY => {
                return self
                    .needs(Extension::ExtTextureFilterAnisotropic)
                    .then_some(Kind::Float);
            }
            _ => {
                self.fail(gl::INVALID_ENUM);
                return None;
            }
        })
    }

    /// `getTexParameter`.
    pub fn tex_parameter(&mut self, target: u32, name: u32) -> Parameter {
        if !self.has_texture(target) {
            return Parameter::None;
        }
        let kind = match name {
            // What `texStorage2D` says.
            gl::TEXTURE_IMMUTABLE_FORMAT if self.is_2() => Some(Kind::Bool),
            gl::TEXTURE_IMMUTABLE_LEVELS if self.is_2() => Some(Kind::Enum),
            _ => self.tex_parameter_kind(name),
        };
        kind.map_or(Parameter::None, |kind| {
            self.asked(Numbers::OfTexture { target, name }, &kind)
        })
    }

    /// `pixelStorei`: how the page has its pixels from now on, which the GPU process needn't
    /// know.
    pub fn pixel_store(&mut self, name: u32, value: i32) {
        if self.is_lost() {
            return;
        }
        let is_2 = self.is_2();
        let store = &mut self.pixel_store;
        let is_right = match name {
            gl::UNPACK_FLIP_Y_WEBGL => {
                store.is_flipped = value != 0;
                true
            }
            gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL => {
                store.is_premultiplied = value != 0;
                true
            }
            gl::UNPACK_COLORSPACE_CONVERSION_WEBGL => {
                let value = value.cast_unsigned();
                let is_one = matches!(value, gl::NONE | gl::BROWSER_DEFAULT_WEBGL);
                if is_one {
                    store.colorspace_conversion = value;
                }
                is_one
            }
            _ => {
                let Some(number) = store.number(name, is_2) else {
                    return self.fail(gl::INVALID_ENUM);
                };
                let is_one = match name {
                    gl::PACK_ALIGNMENT | gl::UNPACK_ALIGNMENT => matches!(value, 1 | 2 | 4 | 8),
                    _ => value >= 0,
                };
                if is_one {
                    *number = value;
                }
                is_one
            }
        };
        if !is_right {
            self.fail(gl::INVALID_VALUE);
        }
    }

    /// `getParameter`'s of what [`pixel_store`](Self::pixel_store) set, and of the unit that
    /// is active.
    pub(crate) fn kept_parameter(&mut self, name: u32) -> Option<Parameter> {
        let is_2 = self.is_2();
        let store = &mut self.pixel_store;
        Some(match name {
            gl::ACTIVE_TEXTURE => {
                let unit = u32::try_from(self.units.active).unwrap_or(u32::MAX);
                Parameter::Enum(gl::TEXTURE0.saturating_add(unit))
            }
            gl::UNPACK_FLIP_Y_WEBGL => Parameter::Bool(store.is_flipped),
            gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL => Parameter::Bool(store.is_premultiplied),
            gl::UNPACK_COLORSPACE_CONVERSION_WEBGL => Parameter::Enum(store.colorspace_conversion),
            _ => Parameter::Number(*store.number(name, is_2)?),
        })
    }

    /// `texImage2D`, `texSubImage2D` and those of three dimensions, as `by` says, of what the
    /// page has in an array or in a buffer.
    pub fn tex_image<A: Array>(&mut self, image: Image, by: By, pixels: Pixels<A>) {
        if !self.may_fill(&image.place, matches!(pixels, Pixels::InBuffer(_))) {
            return;
        }
        if let Err(error) = self.send_pixels(&image, by, pixels) {
            self.fail(error);
        }
    }

    /// What [`tex_image`](Self::tex_image) does, or which error it is.
    fn send_pixels<A: Array>(
        &mut self,
        image: &Image,
        by: By,
        pixels: Pixels<A>,
    ) -> Result<(), u32> {
        let (place, store) = (&image.place, self.pixel_store);
        let is_changed = store.is_flipped || store.is_premultiplied;
        let may_change = match &pixels {
            Pixels::None => true,
            Pixels::In(_) => !place.is_deep,
            Pixels::InBuffer(_) => false,
        };
        if is_changed && !may_change {
            return Err(gl::INVALID_OPERATION);
        }
        self.has_internal_format(by)?;
        let pixel = self.bytes_of_a_pixel(image)?;
        let is_none = matches!(pixels, Pixels::None);
        if is_depth(image.format) && !self.is_2() {
            // Those are only drawn to, and only the first level of one is there for that.
            let is_sub_image = matches!(by, By::TexSubImage { .. });
            if is_sub_image || place.level > 0 || !is_none {
                return Err(gl::INVALID_OPERATION);
            }
        }
        if is_none && matches!(by, By::TexSubImage { .. }) {
            return Err(gl::INVALID_VALUE);
        }
        by.has_place()?;
        let params = store.unpack_params(place.is_deep);
        let array = match pixels {
            Pixels::None => {
                self.run(&command(image, by, Part::All, Texels::Zeros));
                return Ok(());
            }
            Pixels::InBuffer(offset) => {
                let offset = offset_of(offset)?;
                let pixels = Texels::InBuffer { offset, params };
                self.run(&command(image, by, Part::All, pixels));
                return Ok(());
            }
            Pixels::In(array) => array,
        };
        if !array.kind().holds(image.kind) {
            return Err(gl::INVALID_OPERATION);
        }
        let Some(size) = self.size_of(place) else {
            self.run(&command(image, by, Part::All, by.nothing()));
            return Ok(());
        };
        // Of layers, no more rows are meant than there are from one to the next.
        let rows = i64::from(params.skip_rows).saturating_add(place.size[1].into());
        let has_rows = match params.image_height {
            0 => params.skip_rows == 0,
            of_layer => rows <= of_layer.into(),
        };
        if place.is_deep && !has_rows {
            return Err(gl::INVALID_OPERATION);
        }
        let layout = Layout::new(pixel, size, &params).ok_or(gl::INVALID_OPERATION)?;
        let layout = if store.is_flipped {
            layout.flipped()
        } else {
            layout
        };
        let change = if store.is_premultiplied {
            premultiply(image.format, image.kind)
        } else {
            Change::Nothing
        };
        let sent = array.lend(layout.len, |bytes| {
            let rows = Rows {
                bytes,
                layout,
                change,
            };
            self.send_rows(image, by, &rows);
        });
        // It is too short.
        sent.ok_or(gl::INVALID_OPERATION)
    }

    /// How wide and high a texture of `target` can be, or the one that `target` is a side of.
    pub(crate) fn largest_side(&self, target: u32) -> i32 {
        match target {
            gl::TEXTURE_CUBE_MAP
            | gl::TEXTURE_CUBE_MAP_POSITIVE_X..=gl::TEXTURE_CUBE_MAP_NEGATIVE_Z => {
                self.limits.max_cube_map_texture_size
            }
            gl::TEXTURE_3D => {
                let limits = self.limits_2.as_ref();
                limits.map_or(0, |limits| limits.max_3d_texture_size)
            }
            _ => self.limits.max_texture_size,
        }
    }

    /// How large `place` is. None if no texture is so large, or a side of it is less than 0,
    /// which ANGLE finds: there are no pixels to look for then.
    pub(crate) fn size_of(&self, place: &Place) -> Option<[usize; 3]> {
        let side = self.largest_side(place.target);
        let layers = match (&self.limits_2, place.target) {
            (_, gl::TEXTURE_3D) => side,
            (Some(limits), gl::TEXTURE_2D_ARRAY) => limits.max_array_texture_layers,
            _ => 1,
        };
        let of = |size: i32, most| {
            let size = Some(size).filter(|size| *size <= most)?;
            usize::try_from(size).ok()
        };
        let [width, height, depth] = place.size;
        Some([of(width, side)?, of(height, side)?, of(depth, layers)?])
    }

    /// Whether a page may give images at all. Not while a buffer is bound for what is given,
    /// which is an error before any of an image's own, or if the context is lost.
    pub fn takes_sources(&mut self) -> bool {
        !self.is_lost() && self.has_pixel_buffer(|bound| bound.unpack, false)
    }

    /// How to take an image that is to be `image`, whose size needn't be known. None if it
    /// can't be, which is an error, or the context is lost. It
    /// [`takes_sources`](Self::takes_sources).
    pub fn takes_source(&mut self, image: &Image, by: By) -> Option<Unpack> {
        if !self.has_image(&image.place) {
            return None;
        }
        if let Err(error) = self.may_be_source(image, by) {
            self.fail(error);
            return None;
        }
        Some(Unpack {
            is_flipped: self.pixel_store.is_flipped,
            is_premultiplied: self.pixel_store.is_premultiplied,
            color_space: self.color_spaces.unpack,
            keeps_files_colors: self.pixel_store.colorspace_conversion == gl::NONE,
        })
    }

    fn may_be_source(&self, image: &Image, by: By) -> Result<(), u32> {
        self.has_internal_format(by)?;
        if let By::TexImage {
            internal_format: RGB10_A2UI,
            ..
        } = by
        {
            return Err(gl::INVALID_VALUE);
        }
        let is_depth = is_depth(image.format);
        if !self.formats().is_kind_of_source(image.kind) || is_depth && self.is_2() {
            return Err(gl::INVALID_ENUM);
        }
        self.bytes_of_a_pixel(image)?;
        if is_depth {
            return Err(gl::INVALID_OPERATION);
        }
        Ok(())
    }

    /// As [`tex_image`](Self::tex_image) of an image, which may be one ([`takes_source`]).
    ///
    /// [`takes_source`]: Self::takes_source
    pub fn tex_image_of(&mut self, mut image: Image, by: By, source: Source<'_>) {
        if image.kind == gl::UNSIGNED_INT_10F_11F_11F_REV {
            // Which a driver packs as well.
            image.kind = gl::FLOAT;
        }
        let rows = by
            .has_place()
            .and_then(|()| self.source_rows(&image, source));
        match rows {
            Ok(rows) => self.send_rows(&image, by, &rows),
            Err(error) => self.fail(error),
        }
    }

    /// Those of `source` that are `image`, or which error it is.
    fn source_rows<'a>(&self, image: &Image, source: Source<'a>) -> Result<Rows<'a>, u32> {
        let side = |side| usize::try_from(side).map_err(|_| gl::INVALID_VALUE);
        let (width, height) = (side(source.width)?, side(source.height)?);
        let len = width.saturating_mul(height).saturating_mul(4);
        if len == 0 || len != source.pixels.len() {
            return Err(gl::INVALID_VALUE);
        }
        let [across, down, layers] = image.place.size;
        let wanted = [side(across)?, side(down)?, side(layers)?];
        let params = self.pixel_store.unpack_params(image.place.is_deep);
        let layout = Layout::of_source([width, height], wanted, &params, source.is_flipped);
        Ok(Rows {
            bytes: source.pixels,
            layout: layout.ok_or(gl::INVALID_OPERATION)?,
            change: from_rgba(image.format, image.kind),
        })
    }

    /// Has a texture have `rows` by `by`, as many at a time as go in one command.
    fn send_rows(&mut self, image: &Image, by: By, rows: &Rows<'_>) {
        let pieces = rows.layout.pieces();
        let mut scratch = Vec::new();
        let Some((last, before)) = pieces.split_last() else {
            // Which may be wrong, and is nothing to be copied else.
            return self.run(&command(image, by, Part::All, by.nothing()));
        };
        if before.is_empty() {
            let pixels = Texels::Here(Data(rows.get(last, &mut scratch)));
            return self.run(&command(image, by, Part::All, pixels));
        }
        let (at, others) = match by {
            By::TexImage { .. } => {
                // Room for it first, if there is any.
                self.run(&command(image, by, Part::First, Texels::Zeros));
                ([0; 3], &pieces[..])
            }
            By::TexSubImage { at } => {
                // The last of it: if there is room for that, there is for all of it.
                let pixels = rows.get(last, &mut scratch);
                self.run(&part_of(image, at, Part::First, last, pixels));
                (at, before)
            }
        };
        for piece in others {
            let pixels = rows.get(piece, &mut scratch);
            self.run(&part_of(image, at, Part::Next, piece, pixels));
        }
    }

    pub(crate) fn formats(&self) -> Formats {
        Formats {
            on: self.extensions.on,
            is_2: self.is_2(),
        }
    }

    /// Whether a page can have a texture be of the format that `by` says, or which error it
    /// is.
    fn has_internal_format(&self, by: By) -> Result<(), u32> {
        let By::TexImage {
            internal_format, ..
        } = by
        else {
            return Ok(());
        };
        let format = internal_format.cast_unsigned();
        if self.is_compressed(format) {
            Err(gl::INVALID_OPERATION)
        } else if self.formats().is_internal(format) {
            Ok(())
        } else {
            Err(gl::INVALID_VALUE)
        }
    }

    /// How many bytes a pixel of `image` has, if a page may have such ones: else which error
    /// it is.
    fn bytes_of_a_pixel(&self, image: &Image) -> Result<usize, u32> {
        let (formats, Image { format, kind, .. }) = (self.formats(), *image);
        if !formats.is_format(format) || !formats.is_kind(kind) {
            return Err(gl::INVALID_ENUM);
        }
        formats
            .bytes_of_a_pixel(format, kind)
            .ok_or(gl::INVALID_OPERATION)
    }

    /// `copyTexImage2D`, of what is drawn from `x` and `y` on.
    pub fn copy_tex_image(
        &mut self,
        place: Place,
        internal_format: u32,
        [x, y]: [i32; 2],
        border: i32,
    ) {
        self.end_local_storage();
        if !self.has_image(&place) {
            return;
        }
        if !self.formats().is_to_copy(internal_format) {
            return self.fail(gl::INVALID_ENUM);
        }
        let [width, height, _] = place.size;
        self.run(&Command::CopyTexImage2D {
            target: place.target,
            level: place.level,
            internal_format,
            x,
            y,
            width,
            height,
            border,
        });
    }

    /// `copyTexSubImage2D`, and `copyTexSubImage3D` to a layer: the same from `to` on.
    pub fn copy_tex_sub_image(&mut self, place: Place, to: [i32; 3], [x, y]: [i32; 2]) {
        self.end_local_storage();
        if self.has_image(&place) {
            let [width, height, _] = place.size;
            self.run(&Command::CopyTexSubImage {
                target: place.target,
                level: place.level,
                to,
                x,
                y,
                width,
                height,
            });
        }
    }
}

impl By {
    /// Whether where the pixels go may be in a texture, or which error it is.
    pub(crate) fn has_place(self) -> Result<(), u32> {
        match self {
            Self::TexSubImage { at } if at.iter().any(|at| *at < 0) => Err(gl::INVALID_VALUE),
            _ => Ok(()),
        }
    }

    /// What goes where the page's pixels can't: they aren't looked at.
    fn nothing(self) -> Texels<'static> {
        match self {
            Self::TexImage { .. } => Texels::Zeros,
            Self::TexSubImage { .. } => Texels::Here(Data(&[])),
        }
    }
}

/// Whether a texture of `target` has layers.
fn is_deep(target: u32) -> bool {
    matches!(target, gl::TEXTURE_2D_ARRAY | gl::TEXTURE_3D)
}

/// What has a texture have `pixels`, which are `image`, by `by`.
pub(crate) fn command<'a>(image: &Image, by: By, part: Part, pixels: Texels<'a>) -> Command<'a> {
    let Image {
        place:
            Place {
                target,
                level,
                size,
                ..
            },
        format,
        kind,
    } = *image;
    match by {
        By::TexImage {
            internal_format,
            border,
        } => Command::TexImage {
            part,
            target,
            level,
            internal_format,
            size,
            border,
            format,
            kind,
            pixels,
        },
        By::TexSubImage { at } => Command::TexSubImage {
            part,
            target,
            level,
            at,
            size,
            format,
            kind,
            pixels,
        },
    }
}

/// The same of `piece` alone, where all of `image` is from `at` on.
fn part_of<'a>(
    image: &Image,
    [x, y, z]: [i32; 3],
    part: Part,
    piece: &Piece,
    pixels: &'a [u8],
) -> Command<'a> {
    // What is beyond 31 bits is beyond each texture.
    let of = |number| i32::try_from(number).unwrap_or(i32::MAX);
    let Piece { layers, rows } = piece;
    let [width, ..] = image.place.size;
    let place = Place {
        size: [width, of(rows.len()), of(layers.len())],
        ..image.place
    };
    let at = [
        x,
        y.saturating_add(of(rows.start)),
        z.saturating_add(of(layers.start)),
    ];
    let pixels = Texels::Here(Data(pixels));
    command(
        &Image { place, ..*image },
        By::TexSubImage { at },
        part,
        pixels,
    )
}

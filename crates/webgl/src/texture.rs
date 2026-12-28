//! A context's textures, and what a page fills them with (Blink's `WebGLTexture`).

use std::cell::Cell;

use protocol::webgl::{Data, Extension, MAX_DATA_BYTES, Numbers, Part, TextureId};

use crate::object::Object;
use crate::parameter::Kind;
use crate::pixels::{
    ArrayKind, Change, Layout, Rows, bytes_of_a_pixel, from_rgba, is_depth, is_format, is_kind,
    is_plain_format, premultiply,
};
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
    /// That of `TEXTURE_2D` and that of `TEXTURE_CUBE_MAP`, of each till the last that had
    /// one.
    units: Vec<[Option<TextureId>; 2]>,
}

impl Units {
    fn bound(&self, target: u32) -> Option<TextureId> {
        let &[flat, cube] = self.units.get(self.active)?;
        if target == gl::TEXTURE_2D { flat } else { cube }
    }

    fn bind(&mut self, target: u32, texture: Option<TextureId>) {
        if self.units.len() <= self.active {
            let len = self.active.saturating_add(1);
            self.units.resize(len, [None; 2]);
        }
        if let Some([flat, cube]) = self.units.get_mut(self.active) {
            *if target == gl::TEXTURE_2D { flat } else { cube } = texture;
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
pub(crate) struct PixelStore {
    pub(crate) pack_alignment: usize,
    unpack_alignment: usize,
    /// It has a texture's last row first, for which OpenGL has the first at the bottom.
    is_flipped: bool,
    /// Its pixels are to be multiplied by their alpha.
    is_premultiplied: bool,
    /// Whether an image is taken as the browser shows it.
    colorspace_conversion: u32,
}

impl Default for PixelStore {
    fn default() -> Self {
        Self {
            pack_alignment: 4,
            unpack_alignment: 4,
            is_flipped: false,
            is_premultiplied: false,
            colorspace_conversion: gl::BROWSER_DEFAULT_WEBGL,
        }
    }
}

/// Which pixels of a texture a page sets, and how it has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image {
    pub target: u32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
    pub format: u32,
    /// How the parts of a pixel are: WebGL's `type`.
    pub kind: u32,
}

/// An image that a page gives a texture, rather than an array (`TexImageSource`).
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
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
}

/// An array of a page's: of which kind, and its bytes.
pub type Array<'a> = (ArrayKind, &'a [u8]);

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
        if !matches!(target, gl::TEXTURE_2D | gl::TEXTURE_CUBE_MAP) {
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

    /// Whether there is a texture to change that is bound to `target`, which is wrong if
    /// not: OpenGL has one for where there is none.
    pub(crate) fn has_texture(&mut self, target: u32) -> bool {
        let error = match target {
            gl::TEXTURE_2D | gl::TEXTURE_CUBE_MAP => match self.units.bound(target) {
                Some(_) => return !self.is_lost(),
                None => gl::INVALID_OPERATION,
            },
            _ => gl::INVALID_ENUM,
        };
        self.fail(error);
        false
    }

    /// As [`has_texture`](Self::has_texture), one with an image that `target` names: a cube
    /// has six.
    pub(crate) fn has_image(&mut self, target: u32) -> bool {
        self.has_texture(match target {
            gl::TEXTURE_CUBE_MAP_POSITIVE_X..=gl::TEXTURE_CUBE_MAP_NEGATIVE_Z => {
                gl::TEXTURE_CUBE_MAP
            }
            gl::TEXTURE_2D => target,
            _ => 0,
        })
    }

    /// As [`has_image`](Self::has_image), one that a page may fill from what it has itself.
    pub(crate) fn may_fill(&mut self, target: u32) -> bool {
        self.has_no_pixel_buffer(|bound| bound.unpack) && self.has_image(target)
    }

    /// Whether `name` is of what `texParameteri` sets, which is wrong if not: ANGLE has more.
    pub(crate) fn is_tex_parameter(&mut self, name: u32) -> bool {
        match name {
            gl::TEXTURE_MAG_FILTER
            | gl::TEXTURE_MIN_FILTER
            | gl::TEXTURE_WRAP_S
            | gl::TEXTURE_WRAP_T => true,
            gl::TEXTURE_MAX_ANISOTROPY => self.needs(Extension::ExtTextureFilterAnisotropic),
            _ => {
                self.fail(gl::INVALID_ENUM);
                false
            }
        }
    }

    /// `getTexParameter`.
    pub fn tex_parameter(&mut self, target: u32, name: u32) -> Parameter {
        if !self.has_texture(target) || !self.is_tex_parameter(name) {
            return Parameter::None;
        }
        let kind = match name {
            gl::TEXTURE_MAX_ANISOTROPY => Kind::Float,
            _ => Kind::Enum,
        };
        self.asked(Numbers::OfTexture { target, name }, &kind)
    }

    /// `pixelStorei`: how the page has its pixels from now on, which the GPU process needn't
    /// know.
    pub fn pixel_store(&mut self, name: u32, value: i32) {
        if self.is_lost() {
            return;
        }
        let alignment = match value {
            1 | 2 | 4 | 8 => usize::try_from(value).ok(),
            _ => None,
        };
        let store = &mut self.pixel_store;
        let is_right = match name {
            gl::PACK_ALIGNMENT => alignment.map(|new| store.pack_alignment = new).is_some(),
            gl::UNPACK_ALIGNMENT => alignment.map(|new| store.unpack_alignment = new).is_some(),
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
            _ => return self.fail(gl::INVALID_ENUM),
        };
        if !is_right {
            self.fail(gl::INVALID_VALUE);
        }
    }

    /// `getParameter`'s of what [`pixel_store`](Self::pixel_store) set, and of the unit that
    /// is active.
    pub(crate) fn kept_parameter(&self, name: u32) -> Option<Parameter> {
        let store = &self.pixel_store;
        let number = |number| Parameter::Number(i32::try_from(number).unwrap_or(i32::MAX));
        Some(match name {
            gl::ACTIVE_TEXTURE => {
                let unit = u32::try_from(self.units.active).unwrap_or(u32::MAX);
                Parameter::Enum(gl::TEXTURE0.saturating_add(unit))
            }
            gl::PACK_ALIGNMENT => number(store.pack_alignment),
            gl::UNPACK_ALIGNMENT => number(store.unpack_alignment),
            gl::UNPACK_FLIP_Y_WEBGL => Parameter::Bool(store.is_flipped),
            gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL => Parameter::Bool(store.is_premultiplied),
            gl::UNPACK_COLORSPACE_CONVERSION_WEBGL => Parameter::Enum(store.colorspace_conversion),
            _ => return None,
        })
    }

    /// `texImage2D` of an array, or of nothing: then the pixels are 0.
    pub fn tex_image_2d(
        &mut self,
        image: Image,
        internal_format: i32,
        border: i32,
        pixels: Option<Array<'_>>,
    ) {
        if !self.may_fill(image.target) {
            return;
        }
        if !self.is_internal_format(internal_format) {
            return;
        }
        let Some(pixel) = self.pixel_of(image.format, image.kind) else {
            return;
        };
        // Those are only drawn to, and only the first level of one is there for that.
        if is_depth(image.format) && (image.level > 0 || pixels.is_some()) {
            return self.fail(gl::INVALID_OPERATION);
        }
        let rows = match pixels {
            None => None,
            Some(pixels) => match self.rows(&image, pixel, pixels) {
                Err(Wrong) => return,
                Ok(rows) => rows,
            },
        };
        self.send_image(&image, internal_format, border, rows.as_ref());
    }

    /// How to take an image that is to be a texture's `target` by `texImage2D`, of
    /// `internal_format`, or by `texSubImage2D`. None if it can't be, which is an error, or
    /// the context is lost.
    pub fn takes_source(
        &mut self,
        target: u32,
        internal_format: Option<i32>,
        format: u32,
        kind: u32,
    ) -> Option<Unpack> {
        if !self.may_fill(target) {
            return None;
        }
        if internal_format.is_some_and(|format| !self.is_internal_format(format)) {
            return None;
        }
        self.pixel_of(format, kind)?;
        if is_depth(format) {
            self.fail(gl::INVALID_OPERATION);
            return None;
        }
        Some(Unpack {
            is_flipped: self.pixel_store.is_flipped,
            is_premultiplied: self.pixel_store.is_premultiplied,
        })
    }

    /// `texImage2D` of an image, which may be one ([`takes_source`]).
    ///
    /// [`takes_source`]: Self::takes_source
    pub fn tex_image_2d_of(&mut self, image: Image, internal_format: i32, source: Source<'_>) {
        let rows = self.source_rows(&image, source);
        if let Some(rows) = rows {
            self.send_image(&image, internal_format, 0, Some(&rows));
        }
    }

    /// `texSubImage2D` of an image, which may be one ([`takes_source`]).
    ///
    /// [`takes_source`]: Self::takes_source
    pub fn tex_sub_image_2d_of(&mut self, image: Image, at: [i32; 2], source: Source<'_>) {
        if at.iter().any(|at| *at < 0) {
            return self.fail(gl::INVALID_VALUE);
        }
        if let Some(rows) = self.source_rows(&image, source) {
            self.send_sub_image(&image, at, &rows);
        }
    }

    /// The rows of `source`, which is as large as `image`: none if it isn't, which is an
    /// error.
    fn source_rows<'a>(&mut self, image: &Image, source: Source<'a>) -> Option<Rows<'a>> {
        let [width, height] =
            [image.width, image.height].map(|side| usize::try_from(side).unwrap_or(0));
        let layout = Layout::new(4, width, height, 1);
        let layout = layout.filter(|layout| layout.len > 0 && layout.len == source.pixels.len());
        let Some(layout) = layout else {
            self.fail(gl::INVALID_VALUE);
            return None;
        };
        Some(Rows {
            bytes: source.pixels,
            layout,
            is_flipped: source.is_flipped,
            change: from_rgba(image.format, image.kind),
        })
    }

    /// Has a texture be `image`, with the pixels `rows`: 0 if there are none.
    fn send_image(
        &mut self,
        image: &Image,
        internal_format: i32,
        border: i32,
        rows: Option<&Rows<'_>>,
    ) {
        let Image {
            target,
            level,
            width,
            height,
            format,
            kind,
        } = *image;
        let command = |part, pixels| Command::TexImage2D {
            part,
            target,
            level,
            internal_format,
            width,
            height,
            border,
            format,
            kind,
            pixels,
        };
        let Some(rows) = rows else {
            return self.run(&command(Part::All, None));
        };
        let mut scratch = Vec::new();
        if fits(&rows.layout) {
            let pixels = rows.get(0..rows.layout.height, &mut scratch);
            return self.run(&command(Part::All, Some(Data(pixels))));
        }
        // Room for it first, if there is any.
        self.run(&command(Part::First, None));
        self.send_rows(image, [0, 0], rows, 0..rows.layout.height, Part::Next);
    }

    /// `texSubImage2D` of an array.
    pub fn tex_sub_image_2d(&mut self, image: Image, [x, y]: [i32; 2], pixels: Option<Array<'_>>) {
        if !self.may_fill(image.target) {
            return;
        }
        let Some(pixel) = self.pixel_of(image.format, image.kind) else {
            return;
        };
        if is_depth(image.format) {
            return self.fail(gl::INVALID_OPERATION);
        }
        let Some(pixels) = pixels else {
            return self.fail(gl::INVALID_VALUE);
        };
        if x < 0 || y < 0 {
            return self.fail(gl::INVALID_VALUE);
        }
        let Ok(rows) = self.rows(&image, pixel, pixels) else {
            return;
        };
        let Some(rows) = rows else {
            // Which may be wrong, and is nothing to be copied else.
            return self.run(&sub_image(&image, [x, y], image.height, Part::All, &[]));
        };
        self.send_sub_image(&image, [x, y], &rows);
    }

    /// `rows` to where `image` is in the texture.
    fn send_sub_image(&mut self, image: &Image, at: [i32; 2], rows: &Rows<'_>) {
        let height = rows.layout.height;
        if fits(&rows.layout) {
            return self.send_rows(image, at, rows, 0..height, Part::All);
        }
        // The last of it first: if there is room for that, there is for all of it.
        let last = height.saturating_sub(at_a_time(&rows.layout));
        self.send_rows(image, at, rows, last..height, Part::First);
        self.send_rows(image, at, rows, 0..last, Part::Next);
    }

    /// Those of `which` of `rows`, as many at a time as go in one command, to where `image`
    /// is in the texture.
    fn send_rows(
        &mut self,
        image: &Image,
        [x, y]: [i32; 2],
        rows: &Rows<'_>,
        which: std::ops::Range<usize>,
        part: Part,
    ) {
        let mut scratch = Vec::new();
        let mut start = which.start;
        while start < which.end {
            let end = start.saturating_add(at_a_time(&rows.layout)).min(which.end);
            let pixels = rows.get(start..end, &mut scratch);
            let [below, height] = [start, end.saturating_sub(start)]
                .map(|rows| i32::try_from(rows).unwrap_or(i32::MAX));
            // What is beyond 31 bits is beyond each texture.
            let at = [x, y.saturating_add(below)];
            self.run(&sub_image(image, at, height, part, pixels));
            start = end;
        }
    }

    /// Whether a page can have a texture be of `format` by `texImage2D`, which is wrong if
    /// not.
    fn is_internal_format(&mut self, format: i32) -> bool {
        let format = format.cast_unsigned();
        let error = if is_format(format, self.extensions.on) {
            return true;
        } else if self.is_compressed(format) {
            gl::INVALID_OPERATION
        } else {
            gl::INVALID_VALUE
        };
        self.fail(error);
        false
    }

    /// How many bytes a pixel of `format` and `kind` has, if a page may have such ones: else
    /// it is wrong.
    fn pixel_of(&mut self, format: u32, kind: u32) -> Option<usize> {
        let on = self.extensions.on;
        let error = if !is_format(format, on) || !is_kind(kind, on) {
            gl::INVALID_ENUM
        } else if let Some(bytes) = bytes_of_a_pixel(format, kind) {
            return Some(bytes);
        } else {
            gl::INVALID_OPERATION
        };
        self.fail(error);
        None
    }

    /// The rows of `image` in an array, which is wrong if they aren't there. None if there
    /// are none, or no texture is so large, which ANGLE finds.
    fn rows<'a>(
        &mut self,
        image: &Image,
        pixel: usize,
        (array, bytes): Array<'a>,
    ) -> Result<Option<Rows<'a>>, Wrong> {
        let most = self
            .limits
            .max_texture_size
            .max(self.limits.max_cube_map_texture_size);
        let is_one = |side| (1..=most).contains(&side);
        if !array.holds(image.kind) {
            self.fail(gl::INVALID_OPERATION);
            return Err(Wrong);
        }
        if !is_one(image.width) || !is_one(image.height) {
            return Ok(None);
        }
        let [width, height] =
            [image.width, image.height].map(|side| usize::try_from(side).unwrap_or(0));
        let store = &self.pixel_store;
        let layout = Layout::new(pixel, width, height, store.unpack_alignment);
        let rows = layout.and_then(|layout| {
            Some(Rows {
                bytes: bytes.get(..layout.len)?,
                layout,
                is_flipped: store.is_flipped,
                change: if store.is_premultiplied {
                    premultiply(image.format, image.kind)
                } else {
                    Change::Nothing
                },
            })
        });
        if rows.is_none() {
            // It is too short.
            self.fail(gl::INVALID_OPERATION);
        }
        rows.map(Some).ok_or(Wrong)
    }

    /// `copyTexImage2D`.
    #[expect(clippy::too_many_arguments, reason = "WebGL's")]
    pub fn copy_tex_image_2d(
        &mut self,
        target: u32,
        level: i32,
        internal_format: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        border: i32,
    ) {
        if !self.has_image(target) {
            return;
        }
        if !is_plain_format(internal_format) {
            return self.fail(gl::INVALID_ENUM);
        }
        self.run(&Command::CopyTexImage2D {
            target,
            level,
            internal_format,
            x,
            y,
            width,
            height,
            border,
        });
    }

    /// `copyTexSubImage2D`.
    #[expect(clippy::too_many_arguments, reason = "WebGL's")]
    pub fn copy_tex_sub_image_2d(
        &mut self,
        target: u32,
        level: i32,
        to_x: i32,
        to_y: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) {
        if self.has_image(target) {
            self.run(&Command::CopyTexSubImage2D {
                target,
                level,
                to_x,
                to_y,
                x,
                y,
                width,
                height,
            });
        }
    }
}

/// A page called something wrongly, and is told of it.
struct Wrong;

/// Whether all of it goes in one command.
fn fits(layout: &Layout) -> bool {
    layout.row.saturating_mul(layout.height) <= MAX_DATA_BYTES
}

/// How many rows go in one command.
fn at_a_time(layout: &Layout) -> usize {
    MAX_DATA_BYTES.checked_div(layout.row).unwrap_or(1).max(1)
}

fn sub_image<'a>(
    image: &Image,
    [x, y]: [i32; 2],
    height: i32,
    part: Part,
    pixels: &'a [u8],
) -> Command<'a> {
    Command::TexSubImage2D {
        part,
        target: image.target,
        level: image.level,
        x,
        y,
        width: image.width,
        height,
        format: image.format,
        kind: image.kind,
        pixels: Data(pixels),
    }
}

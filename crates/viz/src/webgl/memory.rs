//! How much of the GPU's memory a context has: what its page made with it, and its canvas.
//! That is reckoned before each command that takes some is done, so that one that would have
//! too much is not. ANGLE has a reckoning, too, but only of what is there already, and of
//! textures of blocks it has as many times too much as a block has pixels
//! (`ImageDesc::getMemorySize`).
//!
//! What a GPU's driver adds, and what the page deleted but has yet in a framebuffer that isn't
//! bound, are not in it.

use std::collections::HashMap;

use base::memory_dump::{Counted, Kind};
use gl_angle::{Current, WebGl, gl};
use protocol::webgl::{BLOCK_FORMATS, Block};

use super::context::is_deep;

/// More levels than there are of any texture: a side has no more bits.
const LEVELS: i32 = 32;

/// The sides of a cube, one after another from this one on.
const SIDES: std::ops::RangeInclusive<u32> =
    gl::GL_TEXTURE_CUBE_MAP_POSITIVE_X..=gl::GL_TEXTURE_CUBE_MAP_NEGATIVE_Z;

/// All that a context has, by ANGLE's names for it.
pub(super) struct Memory {
    /// As much as it may have.
    pub(super) room: u64,
    canvas: u64,
    /// What the pictures of videos and canvases are in that textures get.
    sources: u64,
    buffers: HashMap<u32, u64>,
    renderbuffers: HashMap<u32, u64>,
    textures: HashMap<u32, Texture>,
    /// That of them all.
    sum: Counted,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            room: 0,
            canvas: 0,
            sources: 0,
            buffers: HashMap::new(),
            renderbuffers: HashMap::new(),
            textures: HashMap::new(),
            sum: Counted::new(Kind::WebGl, 0),
        }
    }
}

/// What there is of one thing once a command is done.
pub(super) enum Change {
    Canvas(u64),
    Sources(u64),
    Buffer {
        name: u32,
        bytes: u64,
    },
    Renderbuffer {
        name: u32,
        bytes: u64,
        /// The longer one.
        side: i32,
    },
    Texture(u32, Texture),
}

/// A texture, or none yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Texture {
    levels: Vec<Level>,
    /// It never has others than these.
    is_immutable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Level {
    /// Which side it is of a cube, and else the texture's.
    target: u32,
    level: i32,
    size: [i32; 3],
    texels: Texels,
}

/// How the GPU has a texture's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Texels {
    /// So many bytes each.
    Each(u64),
    Blocks(Block),
}

impl Memory {
    /// How many bytes it is all in all.
    pub(super) fn bytes(&self) -> u64 {
        self.sum.bytes()
    }

    /// How many the canvas may have beside the others.
    pub(super) fn room_for_canvas(&self) -> u64 {
        let others = self.sum.bytes().saturating_sub(self.canvas);
        self.room.saturating_sub(others)
    }

    pub(super) fn has_room_for(&self, change: &Change) -> bool {
        self.after(change) <= self.room
    }

    /// How many bytes it is once there is `change`.
    fn after(&self, change: &Change) -> u64 {
        let of = |all: &HashMap<u32, u64>, name| all.get(name).copied().unwrap_or(0);
        let (had, has) = match change {
            Change::Canvas(bytes) => (self.canvas, *bytes),
            Change::Sources(bytes) => (self.sources, *bytes),
            Change::Buffer { name, bytes } => (of(&self.buffers, name), *bytes),
            Change::Renderbuffer { name, bytes, .. } => (of(&self.renderbuffers, name), *bytes),
            Change::Texture(name, texture) => {
                let had = self.textures.get(name).map_or(0, Texture::bytes);
                (had, texture.bytes())
            }
        };
        self.sum.bytes().saturating_sub(had).saturating_add(has)
    }

    /// There is `change` now.
    pub(super) fn changed(&mut self, change: Change) {
        self.sum.resize(self.after(&change));
        match change {
            Change::Canvas(bytes) => self.canvas = bytes,
            Change::Sources(bytes) => self.sources = bytes,
            Change::Buffer { name, bytes } => drop(self.buffers.insert(name, bytes)),
            Change::Renderbuffer { name, bytes, .. } => {
                self.renderbuffers.insert(name, bytes);
            }
            Change::Texture(name, texture) => drop(self.textures.insert(name, texture)),
        }
    }

    pub(super) fn buffer_deleted(&mut self, name: u32) {
        let had = self.buffers.remove(&name).unwrap_or(0);
        self.sum.resize(self.sum.bytes().saturating_sub(had));
    }

    pub(super) fn renderbuffer_deleted(&mut self, name: u32) {
        let had = self.renderbuffers.remove(&name).unwrap_or(0);
        self.sum.resize(self.sum.bytes().saturating_sub(had));
    }

    pub(super) fn texture_deleted(&mut self, name: u32) {
        let had = self.textures.remove(&name);
        let had = had.map_or(0, |texture| texture.bytes());
        self.sum.resize(self.sum.bytes().saturating_sub(had));
    }

    /// The texture that is bound to `target` has another level, or that level anew.
    pub(super) fn level(
        &self,
        gl: &mut Current<'_>,
        target: u32,
        level: i32,
        [width, height, depth]: [i32; 3],
        texels: Texels,
    ) -> Change {
        let name = bound_texture(gl, target);
        // Nobody tells ANGLE how deep the others are.
        let depth = if is_deep(target) { depth } else { 1 };
        let mut texture = self.textures.get(&name).cloned().unwrap_or_default();
        texture.set(Level {
            target,
            level,
            size: [width, height, depth],
            texels,
        });
        Change::Texture(name, texture)
    }

    /// The texture that is bound to `target` has these `levels`, the largest of `size`, and
    /// never others.
    pub(super) fn storage(
        gl: &mut Current<'_>,
        target: u32,
        levels: i32,
        size: [i32; 3],
        texels: Texels,
    ) -> Change {
        let mut texture = Texture::default();
        for target in images(target) {
            let largest = Level {
                target,
                level: 0,
                size,
                texels,
            };
            for level in 0..levels.min(LEVELS) {
                texture.set(largest.smaller(level));
            }
        }
        texture.is_immutable = true;
        Change::Texture(bound_texture(gl, target), texture)
    }

    /// The texture that is bound to `target` has all levels that are smaller than its first.
    pub(super) fn mipmap(&self, gl: &mut Current<'_>, target: u32) -> Change {
        let name = bound_texture(gl, target);
        let mut texture = self.textures.get(&name).cloned().unwrap_or_default();
        let mut base = [0];
        if gl.webgl() == WebGl::Two {
            gl.get_tex_integers(target, gl::GL_TEXTURE_BASE_LEVEL, &mut base);
        }
        let [base] = base;
        texture.fill(target, base);
        Change::Texture(name, texture)
    }
}

impl Change {
    /// What is bound to `target` has `bytes`. None where nothing is ever bound.
    pub(super) fn of_buffer(gl: &mut Current<'_>, target: u32, bytes: i64) -> Option<Self> {
        let binding = match target {
            gl::GL_ARRAY_BUFFER => gl::GL_ARRAY_BUFFER_BINDING,
            gl::GL_ELEMENT_ARRAY_BUFFER => gl::GL_ELEMENT_ARRAY_BUFFER_BINDING,
            gl::GL_PIXEL_PACK_BUFFER => gl::GL_PIXEL_PACK_BUFFER_BINDING,
            gl::GL_PIXEL_UNPACK_BUFFER => gl::GL_PIXEL_UNPACK_BUFFER_BINDING,
            gl::GL_TRANSFORM_FEEDBACK_BUFFER => gl::GL_TRANSFORM_FEEDBACK_BUFFER_BINDING,
            gl::GL_UNIFORM_BUFFER => gl::GL_UNIFORM_BUFFER_BINDING,
            // Named as what is bound to them is.
            gl::GL_COPY_READ_BUFFER | gl::GL_COPY_WRITE_BUFFER => target,
            _ => return None,
        };
        Some(Self::Buffer {
            name: bound(gl, binding),
            // Fewer than none are an error.
            bytes: u64::try_from(bytes).unwrap_or(0),
        })
    }

    /// The renderbuffer that is bound has so many pixels, of so many samples each.
    pub(super) fn of_renderbuffer(
        gl: &mut Current<'_>,
        samples: i32,
        format: u32,
        [width, height]: [i32; 2],
    ) -> Self {
        // As many as were asked for, or the next that the GPU has.
        let samples = u64::from(samples.max(1).unsigned_abs().next_power_of_two());
        let pixels = Texels::of(format, 0).bytes([width, height, 1]);
        Self::Renderbuffer {
            name: bound(gl, gl::GL_RENDERBUFFER_BINDING),
            bytes: pixels.saturating_mul(samples),
            side: width.max(height),
        }
    }

    /// Whether it is larger than the GPU has any, which is another error than that there is
    /// no room for it.
    pub(super) fn is_impossible(&self, gl: &mut Current<'_>) -> bool {
        match self {
            Self::Canvas(_) | Self::Sources(_) | Self::Buffer { .. } => false,
            Self::Renderbuffer { side, .. } => *side > most(gl, gl::GL_MAX_RENDERBUFFER_SIZE),
            Self::Texture(_, texture) => texture.levels.iter().any(|level| {
                let flat = gl::GL_MAX_TEXTURE_SIZE;
                let (side, layers) = match level.target {
                    gl::GL_TEXTURE_3D => (gl::GL_MAX_3D_TEXTURE_SIZE, gl::GL_MAX_3D_TEXTURE_SIZE),
                    gl::GL_TEXTURE_2D_ARRAY => (flat, gl::GL_MAX_ARRAY_TEXTURE_LAYERS),
                    side if SIDES.contains(&side) => (gl::GL_MAX_CUBE_MAP_TEXTURE_SIZE, flat),
                    _ => (flat, flat),
                };
                let [width, height, depth] = level.size;
                width.max(height) > most(gl, side) || depth > most(gl, layers)
            }),
        }
    }
}

impl Texture {
    fn bytes(&self) -> u64 {
        let all = self.levels.iter().map(Level::bytes);
        all.fold(0, u64::saturating_add)
    }

    fn set(&mut self, level: Level) {
        let mut others = self.levels.iter_mut();
        let is_it = |its: &&mut Level| (its.target, its.level) == (level.target, level.level);
        match others.find(is_it) {
            Some(its) => *its = level,
            None => self.levels.push(level),
        }
    }

    /// Has all levels that are smaller than `base`, down to a single pixel, of all that is
    /// bound to `target`.
    fn fill(&mut self, target: u32, base: i32) {
        if self.is_immutable {
            return;
        }
        for target in images(target) {
            let mut levels = self.levels.iter();
            let first = levels.find(|its| (its.target, its.level) == (target, base));
            let Some(first) = first.copied() else {
                continue;
            };
            for by in 1..LEVELS {
                let last = first.smaller(by.saturating_sub(1));
                let next = first.smaller(by);
                if next.size == last.size {
                    break;
                }
                self.set(next);
            }
        }
    }
}

impl Level {
    fn bytes(&self) -> u64 {
        self.texels.bytes(self.size)
    }

    /// The one that is `by` levels further, each half as large as the one before.
    fn smaller(self, by: i32) -> Self {
        let half = |side: i32| side.checked_shr(by.unsigned_abs()).unwrap_or(0).max(1);
        let [width, height, depth] = self.size;
        let depth = match self.target {
            gl::GL_TEXTURE_3D => half(depth),
            // Each has as many layers.
            _ => depth,
        };
        Self {
            level: self.level.saturating_add(by),
            size: [half(width), half(height), depth],
            ..self
        }
    }
}

impl Texels {
    /// Of what a page calls `internal_format`, whose pixels it has as `kind` if that alone
    /// doesn't say what they are. A GPU has three of something as it has four.
    pub(super) fn of(internal_format: u32, kind: u32) -> Self {
        let block = |formats: &protocol::webgl::BlockFormats| formats.block(internal_format);
        if let Some(block) = BLOCK_FORMATS.iter().find_map(block) {
            return Self::Blocks(block);
        }
        // So many bytes has a number, and two and four of them.
        let [one, two, four] = match kind {
            gl::GL_HALF_FLOAT | gl::GL_HALF_FLOAT_OES => [2, 4, 8],
            gl::GL_FLOAT => [4, 8, 16],
            _ => [1, 2, 4],
        };
        Self::Each(match internal_format {
            gl::GL_ALPHA | gl::GL_LUMINANCE => one,
            gl::GL_LUMINANCE_ALPHA => two,
            gl::GL_RGB | gl::GL_RGBA => match kind {
                gl::GL_UNSIGNED_SHORT_5_6_5
                | gl::GL_UNSIGNED_SHORT_4_4_4_4
                | gl::GL_UNSIGNED_SHORT_5_5_5_1 => 2,
                _ => four,
            },
            gl::GL_DEPTH_COMPONENT if kind == gl::GL_UNSIGNED_SHORT => 2,
            gl::GL_R8 | gl::GL_R8_SNORM | gl::GL_R8I | gl::GL_R8UI | gl::GL_STENCIL_INDEX8 => 1,
            gl::GL_DEPTH_COMPONENT16
            | gl::GL_R16F
            | gl::GL_R16I
            | gl::GL_R16UI
            | gl::GL_R16_EXT
            | gl::GL_R16_SNORM_EXT
            | gl::GL_RG8
            | gl::GL_RG8_SNORM
            | gl::GL_RG8I
            | gl::GL_RG8UI
            | gl::GL_RGB565
            | gl::GL_RGB5_A1
            | gl::GL_RGBA4 => 2,
            gl::GL_DEPTH32F_STENCIL8
            | gl::GL_RG32F
            | gl::GL_RG32I
            | gl::GL_RG32UI
            | gl::GL_RGB16F
            | gl::GL_RGB16I
            | gl::GL_RGB16UI
            | gl::GL_RGB16_EXT
            | gl::GL_RGB16_SNORM_EXT
            | gl::GL_RGBA16F
            | gl::GL_RGBA16I
            | gl::GL_RGBA16UI
            | gl::GL_RGBA16_EXT
            | gl::GL_RGBA16_SNORM_EXT => 8,
            gl::GL_RGB32F
            | gl::GL_RGB32I
            | gl::GL_RGB32UI
            | gl::GL_RGBA32F
            | gl::GL_RGBA32I
            | gl::GL_RGBA32UI => 16,
            _ => 4,
        })
    }

    /// How many bytes so many of them have, across, down and in layers.
    fn bytes(self, size: [i32; 3]) -> u64 {
        let [width, height, depth] = size.map(|side| u32::try_from(side).unwrap_or(0));
        let layer = match self {
            Self::Each(bytes) => {
                let pixels = u64::from(width).saturating_mul(u64::from(height));
                pixels.saturating_mul(bytes)
            }
            Self::Blocks(block) => {
                let [width, height] = [width, height].map(|side| usize::try_from(side).ok());
                let bytes = width
                    .zip(height)
                    .and_then(|(width, height)| block.bytes_of(width, height));
                bytes
                    .and_then(|bytes| u64::try_from(bytes).ok())
                    .unwrap_or(u64::MAX)
            }
        };
        layer.saturating_mul(u64::from(depth))
    }
}

/// Each that a texture that is bound to `target` has levels of: the sides of a cube, or it.
fn images(target: u32) -> std::ops::RangeInclusive<u32> {
    match target {
        gl::GL_TEXTURE_CUBE_MAP => SIDES,
        _ => target..=target,
    }
}

/// The texture that is bound to `target`, or that is the cube whose side it is.
pub(super) fn bound_texture(gl: &mut Current<'_>, target: u32) -> u32 {
    let binding = match target {
        gl::GL_TEXTURE_2D_ARRAY => gl::GL_TEXTURE_BINDING_2D_ARRAY,
        gl::GL_TEXTURE_3D => gl::GL_TEXTURE_BINDING_3D,
        gl::GL_TEXTURE_CUBE_MAP => gl::GL_TEXTURE_BINDING_CUBE_MAP,
        side if SIDES.contains(&side) => gl::GL_TEXTURE_BINDING_CUBE_MAP,
        _ => gl::GL_TEXTURE_BINDING_2D,
    };
    bound(gl, binding)
}

pub(super) fn bound(gl: &mut Current<'_>, binding: u32) -> u32 {
    let mut name = [0];
    gl.get_integers(binding, &mut name);
    let [name] = name;
    name.cast_unsigned()
}

/// What `name` says is the most there can be of something.
fn most(gl: &mut Current<'_>, name: u32) -> i32 {
    let mut most = [i32::MAX];
    gl.get_integers(name, &mut most);
    let [most] = most;
    most
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gfx::Size;
    use gl_angle::Display;
    use protocol::webgl::{
        Blocks, BufferId, Command, Data, DrawingBufferAttributes, Extension, FramebufferId, Part,
        Plain, RenderbufferId, Texels as Pixels, TextureId, WebGlVersion, push,
    };

    use super::super::context::{Context, Over};
    use super::super::drawing_buffer::tests::{error, new, resize, run};
    use super::super::extensions::Extensions;
    use super::super::pictures::tests::Viz;
    use super::super::tests::with_angle;
    use super::*;
    use crate::wgpu_renderer::drawing_tests;

    const FLAT: u32 = gl::GL_TEXTURE_2D;
    const CUBE: u32 = gl::GL_TEXTURE_CUBE_MAP;
    const SPACE: u32 = gl::GL_TEXTURE_3D;
    const LAYERS: u32 = gl::GL_TEXTURE_2D_ARRAY;
    const DXT1: u32 = gl::GL_COMPRESSED_RGBA_S3TC_DXT1_EXT;
    const BUFFER: BufferId = BufferId(1);
    const RENDERBUFFER: RenderbufferId = RenderbufferId(2);
    const TEXTURE: TextureId = TextureId(3);

    /// What a page has that wants nothing but colors.
    const PLAIN: DrawingBufferAttributes = DrawingBufferAttributes {
        alpha: true,
        depth: false,
        stencil: false,
        antialias: false,
        premultiplied_alpha: true,
        is_preserved: false,
    };

    /// A context whose canvas is of a single pixel, and how much that has.
    struct Page<'a> {
        display: &'a mut Display,
        context: Context,
        canvas: u64,
    }

    impl Page<'_> {
        /// How much there is but for the canvas once it did `commands`, which are right.
        fn after(&mut self, commands: &[Command<'_>]) -> u64 {
            let (error, bytes) = self.told(commands);
            assert_eq!(error, gl::GL_NO_ERROR, "{commands:?}");
            bytes
        }

        /// The same, and which error they are.
        fn told(&mut self, commands: &[Command<'_>]) -> (u32, u64) {
            run(self.display, &mut self.context, commands);
            let wrong = error(self.display, &mut self.context);
            assert_eq!(error(self.display, &mut self.context), gl::GL_NO_ERROR);
            (wrong, self.context.bytes() - self.canvas)
        }

        /// It may have so much beside its canvas.
        fn has_room(&mut self, bytes: u64) {
            self.context.has_room(self.canvas + bytes);
        }
    }

    fn with_page(version: WebGlVersion, test: impl FnOnce(&mut Page<'_>) + Send + 'static) {
        let _gpu = drawing_tests::gpu();
        with_angle(move |display| {
            let viz = Viz::new();
            let (context, created) = new(display, &viz.images, version, Size::new(1, 1), PLAIN);
            let canvas = context.bytes();
            assert_eq!(canvas, 12);
            let mut page = Page {
                display,
                context,
                canvas,
            };
            for extension in Extension::ALL {
                if created.extensions.has(*extension) {
                    page.after(&[Command::EnableExtension(*extension)]);
                }
            }
            test(&mut page);
        });
    }

    fn bind_buffer(target: u32) -> Command<'static> {
        Command::BindBuffer {
            target,
            buffer: Some(BUFFER),
        }
    }

    fn buffer_data(target: u32, size: i64) -> Command<'static> {
        Command::BufferData {
            target,
            size,
            usage: gl::GL_STATIC_DRAW,
        }
    }

    fn bind_texture(target: u32) -> [Command<'static>; 2] {
        let texture = Some(TEXTURE);
        let bind = Command::BindTexture { target, texture };
        [Command::CreateTexture { texture: TEXTURE }, bind]
    }

    const DELETE: Command<'static> = Command::DeleteTexture { texture: TEXTURE };

    fn image(part: Part, target: u32, level: i32, size: [i32; 3]) -> Command<'static> {
        Command::TexImage {
            part,
            target,
            level,
            internal_format: gl::GL_RGBA.cast_signed(),
            size,
            border: 0,
            format: gl::GL_RGBA,
            kind: gl::GL_UNSIGNED_BYTE,
            pixels: Pixels::Zeros,
        }
    }

    fn flat_image(level: i32, side: i32) -> Command<'static> {
        image(Part::All, FLAT, level, [side, side, 1])
    }

    fn generate_mipmap(target: u32) -> Command<'static> {
        Command::Plain(Plain::GenerateMipmap { target })
    }

    /// How many bits a pixel has of the texture's first level, as ANGLE has it: of a format
    /// that isn't of blocks, or none if it is.
    fn bits(gl: &mut Current<'_>, target: u32) -> Option<u32> {
        let mut of = |name| {
            let mut value = [0];
            gl.get_tex_level_integers(target, 0, name, &mut value);
            value[0].cast_unsigned()
        };
        let sizes = [
            gl::GL_TEXTURE_RED_SIZE,
            gl::GL_TEXTURE_GREEN_SIZE,
            gl::GL_TEXTURE_BLUE_SIZE,
            gl::GL_TEXTURE_ALPHA_SIZE,
            gl::GL_TEXTURE_SHARED_SIZE,
            gl::GL_TEXTURE_DEPTH_SIZE,
            gl::GL_TEXTURE_STENCIL_SIZE,
        ];
        (of(gl::GL_TEXTURE_COMPRESSED) == 0).then(|| sizes.map(of).iter().sum())
    }

    /// Whatever ANGLE takes of all that WebGL has, a GPU is held to have as many bytes a pixel
    /// as there are bits for, or the next power of two.
    #[test]
    fn a_format_has_as_much_as_angle_says() {
        let _gpu = drawing_tests::gpu();
        for (version, least) in [(WebGlVersion::One, 7), (WebGlVersion::Two, 60)] {
            let taken = with_angle(move |display| {
                let webgl = match version {
                    WebGlVersion::One => WebGl::One,
                    WebGlVersion::Two => WebGl::Two,
                };
                let mut context = display.create_context(webgl).unwrap();
                let mut gl = display.make_current(&mut context).unwrap();
                gl.enable_drawing_buffers();
                let mut extensions = Extensions::of(&mut gl, version);
                for extension in Extension::ALL {
                    if extensions.supported.has(*extension) {
                        extensions.turn_on(&mut gl, *extension);
                    }
                }
                let (mut taken, mut wrong) = (0, Vec::new());
                let mut check = |format: u32, kind: u32| {
                    let texture = gl.create_texture();
                    gl.bind_texture(FLAT, texture);
                    if kind == 0 {
                        gl.tex_storage_2d(FLAT, 1, format, 8, 8);
                    } else {
                        let (name, zeros) = (format.cast_signed(), gl_angle::Texels::Zeros);
                        gl.tex_image_2d(FLAT, 0, name, 8, 8, 0, format, kind, zeros);
                    }
                    if gl.get_error() == gl::GL_NO_ERROR {
                        taken += 1;
                        let texels = Texels::of(format, kind);
                        let is_right = match (bits(&mut gl, FLAT), texels) {
                            (Some(bits), Texels::Each(bytes)) => {
                                let bits = match format {
                                    // Nobody says how many are luminance.
                                    gl::GL_LUMINANCE => return,
                                    gl::GL_LUMINANCE_ALPHA => 2 * bits,
                                    _ => bits,
                                };
                                bytes * 8 == u64::from(bits.next_power_of_two())
                            }
                            (bits, Texels::Blocks(_)) => bits.is_none(),
                            (None, Texels::Each(_)) => false,
                        };
                        if !is_right {
                            wrong.push(format!("{format:#x} of {kind:#x}: {texels:?}"));
                        }
                    }
                    gl.delete_texture(texture);
                };
                if version == WebGlVersion::Two {
                    (0x1900..0x9400).for_each(|format| check(format, 0));
                }
                // The colors, and `DEPTH_COMPONENT`, `DEPTH_STENCIL`, `SRGB` and `SRGB_ALPHA`.
                let unsized_ones = (0x1902..=0x190A).chain([0x84F9, 0x8C40, 0x8C42]);
                for format in unsized_ones {
                    let kinds = (0x1400..0x1410).chain(0x8030..0x8040).chain(0x8360..0x8370);
                    let kinds = kinds.chain([gl::GL_HALF_FLOAT_OES, 0x84FA]);
                    kinds.for_each(|kind| check(format, kind));
                }
                assert!(wrong.is_empty(), "{wrong:#?}");
                taken
            });
            // As OpenGL ES has without any extension.
            assert!(taken > least, "{taken}");
        }
    }

    #[test]
    fn buffers() {
        with_page(WebGlVersion::Two, |page| {
            let array = gl::GL_ARRAY_BUFFER;
            let create = Command::CreateBuffer { buffer: BUFFER };
            assert_eq!(page.after(&[create, bind_buffer(array)]), 0);
            assert_eq!(page.after(&[buffer_data(array, 1000)]), 1000);
            let data = Command::BufferDataFrom {
                target: array,
                data: Data(&[1; 300]),
                usage: gl::GL_STATIC_DRAW,
            };
            assert_eq!(page.after(&[data]), 300, "in place of the others");
            for (target, wrong) in [(array, 1), (0, gl::GL_STATIC_DRAW)] {
                let wrong = Command::BufferData {
                    target,
                    size: 5000,
                    usage: wrong,
                };
                assert_eq!(page.told(&[wrong]), (gl::GL_INVALID_ENUM, 300));
            }
            let negative = page.told(&[buffer_data(array, -1)]);
            assert_eq!(negative, (gl::GL_INVALID_VALUE, 300));
            let bigger = |target, size| {
                let unbind = Command::BindBuffer {
                    target,
                    buffer: None,
                };
                [bind_buffer(target), buffer_data(target, size), unbind]
            };
            let (mut size, unbind) = (400, |target| Command::BindBuffer {
                target,
                buffer: None,
            });
            page.after(&[unbind(array)]);
            // One that has been anything else is none for indices, and the other way round.
            for target in [
                gl::GL_COPY_READ_BUFFER,
                gl::GL_COPY_WRITE_BUFFER,
                gl::GL_PIXEL_PACK_BUFFER,
                gl::GL_PIXEL_UNPACK_BUFFER,
                gl::GL_TRANSFORM_FEEDBACK_BUFFER,
                gl::GL_UNIFORM_BUFFER,
            ] {
                size += 1;
                assert_eq!(page.after(&bigger(target, size)), size.cast_unsigned());
            }
            let indices = BufferId(7);
            let target = gl::GL_ELEMENT_ARRAY_BUFFER;
            let others = [
                Command::CreateBuffer { buffer: indices },
                Command::BindBuffer {
                    target,
                    buffer: Some(indices),
                },
                buffer_data(target, 10),
            ];
            assert_eq!(page.after(&others), 416);
            let delete = |buffer| Command::DeleteBuffer { buffer };
            assert_eq!(page.after(&[delete(BUFFER)]), 10);
            assert_eq!(page.after(&[delete(indices)]), 0);
        });
    }

    #[test]
    fn renderbuffers() {
        with_page(WebGlVersion::Two, |page| {
            let storage = |internal_format, width| {
                Command::Plain(Plain::RenderbufferStorage {
                    target: gl::GL_RENDERBUFFER,
                    internal_format,
                    width,
                    height: 10,
                })
            };
            let samples = |samples| {
                Command::Plain(Plain::RenderbufferStorageMultisample {
                    target: gl::GL_RENDERBUFFER,
                    samples,
                    internal_format: gl::GL_RGBA8,
                    width: 20,
                    height: 10,
                })
            };
            let renderbuffer = RENDERBUFFER;
            let bind = Command::BindRenderbuffer {
                renderbuffer: Some(renderbuffer),
            };
            page.after(&[Command::CreateRenderbuffer { renderbuffer }, bind]);
            assert_eq!(page.after(&[storage(gl::GL_RGBA8, 20)]), 800);
            assert_eq!(page.after(&[storage(gl::GL_RGB565, 20)]), 400);
            assert_eq!(page.after(&[samples(0)]), 800);
            assert_eq!(page.after(&[samples(3)]), 3200, "a GPU has 4 of them");
            let wrong = page.told(&[storage(0, 40)]);
            assert_eq!(wrong, (gl::GL_INVALID_ENUM, 3200));
            assert_eq!(
                page.after(&[Command::DeleteRenderbuffer { renderbuffer }]),
                0
            );
        });
    }

    #[test]
    fn levels_of_textures() {
        with_page(WebGlVersion::Two, |page| {
            page.after(&bind_texture(FLAT));
            assert_eq!(page.after(&[flat_image(0, 64)]), 16_384);
            assert_eq!(page.after(&[flat_image(1, 32)]), 16_384 + 4096);
            assert_eq!(page.after(&[flat_image(0, 16)]), 1024 + 4096);
            for depth in [0, 5] {
                let flat = image(Part::All, FLAT, 0, [16, 16, depth]);
                assert_eq!(page.after(&[flat]), 1024 + 4096, "it has one layer");
            }
            let border = Command::TexImage {
                part: Part::All,
                target: FLAT,
                level: 0,
                internal_format: gl::GL_RGBA.cast_signed(),
                size: [100, 100, 1],
                border: 1,
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                pixels: Pixels::Zeros,
            };
            let wrong = page.told(&[border]);
            assert_eq!(wrong, (gl::GL_INVALID_VALUE, 1024 + 4096));
            let copy = Command::CopyTexImage2D {
                target: FLAT,
                level: 1,
                internal_format: gl::GL_LUMINANCE_ALPHA,
                x: 0,
                y: 0,
                width: 8,
                height: 4,
                border: 0,
            };
            assert_eq!(page.after(&[copy]), 1024 + 64);
            // 8 by 8, to a single one.
            assert_eq!(
                page.after(&[generate_mipmap(FLAT)]),
                1024 + 256 + 64 + 16 + 4
            );
            assert_eq!(page.after(&[DELETE]), 0);

            // From the first that it is to have.
            page.after(&bind_texture(FLAT));
            let base = Command::Plain(Plain::TexParameteri {
                target: FLAT,
                name: gl::GL_TEXTURE_BASE_LEVEL,
                value: 1,
            });
            let levels = [flat_image(0, 2), flat_image(1, 8), base];
            assert_eq!(page.after(&levels), 16 + 256);
            let all = page.after(&[generate_mipmap(FLAT)]);
            assert_eq!(all, 16 + 256 + 64 + 16 + 4);
            page.after(&[DELETE]);

            page.after(&bind_texture(CUBE));
            let sides = SIDES.map(|side| image(Part::All, side, 0, [4, 4, 1]));
            let sides: Vec<_> = sides.collect();
            assert_eq!(page.after(&sides), 6 * 64);
            let all = page.after(&[generate_mipmap(CUBE)]);
            assert_eq!(all, 6 * (64 + 16 + 4));
            page.after(&[DELETE]);

            // Only what is in space has fewer layers, too.
            for (target, all) in [(SPACE, 4 * (64 + 8 + 1)), (LAYERS, 4 * 4 * (16 + 4 + 1))] {
                page.after(&bind_texture(target));
                let first = image(Part::All, target, 0, [4, 4, 4]);
                assert_eq!(page.after(&[first]), 256);
                assert_eq!(page.after(&[generate_mipmap(target)]), all);
                page.after(&[DELETE]);
            }

            // Two at a time are two.
            page.after(&bind_texture(FLAT));
            let other = TextureId(9);
            let bind = Command::BindTexture {
                target: CUBE,
                texture: Some(other),
            };
            page.after(&[Command::CreateTexture { texture: other }, bind]);
            let both = [
                flat_image(0, 1),
                image(Part::All, *SIDES.start(), 0, [2, 2, 1]),
            ];
            assert_eq!(page.after(&both), 4 + 16);
            assert_eq!(page.after(&[DELETE]), 16);
        });
    }

    #[test]
    fn textures_that_have_all_their_levels_at_once() {
        with_page(WebGlVersion::Two, |page| {
            let flat = |levels, internal_format, side| {
                Command::Plain(Plain::TexStorage2D {
                    target: FLAT,
                    levels,
                    internal_format,
                    width: side,
                    height: side,
                })
            };
            page.after(&bind_texture(FLAT));
            // It has none of those before any more.
            assert_eq!(page.after(&[flat_image(5, 64)]), 16_384);
            let two = page.after(&[flat(2, gl::GL_RGBA16F, 16)]);
            assert_eq!(two, 8 * (256 + 64));
            assert_eq!(page.after(&[generate_mipmap(FLAT)]), two);
            let again = page.told(&[flat(1, gl::GL_RGBA8, 16)]);
            assert_eq!(again, (gl::GL_INVALID_OPERATION, two));
            page.after(&[DELETE]);

            page.after(&bind_texture(CUBE));
            let cube = Command::Plain(Plain::TexStorage2D {
                target: CUBE,
                levels: 3,
                internal_format: gl::GL_R8,
                width: 4,
                height: 4,
            });
            assert_eq!(page.after(&[cube]), 6 * (16 + 4 + 1));
            page.after(&[DELETE]);

            for (target, all) in [(SPACE, 64 + 8), (LAYERS, 4 * (16 + 4))] {
                page.after(&bind_texture(target));
                let deep = Command::Plain(Plain::TexStorage3D {
                    target,
                    levels: 2,
                    internal_format: gl::GL_R8,
                    width: 4,
                    height: 4,
                    depth: 4,
                });
                assert_eq!(page.after(&[deep]), all);
                page.after(&[DELETE]);
            }

            page.after(&bind_texture(FLAT));
            let blocks = page.told(&[flat(3, DXT1, 16)]);
            // 16 blocks, 4 and 1.
            if blocks.0 == gl::GL_NO_ERROR {
                assert_eq!(blocks.1, 8 * (16 + 4 + 1));
            }
        });
    }

    fn compressed(side: i32, blocks: &'static [u8]) -> Command<'static> {
        Command::CompressedTexImage {
            target: FLAT,
            level: 0,
            internal_format: DXT1,
            size: [side, side, 1],
            border: 0,
            blocks: Blocks::Here(Data(blocks)),
        }
    }

    /// What has no room isn't made, and what was there stays; the page can go on with less.
    #[test]
    fn there_is_only_so_much() {
        with_page(WebGlVersion::Two, |page| {
            const FULL: u32 = gl::GL_OUT_OF_MEMORY;
            let array = gl::GL_ARRAY_BUFFER;
            page.has_room(1000);
            page.after(&[Command::CreateBuffer { buffer: BUFFER }, bind_buffer(array)]);
            page.after(&bind_texture(FLAT));
            assert_eq!(page.told(&[buffer_data(array, 1001)]), (FULL, 0));
            let negative = page.told(&[buffer_data(array, -1)]);
            assert_eq!(negative, (gl::GL_INVALID_VALUE, 0), "that is not much");
            // What was wrong before it doesn't make it so.
            let wrong = [
                buffer_data(0, 10),
                buffer_data(array, 10),
                buffer_data(0, 10),
            ];
            assert_eq!(page.told(&wrong), (gl::GL_INVALID_ENUM, 10));
            assert_eq!(page.after(&[buffer_data(array, 1000)]), 1000);
            // In place of what is there, it is enough.
            assert_eq!(page.after(&[buffer_data(array, 1000)]), 1000);
            assert_eq!(page.told(&[flat_image(0, 1)]), (FULL, 1000));
            assert_eq!(page.after(&[buffer_data(array, 400)]), 400);
            assert_eq!(page.after(&[flat_image(0, 10)]), 800);
            assert_eq!(
                page.told(&[generate_mipmap(FLAT)]).1,
                800 + 25 * 4 + 4 * 4 + 4
            );
            assert_eq!(page.told(&[flat_image(0, 20)]), (FULL, 920));

            // Nor is what comes after the first part of it.
            let next = Command::TexSubImage {
                part: Part::Next,
                target: FLAT,
                level: 0,
                at: [15, 15, 0],
                size: [1, 1, 1],
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                pixels: Pixels::Here(Data(&[255; 4])),
            };
            let first = image(Part::First, FLAT, 0, [20, 20, 1]);
            assert_eq!(page.told(&[first, next]), (FULL, 920));
            let first = image(Part::First, FLAT, 0, [10, 10, 1]);
            assert_eq!(page.told(&[first, next]), (gl::GL_INVALID_VALUE, 920));

            let storage = Command::Plain(Plain::TexStorage2D {
                target: FLAT,
                levels: 1,
                internal_format: gl::GL_RGBA8,
                width: 13,
                height: 13,
            });
            assert_eq!(page.told(&[storage]), (FULL, 920));
            let copy = |side| Command::CopyTexImage2D {
                target: FLAT,
                level: 0,
                internal_format: gl::GL_RGBA,
                x: 0,
                y: 0,
                width: side,
                height: side,
                border: 0,
            };
            assert_eq!(page.told(&[copy(20)]), (FULL, 920));
            assert_eq!(page.after(&[copy(1)]), 520 + 4);

            let bind = Command::BindRenderbuffer {
                renderbuffer: Some(RENDERBUFFER),
            };
            let create = Command::CreateRenderbuffer {
                renderbuffer: RENDERBUFFER,
            };
            page.after(&[create, bind]);
            let samples = Command::Plain(Plain::RenderbufferStorageMultisample {
                target: gl::GL_RENDERBUFFER,
                samples: 4,
                internal_format: gl::GL_RGBA8,
                width: 6,
                height: 6,
            });
            assert_eq!(page.told(&[samples]), (FULL, 524));
        });
    }

    /// That is an error of its own, whether there is room for it or not.
    #[test]
    fn what_is_larger_than_any_is_no_matter_of_room() {
        with_page(WebGlVersion::Two, |page| {
            page.has_room(0);
            let huge = 1 << 20;
            let renderbuffer = RENDERBUFFER;
            page.after(&[
                Command::CreateRenderbuffer { renderbuffer },
                Command::BindRenderbuffer {
                    renderbuffer: Some(renderbuffer),
                },
            ]);
            for (width, height) in [(huge, 1), (1, huge)] {
                let storage = Command::Plain(Plain::RenderbufferStorage {
                    target: gl::GL_RENDERBUFFER,
                    internal_format: gl::GL_RGBA8,
                    width,
                    height,
                });
                assert_eq!(page.told(&[storage]), (gl::GL_INVALID_VALUE, 0));
            }
            for (target, side) in [
                (FLAT, FLAT),
                (CUBE, *SIDES.end()),
                (SPACE, SPACE),
                (LAYERS, LAYERS),
            ] {
                page.after(&bind_texture(target));
                let is_deep = matches!(target, SPACE | LAYERS);
                let sizes = match target {
                    CUBE => vec![[huge, huge, 1]],
                    _ if is_deep => vec![[huge, 1, 1], [1, huge, 1], [1, 1, huge]],
                    _ => vec![[huge, 1, 1], [1, huge, 1]],
                };
                for size in sizes {
                    let told = page.told(&[image(Part::All, side, 0, size)]);
                    assert_eq!(told, (gl::GL_INVALID_VALUE, 0), "{target:#x} {size:?}");
                }
                let told = page.told(&[image(Part::All, side, 0, [1; 3])]);
                assert_eq!(told, (gl::GL_OUT_OF_MEMORY, 0), "{target:#x}");
                page.after(&[DELETE]);
            }
        });
    }

    /// Blocks that came before those of a texture that there is no room for are not the next
    /// one's.
    #[test]
    fn blocks_that_have_no_room() {
        with_page(WebGlVersion::One, |page| {
            page.after(&bind_texture(FLAT));
            page.has_room(8);
            let before = Command::BlocksBefore(Data(&[0; 8]));
            let (told, none) = page.told(&[before, compressed(8, &[0; 24])]);
            if told == gl::GL_INVALID_ENUM {
                return;
            }
            assert_eq!((told, none), (gl::GL_OUT_OF_MEMORY, 0));
            assert_eq!(page.after(&[compressed(4, &[0; 8])]), 8);
        });
    }

    /// No renderer says that there are any where no buffer is.
    #[test]
    fn blocks_that_are_nowhere() {
        for version in [WebGlVersion::One, WebGlVersion::Two] {
            with_page(version, |page| {
                page.after(&bind_texture(FLAT));
                let compressed = Command::CompressedTexImage {
                    target: FLAT,
                    level: 0,
                    internal_format: DXT1,
                    size: [4, 4, 1],
                    border: 0,
                    blocks: Blocks::InBuffer { offset: 0, size: 8 },
                };
                assert_eq!(page.after(&[compressed]), 0);
            });
        }
    }

    /// A page isn't told that there is no room for its canvas: it has none any more.
    #[test]
    fn a_canvas_that_has_no_room() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let viz = Viz::new();
            let size = Size::new(10, 10);
            let mut of = |buffer, room| {
                let images = Arc::clone(&viz.images);
                Context::new(display, images, WebGlVersion::One, size, buffer, room)
                    .map(|(context, created)| (context.bytes(), created.is_antialiased))
            };
            let depth = DrawingBufferAttributes {
                depth: true,
                ..PLAIN
            };
            let stencil = DrawingBufferAttributes {
                stencil: true,
                ..PLAIN
            };
            let smooth = |buffer| DrawingBufferAttributes {
                antialias: true,
                ..buffer
            };
            // Three pictures; four samples of each pixel's color, and of what is behind.
            for (buffer, bytes, is_antialiased) in [
                (PLAIN, 1200, false),
                (depth, 1600, false),
                (stencil, 1600, false),
                (smooth(PLAIN), 2800, true),
                (smooth(depth), 4400, true),
            ] {
                assert_eq!(of(buffer, bytes), Ok((bytes, is_antialiased)));
                let over = of(buffer, bytes - 1);
                assert!(matches!(over, Err(Over::Lost(_))), "{over:?}");
            }

            let images = Arc::clone(&viz.images);
            let made = Context::new(display, images, WebGlVersion::One, size, PLAIN, 4801);
            let Ok((mut context, _)) = made else {
                panic!("there is room")
            };
            // As large as it was, it is another with nothing on it.
            let display_p3 = Command::DrawingBufferColorSpace(gfx::PredefinedColorSpace::DisplayP3);
            run(display, &mut context, &[display_p3]);
            assert_eq!(context.bytes(), 1200);
            run(display, &mut context, &[resize(Size::new(20, 20))]);
            assert_eq!(context.bytes(), 4800);
            let array = gl::GL_ARRAY_BUFFER;
            let buffer = [
                Command::CreateBuffer { buffer: BUFFER },
                bind_buffer(array),
                buffer_data(array, 2),
            ];
            run(display, &mut context, &buffer);
            assert_eq!(error(display, &mut context), gl::GL_OUT_OF_MEMORY);
            run(display, &mut context, &[buffer_data(array, 1)]);
            assert_eq!(context.bytes(), 4801);
            let smaller = [resize(Size::new(19, 20)), resize(Size::new(20, 20))];
            run(display, &mut context, &smaller);
            let mut batch = Vec::new();
            push(&mut batch, &resize(Size::new(20, 20))).unwrap();
            // The buffer has one of them.
            context.has_room(4800);
            let over = context.run(display, &batch);
            assert!(matches!(over, Err(Over::Lost(_))), "{over:?}");
        });
    }

    /// Those that a framebuffer has are the page's to delete as well, and not reckoned any
    /// more.
    #[test]
    fn what_is_deleted_is_not_reckoned() {
        with_page(WebGlVersion::One, |page| {
            page.after(&bind_texture(FLAT));
            page.after(&[flat_image(0, 4)]);
            let framebuffer = FramebufferId(4);
            let target = gl::GL_FRAMEBUFFER;
            let bind = |framebuffer| Command::BindFramebuffer {
                target,
                framebuffer,
            };
            let attach = Command::FramebufferTexture2D {
                target,
                attachment: gl::GL_COLOR_ATTACHMENT0,
                texture_target: FLAT,
                texture: Some(TEXTURE),
                level: 0,
            };
            page.after(&[
                Command::CreateFramebuffer { framebuffer },
                bind(Some(framebuffer)),
                attach,
                bind(None),
            ]);
            assert_eq!(page.after(&[DELETE]), 0);
        });
    }
}

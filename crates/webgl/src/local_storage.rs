//! What a page's fragment shaders keep of each pixel from one draw to the next (pixel local
//! storage; Blink's `WebGLShaderPixelLocalStorage`): planes of a framebuffer of the page's
//! own, each of a texture.

use protocol::webgl::{ClearValues, Data, Numbers};

use crate::object::Texture;
use crate::parameter::Kind;
use crate::{Command, Context, Parameter, gl};

/// So many numbers are what a plane is filled with.
pub const PLANE_VALUES: u32 = 4;

/// What is known of it here.
#[derive(Default)]
pub(crate) struct LocalStorage {
    /// How many planes there can be, once a page asked for one.
    planes: Option<i32>,
    /// A page began it, and called nothing since that ends it for certain.
    may_be_on: bool,
}

impl Context {
    /// `isCoherent`: what overlaps in one draw is in order without a barrier.
    pub fn has_coherent_planes(&self) -> bool {
        self.extensions.coherent_planes
    }

    /// Whether what is drawn to can have planes, which is wrong of the canvas.
    fn can_have_planes(&mut self) -> bool {
        let is_pages = self.drawn.is_some();
        if !is_pages {
            self.fail(gl::INVALID_OPERATION);
        }
        is_pages
    }

    /// Whether what is drawn to can have the `plane`th, which is wrong if not.
    fn can_have_plane(&mut self, plane: i32) -> bool {
        if !self.can_have_planes() {
            return false;
        }
        let planes = self.local_storage.planes.unwrap_or_else(|| {
            let name = gl::MAX_PIXEL_LOCAL_STORAGE_PLANES;
            let planes = self.integers(Numbers::OfContext { name });
            let planes = planes.first().copied().unwrap_or(0);
            *self.local_storage.planes.insert(planes)
        });
        let is_one = (0..planes).contains(&plane);
        if !is_one {
            self.fail(gl::INVALID_VALUE);
        }
        is_one
    }

    /// `framebufferTexturePixelLocalStorageWEBGL`. Whether the plane is of `texture` now, as
    /// far as is known here.
    pub fn set_plane_texture(
        &mut self,
        plane: i32,
        texture: Option<&Texture>,
        level: i32,
        layer: i32,
        usage: u32,
    ) -> bool {
        self.end_local_storage();
        if !self.can_have_plane(plane)
            || texture.is_some_and(|texture| !self.may_use(texture.object(), gl::INVALID_OPERATION))
        {
            return false;
        }
        self.run(&Command::PixelLocalTexture {
            plane,
            texture: texture.map(Texture::id),
            level,
            layer,
            usage,
        });
        !self.is_lost()
    }

    /// `framebufferPixelLocalClearValuefvWEBGL` and those like it, of the first
    /// [`PLANE_VALUES`] of `list`.
    pub fn set_plane_clear_value<T: Copy>(
        &mut self,
        plane: i32,
        list: &[T],
        values: fn([T; 4]) -> ClearValues,
    ) {
        if !self.can_have_plane(plane) {
            return;
        }
        let Some(first) = list.first_chunk() else {
            return self.fail(gl::INVALID_VALUE);
        };
        let values = values(*first);
        self.run(&Command::PixelLocalClearValue { plane, values });
    }

    /// `beginPixelLocalStorageWEBGL`.
    pub fn begin_local_storage(&mut self, loads: &[u32]) {
        if self.can_have_planes() {
            self.local_storage.may_be_on = true;
            let loads = Data(bytemuck::cast_slice(loads));
            self.run(&Command::BeginPixelLocalStorage { loads });
        }
    }

    /// `endPixelLocalStorageWEBGL`.
    pub fn finish_local_storage(&mut self, stores: &[u32]) {
        if self.can_have_planes() {
            let stores = Data(bytemuck::cast_slice(stores));
            self.run(&Command::EndPixelLocalStorage { stores });
        }
    }

    /// The page calls something that ends it, also if that is wrong: then the GPU process may
    /// never hear of it.
    pub(crate) fn end_local_storage(&mut self) {
        if std::mem::take(&mut self.local_storage.may_be_on) {
            self.run(&Command::EndPixelLocalStorageImplicit);
        }
    }

    /// `pixelLocalStorageBarrierWEBGL`.
    pub fn local_storage_barrier(&mut self) {
        if self.can_have_planes() {
            self.run(&Command::PixelLocalStorageBarrier);
        }
    }

    /// `getFramebufferPixelLocalStorageParameterWEBGL`, but for the texture.
    pub fn plane_parameter(&mut self, plane: i32, name: u32) -> Parameter {
        if !self.can_have_plane(plane) {
            return Parameter::None;
        }
        let kind = match name {
            gl::PIXEL_LOCAL_CLEAR_VALUE_FLOAT => Kind::Floats,
            gl::PIXEL_LOCAL_CLEAR_VALUE_INT => Kind::Numbers,
            gl::PIXEL_LOCAL_CLEAR_VALUE_UNSIGNED_INT => Kind::Enums,
            gl::PIXEL_LOCAL_INTERNAL_FORMAT => Kind::Enum,
            gl::PIXEL_LOCAL_TEXTURE_LAYER
            | gl::PIXEL_LOCAL_TEXTURE_LEVEL
            | gl::PIXEL_LOCAL_USAGE => Kind::Number,
            _ => {
                self.fail(gl::INVALID_ENUM);
                return Parameter::None;
            }
        };
        self.asked(Numbers::OfPlane { plane, name }, &kind)
    }

    /// Whether the `plane`th is of `texture`, which it was given last: ANGLE may have refused
    /// that, or the texture was deleted while another framebuffer was bound.
    pub fn is_plane_of(&mut self, plane: i32, texture: Option<&Texture>) -> bool {
        if !self.can_have_plane(plane) {
            return false;
        }
        let name = gl::PIXEL_LOCAL_TEXTURE_NAME;
        texture.is_some_and(|texture| {
            let number = self.integers(Numbers::OfPlane { plane, name });
            number.first().map(|number| number.cast_unsigned()) == Some(texture.id().0)
        })
    }
}

//! What a page turned on beyond WebGL itself (`getExtension`), and what it can do by it that
//! has no better place.

use protocol::webgl::{Data, Extension, Extensions, Question, TextOf};

use crate::framebuffer::is_color_attachment;
use crate::object::Shader;
use crate::{Answer, Command, Context, Parameter, gl};

/// Those that a page has as well once it has `extension`, if there are any and the context
/// can have them (WebGL's specifications of each).
fn implied_by(extension: Extension) -> &'static [Extension] {
    match extension {
        Extension::ExtColorBufferFloat => &[Extension::ExtFloatBlend],
        Extension::OesTextureFloat => &[Extension::WebglColorBufferFloat, Extension::ExtFloatBlend],
        Extension::OesTextureHalfFloat => &[Extension::ExtColorBufferHalfFloat],
        Extension::WebglColorBufferFloat => &[Extension::ExtFloatBlend],
        Extension::WebglMultiDraw => &[Extension::AngleInstancedArrays],
        Extension::WebglShaderPixelLocalStorage => &[Extension::OesDrawBuffersIndexed],
        _ => &[],
    }
}

/// What a context has beyond WebGL.
pub(crate) struct Has {
    /// What the GPU process can turn on.
    pub(crate) supported: Extensions,
    /// What the page did.
    pub(crate) on: Extensions,
    pub(crate) astc_hdr: bool,
    pub(crate) coherent_planes: bool,
}

/// An array of a page's that has a number of each of many draws, from the one at `start` on.
#[derive(Debug, Clone, Copy)]
pub struct List<'a> {
    pub numbers: &'a [i32],
    pub start: u32,
}

impl Context {
    /// `getSupportedExtensions`. None once the context is lost.
    pub fn supported_extensions(&self) -> Option<impl Iterator<Item = &'static str>> {
        let supported = self.extensions.supported;
        (!self.is_lost()).then(|| supported.iter().map(Extension::name))
    }

    /// `getExtension`: which one the page calls `name`, in letters of either case, and has
    /// from now on. None if there is none, or the context is lost.
    pub fn enable_extension(&mut self, name: &str) -> Option<Extension> {
        if self.is_lost() {
            return None;
        }
        let mut all = self.extensions.supported.iter();
        let extension = all.find(|one| one.name().eq_ignore_ascii_case(name))?;
        self.turn_on(extension);
        for implied in implied_by(extension) {
            self.turn_on(*implied);
        }
        Some(extension)
    }

    fn turn_on(&mut self, extension: Extension) {
        if self.extensions.supported.has(extension) && self.extensions.on.add(extension) {
            self.run(&Command::EnableExtension(extension));
        }
    }

    /// Whether the page turned `extension` on, or has it by another.
    pub fn has_extension(&self, extension: Extension) -> bool {
        self.extensions.on.has(extension)
    }

    /// `getSupportedProfiles`, of ASTC.
    pub fn has_astc_hdr(&self) -> bool {
        self.extensions.astc_hdr
    }

    /// What of its own OpenGL has as a text.
    pub(crate) fn text(&mut self, which: TextOf) -> Option<String> {
        self.ask(Question::Text(which), |answer| match answer {
            Answer::Text(text) => Some(text.as_str().to_owned()),
            _ => None,
        })
    }

    /// `getTranslatedShaderSource`: nothing of a shader that isn't compiled, or can't be
    /// used. None if the context is lost.
    pub fn translated_source(&mut self, shader: &Shader) -> Option<String> {
        if !self.may_use_shader(shader) {
            return (!self.is_lost()).then(String::new);
        }
        self.text(TextOf::Shader(shader.id()))
    }

    /// `colorMaskiOES`.
    pub fn indexed_color_mask(&mut self, index: u32, mask: [bool; 4]) {
        self.run(&Command::IndexedColorMask { index, mask });
    }

    /// The functions that draw many at once: `count` of them, each with a number of its own
    /// of each of `lists`. Those are where it begins (its first vertex, or if there is a
    /// `kind` the offset of its indices, which are of that), how many vertices it has, and,
    /// if there is a third, how many instances.
    pub fn multi_draw(&mut self, mode: u32, kind: Option<u32>, lists: &[List<'_>], count: i32) {
        let Ok(count) = usize::try_from(count) else {
            return self.fail(gl::INVALID_VALUE);
        };
        let of_each = lists.iter().map(|list| {
            let start = usize::try_from(list.start).ok()?;
            list.numbers.get(start..)?.get(..count)
        });
        let Some(of_each) = of_each.collect::<Option<Vec<_>>>() else {
            return self.fail(gl::INVALID_OPERATION);
        };
        let starts = of_each.first().copied().unwrap_or_default();
        if kind.is_some() && starts.iter().any(|offset| *offset < 0) {
            return self.fail(gl::INVALID_VALUE);
        }
        let draws = of_each.concat();
        self.run(&Command::MultiDraw {
            mode,
            kind,
            is_instanced: lists.len() > 2,
            draws: Data(bytemuck::cast_slice(&draws)),
        });
    }

    /// `drawBuffers`, or the extension's `drawBuffersWEBGL`: which of them there may be at
    /// which place, the GPU process knows.
    pub fn draw_buffers(&mut self, buffers: &[u32]) {
        self.end_local_storage();
        let is_one = |buffer: &u32| match &self.limits_2 {
            Some(limits) => {
                matches!(*buffer, gl::NONE | gl::BACK) || is_color_attachment(limits, *buffer)
            }
            None => true,
        };
        if !buffers.iter().all(is_one) {
            return self.fail(gl::INVALID_ENUM);
        }
        self.run(&Command::DrawBuffers {
            buffers: Data(bytemuck::cast_slice(buffers)),
        });
    }

    /// Whether there is `extension`, for a page that asks for what it brings: which is wrong
    /// if not.
    pub(crate) fn needs(&mut self, extension: Extension) -> bool {
        let has = self.has_extension(extension);
        if !has {
            self.fail(gl::INVALID_ENUM);
        }
        has
    }

    /// `COMPLETION_STATUS_KHR` of something, which `question` asks for unless it is known to
    /// be done: also once the context is lost, or a page would wait forever.
    pub(crate) fn completion(&mut self, is_done: bool, question: Question) -> Parameter {
        if !self.is_lost() && !self.needs(Extension::KhrParallelShaderCompile) {
            return Parameter::None;
        }
        let is_done = is_done
            || self
                .ask(question, |answer| match answer {
                    Answer::IsDone(is_done) => Some(is_done),
                    _ => None,
                })
                .unwrap_or(true);
        Parameter::Bool(is_done)
    }
}

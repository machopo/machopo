//! What there is beyond WebGL itself, for a page to turn on (`getExtension`): which of it a
//! context can have depends on the GPU and its driver.

use serde::{Deserialize, Serialize};

use crate::MaxWireLen;

macro_rules! extensions {
    ($($(#[$doc:meta])* $extension:ident = $name:literal;)*) => {
        /// One of WebGL's extensions, in the order that a page is told them.
        ///
        /// Missing is `EXT_disjoint_timer_query`: how long the GPU takes tells one page of what
        /// others do (nor have Firefox and WebKit it).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
        pub enum Extension {
            $($(#[$doc])* $extension,)*
        }

        impl Extension {
            pub const ALL: &[Self] = &[$(Self::$extension,)*];

            /// As a page asks for it, but that it may have the letters in either case.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$extension => $name,)*
                }
            }
        }
    };
}

extensions! {
    AngleInstancedArrays = "ANGLE_instanced_arrays";
    ExtBlendMinmax = "EXT_blend_minmax";
    ExtClipControl = "EXT_clip_control";
    ExtColorBufferHalfFloat = "EXT_color_buffer_half_float";
    ExtDepthClamp = "EXT_depth_clamp";
    ExtFloatBlend = "EXT_float_blend";
    ExtFragDepth = "EXT_frag_depth";
    ExtPolygonOffsetClamp = "EXT_polygon_offset_clamp";
    ExtShaderTextureLod = "EXT_shader_texture_lod";
    ExtTextureCompressionBptc = "EXT_texture_compression_bptc";
    ExtTextureCompressionRgtc = "EXT_texture_compression_rgtc";
    ExtTextureFilterAnisotropic = "EXT_texture_filter_anisotropic";
    ExtTextureMirrorClampToEdge = "EXT_texture_mirror_clamp_to_edge";
    ExtSrgb = "EXT_sRGB";
    KhrParallelShaderCompile = "KHR_parallel_shader_compile";
    OesElementIndexUint = "OES_element_index_uint";
    OesFboRenderMipmap = "OES_fbo_render_mipmap";
    OesStandardDerivatives = "OES_standard_derivatives";
    OesTextureFloat = "OES_texture_float";
    OesTextureFloatLinear = "OES_texture_float_linear";
    OesTextureHalfFloat = "OES_texture_half_float";
    OesTextureHalfFloatLinear = "OES_texture_half_float_linear";
    OesVertexArrayObject = "OES_vertex_array_object";
    WebglBlendFuncExtended = "WEBGL_blend_func_extended";
    WebglColorBufferFloat = "WEBGL_color_buffer_float";
    WebglCompressedTextureAstc = "WEBGL_compressed_texture_astc";
    WebglCompressedTextureEtc = "WEBGL_compressed_texture_etc";
    WebglCompressedTextureEtc1 = "WEBGL_compressed_texture_etc1";
    WebglCompressedTexturePvrtc = "WEBGL_compressed_texture_pvrtc";
    WebglCompressedTextureS3tc = "WEBGL_compressed_texture_s3tc";
    WebglCompressedTextureS3tcSrgb = "WEBGL_compressed_texture_s3tc_srgb";
    WebglDebugRendererInfo = "WEBGL_debug_renderer_info";
    WebglDebugShaders = "WEBGL_debug_shaders";
    WebglDepthTexture = "WEBGL_depth_texture";
    WebglDrawBuffers = "WEBGL_draw_buffers";
    WebglLoseContext = "WEBGL_lose_context";
    WebglMultiDraw = "WEBGL_multi_draw";
    WebglPolygonMode = "WEBGL_polygon_mode";
}

/// Some of the [`Extension`]s.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Extensions(u64);

const _: () = assert!(Extension::ALL.len() <= 64, "a bit each");

impl Extensions {
    pub const NONE: Self = Self(0);

    fn bit(extension: Extension) -> u64 {
        1_u64.checked_shl(extension as u32).unwrap_or(0)
    }

    pub fn has(self, extension: Extension) -> bool {
        self.0 & Self::bit(extension) != 0
    }

    /// Whether it wasn't there yet.
    pub fn add(&mut self, extension: Extension) -> bool {
        let is_new = !self.has(extension);
        self.0 |= Self::bit(extension);
        is_new
    }

    pub fn iter(self) -> impl Iterator<Item = Extension> {
        let all = Extension::ALL.iter().copied();
        all.filter(move |extension| self.has(*extension))
    }
}

impl FromIterator<Extension> for Extensions {
    fn from_iter<T: IntoIterator<Item = Extension>>(extensions: T) -> Self {
        let mut some = Self::NONE;
        for extension in extensions {
            some.add(extension);
        }
        some
    }
}

impl std::fmt::Debug for Extensions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn some_are_those_that_were_added() {
        let mut some = Extensions::NONE;
        assert_eq!(some.iter().count(), 0);
        let (first, last) = (Extension::ALL[0], Extension::ALL[Extension::ALL.len() - 1]);
        assert!(some.add(last) && some.add(first) && !some.add(last));
        assert!(some.has(first) && !some.has(Extension::ExtSrgb));
        assert_eq!(some.iter().collect::<Vec<_>>(), [first, last]);
        let all: Extensions = Extension::ALL.iter().copied().collect();
        assert_eq!(all.iter().collect::<Vec<_>>(), Extension::ALL);
    }
}

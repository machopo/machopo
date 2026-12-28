//! What there is beyond WebGL itself, for a page to turn on (`getExtension`): which of it a
//! context can have depends on the GPU and its driver.

use serde::{Deserialize, Serialize};

use super::WebGlVersion;
use crate::MaxWireLen;

macro_rules! extensions {
    ($($(#[$doc:meta])* $extension:ident = $name:literal, in $($version:ident)|+;)*) => {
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

            /// Whether there is such a one for a context of `version`: much of what WebGL 1
            /// has as an extension is WebGL 2 itself.
            pub const fn is_of(self, version: WebGlVersion) -> bool {
                match self {
                    $(Self::$extension => matches!(version, $(WebGlVersion::$version)|+),)*
                }
            }
        }
    };
}

extensions! {
    AngleInstancedArrays = "ANGLE_instanced_arrays", in One;
    ExtBlendMinmax = "EXT_blend_minmax", in One;
    ExtClipControl = "EXT_clip_control", in One | Two;
    ExtColorBufferFloat = "EXT_color_buffer_float", in Two;
    ExtColorBufferHalfFloat = "EXT_color_buffer_half_float", in One | Two;
    ExtConservativeDepth = "EXT_conservative_depth", in Two;
    ExtDepthClamp = "EXT_depth_clamp", in One | Two;
    ExtFloatBlend = "EXT_float_blend", in One | Two;
    ExtFragDepth = "EXT_frag_depth", in One;
    ExtPolygonOffsetClamp = "EXT_polygon_offset_clamp", in One | Two;
    ExtRenderSnorm = "EXT_render_snorm", in Two;
    ExtShaderTextureLod = "EXT_shader_texture_lod", in One;
    ExtTextureCompressionBptc = "EXT_texture_compression_bptc", in One | Two;
    ExtTextureCompressionRgtc = "EXT_texture_compression_rgtc", in One | Two;
    ExtTextureFilterAnisotropic = "EXT_texture_filter_anisotropic", in One | Two;
    ExtTextureMirrorClampToEdge = "EXT_texture_mirror_clamp_to_edge", in One | Two;
    ExtTextureNorm16 = "EXT_texture_norm16", in Two;
    ExtSrgb = "EXT_sRGB", in One;
    KhrParallelShaderCompile = "KHR_parallel_shader_compile", in One | Two;
    NvShaderNoperspectiveInterpolation = "NV_shader_noperspective_interpolation", in Two;
    OesDrawBuffersIndexed = "OES_draw_buffers_indexed", in Two;
    OesElementIndexUint = "OES_element_index_uint", in One;
    OesFboRenderMipmap = "OES_fbo_render_mipmap", in One;
    OesSampleVariables = "OES_sample_variables", in Two;
    OesShaderMultisampleInterpolation = "OES_shader_multisample_interpolation", in Two;
    OesStandardDerivatives = "OES_standard_derivatives", in One;
    OesTextureFloat = "OES_texture_float", in One;
    OesTextureFloatLinear = "OES_texture_float_linear", in One | Two;
    OesTextureHalfFloat = "OES_texture_half_float", in One;
    OesTextureHalfFloatLinear = "OES_texture_half_float_linear", in One;
    OesVertexArrayObject = "OES_vertex_array_object", in One;
    WebglBlendFuncExtended = "WEBGL_blend_func_extended", in One | Two;
    WebglClipCullDistance = "WEBGL_clip_cull_distance", in Two;
    WebglColorBufferFloat = "WEBGL_color_buffer_float", in One;
    WebglCompressedTextureAstc = "WEBGL_compressed_texture_astc", in One | Two;
    WebglCompressedTextureEtc = "WEBGL_compressed_texture_etc", in One | Two;
    WebglCompressedTextureEtc1 = "WEBGL_compressed_texture_etc1", in One | Two;
    WebglCompressedTexturePvrtc = "WEBGL_compressed_texture_pvrtc", in One | Two;
    WebglCompressedTextureS3tc = "WEBGL_compressed_texture_s3tc", in One | Two;
    WebglCompressedTextureS3tcSrgb = "WEBGL_compressed_texture_s3tc_srgb", in One | Two;
    WebglDebugRendererInfo = "WEBGL_debug_renderer_info", in One | Two;
    WebglDebugShaders = "WEBGL_debug_shaders", in One | Two;
    WebglDepthTexture = "WEBGL_depth_texture", in One;
    WebglDrawBuffers = "WEBGL_draw_buffers", in One;
    WebglLoseContext = "WEBGL_lose_context", in One | Two;
    WebglMultiDraw = "WEBGL_multi_draw", in One | Two;
    WebglPolygonMode = "WEBGL_polygon_mode", in One | Two;
    WebglProvokingVertex = "WEBGL_provoking_vertex", in Two;
    WebglRenderSharedExponent = "WEBGL_render_shared_exponent", in Two;
    WebglShaderPixelLocalStorage = "WEBGL_shader_pixel_local_storage", in Two;
    WebglStencilTexturing = "WEBGL_stencil_texturing", in Two;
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

    #[test]
    fn a_version_has_extensions_of_its_own() {
        let versions = [WebGlVersion::One, WebGlVersion::Two];
        let of = |extension: Extension| versions.map(|version| extension.is_of(version));
        assert_eq!(of(Extension::OesVertexArrayObject), [true, false]);
        assert_eq!(of(Extension::WebglMultiDraw), [true, true]);
        assert_eq!(of(Extension::ExtTextureNorm16), [false, true]);
        assert!(Extension::ALL.iter().all(|one| of(*one) != [false; 2]));
    }
}

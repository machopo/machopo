//! Which of WebGL's extensions a context can have, and how ANGLE is told that it has one
//! (Chromium's `WebGLExtension`s, each of which knows the names of its own).

use std::ffi::CStr;

use gl_angle::{Current, gl};
use protocol::webgl::{Extension, Extensions as Some, WebGlVersion};

/// One of ANGLE's extensions, and what it is to one of WebGL's.
enum Name {
    /// There is none without it.
    On(&'static CStr),
    /// Nor without this one, which the page has only once it asks for that.
    Needs(&'static CStr),
    /// More of the same, where there is that.
    Also(&'static CStr),
}

use Name::{Also, Needs, On};

/// Every name that ANGLE is ever asked for: none comes from a renderer. In WebGL 2, what
/// some need besides is there without a name.
fn names(extension: Extension, version: WebGlVersion) -> &'static [Name] {
    match extension {
        Extension::ExtColorBufferHalfFloat if version == WebGlVersion::Two => {
            &[On(c"GL_EXT_color_buffer_half_float")]
        }
        Extension::WebglMultiDraw if version == WebGlVersion::Two => &[On(c"GL_ANGLE_multi_draw")],
        Extension::AngleInstancedArrays => &[On(c"GL_ANGLE_instanced_arrays")],
        Extension::ExtBlendMinmax => &[On(c"GL_EXT_blend_minmax")],
        Extension::ExtClipControl => &[On(c"GL_EXT_clip_control")],
        Extension::ExtColorBufferFloat => &[On(c"GL_EXT_color_buffer_float")],
        Extension::ExtColorBufferHalfFloat => &[
            On(c"GL_EXT_color_buffer_half_float"),
            Needs(c"GL_OES_texture_half_float"),
        ],
        Extension::ExtConservativeDepth => &[On(c"GL_EXT_conservative_depth")],
        Extension::ExtDepthClamp => &[On(c"GL_EXT_depth_clamp")],
        Extension::ExtFloatBlend => &[On(c"GL_EXT_float_blend")],
        Extension::ExtFragDepth => &[On(c"GL_EXT_frag_depth")],
        Extension::ExtPolygonOffsetClamp => &[On(c"GL_EXT_polygon_offset_clamp")],
        Extension::ExtRenderSnorm => &[On(c"GL_EXT_render_snorm")],
        Extension::ExtShaderTextureLod => &[On(c"GL_EXT_shader_texture_lod")],
        Extension::ExtTextureCompressionBptc => &[On(c"GL_EXT_texture_compression_bptc")],
        Extension::ExtTextureCompressionRgtc => &[On(c"GL_EXT_texture_compression_rgtc")],
        Extension::ExtTextureFilterAnisotropic => &[On(c"GL_EXT_texture_filter_anisotropic")],
        Extension::ExtTextureMirrorClampToEdge => &[On(c"GL_EXT_texture_mirror_clamp_to_edge")],
        Extension::ExtTextureNorm16 => &[On(c"GL_EXT_texture_norm16")],
        Extension::ExtSrgb => &[On(c"GL_EXT_sRGB")],
        Extension::KhrParallelShaderCompile => &[On(c"GL_KHR_parallel_shader_compile")],
        Extension::NvShaderNoperspectiveInterpolation => {
            &[On(c"GL_NV_shader_noperspective_interpolation")]
        }
        Extension::OesDrawBuffersIndexed => &[On(c"GL_OES_draw_buffers_indexed")],
        Extension::OesElementIndexUint => &[On(c"GL_OES_element_index_uint")],
        Extension::OesFboRenderMipmap => &[On(c"GL_OES_fbo_render_mipmap")],
        Extension::OesSampleVariables => &[On(c"GL_OES_sample_variables")],
        Extension::OesShaderMultisampleInterpolation => {
            &[On(c"GL_OES_shader_multisample_interpolation")]
        }
        Extension::OesStandardDerivatives => &[On(c"GL_OES_standard_derivatives")],
        Extension::OesTextureFloat => &[On(c"GL_OES_texture_float")],
        Extension::OesTextureFloatLinear => &[On(c"GL_OES_texture_float_linear")],
        Extension::OesTextureHalfFloat => &[On(c"GL_OES_texture_half_float")],
        Extension::OesTextureHalfFloatLinear => &[On(c"GL_OES_texture_half_float_linear")],
        Extension::OesVertexArrayObject => &[On(c"GL_OES_vertex_array_object")],
        Extension::WebglBlendFuncExtended => &[On(c"GL_EXT_blend_func_extended")],
        Extension::WebglClipCullDistance => &[On(c"GL_ANGLE_clip_cull_distance")],
        Extension::WebglColorBufferFloat => &[
            On(c"GL_CHROMIUM_color_buffer_float_rgba"),
            Also(FLOAT_RGB),
            Needs(c"GL_OES_texture_float"),
        ],
        Extension::WebglCompressedTextureAstc => {
            &[On(c"GL_KHR_texture_compression_astc_ldr"), Also(ASTC_HDR)]
        }
        Extension::WebglCompressedTextureEtc => &[On(c"GL_ANGLE_compressed_texture_etc")],
        Extension::WebglCompressedTextureEtc1 => &[On(c"GL_OES_compressed_ETC1_RGB8_texture")],
        Extension::WebglCompressedTexturePvrtc => &[On(c"GL_IMG_texture_compression_pvrtc")],
        Extension::WebglCompressedTextureS3tc => &[
            On(c"GL_EXT_texture_compression_dxt1"),
            On(c"GL_ANGLE_texture_compression_dxt3"),
            On(c"GL_ANGLE_texture_compression_dxt5"),
        ],
        Extension::WebglCompressedTextureS3tcSrgb => &[On(c"GL_EXT_texture_compression_s3tc_srgb")],
        // Its texts are ones that every OpenGL has, and losing a context is the renderer's.
        Extension::WebglDebugRendererInfo | Extension::WebglLoseContext => &[],
        Extension::WebglDebugShaders => &[On(c"GL_ANGLE_translated_shader_source")],
        // The first is the second, but for reading them. ANGLE has all of them on in every
        // context, so whether a page may use them is its renderer's to say.
        Extension::WebglDepthTexture => &[
            Needs(c"GL_ANGLE_depth_texture"),
            Needs(c"GL_OES_packed_depth_stencil"),
        ],
        Extension::WebglDrawBuffers => &[On(c"GL_EXT_draw_buffers")],
        Extension::WebglMultiDraw => {
            &[On(c"GL_ANGLE_multi_draw"), On(c"GL_ANGLE_instanced_arrays")]
        }
        Extension::WebglPolygonMode => &[On(c"GL_ANGLE_polygon_mode")],
        Extension::WebglProvokingVertex => &[On(c"GL_ANGLE_provoking_vertex")],
        Extension::WebglRenderSharedExponent => &[On(c"GL_QCOM_render_shared_exponent")],
        Extension::WebglShaderPixelLocalStorage => &[
            On(c"GL_ANGLE_shader_pixel_local_storage"),
            Also(COHERENT_PLANES),
            // ANGLE turns these on with it.
            Also(c"GL_OES_draw_buffers_indexed"),
            Also(c"GL_EXT_draw_buffers_indexed"),
            Also(c"GL_EXT_shader_framebuffer_fetch_non_coherent"),
        ],
        Extension::WebglStencilTexturing => &[On(c"GL_ANGLE_stencil_texturing")],
    }
}

const ASTC_HDR: &CStr = c"GL_KHR_texture_compression_astc_hdr";
const COHERENT_PLANES: &CStr = c"GL_ANGLE_shader_pixel_local_storage_coherent";
const FLOAT_RGB: &CStr = c"GL_CHROMIUM_color_buffer_float_rgb";

/// What a context has beyond WebGL, or could have.
pub(super) struct Extensions {
    version: WebGlVersion,
    /// Those that a page can turn on.
    pub(super) supported: Some,
    pub(super) has_astc_hdr: bool,
    pub(super) has_coherent_planes: bool,
    /// ANGLE's that it turns on when it is asked to: of the others that is an error, also of
    /// some that are always on.
    requestable: String,
    /// The page can draw to a texture of floats.
    draws_on_floats: bool,
}

fn has(list: &str, name: &CStr) -> bool {
    let mut names = list.split_ascii_whitespace();
    names.any(|one| one.as_bytes() == name.to_bytes())
}

impl Extensions {
    /// Those of `gl`'s context, which is new and of `version`.
    pub(super) fn of(gl: &mut Current<'_>, version: WebGlVersion) -> Self {
        Self::of_names(gl.extensions(), version)
    }

    /// Those of a context that has the names `on` on, and turns on the others when asked.
    fn of_names([on, requestable]: [String; 2], version: WebGlVersion) -> Self {
        let is_there = |name| has(&on, name) || has(&requestable, name);
        let all = Extension::ALL.iter().copied();
        let all = all.filter(|extension| extension.is_of(version));
        let supported = all.filter(|extension| {
            names(*extension, version).iter().all(|name| match name {
                On(name) | Needs(name) => is_there(name),
                Also(_) => true,
            })
        });
        Self {
            version,
            supported: supported.collect(),
            has_astc_hdr: is_there(ASTC_HDR),
            has_coherent_planes: is_there(COHERENT_PLANES),
            requestable,
            draws_on_floats: false,
        }
    }

    /// The page has `extension` from now on, if it can.
    pub(super) fn turn_on(&mut self, gl: &mut Current<'_>, extension: Extension) {
        for name in names(extension, self.version) {
            if let On(name) | Also(name) = name
                && has(&self.requestable, name)
            {
                gl.request_extension(name);
            }
        }
        if extension == Extension::WebglColorBufferFloat && self.supported.has(extension) {
            self.draws_on_floats = true;
        }
    }

    /// What ANGLE is told that a texture is to be, which a page calls `internal_format` and
    /// whose pixels are of `kind`: floats that can be drawn to have a name of their own.
    pub(super) fn internal_format(&self, internal_format: i32, kind: u32) -> i32 {
        if !self.draws_on_floats || kind != gl::GL_FLOAT {
            return internal_format;
        }
        match internal_format.cast_unsigned() {
            gl::GL_RGBA => gl::GL_RGBA32F.cast_signed(),
            // Not every GPU draws to these.
            gl::GL_RGB if has(&self.requestable, FLOAT_RGB) => gl::GL_RGB32F.cast_signed(),
            _ => internal_format,
        }
    }
}

#[cfg(test)]
mod tests {
    use gfx::{Color, Size};
    use gl_angle::{Display, WebGl};
    use protocol::webgl::{
        Answer, Blocks, BufferId, Command, Data, DrawingBufferAttributes, FramebufferId, Numbers,
        Part, PixelsOf, Plain, ProgramId, Question, ShaderId, Texels, TextOf, TextureId,
        VertexArrayId, WebGlVersion, push,
    };

    use super::super::context::{Context, Over};
    use super::super::drawing_buffer::tests::{
        CLEAR, clear_color, color, error, integers, new, run, triangle, triangles,
    };
    use super::super::pictures::tests::{SIZE, Viz};
    use super::super::tests::with_angle;
    use super::*;
    use crate::wgpu_renderer::drawing_tests;

    const NOTHING: [u8; 4] = [0; 4];
    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const FLAT: u32 = gl::GL_TEXTURE_2D;

    /// Those that every GPU has that Chromium has WebGL on, so that no test here passes only
    /// because there is nothing to test.
    const EVERYWHERE: [Extension; 13] = [
        Extension::AngleInstancedArrays,
        Extension::ExtBlendMinmax,
        Extension::ExtTextureFilterAnisotropic,
        Extension::OesElementIndexUint,
        Extension::OesStandardDerivatives,
        Extension::OesTextureHalfFloat,
        Extension::OesVertexArrayObject,
        Extension::WebglDebugRendererInfo,
        Extension::WebglDebugShaders,
        Extension::WebglDepthTexture,
        Extension::WebglDrawBuffers,
        Extension::WebglLoseContext,
        Extension::WebglMultiDraw,
    ];

    /// What GPUs have that the tests don't run on: there is one if ANGLE has all that it
    /// needs, whether that is on or not.
    #[test]
    fn a_context_can_have_what_angle_has_all_of() {
        let of = |on: &str, requestable: &str| {
            Extensions::of_names([on, requestable].map(str::to_owned), WebGlVersion::One)
        };
        let some = |on, requestable| {
            let mut supported: Vec<_> = of(on, requestable).supported.iter().collect();
            // They need nothing.
            let always = [
                Extension::WebglDebugRendererInfo,
                Extension::WebglLoseContext,
            ];
            supported.retain(|one| !always.contains(one));
            supported
        };
        assert_eq!(some("", ""), []);
        assert_eq!(some("GL_EXT_sRGB_write_control", ""), []);
        assert_eq!(some("GL_EXT_sRGB ", ""), [Extension::ExtSrgb]);
        assert_eq!(some("GL_A ", "GL_B GL_EXT_sRGB "), [Extension::ExtSrgb]);
        let half = "GL_EXT_color_buffer_half_float ";
        assert_eq!(some("", half), []);
        let both = [
            Extension::ExtColorBufferHalfFloat,
            Extension::OesTextureHalfFloat,
        ];
        assert_eq!(some("GL_OES_texture_half_float", half), both);
        let dxt = "GL_EXT_texture_compression_dxt1 GL_ANGLE_texture_compression_dxt3 ";
        assert_eq!(some(dxt, ""), []);
        let dxt5 = "GL_ANGLE_texture_compression_dxt5";
        assert_eq!(some(dxt, dxt5), [Extension::WebglCompressedTextureS3tc]);

        let astc = "GL_KHR_texture_compression_astc_ldr";
        assert_eq!(some("", astc), [Extension::WebglCompressedTextureAstc]);
        assert!(!of("", astc).has_astc_hdr);
        assert!(of(astc, "GL_KHR_texture_compression_astc_hdr").has_astc_hdr);

        let of_2 = |names: &str| {
            let names = [String::new(), names.to_owned()];
            Extensions::of_names(names, WebGlVersion::Two).supported
        };
        assert!(of_2("GL_EXT_render_snorm").has(Extension::ExtRenderSnorm));
        // Overlapping triangles may need a page's help to be drawn in order.
        let planes = "GL_ANGLE_shader_pixel_local_storage";
        assert!(of_2(planes).has(Extension::WebglShaderPixelLocalStorage));
        assert!(!of("", planes).has_coherent_planes);
        let coherent = "GL_ANGLE_shader_pixel_local_storage_coherent";
        assert!(of(coherent, planes).has_coherent_planes);
        assert!(!of_2("GL_EXT_texture_norm16").has(Extension::ExtRenderSnorm));

        // OpenGL ES 3 has the rest of what they need.
        let names = [String::new(), format!("{half} GL_ANGLE_multi_draw")];
        for (version, are_there) in [(WebGlVersion::One, false), (WebGlVersion::Two, true)] {
            let supported = Extensions::of_names(names.clone(), version).supported;
            let these = [
                Extension::ExtColorBufferHalfFloat,
                Extension::WebglMultiDraw,
            ];
            assert_eq!(these.map(|one| supported.has(one)), [are_there; 2]);
        }
    }

    /// Not every GPU draws to those without alpha.
    #[test]
    fn floats_to_draw_to_have_names() {
        let names = |names: &str| {
            let names = [String::new(), names.to_owned()];
            let mut some = Extensions::of_names(names, WebGlVersion::One);
            some.draws_on_floats = true;
            let of = |format: u32, kind| {
                let format = some.internal_format(format.cast_signed(), kind);
                format.cast_unsigned()
            };
            [
                of(gl::GL_RGBA, gl::GL_FLOAT),
                of(gl::GL_RGB, gl::GL_FLOAT),
                of(gl::GL_RGBA, gl::GL_UNSIGNED_BYTE),
                of(gl::GL_ALPHA, gl::GL_FLOAT),
            ]
        };
        let both = "GL_CHROMIUM_color_buffer_float_rgba GL_CHROMIUM_color_buffer_float_rgb";
        let wanted = [gl::GL_RGBA32F, gl::GL_RGB32F, gl::GL_RGBA, gl::GL_ALPHA];
        assert_eq!(names(both), wanted);
        let one = "GL_CHROMIUM_color_buffer_float_rgba";
        let wanted = [gl::GL_RGBA32F, gl::GL_RGB, gl::GL_RGBA, gl::GL_ALPHA];
        assert_eq!(names(one), wanted);
    }

    /// Each that there is brings its own names, and only they.
    #[test]
    fn a_page_has_what_it_asks_for_and_no_more() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let versions = [WebGlVersion::One, WebGlVersion::Two];
            for (extension, version) in Extension::ALL
                .iter()
                .flat_map(|extension| versions.map(|version| (*extension, version)))
            {
                let webgl = match version {
                    WebGlVersion::One => WebGl::One,
                    WebGlVersion::Two => WebGl::Two,
                };
                let mut context = display.create_context(webgl).unwrap();
                let mut gl = display.make_current(&mut context).unwrap();
                let mut extensions = Extensions::of(&mut gl, version);
                let is_there = extensions.supported.has(extension);
                if !extension.is_of(version) {
                    assert!(!is_there);
                    continue;
                }
                assert!(is_there || !EVERYWHERE.contains(&extension));
                let on = |gl: &mut Current<'_>| {
                    let [on, _] = gl.extensions();
                    on.split_ascii_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                };
                let before = on(&mut gl);
                extensions.turn_on(&mut gl, extension);
                let error = gl.get_error();
                assert_eq!(error, gl::GL_NO_ERROR, "{extension:?} {version:?}");
                let after = on(&mut gl);
                let is_on = |name: &CStr| after.iter().any(|one| one == name.to_str().unwrap());
                for name in names(extension, version) {
                    match name {
                        On(name) => assert!(is_on(name) || !is_there, "{name:?}"),
                        Needs(_) | Also(_) => {}
                    }
                }
                let new = after.iter().filter(|name| !before.contains(name));
                for name in new {
                    let is_one = |of: &Name| match of {
                        On(one) | Also(one) => one.to_str().unwrap() == name,
                        Needs(_) => false,
                    };
                    let names = names(extension, version);
                    assert!(names.iter().any(is_one), "{extension:?} {name}");
                }
            }
        });
    }

    /// Has `test` done with a context of WebGL 1's that has `extension`, and what it is drawn
    /// with; unless there is none.
    fn with(
        extension: Extension,
        buffer: DrawingBufferAttributes,
        test: impl FnOnce(&mut Display, &mut Context, &mut Viz) + Send + 'static,
    ) {
        with_in(WebGlVersion::One, extension, buffer, test);
    }

    /// As [`with`], and with one of WebGL 2's, which has it by itself if it isn't an
    /// extension there.
    fn with_or_in_two(
        extension: Extension,
        buffer: DrawingBufferAttributes,
        test: impl FnOnce(&mut Display, &mut Context, &mut Viz) + Copy + Send + 'static,
    ) {
        with_in(WebGlVersion::One, extension, buffer, test);
        with_in(WebGlVersion::Two, extension, buffer, test);
    }

    fn with_in(
        version: WebGlVersion,
        extension: Extension,
        buffer: DrawingBufferAttributes,
        test: impl FnOnce(&mut Display, &mut Context, &mut Viz) + Send + 'static,
    ) {
        let _gpu = drawing_tests::gpu();
        with_angle(move |display| {
            let mut viz = Viz::new();
            let (mut context, created) = new(display, &viz.images, version, SIZE, buffer);
            if created.extensions.has(extension) {
                let on = Command::EnableExtension(extension);
                run(display, &mut context, &[on]);
            } else if extension.is_of(version) {
                assert!(!EVERYWHERE.contains(&extension));
                return;
            }
            test(display, &mut context, &mut viz);
            assert_eq!(error(display, &mut context), gl::GL_NO_ERROR);
        });
    }

    fn pixel(display: &mut Display, context: &mut Context, [x, y]: [i32; 2]) -> [u8; 4] {
        let which = PixelsOf {
            x,
            y,
            width: 1,
            height: 1,
            format: gl::GL_RGBA,
            kind: gl::GL_UNSIGNED_BYTE,
            bytes: 4,
        };
        match context.answer(display, Question::Pixels(which)) {
            Ok(Answer::Pixels(pixels)) => pixels.bytes.to_vec().try_into().unwrap(),
            other => panic!("{other:?}"),
        }
    }

    fn numbers(all: &[i32]) -> Data<'static> {
        let bytes: Vec<u8> = all.iter().flat_map(|one| one.to_ne_bytes()).collect();
        Data(bytes.leak())
    }

    /// All of the canvas, in red, and in blue.
    fn both() -> Vec<Command<'static>> {
        let all = |red| [[-1., -1., 0., red], [3., -1., 0., red], [-1., 3., 0., red]];
        triangles(&[all(1.), all(0.)].concat())
    }

    /// The left half in one, the right half in the other, however many are drawn how.
    #[test]
    fn many_are_drawn_as_each_alone_would_be() {
        with_or_in_two(
            Extension::WebglMultiDraw,
            DrawingBufferAttributes::default(),
            |display, context, _| {
                let half = |left: f32, red| {
                    let right = left + 1.0;
                    [
                        [left, -1., 0., red],
                        [right, -1., 0., red],
                        [left, 3., 0., red],
                    ]
                };
                let begin = triangles(&[half(-1., 1.), half(0., 0.)].concat());
                run(display, context, &begin);
                let (target, buffer) = (gl::GL_ELEMENT_ARRAY_BUFFER, BufferId(7));
                // The second of them first, and one that is no part of either.
                let indices = [9u8, 3, 4, 5, 0, 1, 2];
                let with_indices = [
                    Command::CreateBuffer { buffer },
                    Command::BindBuffer {
                        target,
                        buffer: Some(buffer),
                    },
                    Command::BufferDataFrom {
                        target,
                        data: Data(indices.to_vec().leak()),
                        usage: gl::GL_STATIC_DRAW,
                    },
                ];
                run(display, context, &with_indices);
                let bytes = Some(gl::GL_UNSIGNED_BYTE);
                // What each has, and whether the left is there then, and the right.
                let cases: [(_, _, &[i32], _); 12] = [
                    (None, false, &[0, 3, 3, 3], [true, true]),
                    (None, false, &[3, 3], [false, true]),
                    (None, false, &[0, 3, 3, 0], [true, false]),
                    (None, false, &[], [false, false]),
                    (None, true, &[0, 3, 3, 3, 1, 2], [true, true]),
                    (None, true, &[0, 3, 3, 3, 0, 1], [false, true]),
                    (bytes, false, &[1, 4, 3, 3], [true, true]),
                    (bytes, false, &[1, 4, 3, 0], [false, true]),
                    (bytes, false, &[4, 3], [true, false]),
                    (bytes, true, &[1, 4, 3, 3, 1, 0], [false, true]),
                    (bytes, true, &[4, 3, 2], [true, false]),
                    // What is over has no part in it.
                    (None, true, &[0, 3, 1, 5], [true, false]),
                ];
                for (kind, is_instanced, draws, wanted) in cases {
                    let draw = Command::MultiDraw {
                        mode: gl::GL_TRIANGLES,
                        kind,
                        is_instanced,
                        draws: numbers(draws),
                    };
                    run(display, context, &[CLEAR, draw]);
                    let sides = [1, 32].map(|x| pixel(display, context, [x, 1]) != NOTHING);
                    assert_eq!(sides, wanted, "{kind:?} {is_instanced} {draws:?}");
                }
                // One more than there may be of either has nothing drawn.
                let draw = Command::MultiDraw {
                    mode: gl::GL_TRIANGLES,
                    kind: bytes,
                    is_instanced: false,
                    draws: numbers(&[4, 1, 3, -1]),
                };
                run(display, context, &[CLEAR, draw]);
                assert_eq!(error(display, context), gl::GL_INVALID_VALUE);
                assert_eq!(pixel(display, context, [1, 1]), NOTHING);
            },
        );
    }

    #[test]
    fn a_thing_is_drawn_many_times_over() {
        with_or_in_two(
            Extension::AngleInstancedArrays,
            DrawingBufferAttributes::default(),
            |display, context, _| {
                run(display, context, &both());
                let (target, buffer) = (gl::GL_ELEMENT_ARRAY_BUFFER, BufferId(7));
                let begin = [
                    Command::CreateBuffer { buffer },
                    Command::BindBuffer {
                        target,
                        buffer: Some(buffer),
                    },
                    Command::BufferDataFrom {
                        target,
                        data: Data(&[9, 3, 4, 5]),
                        usage: gl::GL_STATIC_DRAW,
                    },
                    Command::Plain(Plain::VertexAttribDivisor {
                        index: 0,
                        divisor: 0,
                    }),
                ];
                run(display, context, &begin);
                let arrays = |instances| Command::DrawArraysInstanced {
                    mode: gl::GL_TRIANGLES,
                    first: 0,
                    count: 3,
                    instances,
                };
                let elements = |instances| Command::DrawElementsInstanced {
                    mode: gl::GL_TRIANGLES,
                    count: 3,
                    kind: gl::GL_UNSIGNED_BYTE,
                    offset: 1,
                    instances,
                };
                for (draw, wanted) in [
                    (arrays(2), RED),
                    (arrays(0), NOTHING),
                    (elements(1), BLUE),
                    (elements(0), NOTHING),
                ] {
                    run(display, context, &[CLEAR, draw]);
                    assert_eq!(pixel(display, context, [5, 5]), wanted, "{draw:?}");
                }
            },
        );
    }

    /// WebGL 1 has one attribute at least that isn't the same for all corners of an instance.
    #[test]
    fn a_thing_with_all_its_corners_in_one_place() {
        for version in [WebGlVersion::One, WebGlVersion::Two] {
            let (extension, buffer) = (Extension::AngleInstancedArrays, Default::default());
            with_in(version, extension, buffer, move |display, context, _| {
                run(display, context, &both());
                let divisor = Command::Plain(Plain::VertexAttribDivisor {
                    index: 0,
                    divisor: 1,
                });
                let draw = Command::DrawArraysInstanced {
                    mode: gl::GL_TRIANGLES,
                    first: 0,
                    count: 3,
                    instances: 1,
                };
                run(display, context, &[CLEAR, divisor, draw]);
                let wanted = match version {
                    WebGlVersion::One => gl::GL_INVALID_OPERATION,
                    WebGlVersion::Two => gl::GL_NO_ERROR,
                };
                assert_eq!(error(display, context), wanted, "{version:?}");
                assert_eq!(pixel(display, context, [5, 5]), NOTHING);
            });
        }
    }

    /// Where the corners are is an array's own, and one that is deleted is the context's own
    /// again.
    #[test]
    fn an_array_of_vertices_is_bound_by_its_number() {
        with_or_in_two(
            Extension::OesVertexArrayObject,
            DrawingBufferAttributes::default(),
            |display, context, _| {
                run(display, context, &both());
                let array = VertexArrayId(5);
                let bind = |array| Command::BindVertexArray { array };
                let draws = |display: &mut Display, context: &mut Context, first| {
                    run(display, context, &[first, CLEAR, triangle(0)]);
                    pixel(display, context, [5, 5]) == RED
                };
                run(display, context, &[Command::CreateVertexArray { array }]);
                assert!(!draws(display, context, bind(Some(array))));
                assert!(draws(display, context, bind(None)));
                assert!(!draws(display, context, bind(Some(array))));
                let delete = Command::DeleteVertexArray { array };
                assert!(draws(display, context, delete));
                for gone in [bind(Some(array)), delete] {
                    let mut batch = Vec::new();
                    push(&mut batch, &gone).unwrap();
                    let ran = context.run(display, &batch);
                    assert!(matches!(ran, Err(Over::Lost(_))), "{ran:?}");
                }
            },
        );
    }

    /// A page has no color drawn to its canvas and has it cleared for the next picture all
    /// the same; its own framebuffers are as they are.
    #[test]
    fn a_canvas_that_no_color_goes_to() {
        for (antialias, alpha) in [(false, true), (true, true), (true, false)] {
            let buffer = DrawingBufferAttributes {
                antialias,
                alpha,
                ..Default::default()
            };
            with_or_in_two(
                Extension::WebglDrawBuffers,
                buffer,
                |display, context, viz| {
                    const FIRST: u32 = gl::GL_COLOR_ATTACHMENT0;
                    let to = |buffers: &[u32]| Command::DrawBuffers {
                        buffers: numbers(
                            &buffers.iter().map(|one| *one as i32).collect::<Vec<_>>(),
                        ),
                    };
                    let red = clear_color([1.0, 0.0, 0.0, 1.0]);
                    let (framebuffer, texture) = (FramebufferId(4), TextureId(3));
                    let own = [
                        Command::CreateTexture { texture },
                        Command::BindTexture {
                            target: FLAT,
                            texture: Some(texture),
                        },
                        Command::TexImage {
                            part: Part::All,
                            target: FLAT,
                            level: 0,
                            size: [2, 2, 1],
                            internal_format: gl::GL_RGBA.cast_signed(),
                            border: 0,
                            format: gl::GL_RGBA,
                            kind: gl::GL_UNSIGNED_BYTE,
                            pixels: Texels::Zeros,
                        },
                        Command::CreateFramebuffer { framebuffer },
                        Command::BindFramebuffer {
                            target: gl::GL_FRAMEBUFFER,
                            framebuffer: Some(framebuffer),
                        },
                        Command::FramebufferTexture2D {
                            target: gl::GL_FRAMEBUFFER,
                            attachment: FIRST,
                            texture_target: FLAT,
                            texture: Some(texture),
                            level: 0,
                        },
                        Command::BindFramebuffer {
                            target: gl::GL_FRAMEBUFFER,
                            framebuffer: None,
                        },
                    ];
                    run(display, context, &own);
                    let buffer_and_mask = |display: &mut Display, context: &mut Context| {
                        let buffer = integers(display, context, gl::GL_DRAW_BUFFER0);
                        let mask = integers(display, context, gl::GL_COLOR_WRITEMASK);
                        (buffer[0] as u32, mask)
                    };
                    let all = vec![1; 4];
                    assert_eq!(
                        buffer_and_mask(display, context),
                        (gl::GL_BACK, all.clone())
                    );
                    run(display, context, &[red, CLEAR, to(&[gl::GL_NONE])]);
                    assert_eq!(
                        buffer_and_mask(display, context),
                        (gl::GL_NONE, all.clone())
                    );
                    // Red, and the next is nothing, as that isn't the page's doing.
                    let shown = context.show(display).unwrap().unwrap();
                    assert_eq!(color(viz, &shown, Color::WHITE), RED);
                    run(display, context, &[CLEAR]);
                    let shown = context.show(display).unwrap().unwrap();
                    let next = color(viz, &shown, Color::WHITE);
                    assert!([[255; 4], [0, 0, 0, 255]].contains(&next), "{next:?}");
                    // Nor has it a part in what else is drawn to, and that none in it.
                    let bind = Command::BindFramebuffer {
                        target: gl::GL_FRAMEBUFFER,
                        framebuffer: Some(framebuffer),
                    };
                    run(display, context, &[bind, CLEAR]);
                    assert_eq!(pixel(display, context, [1, 1]), RED);
                    assert_eq!(buffer_and_mask(display, context).0, FIRST);
                    let blue = clear_color([0.0, 0.0, 1.0, 1.0]);
                    run(display, context, &[to(&[gl::GL_NONE]), blue, CLEAR]);
                    assert_eq!(pixel(display, context, [1, 1]), RED);
                    run(display, context, &[to(&[FIRST]), CLEAR]);
                    assert_eq!(pixel(display, context, [1, 1]), BLUE);
                    let canvas = Command::BindFramebuffer {
                        target: gl::GL_FRAMEBUFFER,
                        framebuffer: None,
                    };
                    run(display, context, &[canvas, CLEAR]);
                    assert_ne!(pixel(display, context, [1, 1]), BLUE);
                    run(display, context, &[to(&[gl::GL_BACK]), CLEAR]);
                    assert_eq!(pixel(display, context, [1, 1]), BLUE);
                    assert_eq!(error(display, context), gl::GL_NO_ERROR);
                    for wrong in [&[][..], &[gl::GL_BACK; 2], &[FIRST], &[gl::GL_NONE; 2]] {
                        run(display, context, &[to(wrong)]);
                        assert_eq!(error(display, context), gl::GL_INVALID_OPERATION);
                        assert_eq!(
                            buffer_and_mask(display, context),
                            (gl::GL_BACK, all.clone())
                        );
                    }
                },
            );
        }
    }

    /// In one, or several, which are all there once the last of them is.
    #[test]
    fn a_texture_of_blocks_comes_in_parts() {
        const FORMAT: u32 = gl::GL_COMPRESSED_RGBA_S3TC_DXT1_EXT;
        // One of 4 by 4 pixels in red, and one in blue.
        const RED_BLOCK: [u8; 8] = [0, 0xF8, 0, 0xF8, 0, 0, 0, 0];
        const BLUE_BLOCK: [u8; 8] = [0x1F, 0, 0x1F, 0, 0, 0, 0, 0];
        with(
            Extension::WebglCompressedTextureS3tc,
            DrawingBufferAttributes::default(),
            |display, context, _| {
                let (program, texture) = (ProgramId(1), TextureId(3));
                let [vertex, fragment] = [ShaderId(1), ShaderId(2)];
                let shader = |shader, kind, source| {
                    [
                        Command::CreateShader { shader, kind },
                        Command::ShaderSource { shader, source },
                        Command::CompileShader { shader },
                        Command::AttachShader { program, shader },
                    ]
                };
                let (target, buffer) = (gl::GL_ARRAY_BUFFER, BufferId(1));
                let corners = [-1f32, -1., 3., -1., -1., 3.].map(f32::to_ne_bytes);
                let begin = [
                    [Command::CreateProgram { program }].as_slice(),
                    &shader(
                        vertex,
                        gl::GL_VERTEX_SHADER,
                        "attribute vec2 at; varying vec2 from;
                        void main() { from = at * 0.5 + 0.5; gl_Position = vec4(at, 0., 1.); }",
                    ),
                    &shader(
                        fragment,
                        gl::GL_FRAGMENT_SHADER,
                        "precision mediump float; varying vec2 from; uniform sampler2D it;
                        void main() { gl_FragColor = texture2D(it, from); }",
                    ),
                    &[
                        Command::LinkProgram { program },
                        Command::UseProgram {
                            program: Some(program),
                        },
                        Command::CreateBuffer { buffer },
                        Command::BindBuffer {
                            target,
                            buffer: Some(buffer),
                        },
                        Command::BufferDataFrom {
                            target,
                            data: Data(corners.as_flattened().to_vec().leak()),
                            usage: gl::GL_STATIC_DRAW,
                        },
                        Command::VertexAttribPointer {
                            index: 0,
                            size: 2,
                            kind: gl::GL_FLOAT,
                            normalized: false,
                            stride: 0,
                            offset: 0,
                        },
                        Command::Plain(Plain::EnableVertexAttribArray { index: 0 }),
                        Command::CreateTexture { texture },
                        Command::BindTexture {
                            target: FLAT,
                            texture: Some(texture),
                        },
                        Command::Plain(Plain::TexParameteri {
                            target: FLAT,
                            name: gl::GL_TEXTURE_MIN_FILTER,
                            value: gl::GL_NEAREST.cast_signed(),
                        }),
                        Command::Plain(Plain::TexParameteri {
                            target: FLAT,
                            name: gl::GL_TEXTURE_MAG_FILTER,
                            value: gl::GL_NEAREST.cast_signed(),
                        }),
                    ],
                ]
                .concat();
                run(display, context, &begin);
                let image = |blocks| Command::CompressedTexImage {
                    target: FLAT,
                    level: 0,
                    size: [8, 4, 1],
                    internal_format: FORMAT,
                    border: 0,
                    blocks: Blocks::Here(Data(blocks)),
                };
                let part = |x, blocks| Command::CompressedTexSubImage {
                    target: FLAT,
                    level: 0,
                    at: [x, 0, 0],
                    size: [4, 4, 1],
                    format: FORMAT,
                    blocks: Blocks::Here(Data(blocks)),
                };
                let before = |blocks| Command::BlocksBefore(Data(blocks));
                let draws = |display: &mut Display, context: &mut Context, all: &[_]| {
                    run(display, context, &[all, &[CLEAR, triangle(0)]].concat());
                    assert_eq!(error(display, context), gl::GL_NO_ERROR);
                    [1, SIZE.width.cast_signed() - 2].map(|x| pixel(display, context, [x, 1]))
                };
                let both: &[u8] = [RED_BLOCK, BLUE_BLOCK].concat().leak();
                assert_eq!(draws(display, context, &[image(both)]), [RED, BLUE]);
                let swapped = [part(0, &BLUE_BLOCK), part(4, &RED_BLOCK)];
                assert_eq!(draws(display, context, &swapped), [BLUE, RED]);
                let in_parts = [before(&both[..3]), before(&both[3..8]), image(&both[8..])];
                assert_eq!(draws(display, context, &in_parts), [RED, BLUE]);
                let part_in_parts = [before(&RED_BLOCK[..7]), part(4, &RED_BLOCK[7..])];
                assert_eq!(draws(display, context, &part_in_parts), [RED, RED]);
                // Nothing of one is there for the next, also if it was wrong.
                let twice = [before(both), image(both)];
                run(display, context, &twice);
                assert_eq!(error(display, context), gl::GL_INVALID_VALUE);
                assert_eq!(draws(display, context, &[image(both)]), [RED, BLUE]);
            },
        );
    }

    /// Not more than the largest texture has, however many commands bring some.
    #[test]
    fn blocks_that_no_texture_has_room_for() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let viz = Viz::new();
            let (version, buffer) = (WebGlVersion::One, DrawingBufferAttributes::default());
            let (mut context, created) =
                new(display, &viz.images, version, Size::new(1, 1), buffer);
            let side = usize::try_from(created.limits.max_texture_size).unwrap();
            let data = vec![0; side * side / 64];
            let mut batch = Vec::new();
            push(&mut batch, &Command::BlocksBefore(Data(&data))).unwrap();
            for _ in 0..64 {
                assert_eq!(context.run(display, &batch), Ok(()));
            }
            let mut batch = Vec::new();
            push(&mut batch, &Command::BlocksBefore(Data(&[1]))).unwrap();
            let ran = context.run(display, &batch);
            assert!(matches!(ran, Err(Over::Lost(_))), "{ran:?}");
        });
    }

    /// Floats, and what a page draws on them stays as it is, beyond 1 too.
    #[test]
    fn a_page_draws_on_floats() {
        with(
            Extension::OesTextureFloat,
            DrawingBufferAttributes::default(),
            |display, context, _| {
                let (framebuffer, texture) = (FramebufferId(4), TextureId(3));
                let image = |format: u32, pixels| Command::TexImage {
                    part: Part::All,
                    target: FLAT,
                    level: 0,
                    size: [1, 1, 1],
                    internal_format: format.cast_signed(),
                    border: 0,
                    format,
                    kind: gl::GL_FLOAT,
                    pixels,
                };
                let begin = [
                    Command::CreateTexture { texture },
                    Command::BindTexture {
                        target: FLAT,
                        texture: Some(texture),
                    },
                    image(gl::GL_RGBA, Texels::Zeros),
                    Command::CreateFramebuffer { framebuffer },
                    Command::BindFramebuffer {
                        target: gl::GL_FRAMEBUFFER,
                        framebuffer: Some(framebuffer),
                    },
                    Command::FramebufferTexture2D {
                        target: gl::GL_FRAMEBUFFER,
                        attachment: gl::GL_COLOR_ATTACHMENT0,
                        texture_target: FLAT,
                        texture: Some(texture),
                        level: 0,
                    },
                ];
                run(display, context, &begin);
                let is_complete = |display: &mut Display, context: &mut Context| {
                    let status = Question::Integers(Numbers::StatusOfFramebuffer {
                        target: gl::GL_FRAMEBUFFER,
                    });
                    match context.answer(display, status) {
                        Ok(Answer::Integers(status)) => {
                            status.to_vec() == [gl::GL_FRAMEBUFFER_COMPLETE.cast_signed()]
                        }
                        other => panic!("{other:?}"),
                    }
                };
                assert!(!is_complete(display, context));
                let on = Command::EnableExtension(Extension::WebglColorBufferFloat);
                run(display, context, &[on, image(gl::GL_RGBA, Texels::Zeros)]);
                assert!(is_complete(display, context));
                let bright = clear_color([2.5, -1.0, 0.0, 1.0]);
                run(display, context, &[bright, CLEAR]);
                let which = PixelsOf {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                    format: gl::GL_RGBA,
                    kind: gl::GL_FLOAT,
                    bytes: 16,
                };
                let Ok(Answer::Pixels(pixels)) = context.answer(display, Question::Pixels(which))
                else {
                    panic!("no pixels");
                };
                let (floats, _) = pixels.bytes.as_chunks();
                let floats: Vec<f32> = floats.iter().copied().map(f32::from_ne_bytes).collect();
                assert_eq!(floats, [2.5, -1.0, 0.0, 1.0]);
                // Whatever else is changed of one goes by the page's name for it.
                let part = Command::TexSubImage {
                    part: Part::All,
                    target: FLAT,
                    level: 0,
                    at: [0, 0, 0],
                    size: [1, 1, 1],
                    format: gl::GL_RGBA,
                    kind: gl::GL_FLOAT,
                    pixels: Texels::Here(Data(&[0; 16])),
                };
                run(display, context, &[part, image(gl::GL_RGB, Texels::Zeros)]);
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
            },
        );
    }

    #[test]
    fn what_a_page_may_know_once_it_asked() {
        with(
            Extension::ExtTextureFilterAnisotropic,
            DrawingBufferAttributes::default(),
            |display, context, _| {
                let (shader, texture) = (ShaderId(1), TextureId(3));
                let name = gl::GL_TEXTURE_MAX_ANISOTROPY_EXT;
                let begin = [
                    Command::CreateShader {
                        shader,
                        kind: gl::GL_VERTEX_SHADER,
                    },
                    Command::ShaderSource {
                        shader,
                        source: "void main() { gl_Position = vec4(0.5); }",
                    },
                    Command::CompileShader { shader },
                    Command::CreateTexture { texture },
                    Command::BindTexture {
                        target: FLAT,
                        texture: Some(texture),
                    },
                    Command::Plain(Plain::TexParameterf {
                        target: FLAT,
                        name,
                        value: 1.5,
                    }),
                ];
                run(display, context, &begin);
                let of = Numbers::OfTexture { target: FLAT, name };
                match context.answer(display, Question::Floats(of)) {
                    Ok(Answer::Floats(floats)) => assert_eq!(floats.to_vec(), [1.5]),
                    other => panic!("{other:?}"),
                }
                let mut text = |which| match context.answer(display, Question::Text(which)) {
                    Ok(Answer::Text(text)) => text.as_str().to_owned(),
                    other => panic!("{other:?}"),
                };
                let [vendor, renderer] = [text(TextOf::Vendor), text(TextOf::Renderer)];
                assert!(vendor != renderer && renderer.starts_with("ANGLE ("));
                let made = text(TextOf::Shader(shader));
                assert!(!made.is_empty() && made != vendor && made != renderer);
                let none = Question::Text(TextOf::Shader(ShaderId(2)));
                assert!(matches!(context.answer(display, none), Err(Over::Lost(_))));
            },
        );
    }

    /// It is done at some time, and the page needn't wait for it.
    #[test]
    fn a_page_asks_whether_a_program_is_there_yet() {
        with(
            Extension::KhrParallelShaderCompile,
            DrawingBufferAttributes::default(),
            |display, context, _| {
                run(display, context, &both());
                for question in [
                    Question::IsCompiled(ShaderId(1)),
                    Question::IsLinked(ProgramId(1)),
                ] {
                    while context.answer(display, question.clone()) == Ok(Answer::IsDone(false)) {
                        std::thread::yield_now();
                    }
                    assert_eq!(context.answer(display, question), Ok(Answer::IsDone(true)));
                }
            },
        );
    }
}

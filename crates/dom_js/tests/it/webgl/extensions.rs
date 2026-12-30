//! What a page has beyond WebGL: `getExtension`'s objects and their functions, the vertex
//! arrays, and the members of a context that are of no use without one.

use std::time::{Duration, Instant};

use dom_api::MemberKind;
use dom_api::interfaces::INTERFACES;
use protocol::webgl::{Extension, WebGlVersion};

use super::Page;

/// A page whose `x` is the extension `name`, of WebGL 2's context if only that has it.
fn page(name: &str) -> Page {
    let extension = Extension::ALL.iter().find(|one| one.name() == name);
    let mut page = if extension.unwrap().is_of(WebGlVersion::One) {
        Page::with_context()
    } else {
        Page::with_context_2()
    };
    page.eval(&format!("var x = gl.getExtension('{name}'); 0"));
    page
}

#[test]
fn an_extension_is_the_same_each_time() {
    let mut page = Page::new(true);
    let without = vec![Extension::WebglDebugShaders];
    page.gpu.0.lock().unwrap().without = without;
    page.eval("var c = canvas(), gl = c.getContext('webgl'); 0");
    page.does(
        "var all = gl.getSupportedExtensions();
         [all.length, all[0], all.includes('WEBGL_debug_shaders'), all.includes('EXT_sRGB'),
          gl.getSupportedExtensions() === all].join()",
        "37,ANGLE_instanced_arrays,false,true,false",
        &[],
    );
    page.does(
        "var x = gl.getExtension('EXT_sRGB');
         [x, x === gl.getExtension('ext_SRGB'), x === gl.getExtension('EXT_depth_clamp'),
          gl.getExtension('WEBGL_debug_shaders'), gl.getExtension(''), gl.getExtension('EXT'),
          x === canvas().getContext('webgl').getExtension('EXT_sRGB')].map(String).join()",
        "[object EXT_sRGB],true,false,null,null,null,false",
        &[
            "EnableExtension(ExtSrgb)",
            "EnableExtension(ExtDepthClamp)",
            // Of the other.
            "EnableExtension(ExtSrgb)",
        ],
    );
    // What a page puts on it stays, though it lets go of it.
    page.eval("x.own = 3; x = undefined; gc(); 0");
    page.does("gl.getExtension('EXT_sRGB').own", "3", &[]);
    page.does(
        "try { gl.getExtension() } catch (e) { String(e instanceof TypeError) }",
        "true",
        &[],
    );
}

/// Each has an interface of its own, which no page can name.
#[test]
fn each_extension_has_its_members() {
    for (version, constants, functions) in
        [(WebGlVersion::One, 134, 19), (WebGlVersion::Two, 129, 28)]
    {
        let mut page = match version {
            WebGlVersion::One => Page::with_context(),
            WebGlVersion::Two => Page::with_context_2(),
        };
        page.eval(
            "var tells = name => {
                 const x = gl.getExtension(name), of = Object.getPrototypeOf(x);
                 const members = Object.getOwnPropertyNames(of).filter(member => member != 'constructor');
                 return [String(x), Object.getOwnPropertyNames(x).length, name in globalThis,
                     ...members.map(member => typeof x[member] == 'number' ? `${member} ${x[member]}` : member)
                 ].join();
             }; 0",
        );
        let mut counted = (0, 0);
        for extension in Extension::ALL.iter().filter(|one| one.is_of(version)) {
            let name = extension.name();
            let interface = INTERFACES.iter().find(|interface| interface.name == name);
            let members = interface.unwrap().members;
            for member in members {
                match member.kind {
                    MemberKind::Constant(_) => counted.0 += 1,
                    _ => counted.1 += 1,
                }
            }
            let told = page.eval(&format!("tells('{name}')"));
            let wanted = format!("[object {name}],0,false");
            let its = told.strip_prefix(&wanted).expect(&told);
            let its: Vec<&str> = its.split(',').skip(1).collect();
            assert_eq!(its.len(), members.len(), "{told}");
            for member in members {
                let has = |told: &&str| told.split(' ').next() == Some(member.name);
                assert!(its.iter().any(has), "{name} {}", member.name);
            }
        }
        assert_eq!(counted, (constants, functions), "{version:?}");
        page.does(
            "gl.getExtension('WEBGL_multi_draw').multiDrawArraysWEBGL
                 .call(gl.getExtension('EXT_clip_control'), 1, [1], 0, [1], 0, 1)",
            "!TypeError: Illegal invocation",
            &[],
        );
    }
}

/// Each argument is what it is for.
#[test]
fn what_the_calls_are() {
    for (name, call, told) in [
        (
            "ANGLE_instanced_arrays",
            "drawArraysInstancedANGLE(1, 2, 3, 4)",
            "DrawArraysInstanced { mode: 1, first: 2, count: 3, instances: 4 }",
        ),
        (
            "ANGLE_instanced_arrays",
            "drawElementsInstancedANGLE(1, 2, 3, 4, 5)",
            "DrawElementsInstanced { mode: 1, count: 2, kind: 3, offset: 4, instances: 5 }",
        ),
        (
            "ANGLE_instanced_arrays",
            "vertexAttribDivisorANGLE(1, 2)",
            "VertexAttribDivisor { index: 1, divisor: 2 }",
        ),
        (
            "EXT_clip_control",
            "clipControlEXT(x.UPPER_LEFT_EXT, x.ZERO_TO_ONE_EXT)",
            "ClipControl { origin: 36002, depth: 37727 }",
        ),
        (
            "EXT_polygon_offset_clamp",
            "polygonOffsetClampEXT(1, 2.5, -3)",
            "PolygonOffsetClamp { factor: 1.0, units: 2.5, clamp: -3.0 }",
        ),
        (
            "WEBGL_polygon_mode",
            "polygonModeWEBGL(gl.FRONT_AND_BACK, x.LINE_WEBGL)",
            "PolygonMode { face: 1032, mode: 6913 }",
        ),
        (
            "WEBGL_draw_buffers",
            "drawBuffersWEBGL([x.COLOR_ATTACHMENT1_WEBGL, 0])",
            "DrawBuffers [36065, 0]",
        ),
        (
            "WEBGL_draw_buffers",
            "drawBuffersWEBGL(new Uint32Array([0, 7, 0]))",
            "DrawBuffers [0, 7, 0]",
        ),
        (
            "WEBGL_draw_buffers",
            "drawBuffersWEBGL([-1, 2 ** 32 + 5, '3', NaN])",
            "DrawBuffers [4294967295, 5, 3, 0]",
        ),
        (
            "WEBGL_draw_buffers",
            "drawBuffersWEBGL(new Set([1]))",
            "DrawBuffers [1]",
        ),
        (
            "WEBGL_provoking_vertex",
            "provokingVertexWEBGL(x.FIRST_VERTEX_CONVENTION_WEBGL)",
            "ProvokingVertex { mode: 36429 }",
        ),
        (
            "OES_draw_buffers_indexed",
            "enableiOES(gl.BLEND, 1)",
            "EnableIndexed { capability: 3042, index: 1 }",
        ),
        (
            "OES_draw_buffers_indexed",
            "disableiOES(gl.BLEND, 1)",
            "DisableIndexed { capability: 3042, index: 1 }",
        ),
        (
            "OES_draw_buffers_indexed",
            "blendEquationiOES(1, 2)",
            "BlendEquationIndexed { index: 1, mode: 2 }",
        ),
        (
            "OES_draw_buffers_indexed",
            "blendEquationSeparateiOES(1, 2, 3)",
            "BlendEquationSeparateIndexed { index: 1, rgb: 2, alpha: 3 }",
        ),
        (
            "OES_draw_buffers_indexed",
            "blendFunciOES(1, 2, 3)",
            "BlendFuncIndexed { index: 1, source: 2, destination: 3 }",
        ),
        (
            "OES_draw_buffers_indexed",
            "blendFuncSeparateiOES(1, 2, 3, 4, 5)",
            "BlendFuncSeparateIndexed { index: 1, source_rgb: 2, destination_rgb: 3, source_alpha: 4, destination_alpha: 5 }",
        ),
        (
            "OES_draw_buffers_indexed",
            "colorMaskiOES(1, true, false, 0, 'a')",
            "IndexedColorMask { index: 1, mask: [true, false, false, true] }",
        ),
        // Which of them each is.
        (
            "OES_draw_buffers_indexed",
            "colorMaskiOES(0, true, true, false, false)",
            "IndexedColorMask { index: 0, mask: [true, true, false, false] }",
        ),
    ] {
        let mut page = page(name);
        page.does(&format!("x.{call}"), "undefined", &[told]);
    }
}

#[test]
fn what_multi_draws_are() {
    let mut page = page("WEBGL_multi_draw");
    // Of three draws the last two, each of an array that begins elsewhere.
    page.eval(
        "var firsts = new Int32Array([9, 1, 2]), counts = [8, 8, 3, 4], offsets = [10, 20],
             instances = new Int32Array([7, 7, 7, 5, 6]); 0",
    );
    for (call, draws) in [
        (
            "ArraysWEBGL(4, firsts, 1, counts, 2, 2)",
            "kind: None, is_instanced: false, draws: [1, 2, 3, 4]",
        ),
        (
            "ElementsWEBGL(4, counts, 2, 5123, offsets, 0, 2)",
            "kind: Some(5123), is_instanced: false, draws: [10, 20, 3, 4]",
        ),
        (
            "ArraysInstancedWEBGL(4, firsts, 1, counts, 2, instances, 3, 2)",
            "kind: None, is_instanced: true, draws: [1, 2, 3, 4, 5, 6]",
        ),
        (
            "ElementsInstancedWEBGL(4, counts, 2, 5123, offsets, 0, instances, 3, 2)",
            "kind: Some(5123), is_instanced: true, draws: [10, 20, 3, 4, 5, 6]",
        ),
    ] {
        let told = format!("MultiDraw {{ mode: 4, {draws} }}");
        page.does(&format!("x.multiDraw{call}"), "undefined", &[&told]);
    }
    page.does(
        "x.multiDrawArraysWEBGL(4, firsts, 0, counts, 2, 3); gl.getError()",
        "1282",
        &[],
    );
    page.does(
        "x.multiDrawArraysWEBGL(4, new Uint8Array(3), 0, 1, 0, 1)",
        "!TypeError: The provided value cannot be converted to a sequence.",
        &[],
    );
}

/// What draws, by an extension too, has the canvas shown.
#[test]
fn a_frame_shows_what_extensions_draw() {
    let mut page = Page::with_context();
    page.eval(
        "var many = gl.getExtension('WEBGL_multi_draw'), one = [1],
             x = gl.getExtension('ANGLE_instanced_arrays'); 0",
    );
    page.frame();
    for source in [
        "x.drawArraysInstancedANGLE(1, 2, 3, 4)",
        "x.drawElementsInstancedANGLE(1, 2, 3, 4, 5)",
        "many.multiDrawArraysWEBGL(4, one, 0, one, 0, 1)",
        "many.multiDrawElementsInstancedWEBGL(4, one, 0, 5123, one, 0, one, 0, 1)",
    ] {
        page.eval(source);
        assert_eq!(page.frame().0.len(), 1, "{source}");
        assert!(page.frame().0.is_empty());
    }
    page.eval("x.vertexAttribDivisorANGLE(1, 2)");
    assert!(page.frame().0.is_empty());
}

#[test]
fn compressed_textures() {
    let mut page = page("WEBGL_compressed_texture_s3tc");
    page.eval("gl.bindTexture(gl.TEXTURE_2D, gl.createTexture()); 0");
    page.does(
        "gl.getParameter(gl.COMPRESSED_TEXTURE_FORMATS).join()",
        "33776,33777,33778,33779",
        &[],
    );
    page.does(
        "gl.compressedTexImage2D(gl.TEXTURE_2D, 1, x.COMPRESSED_RGBA_S3TC_DXT5_EXT, 4, 8, 2,
             new DataView(new ArrayBuffer(40), 8));
         gl.compressedTexSubImage2D(gl.TEXTURE_2D, 1, 2, 3, 4, 8, x.COMPRESSED_RGB_S3TC_DXT1_EXT,
             new Float32Array(4)); gl.getError()",
        "0",
        &[
            "CompressedTexImage { target: 3553, level: 1, internal_format: 33779, size: [4, 8, 1], border: 2, blocks: Here(Data(32 bytes)) }",
            "CompressedTexSubImage { target: 3553, level: 1, at: [2, 3, 0], size: [4, 8, 1], format: 33776, blocks: Here(Data(16 bytes)) }",
        ],
    );
    let said = page.eval("gl.compressedTexImage2D(gl.TEXTURE_2D, 0, 33776, 4, 4, 0, null)");
    assert!(said.starts_with("!TypeError"), "{said}");
    page.does(
        "gl.getExtension('WEBGL_compressed_texture_astc').getSupportedProfiles().join()",
        "ldr,hdr",
        &["EnableExtension(WebglCompressedTextureAstc)"],
    );
}

/// The arrays that pixels of an extension's kinds are in.
#[test]
fn pixels_of_floats_and_depths() {
    let mut page = Page::with_context();
    page.eval(
        "for (const name of ['OES_texture_float', 'OES_texture_half_float', 'WEBGL_depth_texture'])
             gl.getExtension(name);
         gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
         var image = (kind, array) => {
             gl.texImage2D(gl.TEXTURE_2D, 0, gl.ALPHA, 1, 1, 0, gl.ALPHA, kind, array);
             return gl.getError();
         };
         var read = (kind, array) => { gl.readPixels(0, 0, 3, 2, gl.ALPHA, kind, array); return gl.getError(); };
         0",
    );
    let wrong = "1282,1282,1282";
    page.does(
        "[image(gl.FLOAT, new Float32Array(1)), image(0x8D61, new Uint16Array(1))].join()",
        "0,0",
        &[
            "TexImage { part: All, target: 3553, level: 0, internal_format: 6406, size: [1, 1, 1], border: 0, format: 6406, kind: 5126, pixels: Here(Data(4 bytes)) }",
            "TexImage { part: All, target: 3553, level: 0, internal_format: 6406, size: [1, 1, 1], border: 0, format: 6406, kind: 36193, pixels: Here(Data(2 bytes)) }",
        ],
    );
    page.does(
        "[image(gl.FLOAT, new Float64Array(9)), image(gl.FLOAT, new Uint32Array(9)),
          image(0x8D61, new Float32Array(9))].join()",
        wrong,
        &[],
    );
    page.eval("var floats = new Float32Array(6), halves = new Uint16Array(6); 0");
    let bytes: Vec<u8> = (1..=24).collect();
    let floats: Vec<f32> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|bytes| f32::from_ne_bytes(*bytes))
        .collect();
    assert_eq!(page.eval("read(gl.FLOAT, floats)"), "0");
    let bits = page.eval("new Uint32Array(floats.buffer).join()");
    let wanted: Vec<String> = floats.iter().map(|one| one.to_bits().to_string()).collect();
    assert_eq!(bits, wanted.join(","));
    page.does(
        "[read(gl.FLOAT, halves), read(gl.FLOAT, new Uint32Array(6)), read(0x8D61, floats)].join()",
        wrong,
        &[],
    );
    // Those of depths have none.
    page.does(
        "gl.texImage2D(gl.TEXTURE_2D, 0, gl.DEPTH_COMPONENT, 1, 1, 0, gl.DEPTH_COMPONENT,
             gl.UNSIGNED_INT, new Uint32Array(1)); gl.getError()",
        "1282",
        &[],
    );
}

#[test]
fn vertex_arrays() {
    let mut page = page("OES_vertex_array_object");
    page.does(
        "var a = x.createVertexArrayOES();
         [a, a instanceof WebGLObject, 'WebGLVertexArrayObjectOES' in globalThis,
          x.isVertexArrayOES(a), x.isVertexArrayOES(), x.isVertexArrayOES(null),
          gl.getParameter(x.VERTEX_ARRAY_BINDING_OES)].map(String).join()",
        "[object WebGLVertexArrayObjectOES],true,false,false,false,false,null",
        &["CreateVertexArray { array: VertexArrayId(1) }"],
    );
    page.does(
        "x.bindVertexArrayOES(a);
         [x.isVertexArrayOES(a), gl.getParameter(x.VERTEX_ARRAY_BINDING_OES) === a].join()",
        "true,true",
        &["BindVertexArray { array: Some(VertexArrayId(1)) }"],
    );
    let said = page.eval("var b = gl.createBuffer(); x.bindVertexArrayOES(b)");
    assert!(
        said.contains("is not of type 'WebGLVertexArrayObjectOES'"),
        "{said}"
    );
    page.does(
        "x.deleteVertexArrayOES(); x.deleteVertexArrayOES(null); x.deleteVertexArrayOES(a);
         x.bindVertexArrayOES(a);
         [gl.getError(), gl.getParameter(x.VERTEX_ARRAY_BINDING_OES)].map(String).join()",
        "1282,null",
        &["DeleteVertexArray { array: VertexArrayId(1) }"],
    );
    page.does(
        "x.bindVertexArrayOES()",
        "undefined",
        &["BindVertexArray { array: None }"],
    );
    let mut other = Page::with_context();
    other.does(
        "[gl.getParameter(0x85B5), gl.getError()].map(String).join()",
        "null,1280",
        &[],
    );
}

/// Each has its own buffers, and so has the context.
#[test]
fn a_vertex_array_has_its_buffers() {
    let mut page = page("OES_vertex_array_object");
    page.eval(
        "var [a, b] = [x.createVertexArrayOES(), x.createVertexArrayOES()];
         var buffers = [1, 2, 3, 4].map(() => gl.createBuffer());
         // The first is what indices are in, the other a vertex' attribute 1.
         var has = (indices, vertices, isNormalized = false) => {
             gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, indices); gl.bindBuffer(gl.ARRAY_BUFFER, vertices);
             gl.vertexAttribPointer(1, 1, gl.FLOAT, isNormalized, 0, 0);
             gl.bindBuffer(gl.ARRAY_BUFFER, null);
         };
         var tells = array => {
             x.bindVertexArrayOES(array);
             const is = gl.getVertexAttrib(1, gl.VERTEX_ATTRIB_ARRAY_NORMALIZED) ? 'n' : '';
             return is + [gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING),
                 gl.getVertexAttrib(1, gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING),
                 gl.getVertexAttrib(0, gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING)]
                 .map(buffer => buffers.indexOf(buffer)).join('');
         };
         has(buffers[0], buffers[1]);
         x.bindVertexArrayOES(a); has(buffers[2], buffers[3], true); 0",
    );
    let all = "[tells(null), tells(a), tells(b)].join()";
    assert_eq!(page.eval(all), "01-1,n23-1,-1-1-1");
    // One that is deleted is gone from the one that is bound alone.
    page.eval(
        "tells(null); has(buffers[2], buffers[3]); tells(a);
         gl.deleteBuffer(buffers[2]); gl.deleteBuffer(buffers[3]); 0",
    );
    assert_eq!(page.eval(all), "23-1,n-1-1-1,-1-1-1");
    // As the one that is bound is, the context's own are read again.
    page.eval("tells(b); has(buffers[0], buffers[1]); x.deleteVertexArrayOES(a); 0");
    assert_eq!(page.eval("tells(b)"), "01-1");
    // Another that is deleted leaves the one that is bound.
    let other = "x.deleteVertexArrayOES(x.createVertexArrayOES());
         gl.getParameter(x.VERTEX_ARRAY_BINDING_OES) === b";
    assert_eq!(page.eval(other), "true");
    page.eval("x.deleteVertexArrayOES(b); 0");
    let bound = "buffers.indexOf(gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING))";
    assert_eq!(page.eval(bound), "2");
}

/// A page needn't keep what is bound, nor what a vertex array has that it keeps.
#[test]
fn a_vertex_array_keeps_its_buffers() {
    let mut page = page("OES_vertex_array_object");
    page.eval(
        "(() => {
             const fill = () => {
                 gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
                 gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
                 gl.vertexAttribPointer(1, 1, gl.FLOAT, false, 0, 0);
             };
             // The context's own, one that the page keeps and one that is bound.
             fill();
             globalThis.kept = x.createVertexArrayOES();
             x.bindVertexArrayOES(kept);
             fill();
             x.bindVertexArrayOES(x.createVertexArrayOES());
             fill();
             gl.bindBuffer(gl.ARRAY_BUFFER, null);
             for (let i = 0; i < 100; i++) x.createVertexArrayOES();
         })(); 0",
    );
    page.told();
    let mut deleted = Vec::new();
    // A GC may free what it found on a thread of its own, after it.
    let end = Instant::now() + Duration::from_secs(30);
    while deleted.len() < 50 && Instant::now() < end {
        page.eval("gc(); gl.isContextLost()");
        deleted.extend(page.told());
    }
    assert!(deleted.len() >= 50, "{deleted:?}");
    for number in 1..=8 {
        for one in ["BufferId", "VertexArrayId"] {
            let one = format!("{one}({number}) }}");
            assert!(!deleted.iter().any(|told| told.ends_with(&one)), "{one}");
        }
    }
}

#[test]
fn what_a_shader_is_told_to_be() {
    let mut page = page("WEBGL_debug_shaders");
    page.does(
        "var s = gl.createShader(gl.VERTEX_SHADER); x.getTranslatedShaderSource(s)",
        "Shader(ShaderId(1))",
        &["CreateShader { shader: ShaderId(1), kind: 35633 }"],
    );
    page.does(
        "var both = [gl.getExtension('KHR_parallel_shader_compile').COMPLETION_STATUS_KHR,
                     gl.getExtension('WEBGL_debug_renderer_info').UNMASKED_RENDERER_WEBGL];
         [gl.getShaderParameter(s, both[0]), gl.getParameter(both[1])].join()",
        "true,Renderer",
        &[
            "EnableExtension(KhrParallelShaderCompile)",
            "EnableExtension(WebglDebugRendererInfo)",
        ],
    );
}

#[test]
fn an_extension_of_a_lost_context_does_nothing() {
    let mut page = Page::with_context();
    page.eval(
        "var x = {};
         for (const name of gl.getSupportedExtensions()) x[name] = gl.getExtension(name);
         var vertices = x.OES_vertex_array_object, a = vertices.createVertexArrayOES();
         vertices.bindVertexArrayOES(a);
         var s = gl.createShader(gl.VERTEX_SHADER); 0",
    );
    page.gpu.0.lock().unwrap().loss = Some(webgl::Loss::Gpu);
    page.does("gl.isContextLost()", "true", &[]);
    page.does(
        "x.ANGLE_instanced_arrays.drawArraysInstancedANGLE(1, 2, 3, 4);
         x.ANGLE_instanced_arrays.drawElementsInstancedANGLE(1, 2, 3, 4, 5);
         x.ANGLE_instanced_arrays.vertexAttribDivisorANGLE(1, 2);
         x.WEBGL_multi_draw.multiDrawArraysWEBGL(4, [1], 0, [1], 0, -1);
         x.WEBGL_draw_buffers.drawBuffersWEBGL([1]);
         vertices.bindVertexArrayOES(null); vertices.deleteVertexArrayOES(a);
         [vertices.createVertexArrayOES(), vertices.isVertexArrayOES(a),
          x.WEBGL_debug_shaders.getTranslatedShaderSource(s),
          gl.getParameter(vertices.VERTEX_ARRAY_BINDING_OES), gl.getExtension('EXT_sRGB'),
          gl.getError(), gl.getError()].map(String).join()",
        "[object WebGLVertexArrayObjectOES],false,null,null,null,37442,0",
        &[],
    );
}

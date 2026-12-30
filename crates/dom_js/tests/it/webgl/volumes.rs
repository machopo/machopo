//! Of WebGL 2's textures: those with layers, where all can have their pixels from, and
//! samplers.

use super::*;

const LAYOUT: &str = "params: PixelStoreParams { alignment: 4, row_length: 0, image_height: 0, \
                      skip_pixels: 0, skip_rows: 0, skip_images: 0 }";

/// A page whose `gl` has a texture bound to each target, `flat`, `volume` and `layers`, and
/// whose `bytes` are 1, 2, 3 and so on. `d` is an `ImageData` and `bitmap` an `ImageBitmap`,
/// both of 1 by 2, whose bytes the frame's layout has the same.
fn page() -> Page {
    let mut page = Page::with_context_2();
    page.eval(
        "var bytes = Uint8Array.from({ length: 64 }, (_, at) => at + 1), d = new ImageData(1, 2);
         var [flat, volume, layers] = ['2D', '3D', '2D_ARRAY'].map(target => {
             const texture = gl.createTexture(); gl.bindTexture(gl['TEXTURE_' + target], texture);
             return texture;
         });
         var off = new OffscreenCanvas(1, 2); off.getContext('2d');
         var bitmap = off.transferToImageBitmap();
         var were = [], unpack = buffer => {
             were.push(buffer); gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, buffer);
         };
         var gone = () => {
             const its = bytes.slice(); structuredClone(its, { transfer: [its.buffer] }); return its;
         };
         gl.getExtension('WEBGL_compressed_texture_s3tc'); 0",
    );
    page
}

impl Page {
    /// The bytes that went into textures since the last time.
    fn uploaded(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.gpu.0.lock().unwrap().uploaded)
    }
}

/// How each function's arguments begin, of numbers that are all others where they can be,
/// and what it has the GPU process do but for where the pixels are.
const FILLS: [(&str, &str); 4] = [
    (
        "texImage2D(gl.TEXTURE_2D, 1, gl.RGBA8, 1, 2, 3, gl.RGBA, gl.UNSIGNED_BYTE",
        "TexImage { part: All, target: 3553, level: 1, internal_format: 32856, size: [1, 2, 1], border: 3, format: 6408, kind: 5121, pixels: ",
    ),
    (
        "texSubImage2D(gl.TEXTURE_2D, 1, 2, 3, 1, 2, gl.RGBA, gl.UNSIGNED_BYTE",
        "TexSubImage { part: All, target: 3553, level: 1, at: [2, 3, 0], size: [1, 2, 1], format: 6408, kind: 5121, pixels: ",
    ),
    (
        "texImage3D(gl.TEXTURE_3D, 1, gl.RGBA8, 1, 1, 2, 3, gl.RGBA, gl.UNSIGNED_BYTE",
        "TexImage { part: All, target: 32879, level: 1, internal_format: 32856, size: [1, 1, 2], border: 3, format: 6408, kind: 5121, pixels: ",
    ),
    (
        "texSubImage3D(gl.TEXTURE_2D_ARRAY, 1, 2, 3, 4, 1, 1, 2, gl.RGBA, gl.UNSIGNED_BYTE",
        "TexSubImage { part: All, target: 35866, level: 1, at: [2, 3, 4], size: [1, 1, 2], format: 6408, kind: 5121, pixels: ",
    ),
];

/// The same of blocks, of 4 by 4 pixels each.
const FILLS_WITH_BLOCKS: [(&str, &str); 4] = [
    (
        "compressedTexImage2D(gl.TEXTURE_2D, 1, 33779, 4, 8, 3",
        "CompressedTexImage { target: 3553, level: 1, internal_format: 33779, size: [4, 8, 1], border: 3, blocks: ",
    ),
    (
        "compressedTexSubImage2D(gl.TEXTURE_2D, 1, 2, 3, 4, 8, 33779",
        "CompressedTexSubImage { target: 3553, level: 1, at: [2, 3, 0], size: [4, 8, 1], format: 33779, blocks: ",
    ),
    (
        "compressedTexImage3D(gl.TEXTURE_2D_ARRAY, 1, 33779, 4, 3, 2, 5",
        "CompressedTexImage { target: 35866, level: 1, internal_format: 33779, size: [4, 3, 2], border: 5, blocks: ",
    ),
    (
        "compressedTexSubImage3D(gl.TEXTURE_2D_ARRAY, 1, 2, 3, 4, 5, 3, 1, 33779",
        "CompressedTexSubImage { target: 35866, level: 1, at: [2, 3, 4], size: [5, 3, 1], format: 33779, blocks: ",
    ),
];

/// Where the pixels are is what the argument after the others is.
#[test]
fn what_a_texture_is_filled_from() {
    let mut page = page();
    let in_buffer = |offset| format!("InBuffer {{ offset: {offset}, {LAYOUT} }}");
    for (call, told) in FILLS {
        let is_part = call.starts_with("texSub");
        let mut does = |rest: &str, value: &str, pixels: Option<&str>, bytes: &[u8]| {
            let source = format!("gl.{call}, {rest}); gl.getError()");
            let told = pixels.map(|pixels| format!("{told}{pixels} }}"));
            // What an image is taken as comes before.
            page.told();
            assert_eq!(page.eval(&source), value, "{source}");
            assert_eq!(page.told().pop().filter(|_| pixels.is_some()), told);
            assert_eq!(page.uploaded().concat(), bytes, "{source}");
        };
        let first: Vec<u8> = (1..=8).collect();
        let here = Some("Here(Data(8 bytes))");
        let clamped = "new Uint8ClampedArray(bytes.buffer)";
        for array in ["bytes", clamped, "d", "bitmap"] {
            does(array, "0", here, &first);
        }
        does("bytes, 5", "0", here, &[6, 7, 8, 9, 10, 11, 12, 13]);
        does(
            "bytes.subarray(4), 1",
            "0",
            here,
            &[6, 7, 8, 9, 10, 11, 12, 13],
        );
        for none in ["null", "undefined"] {
            let zeros = (!is_part).then_some("Zeros");
            does(none, if is_part { "1281" } else { "0" }, zeros, &[]);
        }
        // Anything else is a number: so far on in a buffer, of which there is none.
        for number in ["8", "{}", "'8'"] {
            does(number, "1282", None, &[]);
        }
        page.eval("unpack(gl.createBuffer())");
        for (number, offset) in [
            ("8", 8),
            ("'8'", 8),
            ("{ valueOf: () => 8 }", 8),
            ("{}", 0),
            ("bytes.buffer", 0),
        ] {
            page.does(
                &format!("gl.{call}, {number}); gl.getError()"),
                "0",
                &[&format!("{told}{} }}", in_buffer(offset))],
            );
        }
        for (rest, error) in [
            ("bytes", "1282"),
            ("bytes, 5", "1282"),
            ("d", "1282"),
            ("-1", "1281"),
        ] {
            page.does(&format!("gl.{call}, {rest}); gl.getError()"), error, &[]);
        }
        page.eval("unpack(null)");
        for wrong in [
            "",
            ", null, 5",
            ", 8, 5",
            ", d, 5",
            ", document.createElement('div')",
        ] {
            let said = page.eval(&format!("gl.{call}{wrong})"));
            assert!(said.starts_with("!TypeError"), "{call}{wrong}: {said}");
        }
        page.does("gl.getError()", "0", &[]);
    }
}

#[test]
fn what_a_texture_has_blocks_from() {
    let mut page = page();
    for (call, told) in FILLS_WITH_BLOCKS {
        for (rest, first) in [
            ("bytes.subarray(0, 32)", 1),
            ("bytes, 32", 33),
            ("bytes, 32, 0", 33),
            ("bytes, 3, 32", 4),
            ("new Uint16Array(bytes.buffer), 3, 16", 7),
            ("new DataView(bytes.buffer, 1), 2, 32", 4),
        ] {
            let of_all = "Here(Data(32 bytes))";
            page.does(
                &format!("gl.{call}, {rest}); gl.getError()"),
                "0",
                &[&format!("{told}{of_all} }}")],
            );
            let wanted: Vec<u8> = (first..).take(32).collect();
            assert_eq!(page.uploaded(), [wanted], "{call}, {rest}");
        }
        for rest in [
            "bytes, 65",
            "bytes, 0, 65",
            "bytes, 40, 32",
            "gone(), 0, 32",
        ] {
            page.does(&format!("gl.{call}, {rest}); gl.getError()"), "1281", &[]);
        }
        page.does(&format!("gl.{call}, 32, 7); gl.getError()"), "1282", &[]);
        page.eval("unpack(gl.createBuffer())");
        page.does(
            &format!("gl.{call}, 32, 7); gl.getError()"),
            "0",
            &[&format!("{told}InBuffer {{ offset: 7, size: 32 }} }}")],
        );
        page.does(&format!("gl.{call}, 32, -1); gl.getError()"), "1281", &[]);
        page.does(
            &format!("gl.{call}, bytes, 32); gl.getError()"),
            "1282",
            &[],
        );
        page.eval("unpack(null)");
        for wrong in ["", ", null", ", 32", ", d", ", 32, 7, 5"] {
            let said = page.eval(&format!("gl.{call}{wrong})"));
            assert!(said.starts_with("!TypeError"), "{call}{wrong}: {said}");
        }
        page.eval("gl.getError()");
    }
}

/// Others, of which each has its pixels from nowhere or from what is drawn.
#[test]
fn what_the_calls_are() {
    let mut page = page();
    for (call, told) in [
        (
            "copyTexSubImage3D(gl.TEXTURE_3D, 1, 2, 3, 4, 5, 6, 7, 8)",
            "CopyTexSubImage { target: 32879, level: 1, to: [2, 3, 4], x: 5, y: 6, width: 7, height: 8 }",
        ),
        (
            "texStorage2D(gl.TEXTURE_2D, 1, gl.R8, 2, 3)",
            "TexStorage2D { target: 3553, levels: 1, internal_format: 33321, width: 2, height: 3 }",
        ),
        (
            "texStorage3D(gl.TEXTURE_3D, 1, gl.R8, 2, 3, 4)",
            "TexStorage3D { target: 32879, levels: 1, internal_format: 33321, width: 2, height: 3, depth: 4 }",
        ),
        (
            "texParameteri(gl.TEXTURE_3D, gl.TEXTURE_WRAP_R, 2)",
            "TexParameteri { target: 32879, name: 32882, value: 2 }",
        ),
    ] {
        page.does(&format!("gl.{call}"), "undefined", &[told]);
    }
    page.does("gl.getError()", "0", &[]);
}

/// An array is one of numbers of the pixels' type, and is read once all arguments are there.
#[test]
fn the_arrays_that_there_are() {
    let mut page = page();
    page.eval(
        "var arrays = [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array,
             Uint32Array, Float16Array, Float32Array, Float64Array, BigInt64Array];
         var taken = (format, kind) => arrays.filter(Of => {
             gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl[format], gl[kind], new Of(9));
             return !gl.getError();
         }).map(Of => Of.name).join(); 0",
    );
    for (format, kind, arrays) in [
        ("RGBA", "BYTE", "Int8Array"),
        ("RGBA", "UNSIGNED_BYTE", "Uint8Array,Uint8ClampedArray"),
        ("RGBA_INTEGER", "SHORT", "Int16Array"),
        ("RGBA_INTEGER", "UNSIGNED_SHORT", "Uint16Array"),
        ("RGBA", "HALF_FLOAT", "Uint16Array"),
        ("RGBA_INTEGER", "INT", "Int32Array"),
        ("RGBA_INTEGER", "UNSIGNED_INT", "Uint32Array"),
        ("RGBA", "UNSIGNED_INT_2_10_10_10_REV", "Uint32Array"),
        ("RGBA", "FLOAT", "Float32Array"),
        ("DEPTH_STENCIL", "FLOAT_32_UNSIGNED_INT_24_8_REV", ""),
    ] {
        page.told();
        assert_eq!(
            page.eval(&format!("taken('{format}', '{kind}')")),
            arrays,
            "{kind}"
        );
    }
    page.uploaded();
    page.eval(
        "var memory = new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true });
         var shared = new Uint8Array(memory.buffer); shared.set(bytes);
         var pixel = (array, offset, kind = gl.UNSIGNED_BYTE) => {
             gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl.RGBA, kind, array, offset);
             return gl.getError();
         };
         var short = gl.UNSIGNED_SHORT_4_4_4_4; 0",
    );
    for (source, first, count) in [
        ("pixel(bytes, 60)", 61, 4),
        ("pixel(new Uint16Array(bytes.buffer), 31, short)", 63, 2),
        ("pixel(shared, 3)", 4, 4),
        ("pixel(shared.subarray(5), 3)", 9, 4),
        ("pixel(Uint8Array.of(7, 8, 9, 10, 11), 1)", 8, 4),
    ] {
        assert_eq!(page.eval(source), "0", "{source}");
        let wanted: Vec<u8> = (first..).take(count).collect();
        assert_eq!(page.uploaded(), [wanted], "{source}");
    }
    for source in [
        "pixel(bytes, 61)",
        "pixel(bytes, 65)",
        "pixel(bytes, -1)",
        "pixel(bytes, 2 ** 53)",
        "pixel(new Uint16Array(bytes.buffer), 32, short)",
        "pixel(shared, 65533)",
        "pixel(gone(), 0)",
        "var its = bytes.slice(); pixel(its, {
             valueOf() { structuredClone(its, { transfer: [its.buffer] }); return 0; }
         })",
    ] {
        page.does(source, "1282", &[]);
    }
}

/// Which texture and which sampler each unit has, is told as long as they are there.
#[test]
fn what_a_unit_has() {
    let mut page = page();
    page.eval(
        "var names = ['TEXTURE_BINDING_2D', 'TEXTURE_BINDING_CUBE_MAP', 'TEXTURE_BINDING_3D',
             'TEXTURE_BINDING_2D_ARRAY', 'SAMPLER_BINDING'];
         var its = unit => {
             gl.activeTexture(gl.TEXTURE0 + unit); return names.map(name => gl.getParameter(gl[name]));
         };
         var has = (unit, ...wanted) => its(unit).every((one, at) => one === wanted[at]);
         var [s, t] = [gl.createSampler(), gl.createSampler()], cube = gl.createTexture(); 0",
    );
    page.does(
        "[has(0, flat, null, volume, layers, null), has(3, null, null, null, null, null)].join()",
        "true,true",
        &[
            "ActiveTexture { unit: 33984 }",
            "ActiveTexture { unit: 33987 }",
        ],
    );
    page.eval(
        "gl.bindTexture(gl.TEXTURE_CUBE_MAP, cube); gl.bindTexture(gl.TEXTURE_3D, volume);
         gl.bindSampler(3, s); gl.bindSampler(0, s); gl.bindSampler(2, t); 0",
    );
    let has = |page: &mut Page, of_units: [&str; 3], why| {
        let [first, third, fourth] = of_units;
        page.eval("gl.getError()");
        let source = format!("[has(0, {first}), has(2, {third}), has(3, {fourth})].join()");
        assert_eq!(page.eval(&source), "true,true,true", "{why}");
        page.does("gl.getError()", "0", &[]);
    };
    let nothing = "null, null, null, null";
    let third = format!("{nothing}, t");
    let bound = [
        "flat, null, volume, layers, s",
        &*third,
        "null, cube, volume, null, s",
    ];
    has(&mut page, bound, "bound");
    // What is wrong binds nothing.
    page.does(
        "gl.bindSampler(99, t); gl.bindTexture(gl.TEXTURE_3D, layers); gl.getError()",
        "1281",
        &[],
    );
    has(&mut page, bound, "wrong");
    // A page may let go of them.
    page.eval(
        "gl.activeTexture(gl.TEXTURE5); var last = gl.createTexture(), own = gl.createSampler();
         gl.bindTexture(gl.TEXTURE_2D_ARRAY, last); gl.bindSampler(5, own);
         last.own = 7; own.own = 8; last = own = undefined; gc(); 0",
    );
    page.does(
        "[gl.getParameter(gl.TEXTURE_BINDING_2D_ARRAY).own, gl.getParameter(gl.SAMPLER_BINDING).own,
          gl.isTexture(gl.getParameter(gl.TEXTURE_BINDING_2D_ARRAY))].join()",
        "7,8,true",
        &[],
    );
    page.eval("gl.bindSampler(0, t); 0");
    let bound = ["flat, null, volume, layers, t", &*third, bound[2]];
    has(&mut page, bound, "bound again");
    // Those that are deleted are gone from each.
    page.eval("gl.deleteSampler(t); gl.deleteTexture(volume); 0");
    let none = format!("{nothing}, null");
    let bound = [
        "flat, null, null, layers, null",
        &*none,
        "null, cube, null, null, s",
    ];
    has(&mut page, bound, "deleted");
    page.eval("gl.deleteTexture(layers); gl.bindSampler(3, null); 0");
    let bound = [
        "flat, null, null, null, null",
        &*none,
        "null, cube, null, null, null",
    ];
    has(&mut page, bound, "the others");
    // WebGL 1 has none of them.
    page.does(
        "gl = canvas().getContext('webgl');
         [0x806A, 0x8C1D, 0x8919].map(name => gl.getParameter(name) + ' ' + gl.getError()).join()",
        "null 1280,null 1280,null 1280",
        &[],
    );
}

#[test]
fn how_textures_are_read_by_a_sampler() {
    let mut page = page();
    page.does(
        "var s = gl.createSampler();
         [s, s instanceof WebGLObject, s instanceof WebGLSampler, gl.isSampler(s), gl.isSampler(null)].join()",
        "[object WebGLSampler],true,true,true,false",
        &["CreateSampler { sampler: SamplerId(4) }"],
    );
    for (call, value, told) in [
        (
            "bindSampler(2, s)",
            "undefined",
            &["BindSampler { unit: 2, sampler: Some(SamplerId(4)) }"][..],
        ),
        (
            "bindSampler(2, null)",
            "undefined",
            &["BindSampler { unit: 2, sampler: None }"],
        ),
        (
            "samplerParameteri(s, gl.TEXTURE_WRAP_S, 5)",
            "undefined",
            &["SamplerParameteri { sampler: SamplerId(4), name: 10242, value: 5 }"],
        ),
        (
            "samplerParameterf(s, gl.TEXTURE_MIN_LOD, 1.5)",
            "undefined",
            &["SamplerParameterf { sampler: SamplerId(4), name: 33082, value: 1.5 }"],
        ),
        (
            "getSamplerParameter(s, gl.TEXTURE_WRAP_S)",
            "4294967295",
            &[],
        ),
        ("getSamplerParameter(s, gl.TEXTURE_MIN_LOD)", "0.5", &[]),
        ("getSamplerParameter(s, gl.TEXTURE_BASE_LEVEL)", "null", &[]),
        ("getError()", "1280", &[]),
        ("deleteSampler(null)", "undefined", &[]),
        (
            "deleteSampler(s)",
            "undefined",
            &["DeleteSampler { sampler: SamplerId(4) }"],
        ),
        ("deleteSampler(s)", "undefined", &[]),
        ("isSampler(s)", "false", &[]),
        ("getError()", "0", &[]),
        ("bindSampler(2, s)", "undefined", &[]),
        ("getError()", "1282", &[]),
    ] {
        page.does(&format!("gl.{call}"), value, told);
    }
    page.eval("gl.activeTexture(gl.TEXTURE2)");
    page.does("gl.getParameter(gl.SAMPLER_BINDING)", "null", &[]);
    for wrong in [
        "bindSampler(2, flat)",
        "bindSampler(2)",
        "isSampler(flat)",
        "samplerParameteri(null, 1, 2)",
        "getSamplerParameter(flat, 1)",
        "bindTexture(gl.TEXTURE_2D, s)",
    ] {
        let said = page.eval(&format!("gl.{wrong}"));
        assert!(said.starts_with("!TypeError"), "{wrong}: {said}");
    }
    page.gpu.0.lock().unwrap().loss = Some(webgl::Loss::Gpu);
    page.does(
        "gl.isContextLost(); [gl.createSampler(), gl.isSampler(gl.createSampler())].join()",
        "[object WebGLSampler],false",
        &[],
    );
}

/// What WebGL 2 has besides is no part of WebGL 1: a number is no array there.
#[test]
fn a_texture_of_webgl_1_has_none_of_it() {
    let mut page = Page::with_context();
    page.eval("gl.bindTexture(gl.TEXTURE_2D, gl.createTexture()); 0");
    page.does(
        "['texImage3D', 'texStorage2D', 'copyTexSubImage3D', 'compressedTexImage3D', 'createSampler']
             .filter(name => name in gl).join()",
        "",
        &[],
    );
    let call = "gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE";
    for wrong in ["8", "new ImageData(1, 1)"] {
        let said = page.eval(&format!("{call}, {wrong})"));
        assert!(said.starts_with("!TypeError"), "{wrong}: {said}");
    }
    // Nor does it have what comes after the array.
    page.does(
        &format!("{call}, Uint8Array.of(1, 2, 3, 4, 5), 1); gl.getError()"),
        "0",
        &[
            "TexImage { part: All, target: 3553, level: 0, internal_format: 6408, size: [1, 1, 1], border: 0, format: 6408, kind: 5121, pixels: Here(Data(4 bytes)) }",
        ],
    );
    assert_eq!(page.uploaded(), [[1, 2, 3, 4]]);
}

//! Of WebGL 2's framebuffers: one that is drawn to and one that is read, what each has, and
//! where what is read goes.

use std::time::Duration;

use super::*;

/// A page whose `gl` has `f` bound, and which has a flat texture, one with layers and a
/// renderbuffer: `t`, `l` and `r`. `of` tells what is at a point of a framebuffer.
fn page() -> Page {
    let mut page = Page::with_context_2();
    page.eval(
        "var t = gl.createTexture(), l = gl.createTexture(), r = gl.createRenderbuffer();
         gl.bindTexture(gl.TEXTURE_2D, t); gl.bindTexture(gl.TEXTURE_2D_ARRAY, l);
         gl.bindRenderbuffer(gl.RENDERBUFFER, r);
         var f = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, f);
         var of = (target, point, name) => gl.getFramebufferAttachmentParameter(
             gl[target + 'FRAMEBUFFER'], gl[point], gl['FRAMEBUFFER_ATTACHMENT_' + name]);
         var bound = () => ['DRAW', 'READ'].map(name => {
             const its = gl.getParameter(gl[name + '_FRAMEBUFFER_BINDING']);
             return its === null ? 'none' : its === f ? 'f' : 'other';
         }).join(); 0",
    );
    page.told();
    page
}

/// Each argument is what it is for.
#[test]
fn what_the_calls_are() {
    let mut page = page();
    let layer = "gl.framebufferTextureLayer(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT1";
    for (call, told) in [
        (
            "gl.blitFramebuffer(1, 2, 3, 4, -5, 6, 7, 8, 9, 10)",
            "BlitFramebuffer { from: [1, 2, 3, 4], to: [-5, 6, 7, 8], mask: 9, filter: 10 }",
        ),
        (
            &format!("{layer}, l, 2, 3)"),
            "FramebufferTextureLayer { target: 36008, attachment: 36065, texture: TextureId(2), level: 2, layer: 3 }",
        ),
        (
            &format!("{layer}, null, 2, 3)"),
            "FramebufferTexture2D { target: 36008, attachment: 36065, texture_target: 3553, texture: None, level: 0 }",
        ),
        (
            "gl.framebufferRenderbuffer(gl.DRAW_FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, r)",
            "FramebufferRenderbuffer { target: 36009, attachment: 36096, renderbuffer: Some(RenderbufferId(3)) }",
        ),
        (
            "gl.invalidateFramebuffer(gl.FRAMEBUFFER, [gl.COLOR_ATTACHMENT0])",
            "InvalidateFramebuffer { target: 36160, attachments: Data(4 bytes), area: None }",
        ),
        (
            "gl.invalidateSubFramebuffer(gl.READ_FRAMEBUFFER, new Uint32Array([1, 2]), 3, -4, 5, 6)",
            "InvalidateFramebuffer { target: 36008, attachments: Data(8 bytes), area: Some([3, -4, 5, 6]) }",
        ),
        ("gl.readBuffer(gl.BACK)", "ReadBuffer { buffer: 1029 }"),
        (
            "gl.renderbufferStorageMultisample(gl.RENDERBUFFER, 4, gl.RGBA8, 5, 6)",
            "RenderbufferStorageMultisample { target: 36161, samples: 4, internal_format: 32856, width: 5, height: 6 }",
        ),
        (
            "gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_STENCIL, 5, 6)",
            "RenderbufferStorage { target: 36161, internal_format: 35056, width: 5, height: 6 }",
        ),
        (
            "gl.clearBufferfi(gl.DEPTH_STENCIL, 1, 0.5, -3)",
            "ClearBufferfi { buffer: 34041, index: 1, depth: 0.5, stencil: -3 }",
        ),
        (
            "gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null)",
            "BindFramebuffer { target: 36008, framebuffer: None }",
        ),
        (
            "gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, f)",
            "BindFramebuffer { target: 36009, framebuffer: Some(FramebufferId(4)) }",
        ),
    ] {
        page.does(&format!("{call}; gl.getError()"), "0", &[told]);
    }
}

/// Of a list, only what is meant is read: it may be a page's whole memory.
#[test]
fn what_a_buffer_is_filled_with() {
    let mut page = page();
    page.eval(
        "var heap = new WebAssembly.Memory({ initial: 1, maximum: 1 }).buffer;
         new Float32Array(heap, 16).set([0.5, 1.5, 2.5, 3.5]);
         var ints = new Int32Array([1, -2, 3, 4, 5]), gone = new Float32Array(9);
         structuredClone(gone, { transfer: [gone.buffer] }); 0",
    );
    let clear = |kind: &str, buffer: u32, index: i32, numbers: &str| {
        format!("ClearBuffer {{ buffer: {buffer}, index: {index}, values: {kind}([{numbers}]) }}")
    };
    for (call, told) in [
        (
            "fv(gl.COLOR, 1, new Float32Array(heap), 4)",
            clear("Floats", 6144, 1, "0.5, 1.5, 2.5, 3.5"),
        ),
        (
            "fv(gl.COLOR, 1, [1, 2, 3, 4, 5])",
            clear("Floats", 6144, 1, "1.0, 2.0, 3.0, 4.0"),
        ),
        // An array of others is a list as any.
        (
            "fv(gl.COLOR, 1, ints)",
            clear("Floats", 6144, 1, "1.0, -2.0, 3.0, 4.0"),
        ),
        (
            "fv(gl.DEPTH, 0, new Float32Array(heap), 5)",
            clear("Floats", 6145, 0, "1.5, 0.0, 0.0, 0.0"),
        ),
        (
            "iv(gl.STENCIL, 0, ints, 1)",
            clear("Integers", 6146, 0, "-2, 0, 0, 0"),
        ),
        (
            "iv(gl.COLOR, 0, ints, 1)",
            clear("Integers", 6144, 0, "-2, 3, 4, 5"),
        ),
        (
            "uiv(gl.COLOR, 0, [-1, 2, 3, 4])",
            clear("Unsigned", 6144, 0, "4294967295, 2, 3, 4"),
        ),
    ] {
        let source = format!("gl.clearBuffer{call}; gl.getError()");
        page.does(&source, "0", &[&told]);
    }
    for wrong in [
        "fv(gl.COLOR, 1, [1, 2, 3])",
        "fv(gl.COLOR, 1, [1, 2, 3, 4], 1)",
        "fv(gl.DEPTH, 1, [1], 1)",
        "fv(gl.DEPTH, 1, [1], 2)",
        "fv(gl.DEPTH, 1, gone)",
    ] {
        let source = format!("gl.clearBuffer{wrong}; gl.getError()");
        page.does(&source, "1281", &[]);
    }
}

/// Only what is drawn on the canvas has the page show it, whichever is read.
#[test]
fn what_is_drawn_on_the_canvas_is_shown() {
    let mut page = page();
    let calls = [
        "blitFramebuffer(0, 0, 1, 1, 0, 0, 1, 1, gl.COLOR_BUFFER_BIT, gl.NEAREST)",
        "clearBufferfv(gl.COLOR, 0, [0, 0, 0, 1])",
        "clearBufferiv(gl.STENCIL, 0, [1])",
        "clearBufferuiv(gl.COLOR, 0, [0, 0, 0, 1])",
    ];
    page.frame();
    for (drawn, read, shown) in [("f", "null", 0), ("null", "f", 1), ("null", "null", 1)] {
        page.eval(&format!(
            "gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, {drawn});
             gl.bindFramebuffer(gl.READ_FRAMEBUFFER, {read})"
        ));
        assert!(page.frame().0.is_empty());
        for call in calls {
            page.eval(&format!("gl.{call}"));
            assert_eq!(page.frame().0.len(), shown, "{call}, {drawn} {read}");
        }
    }
    // Nothing is seen of depths, nor of what is needed no more.
    page.eval(
        "gl.clearBufferfi(gl.DEPTH_STENCIL, 0, 1, 0);
         gl.invalidateFramebuffer(gl.FRAMEBUFFER, [gl.COLOR]); gl.readBuffer(gl.BACK)",
    );
    assert!(page.frame().0.is_empty());
}

#[test]
fn which_framebuffers_are_bound_is_told() {
    let mut page = page();
    page.eval("var g = gl.createFramebuffer(); 0");
    let bind = |target: &str, framebuffer: &str| {
        format!("gl.bindFramebuffer(gl.{target}FRAMEBUFFER, {framebuffer}); bound()")
    };
    for (target, framebuffer, wanted) in [
        ("DRAW_", "f", "f,f"),
        ("READ_", "null", "f,none"),
        ("", "null", "none,none"),
        ("READ_", "f", "none,f"),
        ("DRAW_", "g", "other,f"),
        ("", "g", "other,other"),
        ("DRAW_", "f", "f,other"),
    ] {
        assert_eq!(page.eval(&bind(target, framebuffer)), wanted);
    }
    page.eval("gl.getError()");
    let same = "gl.FRAMEBUFFER_BINDING === gl.DRAW_FRAMEBUFFER_BINDING";
    page.does(same, "true", &[]);
    page.does("gl.bindFramebuffer(1, f); gl.getError()", "1280", &[]);
    page.does("bound()", "f,other", &[]);
    // One that is deleted is nowhere any more.
    page.eval("gl.deleteFramebuffer(g)");
    page.does("bound()", "f,none", &[]);
    page.eval(&bind("", "f"));
    page.eval("gl.deleteFramebuffer(f)");
    page.does("bound()", "none,none", &[]);

    let mut page = Page::with_context();
    page.does(
        "gl.getParameter(0x8CAA) + ' ' + gl.getError()",
        "null 1280",
        &[],
    );
}

#[test]
fn what_each_framebuffer_has() {
    let mut page = page();
    page.eval(
        "var g = gl.createFramebuffer(); gl.bindFramebuffer(gl.READ_FRAMEBUFFER, g);
         gl.framebufferTexture2D(gl.DRAW_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
         gl.framebufferTextureLayer(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, l, 0, 1);
         gl.framebufferRenderbuffer(gl.READ_FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, r); 0",
    );
    page.told();
    let has = |target: &str, point: &str| format!("of('{target}', '{point}', 'OBJECT_NAME')");
    let color = "COLOR_ATTACHMENT0";
    let depth = "DEPTH_ATTACHMENT";
    let which = format!(
        "[{}, {}, {}, {}, {}].map(it => it === t ? 't' : it === l ? 'l' : it === r ? 'r' : it).join()",
        has("", color),
        has("DRAW_", color),
        has("READ_", color),
        has("DRAW_", depth),
        has("READ_", depth),
    );
    page.does(&which, "t,t,l,,r", &[]);
    // Those of WebGL 2 are of what the GPU process has.
    page.does(
        "[of('READ_', 'COLOR_ATTACHMENT0', 'TEXTURE_LAYER'), of('', 'COLOR_ATTACHMENT0', 'RED_SIZE'),
          of('', 'COLOR_ATTACHMENT0', 'COMPONENT_TYPE'), gl.getError()].join()",
        "-1,-1,4294967295,0",
        &[],
    );
    page.does(
        "[of('READ_', 'DEPTH_ATTACHMENT', 'TEXTURE_LAYER'), gl.getError(),
          of('READ_', 'DEPTH_ATTACHMENT', 'DEPTH_SIZE'), gl.getError()].join()",
        ",1280,-1,0",
        &[],
    );
    // One that is deleted is gone from both that are bound.
    page.eval(
        "gl.framebufferTexture2D(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
         gl.framebufferRenderbuffer(gl.DRAW_FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, r);
         gl.deleteTexture(t); gl.deleteRenderbuffer(r); gl.getError()",
    );
    page.told();
    page.does(&which, ",,,,", &[]);

    page.eval("gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null)");
    page.told();
    page.does(
        "[of('READ_', 'BACK', 'OBJECT_TYPE') === gl.FRAMEBUFFER_DEFAULT,
          of('READ_', 'BACK', 'RED_SIZE'), of('READ_', 'DEPTH', 'DEPTH_SIZE'), gl.getError(),
          of('READ_', 'BACK', 'OBJECT_NAME'), gl.getError(),
          of('', 'BACK', 'OBJECT_TYPE'), gl.getError()].join()",
        "true,8,24,0,,1280,,1280",
        &[],
    );
}

/// WebGL 2 has no point of its own for those with depths and stencils: it is both others.
#[test]
fn depths_and_stencils_are_two() {
    let mut page = page();
    let points = "['DEPTH', 'STENCIL', 'DEPTH_STENCIL'].map(point =>
             of('', point + '_ATTACHMENT', 'OBJECT_TYPE') + ' ' + gl.getError()).join()";
    let attach = |point: &str, object: &str| {
        format!(
            "gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.{point}_ATTACHMENT, gl.RENDERBUFFER, {object}); {points}"
        )
    };
    page.eval("var s = gl.createRenderbuffer(); gl.bindRenderbuffer(gl.RENDERBUFFER, s); 0");
    for (point, object, wanted) in [
        ("DEPTH_STENCIL", "r", "36161 0,36161 0,36161 0"),
        ("STENCIL", "null", "36161 0,0 0,null 1282"),
        ("STENCIL", "s", "36161 0,36161 0,null 1282"),
        ("DEPTH", "s", "36161 0,36161 0,36161 0"),
        ("DEPTH", "null", "0 0,36161 0,null 1282"),
        ("DEPTH_STENCIL", "null", "0 0,0 0,0 0"),
    ] {
        assert_eq!(
            page.eval(&attach(point, object)),
            wanted,
            "{point} {object}"
        );
    }
    page.eval(&attach("DEPTH_STENCIL", "r"));
    page.told();
    page.does(
        "of('', 'DEPTH_STENCIL_ATTACHMENT', 'OBJECT_NAME') === r",
        "true",
        &[],
    );
}

#[test]
fn what_formats_and_buffers_are_told_as() {
    let mut page = page();
    for (source, wanted) in [
        (
            "gl.getInternalformatParameter(gl.RENDERBUFFER, gl.RGBA8, gl.SAMPLES)",
            "Int32Array -1,0,5,6",
        ),
        (
            "gl.getInternalformatParameter(gl.RENDERBUFFER, gl.R8I, gl.SAMPLES)",
            "Int32Array ",
        ),
        (
            "gl.getInternalformatParameter(gl.RENDERBUFFER, gl.RGBA8, 1)",
            "undefined null",
        ),
        ("gl.getError()", "Number 1280"),
        (
            "gl.getRenderbufferParameter(gl.RENDERBUFFER, gl.RENDERBUFFER_SAMPLES)",
            "Number -1",
        ),
        ("gl.getParameter(gl.READ_BUFFER)", "Number 4294967295"),
        ("gl.getParameter(gl.PACK_SKIP_ROWS)", "Number 0"),
        ("gl.getError()", "Number 0"),
    ] {
        let source = format!("(value => `${{value?.constructor.name}} ${{value}}`)({source})");
        page.does(&source, wanted, &[]);
    }
}

/// To an array, to one from an element on, or to the buffer that is bound: that is what the
/// last argument is.
#[test]
fn where_pixels_go() {
    let mut page = page();
    page.eval(
        "var read = (...rest) => {
             gl.readPixels(1, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, ...rest); return gl.getError();
         };
         var pack = buffer => gl.bindBuffer(gl.PIXEL_PACK_BUFFER, buffer);
         var gone = new Uint8Array(4); structuredClone(gone, { transfer: [gone.buffer] });
         var shorts = new Uint16Array(9), bytes; 0",
    );
    let asked =
        "Pixels(PixelsOf { x: 1, y: 0, width: 1, height: 1, format: 6408, kind: 5121, bytes: 4 })";
    let fresh = "bytes = new Uint8Array(8);";
    for (to, wanted) in [
        ("bytes", "0 1,2,3,4,0,0,0,0"),
        ("bytes, 3", "0 0,0,0,1,2,3,4,0"),
        ("bytes, 4", "0 0,0,0,0,1,2,3,4"),
        ("bytes, undefined", "0 1,2,3,4,0,0,0,0"),
        ("bytes, '1'", "0 0,1,2,3,4,0,0,0"),
        ("bytes.subarray(1, 6), 1", "0 0,0,1,2,3,4,0,0"),
        (
            "new Uint8ClampedArray(bytes.buffer, 2), 1",
            "0 0,0,0,1,2,3,4,0",
        ),
    ] {
        let source = format!("{fresh} read({to}) + ' ' + bytes");
        page.does(&source, wanted, &[asked]);
    }
    let zeros = "0,0,0,0,0,0,0,0";
    for (to, error) in [
        ("bytes, 5", 1282),
        ("bytes, 8", 1282),
        ("bytes, 9", 1281),
        ("bytes, -1", 1281),
        ("bytes.subarray(0, 3)", 1282),
        ("shorts", 1282),
        ("shorts, 1", 1282),
        ("gone", 1282),
        ("null", 1281),
        ("undefined", 1281),
        // A place in a buffer, of which there is none.
        ("4", 1282),
        ("{}", 1282),
    ] {
        let source = format!("{fresh} read({to}) + ' ' + bytes");
        page.does(&source, &format!("{error} {zeros}"), &[]);
    }

    page.eval("pack(gl.createBuffer())");
    page.told();
    for (to, offset) in [("4", 4), ("'4'", 4), ("{}", 0), ("bytes.buffer", 0)] {
        let told = format!(
            "ReadPixelsToBuffer {{ x: 1, y: 0, width: 1, height: 1, format: 6408, kind: 5121, offset: {offset}, params: PixelStoreParams {{ alignment: 4, row_length: 0, image_height: 0, skip_pixels: 0, skip_rows: 0, skip_images: 0 }} }}"
        );
        page.does(&format!("read({to})"), "0", &[&told]);
    }
    for (to, error) in [("bytes", "1282"), ("bytes, 1", "1282"), ("-1", "1281")] {
        page.does(&format!("read({to})"), error, &[]);
    }
    for wrong in ["", "null, 1", "4, 1", "[], 1", "new ArrayBuffer(8), 0"] {
        let said = page.eval(&format!("read({wrong})"));
        assert!(said.starts_with("!TypeError"), "{wrong}: {said}");
    }
}

/// `toDataURL` has the canvas, whatever framebuffer and buffer the page has bound.
#[test]
fn an_image_of_the_canvas_is_of_the_canvas() {
    let mut page = page();
    page.eval(
        "gl.canvas.width = 3; gl.canvas.height = 2;
         gl.bindBuffer(gl.PIXEL_PACK_BUFFER, gl.createBuffer())",
    );
    page.told();
    page.eval("gl.canvas.toDataURL()");
    let told = page.told();
    assert!(
        told[0].starts_with("CanvasPixels(PixelsOf { x: 0, y: 0, "),
        "{told:?}"
    );
    assert!(
        !told.iter().any(|told| told.starts_with("Bind")),
        "{told:?}"
    );
    page.does("bound()", "f,f", &[]);
}

/// A page needn't keep what framebuffers have, nor those that are bound.
#[test]
fn framebuffers_keep_what_they_have() {
    let mut page = Page::with_context_2();
    page.eval(
        "(() => {
             const fill = target => {
                 gl.bindFramebuffer(gl[target], gl.createFramebuffer());
                 const layers = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D_ARRAY, layers);
                 gl.framebufferTextureLayer(gl[target], gl.COLOR_ATTACHMENT0, layers, 0, 0);
                 const depths = gl.createRenderbuffer();
                 gl.bindRenderbuffer(gl.RENDERBUFFER, depths);
                 gl.framebufferRenderbuffer(
                     gl[target], gl.DEPTH_STENCIL_ATTACHMENT, gl.RENDERBUFFER, depths);
             };
             fill('DRAW_FRAMEBUFFER'); fill('READ_FRAMEBUFFER');
             gl.bindTexture(gl.TEXTURE_2D_ARRAY, null);
             gl.bindRenderbuffer(gl.RENDERBUFFER, null);
             for (let i = 0; i < 100; i++) gl.createFramebuffer();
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
    for number in 1..=6 {
        for one in ["FramebufferId", "TextureId", "RenderbufferId"] {
            let one = format!("{one}({number}) }}");
            assert!(!deleted.iter().any(|told| told.ends_with(&one)), "{one}");
        }
    }
}

//! Textures, framebuffers and renderbuffers from script, and the arrays that pixels come
//! from and go to.

use super::Page;

/// A page whose `t` is bound to `TEXTURE_2D`, `f` to `FRAMEBUFFER` and `r` to
/// `RENDERBUFFER`.
fn page() -> Page {
    let mut page = Page::with_context();
    page.eval(
        "var t = gl.createTexture(), f = gl.createFramebuffer(), r = gl.createRenderbuffer();
         gl.bindTexture(gl.TEXTURE_2D, t); gl.bindFramebuffer(gl.FRAMEBUFFER, f);
         gl.bindRenderbuffer(gl.RENDERBUFFER, r); 0",
    );
    page
}

/// Each argument is what it is for.
#[test]
fn what_the_calls_are() {
    let mut page = page();
    for (call, told) in [
        (
            "activeTexture(gl.TEXTURE2)",
            "ActiveTexture { unit: 33986 }",
        ),
        (
            "activeTexture(gl.TEXTURE0)",
            "ActiveTexture { unit: 33984 }",
        ),
        (
            "generateMipmap(gl.TEXTURE_2D)",
            "GenerateMipmap { target: 3553 }",
        ),
        (
            "texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.REPEAT)",
            "TexParameteri { target: 3553, name: 10242, value: 10497 }",
        ),
        (
            "texParameterf(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, 1.5)",
            "TexParameterf { target: 3553, name: 10243, value: 1.5 }",
        ),
        (
            "renderbufferStorage(gl.RENDERBUFFER, gl.RGBA4, 1, 2)",
            "RenderbufferStorage { target: 36161, internal_format: 32854, width: 1, height: 2 }",
        ),
        (
            "texImage2D(gl.TEXTURE_2D, 1, gl.RGB, 2, 3, 4, gl.RGBA, gl.UNSIGNED_BYTE, null)",
            "TexImage { part: All, target: 3553, level: 1, internal_format: 6407, size: [2, 3, 1], border: 4, format: 6408, kind: 5121, pixels: Zeros }",
        ),
        (
            "texSubImage2D(gl.TEXTURE_2D, 1, 2, 3, 1, 2, gl.ALPHA, gl.UNSIGNED_BYTE, new Uint8Array(5))",
            "TexSubImage { part: All, target: 3553, level: 1, at: [2, 3, 0], size: [1, 2, 1], format: 6406, kind: 5121, pixels: Here(Data(2 bytes)) }",
        ),
        (
            "copyTexImage2D(gl.TEXTURE_2D, 1, gl.RGB, 2, 3, 4, 5, 6)",
            "CopyTexImage2D { target: 3553, level: 1, internal_format: 6407, x: 2, y: 3, width: 4, height: 5, border: 6 }",
        ),
        (
            "copyTexSubImage2D(gl.TEXTURE_2D, 1, 2, 3, 4, 5, 6, 7)",
            "CopyTexSubImage { target: 3553, level: 1, to: [2, 3, 0], x: 4, y: 5, width: 6, height: 7 }",
        ),
        (
            "framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0)",
            "FramebufferTexture2D { target: 36160, attachment: 36064, texture_target: 3553, texture: Some(TextureId(1)), level: 0 }",
        ),
        (
            "framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, r)",
            "FramebufferRenderbuffer { target: 36160, attachment: 36096, renderbuffer: Some(RenderbufferId(3)) }",
        ),
        (
            "bindRenderbuffer(gl.RENDERBUFFER, null)",
            "BindRenderbuffer { renderbuffer: None }",
        ),
        (
            "bindFramebuffer(gl.FRAMEBUFFER, null)",
            "BindFramebuffer { target: 36160, framebuffer: None }",
        ),
        (
            "bindTexture(gl.TEXTURE_CUBE_MAP, undefined)",
            "BindTexture { target: 34067, texture: None }",
        ),
    ] {
        page.does(&format!("gl.{call}"), "undefined", &[told]);
    }
    page.does(
        "gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true)",
        "undefined",
        &[],
    );
    page.does("gl.getParameter(gl.UNPACK_FLIP_Y_WEBGL)", "true", &[]);
    page.does("gl.getError()", "0", &[]);
}

#[test]
fn what_is_bound_is_told() {
    let mut page = page();
    page.eval(
        "var is = (name, object) => gl.getParameter(gl[name]) === object;
         var bound = () => [is('TEXTURE_BINDING_2D', t), is('TEXTURE_BINDING_CUBE_MAP', null),
             is('FRAMEBUFFER_BINDING', f), is('RENDERBUFFER_BINDING', r)].join(); 0",
    );
    page.does("bound()", "true,true,true,true", &[]);
    // Each unit has its own.
    page.eval(
        "var u = gl.createTexture(), cube = gl.createTexture(); gl.activeTexture(gl.TEXTURE5);
         gl.bindTexture(gl.TEXTURE_2D, u); gl.bindTexture(gl.TEXTURE_CUBE_MAP, cube); 0",
    );
    page.does(
        "[is('TEXTURE_BINDING_2D', u), is('TEXTURE_BINDING_CUBE_MAP', cube)].join()",
        "true,true",
        &[],
    );
    page.eval("gl.activeTexture(gl.TEXTURE4); 0");
    page.does("is('TEXTURE_BINDING_2D', null)", "true", &[]);
    page.eval("gl.activeTexture(gl.TEXTURE0); 0");
    page.does("bound()", "true,true,true,true", &[]);

    // What is wrong binds nothing.
    page.does(
        "gl.bindTexture(gl.TEXTURE_2D, cube); gl.bindTexture(1, u); gl.bindRenderbuffer(1, null);
         gl.bindFramebuffer(1, null); bound()",
        "true,true,true,true",
        &[],
    );
    page.does("[gl.getError(), gl.getError()].join()", "1282,1280", &[]);
    page.does(
        "var unbound = gl.createTexture();
         [gl.isTexture(t), gl.isTexture(unbound), gl.isTexture(null), gl.isFramebuffer(f),
          gl.isFramebuffer(null), gl.isRenderbuffer(r), gl.isRenderbuffer(null)].join()",
        "true,false,false,true,false,true,false",
        &["CreateTexture { texture: TextureId(6) }"],
    );
    // One that is deleted is bound nowhere: the texture was in two units.
    page.eval(
        "gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, t); gl.deleteTexture(t);
         gl.deleteFramebuffer(f); gl.deleteRenderbuffer(r); 0",
    );
    page.does("bound()", "false,true,false,false", &[]);
    page.does(
        "[is('TEXTURE_BINDING_2D', null), is('FRAMEBUFFER_BINDING', null),
          is('RENDERBUFFER_BINDING', null), gl.isTexture(t), gl.isFramebuffer(f), gl.isRenderbuffer(r),
          (gl.activeTexture(gl.TEXTURE0), is('TEXTURE_BINDING_2D', null)),
          (gl.activeTexture(gl.TEXTURE5), is('TEXTURE_BINDING_2D', u))].join()",
        "true,true,true,false,false,false,true,true",
        &["ActiveTexture { unit: 33984 }", "ActiveTexture { unit: 33989 }"],
    );
    page.does(
        "gl.deleteTexture(cube); [is('TEXTURE_BINDING_CUBE_MAP', null), is('TEXTURE_BINDING_2D', u)].join()",
        "true,true",
        &["DeleteTexture { texture: TextureId(5) }"],
    );
    page.does(
        "gl.deleteTexture(null); gl.deleteFramebuffer(null); gl.deleteRenderbuffer(null);
         gl.getError()",
        "0",
        &[],
    );
    page.gpu.0.lock().unwrap().loss = Some(webgl::Loss::Gpu);
    page.does(
        "gl.isContextLost(); [is('TEXTURE_BINDING_2D', null), gl.createTexture(),
          gl.createFramebuffer(), gl.createRenderbuffer(), gl.isTexture(u)].join()",
        "true,[object WebGLTexture],[object WebGLFramebuffer],[object WebGLRenderbuffer],false",
        &[],
    );
}

#[test]
fn what_a_framebuffer_has_is_told() {
    let mut page = page();
    page.eval(
        "var at = name => gl['FRAMEBUFFER_ATTACHMENT_' + name];
         var of = (point, name) =>
             gl.getFramebufferAttachmentParameter(gl.FRAMEBUFFER, gl[point + '_ATTACHMENT' + (point === 'COLOR' ? '0' : '')], at(name));
         var attach = (point, object) => point === 'COLOR'
             ? gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, object, 0)
             : gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl[point + '_ATTACHMENT'], gl.RENDERBUFFER, object);
         0",
    );
    page.does(
        "[of('COLOR', 'OBJECT_TYPE'), of('COLOR', 'OBJECT_NAME'), gl.getError()].join()",
        "0,,1280",
        &[],
    );
    page.eval("attach('COLOR', t); attach('DEPTH', r); attach('STENCIL', r); 0");
    page.does(
        "[of('COLOR', 'OBJECT_TYPE') === gl.TEXTURE, of('COLOR', 'OBJECT_NAME') === t,
          of('COLOR', 'TEXTURE_LEVEL'), of('DEPTH', 'OBJECT_TYPE') === gl.RENDERBUFFER,
          of('DEPTH', 'OBJECT_NAME') === r, of('STENCIL', 'OBJECT_NAME') === r,
          of('DEPTH_STENCIL', 'OBJECT_TYPE'), gl.getError()].join()",
        "true,true,-1,true,true,true,0,0",
        &[],
    );
    // Another at the same point is instead of it; none is none.
    page.does(
        "var u = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, u); attach('COLOR', u);
         attach('STENCIL', null);
         [of('COLOR', 'OBJECT_NAME') === u, of('DEPTH', 'OBJECT_NAME') === r,
          of('STENCIL', 'OBJECT_TYPE')].join()",
        "true,true,0",
        &[
            "CreateTexture { texture: TextureId(4) }",
            "BindTexture { target: 3553, texture: Some(TextureId(4)) }",
            "FramebufferTexture2D { target: 36160, attachment: 36064, texture_target: 3553, texture: Some(TextureId(4)), level: 0 }",
            "FramebufferRenderbuffer { target: 36160, attachment: 36128, renderbuffer: None }",
        ],
    );
    // What is wrong changes nothing.
    page.does(
        "gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 1);
         gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, 1, r);
         [gl.getError(), gl.getError(), of('COLOR', 'OBJECT_NAME') === u].join()",
        "1281,1280,true",
        &[],
    );
    // One that is deleted is gone from the framebuffer that is bound, and stays in others.
    page.eval(
        "attach('STENCIL', r); var g = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, g);
         attach('COLOR', u); attach('DEPTH', r); gl.deleteTexture(u); gl.deleteRenderbuffer(r); 0",
    );
    let has = "[of('COLOR', 'OBJECT_TYPE'), of('DEPTH', 'OBJECT_TYPE')].join()";
    page.does(has, "0,0", &[]);
    page.eval("gl.bindFramebuffer(gl.FRAMEBUFFER, f); 0");
    page.does(has, "5890,36161", &[]);
    page.does("of('STENCIL', 'OBJECT_NAME') === r", "true", &[]);

    page.eval("gl.bindFramebuffer(gl.FRAMEBUFFER, null); 0");
    page.does(
        "of('COLOR', 'OBJECT_TYPE') + ',' + gl.getError()",
        "null,1282",
        &[],
    );
    page.does(
        "[gl.checkFramebufferStatus(gl.FRAMEBUFFER) === gl.FRAMEBUFFER_COMPLETE,
          gl.checkFramebufferStatus(1), gl.getError()].join()",
        "true,0,1280",
        &[],
    );
}

#[test]
fn what_textures_and_renderbuffers_are_told_as() {
    let mut page = page();
    for (source, wanted) in [
        (
            "gl.getTexParameter(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER)",
            "4294967295",
        ),
        (
            "gl.getRenderbufferParameter(gl.RENDERBUFFER, gl.RENDERBUFFER_WIDTH)",
            "-1",
        ),
        ("gl.checkFramebufferStatus(gl.FRAMEBUFFER)", "4294967295"),
        ("gl.getError()", "0"),
        (
            "gl.getTexParameter(gl.TEXTURE_CUBE_MAP, gl.TEXTURE_MAG_FILTER) + ',' + gl.getError()",
            "null,1282",
        ),
        (
            "gl.getRenderbufferParameter(gl.RENDERBUFFER, 1) + ',' + gl.getError()",
            "null,1280",
        ),
    ] {
        page.does(source, wanted, &[]);
    }
}

/// Only what is drawn on the canvas has the page show it.
#[test]
fn a_framebuffer_isnt_shown() {
    let mut page = page();
    page.frame();
    let draw = "gl.clear(1); gl.drawArrays(gl.POINTS, 0, 1); gl.drawElements(gl.POINTS, 1, gl.UNSIGNED_BYTE, 0); 0";
    page.eval(draw);
    assert_eq!(page.frame(), (vec![], vec![]));
    page.eval(&format!("gl.bindFramebuffer(gl.FRAMEBUFFER, null); {draw}"));
    assert_eq!(page.frame().0.len(), 1);
}

/// Which arrays pixels are in: any that is one, but only those that go with the pixels'
/// type.
#[test]
fn the_arrays_that_pixels_come_from() {
    let mut page = page();
    page.eval(
        "var upload = (pixels, type = gl.UNSIGNED_BYTE) => {
             gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, type, pixels);
             const error = gl.getError();
             gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 1, 1, gl.RGBA, type, pixels);
             return [error, gl.getError()].join();
         };
         var short = gl.UNSIGNED_SHORT_4_4_4_4; 0",
    );
    for (source, errors) in [
        ("upload(new Uint8Array(4))", "0,0"),
        ("upload(new Uint8ClampedArray(4))", "0,0"),
        ("upload(new Uint8Array(4), short)", "1282,1282"),
        ("upload(new Uint16Array(1), short)", "0,0"),
        ("upload(new Uint16Array(2))", "1282,1282"),
        ("upload(new Int8Array(4))", "1282,1282"),
        ("upload(new DataView(new ArrayBuffer(4)))", "1282,1282"),
        ("upload(new Float32Array(4))", "1282,1282"),
        ("upload(new Uint8Array(3))", "1282,1282"),
        // Nothing is what a new image may be of, but not a part of one.
        ("upload(null)", "0,1281"),
        ("upload(undefined)", "0,1281"),
        (
            "upload(new Uint8Array(new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer))",
            "0,0",
        ),
        (
            "var gone = new Uint8Array(4); structuredClone(gone, { transfer: [gone.buffer] }); upload(gone)",
            "1282,1282",
        ),
    ] {
        assert_eq!(page.eval(source), errors, "{source}");
    }
    for source in [
        "upload(new ArrayBuffer(4))",
        "upload([1, 2, 3, 4])",
        "upload(5)",
        "upload(new Uint8Array(new ArrayBuffer(4, { maxByteLength: 8 })))",
    ] {
        let said = page.eval(source);
        assert!(said.starts_with("!TypeError"), "{source}: {said}");
    }
}

#[test]
fn an_arrays_own_part_is_uploaded() {
    let mut page = page();
    page.eval("gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1); 0");
    page.told();
    // Three bytes would be too few.
    page.does(
        "var all = new Uint8Array(9); gl.texImage2D(gl.TEXTURE_2D, 0, gl.ALPHA, 4, 1, 0, gl.ALPHA,
             gl.UNSIGNED_BYTE, all.subarray(3, 6)); gl.getError()",
        "1282",
        &[],
    );
    page.does(
        "gl.texImage2D(gl.TEXTURE_2D, 0, gl.ALPHA, 4, 1, 0, gl.ALPHA, gl.UNSIGNED_BYTE,
             all.subarray(3)); gl.getError()",
        "0",
        &[
            "TexImage { part: All, target: 3553, level: 0, internal_format: 6406, size: [4, 1, 1], border: 0, format: 6406, kind: 5121, pixels: Here(Data(4 bytes)) }",
        ],
    );
}

/// In place, whatever the array is of; what isn't read stays.
#[test]
fn the_arrays_that_pixels_go_to() {
    let mut page = page();
    let asked = |x: i32, width: i32, height: i32, kind: u32, bytes: i32| {
        format!(
            "Pixels(PixelsOf {{ x: {x}, y: 0, width: {width}, height: {height}, format: 6408, kind: {kind}, bytes: {bytes} }})"
        )
    };
    page.eval(
        "var read = (array, x, width, height, type = gl.UNSIGNED_BYTE) => {
             const result = gl.readPixels(x, 0, width, height, gl.RGBA, type, array);
             return `${result} ${gl.getError()} ${array}`;
         };
         var nines = kind => new kind(new ArrayBuffer(24)).fill(9); 0",
    );
    // V8 has a small one on its own heap.
    page.does(
        "read(new Uint8Array(5), 0, 1, 1)",
        "undefined 0 1,2,3,4,0",
        &[&asked(0, 1, 1, 5121, 4)],
    );
    page.does(
        "read(new Uint8ClampedArray(4), 2, 1, 1)",
        "undefined 0 1,2,3,4",
        &[&asked(2, 1, 1, 5121, 4)],
    );
    // Two wide from the last column on, and three high where there are two rows.
    page.does(
        "read(nines(Uint8Array), 2, 2, 3)",
        "undefined 0 1,2,3,4,9,9,9,9,9,10,11,12,9,9,9,9,9,9,9,9,9,9,9,9",
        &[&asked(2, 2, 3, 5121, 24)],
    );
    page.does(
        "var all = nines(Uint8Array); read(all.subarray(5, 9), 0, 1, 1) + ' ' + all.slice(4, 10)",
        "undefined 0 1,2,3,4 9,1,2,3,4,9",
        &[&asked(0, 1, 1, 5121, 4)],
    );
    page.does(
        "read(new Uint16Array(3), 0, 2, 1, gl.UNSIGNED_SHORT_4_4_4_4)",
        "undefined 0 513,1027,0",
        &[&asked(0, 2, 1, 32819, 4)],
    );
    page.does(
        "read(new Uint8Array(new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer, 65532), 0, 1, 1)",
        "undefined 0 1,2,3,4",
        &[&asked(0, 1, 1, 5121, 4)],
    );
    for (source, wanted) in [
        ("read(new Uint8Array(3), 0, 1, 1)", "undefined 1282 0,0,0"),
        (
            "read(new Uint16Array(4), 0, 1, 1)",
            "undefined 1282 0,0,0,0",
        ),
        ("read(null, 0, 1, 1)", "undefined 1281 null"),
        ("read(undefined, 0, 1, 1)", "undefined 1281 undefined"),
        (
            "gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, gone); gl.getError()",
            "1282",
        ),
    ] {
        page.eval(
            "var gone = new Uint8Array(4); structuredClone(gone, { transfer: [gone.buffer] }); 0",
        );
        page.does(source, wanted, &[]);
    }
    for source in [
        "read([], 0, 1, 1)",
        "read(new ArrayBuffer(4), 0, 1, 1)",
        "gl.readPixels(0, 0, 1, 1, 1, 1)",
    ] {
        let said = page.eval(source);
        assert!(said.starts_with("!TypeError"), "{source}: {said}");
    }
}

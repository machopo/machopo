//! Of `WEBGL_shader_pixel_local_storage`: planes of a framebuffer, each of a texture.

use std::time::Duration;

use protocol::webgl::TextureId;

use super::*;

/// A page whose `x` is the extension, and whose `gl` draws to the framebuffer `f`. It has a
/// texture, `t`.
fn page() -> Page {
    let mut page = Page::with_context_2();
    page.eval(
        "var x = gl.getExtension('WEBGL_shader_pixel_local_storage'), f = gl.createFramebuffer(),
             t = gl.createTexture();
         gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, f);
         var of = (plane, name) => x.getFramebufferPixelLocalStorageParameterWEBGL(
             plane, x[`PIXEL_LOCAL_${name}_WEBGL`]); 0",
    );
    page.told();
    page
}

fn plane(texture: Option<u32>) -> String {
    let texture = texture.map(TextureId);
    format!("PixelLocalTexture {{ plane: 1, texture: {texture:?}, level: 2, layer: 3, usage: 4 }}")
}

/// Each argument is what it is for.
#[test]
fn what_the_calls_are() {
    let mut page = page();
    page.eval(
        "var floats = new Float32Array([9, 0.5, 1.5, 2.5, 3.5]), ints = new Int32Array([1, -2, 3, 4, 5]),
             heap = new WebAssembly.Memory({ initial: 1, maximum: 1 }).buffer;
         new Float32Array(heap, 16).set([0.5, 1.5, 2.5, 3.5]); 0",
    );
    let filled = |kind: &str, plane: i32, numbers: &str| {
        format!("PixelLocalClearValue {{ plane: {plane}, values: {kind}([{numbers}]) }}")
    };
    for (call, told) in [
        (
            "framebufferTexturePixelLocalStorage",
            "(1, t, 2, 3, 4)",
            plane(Some(2)),
        ),
        (
            "framebufferTexturePixelLocalStorage",
            "(1, null, 2, 3, 4)",
            plane(None),
        ),
        (
            "framebufferPixelLocalClearValuefv",
            "(1, floats, 1)",
            filled("Floats", 1, "0.5, 1.5, 2.5, 3.5"),
        ),
        (
            "framebufferPixelLocalClearValuefv",
            "(1, new Float32Array(heap), 4)",
            filled("Floats", 1, "0.5, 1.5, 2.5, 3.5"),
        ),
        (
            "framebufferPixelLocalClearValuefv",
            "(2, [1, 2, 3, 4, 5])",
            filled("Floats", 2, "1.0, 2.0, 3.0, 4.0"),
        ),
        (
            "framebufferPixelLocalClearValueiv",
            "(3, ints, 1)",
            filled("Integers", 3, "-2, 3, 4, 5"),
        ),
        (
            "framebufferPixelLocalClearValueuiv",
            "(0, [-1, 2, 3, 4], undefined)",
            filled("Unsigned", 0, "4294967295, 2, 3, 4"),
        ),
        (
            "beginPixelLocalStorage",
            "([x.LOAD_OP_ZERO_WEBGL, x.LOAD_OP_LOAD_WEBGL])",
            "begins [38627, 38629]".to_owned(),
        ),
        (
            "pixelLocalStorageBarrier",
            "()",
            "PixelLocalStorageBarrier".to_owned(),
        ),
        (
            "endPixelLocalStorage",
            "(new Set([x.STORE_OP_STORE_WEBGL, gl.DONT_CARE]))",
            "ends [38630, 4352]".to_owned(),
        ),
    ]
    .map(|(name, arguments, told)| (format!("{name}WEBGL{arguments}"), told))
    {
        page.does(&format!("x.{call}; gl.getError()"), "0", &[&told]);
    }
    page.eval("gl.bindFramebuffer(gl.FRAMEBUFFER, f)");
    page.told();
    for wrong in [
        "fvWEBGL(0, [1, 2, 3])",
        "fvWEBGL(0, floats, 2)",
        "fvWEBGL(0, floats, 4294967295)",
        "ivWEBGL(0, ints, 2)",
        "uivWEBGL(4, [1, 2, 3, 4])",
        "uivWEBGL(-1, [1, 2, 3, 4])",
    ] {
        let source = format!("x.framebufferPixelLocalClearValue{wrong}; gl.getError()");
        page.does(&source, "1281", &[]);
    }
    page.does("x.isCoherent()", "true", &[]);
}

#[test]
fn what_is_told_of_a_plane() {
    let mut page = page();
    // As the fake answers of anything.
    page.does(
        "['CLEAR_VALUE_FLOAT', 'CLEAR_VALUE_INT', 'CLEAR_VALUE_UNSIGNED_INT'].map(name => {
             const its = of(1, name);
             return `${its.constructor.name} ${its}`;
         }).join('; ')",
        "Float32Array 0.5,0,1,0.25; Int32Array -1,0,5,6; Uint32Array 4294967295,0,5,6",
        &[],
    );
    page.does(
        "['INTERNAL_FORMAT', 'TEXTURE_LEVEL', 'TEXTURE_LAYER', 'USAGE'].map(name => of(1, name)).join()",
        "4294967295,-1,-1,-1",
        &[],
    );
    page.does(
        "[of(4, 'USAGE'), gl.getError(), of(1, 'NOTHING'), gl.getError()].map(String).join()",
        "null,1281,null,1280",
        &[],
    );

    // The texture is the page's own object.
    let set = |page: &mut Page, arguments: &str, its: Option<u32>| {
        page.gpu.0.lock().unwrap().of_plane = its.map(u32::cast_signed);
        page.eval(&format!(
            "x.framebufferTexturePixelLocalStorageWEBGL({arguments}, 2, 3, 4); 0"
        ));
        page.told();
    };
    let its =
        "['t' in globalThis && of(1, 'TEXTURE_NAME') === t, of(0, 'TEXTURE_NAME'), gl.getError()]
         .map(String).join()";
    page.does(its, "false,null,0", &[]);
    set(&mut page, "1, t", Some(2));
    page.does(its, "true,null,0", &[]);
    // ANGLE has another, or none.
    for other in [Some(3), None] {
        page.gpu.0.lock().unwrap().of_plane = other;
        page.does("of(1, 'TEXTURE_NAME')", "null", &[]);
    }
    // What is wrong changes nothing.
    page.eval("var gone = gl.createTexture(); gl.deleteTexture(gone); 0");
    set(&mut page, "1, gone", Some(2));
    page.does(&format!("gl.getError(); {its}"), "true,null,0", &[]);
    page.does(
        "gl.bindFramebuffer(gl.FRAMEBUFFER, null);
         [of(1, 'TEXTURE_NAME'), gl.getError(), of(1, 'USAGE'), gl.getError()].map(String).join()",
        "null,1282,null,1282",
        &["BindFramebuffer { target: 36160, framebuffer: None }"],
    );
    page.eval("gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, f)");
    set(&mut page, "1, null", None);
    page.does(its, "false,null,0", &[]);
}

/// A framebuffer keeps the textures that its planes are of, till they are of others.
#[test]
fn a_framebuffer_keeps_its_planes_textures() {
    let mut page = page();
    page.eval(
        "(() => {
             const set = plane => x.framebufferTexturePixelLocalStorageWEBGL(plane, gl.createTexture(), 0, 0, 0);
             set(0); set(1); set(1);
             gl.bindFramebuffer(gl.FRAMEBUFFER, null);
         })(); 0",
    );
    page.told();
    let gone = "DeleteTexture { texture: TextureId(4) }";
    let mut deleted = Vec::new();
    // A GC may free what it found on a thread of its own, after it.
    let end = Instant::now() + Duration::from_secs(30);
    while !deleted.iter().any(|told| told == gone) && Instant::now() < end {
        page.eval("gc(); gl.isContextLost()");
        deleted.extend(page.told());
    }
    assert_eq!(deleted, [gone]);
}

#[test]
fn a_lost_context_has_none() {
    let mut page = page();
    page.gpu.0.lock().unwrap().loss = Some(Loss::Gpu);
    page.does(
        "gl.isContextLost(); gl.getError();
         x.framebufferTexturePixelLocalStorageWEBGL(0, t, 0, 0, 0);
         x.framebufferPixelLocalClearValuefvWEBGL(0, [1, 2, 3, 4]);
         x.beginPixelLocalStorageWEBGL([1]); x.pixelLocalStorageBarrierWEBGL();
         x.endPixelLocalStorageWEBGL([1]);
         [of(0, 'TEXTURE_NAME'), of(0, 'USAGE'), gl.getError()].map(String).join()",
        "null,null,0",
        &[],
    );
}

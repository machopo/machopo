//! Images, canvases, videos and `ImageData` as textures, and what others read of a canvas
//! that WebGL draws on.

use std::sync::Arc;
use std::time::Duration;

use dom::{MediaPlayerEvent, MediaReadyState};
use dom_api::ScriptEngine;
use media::{DecodedInfo, PictureOnGpu, VideoCodec, VideoConfig, VideoFrame, VideoPixels};

use protocol::webgl::CanvasConversion;

use super::Page;

/// A page whose `gl` has a texture bound. `image(source)` and `part(source)` are the two
/// calls that take one, and give the error; `d` is an `ImageData` of 1 by 2.
fn page() -> Page {
    let mut page = Page::with_context();
    page.eval(
        "var t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
         var image = source => {
             gl.texImage2D(gl.TEXTURE_2D, 1, gl.RGB, gl.RGBA, gl.UNSIGNED_BYTE, source);
             return gl.getError();
         };
         var part = source => {
             gl.texSubImage2D(gl.TEXTURE_2D, 1, 2, 3, gl.RGBA, gl.UNSIGNED_BYTE, source);
             return gl.getError();
         };
         var d = new ImageData(1, 2); 0",
    );
    page
}

const D: &str =
    "Pixels { size: (1, 2), premultiplied: false, color_space: Srgb, origin_clean: true, .. }";

fn whole(width: u32, height: u32) -> String {
    let bytes = width * height * 4;
    format!(
        "TexImage {{ part: All, target: 3553, level: 1, internal_format: 6407, \
         size: [{width}, {height}, 1], border: 0, format: 6408, kind: 5121, \
         pixels: Here(Data({bytes} bytes)) }}"
    )
}

/// It is as large as its source.
#[test]
fn a_texture_of_an_image() {
    let mut page = page();
    let part = "TexSubImage { part: All, target: 3553, level: 1, at: [2, 3, 0], size: [1, 2, 1], format: 6408, kind: 5121, pixels: Here(Data(8 bytes)) }";
    let made = format!("{D} as None");
    page.does("image(d)", "0", &[&made, &whole(1, 2)]);
    page.does("part(d)", "0", &[&made, part]);
    let uploaded = |page: &Page| std::mem::take(&mut page.gpu.0.lock().unwrap().uploaded);
    let bytes: Vec<u8> = (1..=8).collect();
    assert_eq!(uploaded(&page), [&bytes[..], &bytes]);

    // Each way that a page may want it is one by itself.
    page.eval("gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true)");
    page.does("image(d)", "0", &[&made, &whole(1, 2)]);
    assert_eq!(uploaded(&page), [[5, 6, 7, 8, 1, 2, 3, 4]]);
    page.eval(
        "gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
         gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true)",
    );
    let made = format!("{D} as Premultiply");
    page.does("image(d)", "0", &[&made, &whole(1, 2)]);
    assert_eq!(uploaded(&page), [bytes]);
}

/// What an image's colors stand for is what they are to stand for in a texture: of a file's,
/// unless the page wants them as they are.
#[test]
fn an_images_colors_are_of_the_color_space_that_the_page_wants() {
    let mut page = page();
    page.eval("var img = new Image(); img.src = '/a.png'; 0");
    image_fetched(&mut page, "https://example.test/a.png", vec![1], true);
    add_video(&mut page, MediaReadyState::CurrentData, true);
    page.eval(
        "var off = new OffscreenCanvas(1, 2); off.getContext('2d').fillRect(0, 0, 1, 1);
         var bitmap = off.transferToImageBitmap(); off.getContext('2d').fillRect(0, 0, 1, 1);
         var vivid = new ImageData(1, 2, { colorSpace: 'display-p3' });
         var drawn = canvas(); drawn.width = 3; drawn.height = 2;
         var other = drawn.getContext('webgl'); other.drawingBufferColorSpace = 'display-p3'; 0",
    );
    let mut made = |source: &str| {
        page.told();
        assert_eq!(page.eval(&format!("image({source})")), "0", "{source}");
        let told = page.told();
        let mut made = told.iter().filter(|told| told.contains(" } as "));
        let made = made.next().unwrap_or_else(|| panic!("{source}: {told:?}"));
        let of = |space: &str| made.contains(&format!("color_space: {space},"));
        (of("DisplayP3"), made.ends_with(" of DisplayP3"))
    };
    let all = ["img", "v", "d", "off", "bitmap", "vivid", "drawn"];
    for source in all {
        let is_vivid = ["vivid", "drawn"].contains(&source);
        assert_eq!(made(source), (is_vivid, false), "{source}");
    }
    for (conversion, of_file) in [("BROWSER_DEFAULT_WEBGL", true), ("NONE", false)] {
        let wants = format!(
            "(gl.unpackColorSpace = 'display-p3',
              gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.{conversion}), d)"
        );
        made(&wants);
        for source in all {
            let is_vivid = ["vivid", "drawn"].contains(&source);
            let is_file = ["img", "v"].contains(&source);
            let wanted = (is_vivid, !is_file || of_file);
            assert_eq!(made(source), wanted, "{source} {conversion}");
        }
    }
}

/// An `ImageBitmap` was made as its page wants it already.
#[test]
fn a_texture_of_an_image_bitmap() {
    let mut page = page();
    page.eval(
        "var from = new OffscreenCanvas(1, 2); from.getContext('2d').fillRect(0, 0, 1, 1);
         var bitmap = from.transferToImageBitmap(); 0",
    );
    let made = "Pixels { size: (1, 2), premultiplied: true, color_space: Srgb, origin_clean: true, .. } as Premultiply";
    for is_so in [false, true] {
        page.eval(&format!(
            "gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, {is_so});
             gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, {is_so})"
        ));
        page.does("image(bitmap)", "0", &[made, &whole(1, 2)]);
        let uploaded = std::mem::take(&mut page.gpu.0.lock().unwrap().uploaded);
        assert_eq!(uploaded, [[1, 2, 3, 4, 5, 6, 7, 8]]);
    }
    page.does("bitmap.close(); image(bitmap)", "1281", &[]);
}

#[test]
fn a_texture_of_a_canvas() {
    let mut page = page();
    let blank = |width, height| {
        format!(
            "Blank {{ size: ({width}, {height}), background: [0, 0, 0, 0], origin_clean: true }} as None"
        )
    };
    page.does(
        "var from = canvas(); from.width = 3; from.height = 1; image(from)",
        "0",
        &[&blank(3, 1), &whole(3, 1)],
    );
    page.does(
        "image(new OffscreenCanvas(2, 1))",
        "0",
        &[&blank(2, 1), &whole(2, 1)],
    );
    page.does("from.width = 0; image(from)", "1281", &[]);
    page.does("image(new OffscreenCanvas(0, 1))", "1281", &[]);
}

/// Gives what the page waits for as `url` a file, of an image of 6 by 4.
fn image_fetched(page: &mut Page, url: &str, file: Vec<u8>, origin_clean: bool) {
    let image = dom::Image::Raster(gfx::ImageData::new(file), gfx::Size::new(6, 4));
    page.engine
        .dom_mut()
        .mutate(|cx| cx.image_fetched(url, Some(image), origin_clean));
}

/// Its file is decoded as the texture is to have it.
#[test]
fn a_texture_of_an_image_element() {
    let mut page = page();
    page.eval("var img = new Image(); img.src = '/a.png'; 0");
    page.does("image(img)", "1281", &[]);
    image_fetched(&mut page, "https://example.test/a.png", vec![1], true);
    let made = "Encoded { frame_index: 0, origin_clean: true, .. } as";
    page.does("image(img)", "0", &[&format!("{made} None"), &whole(2, 1)]);
    page.eval("gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true)");
    let made = format!("{made} Premultiply");
    page.does("image(img)", "0", &[&made, &whole(2, 1)]);
    page.eval("img.src = '/b.png'; 0");
    image_fetched(&mut page, "https://example.test/b.png", Vec::new(), true);
    page.does("image(img)", "1281", &[&made]);
}

/// Gives what the page waits for as `url` an SVG file that says no more of its size than
/// `natural`: its width, its height and its shape.
fn svg_fetched(page: &mut Page, url: &str, natural: [Option<f32>; 3], origin_clean: bool) {
    let [width, height, ratio] = natural;
    let natural = gfx::svg::SvgNaturalSize {
        width,
        height,
        ratio,
    };
    let image = dom::Image::Svg(dom::SvgImageRef::new(1), natural);
    page.engine
        .dom_mut()
        .mutate(|cx| cx.image_fetched(url, Some(image), origin_clean));
}

/// Of an SVG file, a texture is as large as the element.
#[test]
fn a_texture_of_an_svg_file() {
    let mut page = page();
    page.eval("var img = new Image(); img.src = '/a.svg'; 0");
    let url = "https://example.test/a.svg";
    svg_fetched(&mut page, url, [Some(2.0), Some(1.0), None], true);
    let made = |width, height| {
        format!("Svg {{ size: ({width}, {height}), origin_clean: true, .. }} as None")
    };
    page.does("image(img)", "0", &[&made(2, 1), &whole(2, 1)]);
    page.eval("img.width = 3; img.height = 5; 0");
    page.does("image(img)", "0", &[&made(3, 5), &whole(3, 5)]);

    // One attribute is enough for a file that has only a shape.
    page.eval("img = new Image(); img.src = '/b.svg'; 0");
    let url = "https://example.test/b.svg";
    svg_fetched(&mut page, url, [None, None, Some(2.0)], true);
    for given in ["width", "height"] {
        page.eval(&format!("img.{given} = 300; 0"));
        let (width, height) = if given == "width" {
            (300, 150)
        } else {
            (300, 300)
        };
        let size = [made(width, height), whole(width, height)];
        page.does("image(img)", "0", &size.each_ref().map(String::as_str));
        page.eval(&format!("img.removeAttribute('{given}'); 0"));
    }
}

/// Of one that doesn't say how large it is, in an `<img>` that doesn't either, it has nothing,
/// and that is an error.
#[test]
fn a_texture_of_an_svg_file_of_no_size() {
    let mut page = page();
    page.eval("var img = new Image(); img.src = '/a.svg'; 0");
    let url = "https://example.test/a.svg";
    svg_fetched(&mut page, url, [None, None, Some(1.0)], true);
    let nothing = |format| {
        format!(
            "TexImage {{ part: All, target: 3553, level: 1, internal_format: {format}, \
             size: [0, 0, 1], border: 0, format: 6408, kind: 5121, pixels: Zeros }}"
        )
    };
    page.does("image(img)", "1281", &[&nothing(6407)]);
    page.does("part(img)", "1281", &[&nothing(6408)]);
    // Unless there is something wrong with the call, which is the one error then.
    page.does(
        "gl.bindTexture(gl.TEXTURE_2D, null); image(img)",
        "1282",
        &["BindTexture { target: 3553, texture: None }"],
    );
    page.does("gl.getError()", "0", &[]);

    // A width that is 0 is no size either, whatever the element says.
    let mut page = self::page();
    page.eval("var img = new Image(); img.src = '/a.svg'; img.width = img.height = 4; 0");
    svg_fetched(&mut page, url, [Some(0.0), Some(4.0), None], true);
    page.does("image(img)", "1281", &[&nothing(6407)]);
}

/// Nor has a layer of a texture that has them: it stays as it is.
#[test]
fn a_layer_of_an_svg_file_of_no_size() {
    let mut page = Page::with_context_2();
    page.eval(
        "gl.bindTexture(gl.TEXTURE_3D, gl.createTexture());
         var img = new Image(); img.src = '/a.svg'; 0",
    );
    svg_fetched(&mut page, "https://example.test/a.svg", [None; 3], true);
    page.does(
        "gl.texSubImage3D(gl.TEXTURE_3D, 0, 0, 0, 0, 1, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, img);
         gl.getError()",
        "1281",
        &[],
    );
    // One that isn't in layers has nothing, however large it was to be.
    page.does(
        "gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
         gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, 2, 2, 0, gl.RGB, gl.UNSIGNED_BYTE, img);
         gl.getError()",
        "1281",
        &[
            "CreateTexture { texture: TextureId(2) }",
            "BindTexture { target: 3553, texture: Some(TextureId(2)) }",
            "TexImage { part: All, target: 3553, level: 0, internal_format: 6407, \
             size: [0, 0, 1], border: 0, format: 6407, kind: 5121, pixels: Zeros }",
        ],
    );
}

/// Gives `page` a `v`, a `<video>` of 8 by 4, which has a picture of 4 by 4 pixels, and is
/// told of no more than `ready` of its file.
fn add_video(page: &mut Page, ready: MediaReadyState, origin_clean: bool) {
    let image = gfx::ImageData::decoded(gfx::Size::new(4, 4), vec![255; 64]);
    add_video_of(page, image, ready, origin_clean);
}

fn add_video_of(
    page: &mut Page,
    image: gfx::ImageData,
    ready: MediaReadyState,
    origin_clean: bool,
) {
    let size = gfx::Size::new(8, 4);
    let sink = crate::media_elements::Sink::default();
    *sink.1.borrow_mut() = Some(dom::VideoPicture {
        image,
        size,
        origin_clean,
        number: 1,
        time: 0.0,
        seen_from: None,
        decoding: std::time::Duration::ZERO,
    });
    page.engine.set_load_sink(Box::new(sink.clone()));
    page.eval("var v = document.createElement('video'); v.src = 'a.mp4'; 0");
    let load = sink.0.borrow().last().expect("a load").0.clone();
    page.engine.dom_mut().mutate(|cx| {
        let element = cx.node_by_id(load.element).expect("the element");
        for event in [
            MediaPlayerEvent::Metadata {
                duration: 4.0,
                video: Some(size),
                has_sound: false,
            },
            MediaPlayerEvent::Ready(ready),
        ] {
            cx.media_player_event(element, load.player, &event);
        }
    });
}

/// None of its colors has to be changed for its alpha, as it has none, and it is as large as
/// its pixels are many.
#[test]
fn a_texture_of_a_video() {
    let mut page = page();
    add_video(&mut page, MediaReadyState::CurrentData, true);
    for (is_so, alpha) in [(false, "None"), (true, "Premultiply")] {
        page.eval(&format!(
            "gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, {is_so})"
        ));
        let made = format!(
            "Pixels {{ size: (4, 4), premultiplied: {is_so}, color_space: Srgb, origin_clean: true, .. }} as {alpha}"
        );
        page.does("image(v)", "0", &[&made, &whole(4, 4)]);
    }
    // It will have one: that isn't an error, and the texture stays as it is.
    let mut page = self::page();
    add_video(&mut page, MediaReadyState::Metadata, true);
    page.does("image(v)", "0", &[]);
}

/// The picture that a decoder left on the GPU, of 2 by 4 once it is turned, and as gray as its
/// samples say.
fn on_gpu() -> gfx::ImageData {
    struct Gray;
    impl PictureOnGpu for Gray {
        fn copy(&self) -> Option<Box<[u8]>> {
            Some([[126; 8].as_slice(), &[128; 4]].concat().into())
        }
    }
    let size = gfx::Size::new(4, 2);
    let config = VideoConfig {
        codec: VideoCodec::Vp9,
        size,
        pixel_aspect: None,
        rotation: gfx::VideoRotation::Quarter,
        color_space: None,
        is_pushed: false,
        extra_data: Box::default(),
    };
    let info = DecodedInfo {
        size,
        pixel_aspect: None,
        matrix: 1,
        is_full_range: true,
    };
    let picture = VideoPixels::OnGpu(Arc::new(Gray));
    Arc::new(VideoFrame::new(&config, Duration::ZERO, &info, picture)).image()
}

/// The GPU has it, and makes it a texture by itself: none of its pixels comes here, as long as
/// it is as the page wants it. It is as any image otherwise, and if the GPU hasn't it any more.
#[test]
fn a_texture_of_a_video_that_is_on_the_gpu() {
    let video = |is_flipped| {
        format!(
            "VideoConversion {{ color_space: YuvColorSpace {{ matrix: Bt709, range: Full }}, \
             rotation: Quarter, is_flipped: {is_flipped} }}"
        )
    };
    let uploaded = |page: &Page| std::mem::take(&mut page.gpu.0.lock().unwrap().uploaded);
    let mut page = page();
    page.gpu.0.lock().unwrap().has_videos = true;
    add_video_of(&mut page, on_gpu(), MediaReadyState::CurrentData, true);
    let whole = whole(2, 4).replace("Here(Data(32 bytes))", "Picture");
    let part = "TexSubImage { part: All, target: 3553, level: 1, at: [2, 3, 0], size: [2, 4, 1], format: 6408, kind: 5121, pixels: Picture }";
    page.does("image(v)", "0", &[&video(false), &whole]);
    page.does("part(v)", "0", &[part]);
    page.eval("gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true)");
    page.does("image(v)", "0", &[&video(true), &whole]);
    assert!(uploaded(&page).is_empty());

    let made = "Pixels { size: (2, 4), premultiplied: false, color_space: Srgb, origin_clean: true, .. } as None";
    page.eval("gl.getExtension('OES_texture_float')");
    page.told();
    page.eval("gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.FLOAT, v)");
    assert_eq!(page.told()[0], made);
    assert_eq!(uploaded(&page).concat().len(), 2 * 4 * 16);

    let mut page = self::page();
    let picture = on_gpu();
    add_video_of(
        &mut page,
        picture.clone(),
        MediaReadyState::CurrentData,
        true,
    );
    let as_image = self::whole(2, 4);
    page.does("image(v)", "0", &[&video(false), made, &as_image]);
    // Something has had its samples copied: they go as they are.
    assert!(picture.pixels().is_some());
    page.eval("image(v)");
    let told = page.told();
    assert_eq!(told.len(), 5, "{told:?}");
    assert!(told[..3].iter().all(|of| of.starts_with("VideoRows")));
    assert_eq!(told[3], format!("Video({})", video(false)));
    assert_eq!(told[4], whole);
}

/// As a video's is what WebGL drew on another canvas, and an `ImageBitmap` of it: where its
/// colors are to be as they are there, and its alpha at most divided by.
#[test]
fn a_texture_of_a_canvas_that_is_on_the_gpu() {
    let mut page = page();
    {
        let mut gpu = page.gpu.0.lock().unwrap();
        (gpu.has_room, gpu.has_canvases) = (true, true);
    }
    page.eval(
        "var gives = space => {
             const o = new OffscreenCanvas(3, 2), gl = o.getContext('webgl');
             gl.drawingBufferColorSpace = space;
             gl.flush();
             return o;
         };
         var drawn = gives('srgb'), vivid = gives('display-p3');
         var bitmap = gives('srgb').transferToImageBitmap(); 0",
    );
    let uploaded = |page: &Page| std::mem::take(&mut page.gpu.0.lock().unwrap().uploaded);
    let canvas = |is_flipped, is_unpremultiplied| {
        let conversion = CanvasConversion {
            is_flipped,
            is_unpremultiplied,
        };
        format!("{conversion:?}")
    };
    let kept = "keeps Size { width: 3, height: 2 }";
    let whole = whole(3, 2).replace("Here(Data(24 bytes))", "Picture");
    let part = "TexSubImage { part: All, target: 3553, level: 1, at: [2, 3, 0], size: [3, 2, 1], format: 6408, kind: 5121, pixels: Picture }";
    page.told();
    page.does("image(drawn)", "0", &[kept, &canvas(false, true), &whole]);
    page.does("part(drawn)", "0", &[part]);
    page.eval("gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true)");
    page.does("image(drawn)", "0", &[&canvas(true, true), &whole]);
    page.eval("gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true)");
    page.does("image(drawn)", "0", &[&canvas(true, false), &whole]);
    // It is as its page had it made, whatever this one is to be.
    page.does("image(bitmap)", "0", &[&canvas(false, false), &whole]);
    assert!(uploaded(&page).is_empty());

    page.eval("image(vivid)");
    assert!(!page.told().contains(&whole), "of other colors");
    assert_eq!(uploaded(&page).len(), 1);
    // The GPU has it no more.
    page.gpu.0.lock().unwrap().has_canvases = false;
    page.eval("image(drawn)");
    assert!(!page.told().contains(&whole));
    assert_eq!(uploaded(&page).len(), 1);
}

/// A page could read what it isn't to see out of a texture.
#[test]
fn nothing_of_another_origin_is_taken() {
    let mut page = page();
    page.eval("var img = new Image(); img.src = 'https://other.test/a.png'; 0");
    image_fetched(&mut page, "https://other.test/a.png", vec![1], false);
    page.eval("var svg = new Image(); svg.src = 'https://other.test/a.svg'; 0");
    svg_fetched(&mut page, "https://other.test/a.svg", [None; 3], false);
    add_video(&mut page, MediaReadyState::CurrentData, false);
    page.eval(
        "var tainted = canvas(); tainted.getContext('2d').drawImage(v, 0, 0);
         var off = new OffscreenCanvas(2, 2); off.getContext('2d').drawImage(v, 0, 0);
         var bitmap = off.transferToImageBitmap(); off.getContext('2d').drawImage(v, 0, 0); 0",
    );
    let video = "The video element contains cross-origin data, and may not be loaded.";
    let element = "The image element contains cross-origin data, and may not be loaded.";
    let made = "The ImageBitmap contains cross-origin data, and may not be loaded.";
    let canvas = "Tainted canvases may not be loaded.";
    for (source, said) in [
        ("v", video),
        ("img", element),
        ("svg", element),
        ("bitmap", made),
        ("tainted", canvas),
        ("off", canvas),
    ] {
        let error = format!("!SecurityError: {said}");
        for call in ["image", "part"] {
            page.does(&format!("{call}({source})"), &error, &[]);
        }
    }
    // Even if the call is wrong otherwise.
    let source = "gl.bindTexture(gl.TEXTURE_2D, null); image(v)";
    assert!(page.eval(source).starts_with("!SecurityError"));
    // But a context that is lost looks at nothing.
    page.gpu.0.lock().unwrap().loss = Some(webgl::Loss::Gpu);
    page.eval("gl.getError()");
    page.does("image(v)", "0", &[]);
}

/// Then it is there that the pixels are, whatever the image is.
#[test]
fn no_image_is_taken_while_a_buffer_is_bound() {
    let mut page = Page::with_context_2();
    page.eval("var img = new Image(); img.src = 'https://other.test/a.png'; 0");
    image_fetched(&mut page, "https://other.test/a.png", vec![1], false);
    page.eval(
        "gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
         gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, gl.createBuffer()); gl.getError()",
    );
    for source in [
        "img",
        "document.createElement('video')",
        "new ImageData(1, 1)",
    ] {
        let call = format!(
            "gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, {source});
             gl.getError()"
        );
        page.does(&call, "1282", &[]);
    }
}

/// Of what has no image, or what the texture can't be of.
#[test]
fn what_isnt_taken() {
    let mut page = page();
    page.does("image(document.createElement('img'))", "1281", &[]);
    page.does("part(document.createElement('video'))", "1281", &[]);
    page.does(
        "gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.FLOAT, d); gl.getError()",
        "1280",
        &[],
    );
    // Only the other target has a texture.
    page.does(
        "gl.texImage2D(gl.TEXTURE_CUBE_MAP_POSITIVE_X, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, d);
         gl.getError()",
        "1282",
        &[],
    );
    page.does(
        "gl.bindTexture(gl.TEXTURE_2D, null); part(d)",
        "1282",
        &["BindTexture { target: 3553, texture: None }"],
    );
    for (source, said) in [
        ("image(null)", "!TypeError"),
        ("image({})", "!TypeError"),
        ("image(new Uint8Array(4))", "!TypeError"),
        ("image(new Blob([]))", "!TypeError"),
        ("image(document.createElement('div'))", "!TypeError"),
        ("part(null)", "!TypeError"),
        (
            "gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE)",
            "!TypeError",
        ),
        (
            "gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE)",
            "!TypeError",
        ),
        (
            "gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE)",
            "!TypeError",
        ),
        (
            "gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE)",
            "!TypeError",
        ),
    ] {
        let value = page.eval(source);
        assert!(value.starts_with(said), "{source}: {value}");
    }
    page.gpu.0.lock().unwrap().loss = Some(webgl::Loss::Gpu);
    page.eval("gl.getError()");
    page.does("image(d)", "0", &[]);
}

/// The canvas is read as it was made to be, by whoever wants an image of it.
#[test]
fn an_image_of_what_was_drawn() {
    let mut page = page();
    let read = "CanvasPixels(PixelsOf { x: 0, y: 0, width: 3, height: 2, format: 6408, kind: 5121, bytes: 24 })";
    // The top row first.
    let bytes: Vec<u8> = (13..=24).chain(1..=12).collect();
    for (options, is_premultiplied, alpha) in [
        ("{}", true, "Premultiplied"),
        ("{ alpha: false }", true, "Opaque"),
        (
            "{ alpha: false, premultipliedAlpha: false }",
            true,
            "Opaque",
        ),
        ("{ premultipliedAlpha: false }", false, "Unpremultiplied"),
    ] {
        page.eval(&format!(
            "var drawn = canvas(); drawn.width = 3; drawn.height = 2;
             drawn.getContext('webgl', {options}); 0"
        ));
        let made = format!(
            "Pixels {{ size: (3, 2), premultiplied: {is_premultiplied}, color_space: Srgb, origin_clean: true, .. }} as None"
        );
        page.does("image(drawn)", "0", &[read, &made, &whole(3, 2)]);
        let file = format!("Png (3, 2) {alpha} {bytes:?}");
        page.does("atob(drawn.toDataURL().split(',')[1])", &file, &[read]);
    }
    page.does(
        "canvas().getContext('2d').drawImage(drawn, 0, 0)",
        "undefined",
        &[read],
    );
    page.does(
        "String(canvas().getContext('2d').createPattern(drawn, 'repeat'))",
        "[object CanvasPattern]",
        &[read],
    );
    // Whoever reads it has it as sRGB has it.
    let half = [60, 100, 30, 128];
    for (options, color, wanted) in [
        ("{ alpha: false }", [200, 50, 20, 255], [218, 24, 0, 255]),
        ("{ premultipliedAlpha: false }", half, [45, 101, 11, 128]),
        ("{}", half, [45, 101, 2, 128]),
    ] {
        page.gpu.0.lock().unwrap().colors = Some(color);
        page.eval(&format!(
            "var vivid = canvas(); vivid.width = vivid.height = 1;
             vivid.getContext('webgl', {options}).drawingBufferColorSpace = 'display-p3'; 0"
        ));
        let said = page.eval("atob(vivid.toDataURL().split(',')[1])");
        assert!(said.ends_with(&format!(" {wanted:?}")), "{options}: {said}");
    }
    page.gpu.0.lock().unwrap().colors = None;
    // Nothing is of its size.
    page.does(
        "drawn.width = 0; image(drawn)",
        "1281",
        &["Resize { width: 1, height: 2 }"],
    );

    // Its context is lost, and not the one whose texture it was to be: that is wrong there.
    page.gpu.0.lock().unwrap().has_no_pixels = true;
    page.eval("var gone = canvas(); gone.getContext('webgl')");
    page.does("image(gone)", "1282", &[]);
    page.does("part(gone)", "1282", &[]);
    page.does("gl.isContextLost()", "false", &[]);
}

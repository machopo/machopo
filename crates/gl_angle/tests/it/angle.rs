//! What the tests share: ANGLE, which a process opens once and uses on one
//! thread, and a picture to draw to.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind, set_hook, take_hook};
use std::sync::mpsc::{Sender, channel};
use std::sync::{LazyLock, Mutex};

use gl_angle::{Current, Display, Gpu, WebGl, gl};

type Turn = Box<dyn FnOnce(&mut Display) + Send>;

thread_local! {
    /// What the last panic on this thread said, and where it was.
    static SAID: RefCell<String> = RefCell::default();
}

static TURNS: LazyLock<Mutex<Sender<Turn>>> = LazyLock::new(|| {
    let (turns, waiting) = channel::<Turn>();
    let usual = take_hook();
    set_hook(Box::new(move |panic| {
        SAID.replace(panic.to_string());
        usual(panic);
    }));
    std::thread::spawn(move || {
        let mut display = Display::open(Gpu::Any).expect("this computer has a driver");
        for turn in waiting {
            turn(&mut display);
        }
    });
    Mutex::new(turns)
});

/// Runs `test` on ANGLE's thread, after the ones that came before.
pub fn with_angle(test: impl FnOnce(&mut Display) + Send + 'static) {
    let (done, ended) = channel();
    let turn: Turn = Box::new(move |display| {
        let end = catch_unwind(AssertUnwindSafe(|| test(display)));
        done.send(end.map_err(|_| SAID.take())).unwrap();
    });
    TURNS.lock().unwrap().send(turn).unwrap();
    if let Err(said) = ended.recv().expect("ANGLE's thread is there") {
        // ANGLE's thread says it as the test that started it, which may well pass, and
        // then nobody sees it.
        panic!("on ANGLE's thread: {said}");
    }
}

pub const SIDE: i32 = 32;
pub const BYTES: usize = (SIDE * SIDE * 4) as usize;

/// Has `test` done in a context of either version.
pub fn in_each(test: fn(&mut Current<'_>)) {
    with_angle(move |display| {
        for webgl in [WebGl::One, WebGl::Two] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            test(&mut gl);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR, "{webgl:?}");
        }
    });
}

/// Has `test` done in a context of WebGL 2.
pub fn with_two(test: impl FnOnce(&mut Current<'_>) + Send + 'static) {
    with_angle(move |display| {
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        test(&mut gl);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

/// A picture of `SIDE` by `SIDE`, bound, for what is drawn from here on: its texture.
pub fn picture(gl: &mut Current<'_>, pixels: Option<&[u8]>) -> u32 {
    let texture = gl.create_texture();
    gl.bind_texture(gl::GL_TEXTURE_2D, texture);
    gl.tex_image_2d(
        gl::GL_TEXTURE_2D,
        0,
        gl::GL_RGBA as i32,
        SIDE,
        SIDE,
        0,
        gl::GL_RGBA,
        gl::GL_UNSIGNED_BYTE,
        pixels,
    );
    let framebuffer = gl.create_framebuffer();
    gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
    gl.framebuffer_texture_2d(
        gl::GL_FRAMEBUFFER,
        gl::GL_COLOR_ATTACHMENT0,
        gl::GL_TEXTURE_2D,
        texture,
        0,
    );
    assert_eq!(
        gl.check_framebuffer_status(gl::GL_FRAMEBUFFER),
        gl::GL_FRAMEBUFFER_COMPLETE
    );
    gl.viewport(0, 0, SIDE, SIDE);
    texture
}

/// What was drawn to it.
pub fn read(gl: &mut Current<'_>) -> Vec<[u8; 4]> {
    let mut pixels = vec![0x55; BYTES];
    gl.read_pixels(
        0,
        0,
        SIDE,
        SIDE,
        gl::GL_RGBA,
        gl::GL_UNSIGNED_BYTE,
        &mut pixels,
    );
    assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    pixels.as_chunks().0.to_vec()
}

/// A program that fills what the triangles of its input 0 cover with `color`.
pub fn program(gl: &mut Current<'_>, color: &str) -> u32 {
    program_of(
        gl,
        "attribute vec2 at; void main() { gl_Position = vec4(at, 0.0, 1.0); }",
        &format!("precision mediump float; void main() {{ gl_FragColor = {color}; }}"),
    )
}

pub fn program_of(gl: &mut Current<'_>, vertex: &str, fragment: &str) -> u32 {
    let program = gl.create_program();
    for (kind, source) in [
        (gl::GL_VERTEX_SHADER, vertex),
        (gl::GL_FRAGMENT_SHADER, fragment),
    ] {
        let shader = gl.create_shader(kind);
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
        assert_eq!(gl.get_shader_info_log(shader), "");
        gl.attach_shader(program, shader);
        gl.delete_shader(shader);
    }
    gl.link_program(program);
    assert_eq!(gl.get_program_info_log(program), "");
    assert_eq!(gl.get_program_parameter(program, gl::GL_LINK_STATUS), 1);
    program
}

/// The corners of the triangle below the diagonal from the upper left to the
/// lower right, in a buffer, read as input 0.
pub fn triangle(gl: &mut Current<'_>) -> u32 {
    let corners: Vec<u8> = [-1f32, -1., 1., -1., -1., 1.]
        .iter()
        .flat_map(|number| number.to_ne_bytes())
        .collect();
    let buffer = gl.create_buffer();
    gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
    gl.buffer_data(gl::GL_ARRAY_BUFFER, &corners, gl::GL_STATIC_DRAW);
    gl.vertex_attrib_pointer(0, 2, gl::GL_FLOAT, false, 0, 0);
    gl.enable_vertex_attrib_array(0);
    buffer
}

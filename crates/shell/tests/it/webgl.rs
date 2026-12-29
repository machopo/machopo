//! What draws WebGL, in a whole machopo: its GPU process is in its sandbox.

#[cfg(target_os = "linux")]
use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};
#[cfg(not(windows))]
use std::sync::Arc;
use std::time::{Duration, Instant};

use net::test_server::{Gate, Route};
#[cfg(not(windows))]
use protocol::gpu_channel::WebGlDrivers;
use serde_json::{Value, json};

use crate::automation_pipe::{
    Browser, GPU_PROCESS, gpu_pid, other_site, pixel, png, script, server,
};
#[cfg(not(windows))]
use crate::webgl_drawing::{SIZE, draws_and_shows};

/// Longer than a GPU process takes to start on a machine as busy as it gets.
const LONG: Duration = Duration::from_secs(30);

/// What is said of ANGLE as machopo starts, if it is to be opened: on macOS it is only
/// once a page draws.
const OPENS: &str = if cfg!(target_os = "macos") {
    "WebGL is opened once there is something to draw"
} else {
    "WebGL can be drawn"
};

/// ANGLE is opened unless a switch says not to, and machopo goes on in either case.
#[test]
fn webgls_driver_is_opened_unless_a_switch_says_not_to() {
    for (switch, opens) in [("--webgl=any", true), ("--webgl=off", false)] {
        let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shell-webgl-{opens}.log"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
        command
            .args(["--remote-debugging-pipe", "--headless", GPU_PROCESS])
            .arg(shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH)
            .arg(switch)
            .env("RUST_LOG", "viz=info")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap());
        let mut browser = Browser::started(&mut command);
        browser.attach();
        browser.capture();
        assert!(browser.end().success());
        let said = std::fs::read_to_string(&log).unwrap();
        assert_eq!(said.contains(OPENS), opens, "{said}");
        let is_open = said.contains("WebGL can be drawn");
        assert_eq!(is_open, opens && !cfg!(target_os = "macos"), "{said}");
        assert!(!said.contains("there is no WebGL"), "{said}");
    }
}

/// A page draws with WebGL: what is drawn is ANGLE's to do, and what it says of that comes
/// back. Where it is switched off there is none for a page.
#[test]
fn a_page_draws_with_webgl() {
    const DRAWS: &str = r#"
        const gl = document.createElement('canvas').getContext('webgl');
        if (!gl) return null;
        const shader = (kind, source) => {
            const shader = gl.createShader(kind);
            gl.shaderSource(shader, source);
            gl.compileShader(shader);
            return shader;
        };
        const program = gl.createProgram();
        gl.attachShader(program, shader(gl.VERTEX_SHADER,
            'attribute vec2 at; void main() { gl_Position = vec4(at, 0, 1); }'));
        gl.attachShader(program, shader(gl.FRAGMENT_SHADER,
            'void main() { gl_FragColor = vec4(0, 1, 0, 1); }'));
        gl.linkProgram(program);
        const at = gl.getAttribLocation(program, 'at');
        gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
        gl.enableVertexAttribArray(at);
        gl.vertexAttribPointer(at, 2, gl.FLOAT, false, 0, 0);
        gl.useProgram(program);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        const drawn = gl.getError();
        gl.drawArrays(gl.TRIANGLES, 0, -1);
        const less = gl.getError();
        const wrong = shader(gl.FRAGMENT_SHADER, 'void main() { wrong }');
        return [gl.getProgramParameter(program, gl.LINK_STATUS), at, drawn,
                less === gl.INVALID_VALUE,
                gl.getShaderParameter(wrong, gl.COMPILE_STATUS),
                gl.getShaderInfoLog(wrong).includes('wrong'), gl.isContextLost()];
    "#;
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    for (switches, drawn) in [
        (
            &[GPU_PROCESS, "--webgl=any"][..],
            json!([true, 0, 0, true, false, true, false]),
        ),
        (&[GPU_PROCESS, "--webgl=off"], Value::Null),
    ] {
        let mut browser = Browser::start_with_args_and_env(switches, &[]);
        let session = browser.attach();
        browser.navigate(&session, &server.url("/"));
        let said = script(&mut browser, &session, DRAWS, json!([])).unwrap();
        assert_eq!(said, drawn, "{switches:?}");
        assert!(browser.end().success());
    }
}

/// The same with WebGL 2: its shaders, whole numbers for each instance, and matrices that
/// aren't square.
#[test]
fn a_page_draws_with_webgl_2() {
    const DRAWS: &str = r#"
        const canvas = Object.assign(document.createElement('canvas'), { width: 4, height: 1 });
        const gl = canvas.getContext('webgl2');
        const program = gl.createProgram();
        for (const [kind, source] of [
            [gl.VERTEX_SHADER, `#version 300 es
                layout(location = 1) in ivec2 of;
                uniform mat2x3 dyes;
                uniform uint wide;
                flat out vec3 dye;
                void main() {
                    // Two triangles, a pixel wide.
                    vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1);
                    float x = (float(of.x) + corner.x) / float(wide) * 2. - 1.;
                    gl_Position = vec4(x, corner.y * 2. - 1., 0, 1);
                    dye = dyes[of.y];
                }`],
            [gl.FRAGMENT_SHADER, `#version 300 es
                precision mediump float;
                flat in vec3 dye;
                out vec4 color;
                void main() { color = vec4(dye, 1); }`],
        ]) {
            const shader = gl.createShader(kind);
            gl.shaderSource(shader, source);
            gl.compileShader(shader);
            gl.attachShader(program, shader);
        }
        gl.linkProgram(program);
        gl.useProgram(program);
        const at = name => gl.getUniformLocation(program, name);
        gl.uniform1ui(at('wide'), 4);
        const memory = new Float32Array(9);
        memory.set([1, 0, 0, 0, 0, 1], 2);
        gl.uniformMatrix2x3fv(at('dyes'), false, memory, 2, 6);
        gl.bindVertexArray(gl.createVertexArray());
        gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
        gl.bufferData(gl.ARRAY_BUFFER, new Int32Array([0, 0, 1, 1, 3, 0]), gl.STATIC_DRAW);
        gl.vertexAttribIPointer(1, 2, gl.INT, 0, 0);
        gl.enableVertexAttribArray(1);
        gl.vertexAttribDivisor(1, 1);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, 3);
        const read = new Uint8Array(16);
        gl.readPixels(0, 0, 4, 1, gl.RGBA, gl.UNSIGNED_BYTE, read);
        return [gl.getProgramInfoLog(program), gl.getError(), [...read],
                [...gl.getUniform(program, at('dyes'))], gl.getUniform(program, at('wide')),
                gl.getFragDataLocation(program, 'color'), gl.getParameter(gl.MAX_DRAW_BUFFERS) >= 4];
    "#;
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let said = script(&mut browser, &session, DRAWS, json!([])).unwrap();
    let (red, blue, nothing) = ([255, 0, 0, 255], [0, 0, 255, 255], [0; 4]);
    let drawn = [red, blue, nothing, red].concat();
    let dyes = json!([1, 0, 0, 0, 0, 1]);
    assert_eq!(said, json!(["", 0, drawn, dyes, 4, 0, true]));
    assert!(browser.end().success());
}

/// A page that asks whether its shaders are ready has them compiled on ANGLE's own threads,
/// of which there are as many as the sandbox lets it count CPUs. On Linux a driver may have
/// nothing to ask that by.
#[test]
fn a_page_has_its_shaders_compiled_beside_it() {
    const COMPILES: &str = r#"return (async () => {
        const gl = document.createElement('canvas').getContext('webgl2');
        const asks = gl.getExtension('KHR_parallel_shader_compile');
        if (!asks) return 'nothing to ask by';
        const ready = asks.COMPLETION_STATUS_KHR;
        const program = gl.createProgram();
        for (const [kind, source] of [
            [gl.VERTEX_SHADER, 'void main() { gl_Position = vec4(0, 0, 0, 1); }'],
            [gl.FRAGMENT_SHADER,
             'precision mediump float; void main() { gl_FragColor = vec4(1); }'],
        ]) {
            const shader = gl.createShader(kind);
            gl.shaderSource(shader, source);
            gl.compileShader(shader);
            gl.attachShader(program, shader);
        }
        gl.linkProgram(program);
        while (!gl.getProgramParameter(program, ready))
            await new Promise(resolve => setTimeout(resolve, 1));
        return [gl.isContextLost(), gl.getProgramParameter(program, gl.LINK_STATUS)];
    })()"#;
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let said = script(&mut browser, &session, COMPILES, json!([])).unwrap();
    if !cfg!(target_os = "linux") || said != "nothing to ask by" {
        assert_eq!(said, json!([false, true]));
    }
    assert!(browser.end().success());
}

/// Uniforms from a buffer that was copied from another, written as part of an array, and read
/// back into one.
#[test]
fn a_page_draws_with_what_is_in_buffers() {
    const DRAWS: &str = r#"
        const canvas = Object.assign(document.createElement('canvas'), { width: 2, height: 1 });
        const gl = canvas.getContext('webgl2');
        const program = gl.createProgram();
        for (const [kind, source] of [
            [gl.VERTEX_SHADER, `#version 300 es
                layout(std140) uniform Places { vec4 of[2]; };
                flat out int which;
                void main() {
                    vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1);
                    gl_Position = vec4(of[gl_InstanceID].xy + corner * vec2(1, 2), 0, 1);
                    which = gl_InstanceID;
                }`],
            [gl.FRAGMENT_SHADER, `#version 300 es
                precision mediump float;
                layout(std140) uniform Dyes { vec4 dyes[2]; };
                flat in int which;
                out vec4 color;
                void main() { color = dyes[which]; }`],
        ]) {
            const shader = gl.createShader(kind);
            gl.shaderSource(shader, source);
            gl.compileShader(shader);
            gl.attachShader(program, shader);
        }
        gl.linkProgram(program);
        gl.useProgram(program);
        // A few bytes on some GPUs, and the places have 32.
        const far = Math.max(gl.getParameter(gl.UNIFORM_BUFFER_OFFSET_ALIGNMENT), 32);
        const memory = new Float32Array(far / 4 + 10);
        memory.set([-1, -1, 0, 0, 0, -1, 0, 0], 2);
        memory.set([1, 0, 0, 1, 0, 0, 1, 1], 2 + far / 4);
        const [from, to] = [gl.createBuffer(), gl.createBuffer()];
        gl.bindBuffer(gl.COPY_READ_BUFFER, from);
        gl.bufferData(gl.COPY_READ_BUFFER, memory, gl.STATIC_DRAW, 2);
        gl.bindBuffer(gl.UNIFORM_BUFFER, to);
        gl.bufferData(gl.UNIFORM_BUFFER, far + 32, gl.STATIC_DRAW);
        gl.copyBufferSubData(gl.COPY_READ_BUFFER, gl.UNIFORM_BUFFER, 0, 0, far + 32);
        const [places, dyes] = ['Places', 'Dyes'].map(name => gl.getUniformBlockIndex(program, name));
        gl.uniformBlockBinding(program, places, 3);
        gl.uniformBlockBinding(program, dyes, 5);
        gl.bindBufferBase(gl.UNIFORM_BUFFER, 3, to);
        gl.bindBufferRange(gl.UNIFORM_BUFFER, 5, to, far, 32);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, 2);
        const read = new Uint8Array(8);
        gl.readPixels(0, 0, 2, 1, gl.RGBA, gl.UNSIGNED_BYTE, read);
        const back = new Float32Array(6);
        gl.getBufferSubData(gl.UNIFORM_BUFFER, far + 16, back, 1, 4);
        const names = ['of', 'dyes[0]'];
        const indices = gl.getUniformIndices(program, names);
        return [gl.getProgramInfoLog(program), gl.getError(), [...read], [...back],
                gl.getActiveUniforms(program, indices, gl.UNIFORM_ARRAY_STRIDE),
                gl.getActiveUniforms(program, indices, gl.UNIFORM_BLOCK_INDEX).join() === [places, dyes].join(),
                gl.getActiveUniformBlockParameter(program, places, gl.UNIFORM_BLOCK_DATA_SIZE),
                gl.getIndexedParameter(gl.UNIFORM_BUFFER_START, 5) === far];
    "#;
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let said = script(&mut browser, &session, DRAWS, json!([])).unwrap();
    let drawn = [[255, 0, 0, 255], [0, 0, 255, 255]].concat();
    let back = json!([0, 0, 0, 1, 1, 0]);
    let wanted = json!(["", 0, drawn, back, [16, 16], true, 32, true]);
    assert_eq!(said, wanted);
    assert!(browser.end().success());
}

/// The GPU does what a page asks of it though nothing shows it and the page never flushes: it
/// hears in a later task that it is done.
#[test]
fn what_is_drawn_on_no_page_is_done() {
    const DRAWS: &str = r#"
        const gl = document.createElement('canvas').getContext('webgl2');
        gl.clear(gl.COLOR_BUFFER_BIT);
        const fence = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
        const is_done = () => gl.getSyncParameter(fence, gl.SYNC_STATUS) === gl.SIGNALED;
        const at_once = is_done();
        return new Promise(resolve => {
            const look = () => is_done() ? resolve([at_once, gl.getError()]) : setTimeout(look, 1);
            look();
        });
    "#;
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    let switches = [GPU_PROCESS, "--webgl=any"];
    let mut browser = Browser::start_with_args_and_env(&switches, &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let said = script(&mut browser, &session, DRAWS, json!([])).unwrap();
    assert_eq!(said, json!([false, 0]));
    assert!(browser.end().success());
}

/// A video's picture in a texture is what a 2D canvas has of it, however the page wants it:
/// the GPU makes the one, and the page's thread the other. Not where one of its four colors
/// ends: there the GPU has some of both, as where the page shows it.
#[test]
fn a_texture_has_a_videos_picture() {
    const READS: &str = r#"return (async () => {
        const video = document.createElement('video');
        video.preload = 'auto';
        video.src = 'turned.mp4';
        await new Promise(done => video.onloadeddata = done);
        const [width, height] = [video.videoWidth, video.videoHeight];
        const canvas = Object.assign(document.createElement('canvas'), { width, height });
        const context = canvas.getContext('2d', { willReadFrequently: true });
        context.drawImage(video, 0, 0);
        const drawn = context.getImageData(0, 0, width, height).data;
        const said = [width, height];
        for (const version of ['webgl', 'webgl2']) {
            const gl = document.createElement('canvas').getContext(version);
            const flat = gl.TEXTURE_2D, bytes = new Uint8Array(drawn.length);
            gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
            for (const isFlipped of [false, true]) {
                gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, isFlipped);
                for (const make of [
                    () => gl.texImage2D(flat, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, video),
                    () => gl.texImage2D(flat, 0, gl.RGB, gl.RGB, gl.UNSIGNED_BYTE, video),
                    () => {
                        gl.texImage2D(flat, 0, gl.RGBA, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
                        gl.texSubImage2D(flat, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, video);
                    },
                ]) {
                    gl.bindTexture(flat, gl.createTexture());
                    make();
                    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, flat,
                        gl.getParameter(gl.TEXTURE_BINDING_2D), 0);
                    gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, bytes);
                    const isNear = bytes.every((byte, i) => {
                        const row = Math.floor(i / (4 * width)), column = (i >> 2) % width;
                        if (Math.abs(row - 47.5) < 5 || Math.abs(column - 31.5) < 5) return true;
                        const from = isFlipped ? i + (height - 1 - 2 * row) * 4 * width : i;
                        return Math.abs(byte - drawn[from]) <= 3;
                    });
                    said.push(isNear && gl.getError() === 0);
                }
            }
        }
        return said;
    })()"#;
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/reftests/video/resources/quadrants-turned.mp4");
    let video = std::fs::read(file).unwrap();
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        ("/turned.mp4", Route::ok("video/mp4", video)),
    ]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let said = script(&mut browser, &session, READS, json!([])).unwrap();
    let wanted: Vec<Value> = [json!(64), json!(96)]
        .into_iter()
        .chain(std::iter::repeat_n(json!(true), 12))
        .collect();
    assert_eq!(said, Value::Array(wanted));
    assert!(browser.end().success());
}

/// A picture that takes several messages each way, upside down.
#[test]
fn a_page_reads_the_pixels_that_it_gave_a_texture() {
    const READS: &str = r#"
        const gl = document.createElement('canvas').getContext('webgl');
        const side = 1500, row = 4 * side;
        const given = Uint8Array.from({ length: row * side }, (_, i) => i * 7 ^ i >> 10);
        const flat = gl.TEXTURE_2D;
        const texture = gl.createTexture();
        gl.bindTexture(flat, texture);
        gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
        gl.texImage2D(flat, 0, gl.RGBA, side, side, 0, gl.RGBA, gl.UNSIGNED_BYTE, given);
        gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, flat, texture, 0);
        const complete = gl.checkFramebufferStatus(gl.FRAMEBUFFER) === gl.FRAMEBUFFER_COMPLETE;
        const read = new Uint8Array(row * side);
        gl.readPixels(0, 0, side, side, gl.RGBA, gl.UNSIGNED_BYTE, read);
        const wrong = read.findIndex((byte, i) =>
            byte !== given[(side - 1 - Math.floor(i / row)) * row + i % row]);
        return [complete, wrong, gl.getError()];
    "#;
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let said = script(&mut browser, &session, READS, json!([])).unwrap();
    assert_eq!(said, json!([true, -1, 0]));
    assert!(browser.end().success());
}

/// Pixels go from a canvas into a texture, from there onto another canvas, and from that into
/// a third, a file and a texture again: the right way up, and as they were.
#[test]
fn an_image_goes_through_webgl() {
    const GOES: &str = r#"return (async () => {
        const canvas = (width, height) =>
            Object.assign(document.createElement('canvas'), { width, height });
        const data = new ImageData(2, 2);
        data.data.set([255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 9, 8, 7, 0]);
        const from = canvas(2, 2);
        from.getContext('2d').putImageData(data, 0, 0);
        const drawn = canvas(2, 2), gl = drawn.getContext('webgl');
        const flat = gl.TEXTURE_2D, pixels = [gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE];
        const read = () => gl.readPixels(0, 0, 2, 2, gl.RGBA, gl.UNSIGNED_BYTE, bytes);
        const bytes = new Uint8Array(16), said = [];
        const attach = texture => {
            gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, flat, texture, 0);
        };
        gl.bindTexture(flat, gl.createTexture());
        gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
        gl.texImage2D(flat, 0, ...pixels, from);
        attach(gl.getParameter(gl.TEXTURE_BINDING_2D));
        read();
        said.push([...bytes]);
        gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
        gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
        gl.texImage2D(flat, 0, ...pixels, from);
        read();
        said.push([...bytes]);

        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        gl.enable(gl.SCISSOR_TEST);
        for (const [x, y, ...color] of [[0, 1, 1, 0, 0, 1], [0, 0, 0, 0, 1, 1]]) {
            gl.scissor(x, y, 1, 1);
            gl.clearColor(...color);
            gl.clear(gl.COLOR_BUFFER_BIT);
        }
        const to = canvas(2, 2).getContext('2d');
        to.drawImage(drawn, 0, 0);
        said.push([...to.getImageData(0, 0, 2, 2).data]);
        gl.texImage2D(flat, 0, ...pixels, drawn);
        gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
        attach(gl.getParameter(gl.TEXTURE_BINDING_2D));
        read();
        said.push([...bytes], gl.getError());
        const image = new Image();
        image.src = drawn.toDataURL();
        await image.decode();
        to.clearRect(0, 0, 2, 2);
        to.drawImage(image, 0, 0);
        said.push([...to.getImageData(0, 0, 2, 2).data]);
        // As large as its canvas is, wherever it is drawn.
        const wide = canvas(3, 1).getContext('webgl');
        wide.clearColor(0, 0, 1, 1);
        wide.clear(wide.COLOR_BUFFER_BIT);
        to.clearRect(0, 0, 2, 2);
        to.drawImage(wide.canvas, 0, 0);
        said.push([...to.getImageData(0, 0, 2, 2).data]);
        return said;
    })()"#;
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let said = script(&mut browser, &session, GOES, json!([])).unwrap();
    let (red, green, blue, none) = ([255, 0, 0, 255], [0, 255, 0, 128], [0, 0, 255, 255], [0; 4]);
    let given = [red, green, blue, none].concat();
    let turned = [blue, none, red, [0, 128, 0, 128]].concat();
    let drawn = [red, none, blue, none].concat();
    let again = [blue, none, red, none].concat();
    let wide = [blue, blue, none, none].concat();
    assert_eq!(said, json!([given, turned, drawn, again, 0, drawn, wide]));
    assert!(browser.end().success());
}

/// A worker draws, reads what it drew and gives it to its page as an image, which is nothing
/// but that picture. The page's contexts and each worker's don't take each other's place.
#[test]
fn a_worker_draws_with_webgl() {
    const WORKER: &str = r#"
        const next = () => new Promise(done => onmessage = done);
        const halves = (gl, ...colors) => {
            gl.enable(gl.SCISSOR_TEST);
            colors.forEach((color, x) => {
                gl.scissor(x, 0, 1, 1);
                gl.clearColor(...color);
                gl.clear(gl.COLOR_BUFFER_BIT);
            });
        };
        (async () => {
            const canvas = new OffscreenCanvas(2, 1), gl = canvas.getContext('webgl2');
            if (!gl) return postMessage(null);
            const read = () => {
                const bytes = new Uint8Array(8);
                gl.readPixels(0, 0, 2, 1, gl.RGBA, gl.UNSIGNED_BYTE, bytes);
                return [...bytes];
            };
            halves(gl, [1, 0, 0, 1], [0, 1, 0, 1]);
            const said = [read()];
            // It stays there till it is given away, whatever happens meanwhile.
            await new Promise(done => setTimeout(done));
            const image = canvas.transferToImageBitmap();
            said.push(read(), gl.getError());
            postMessage([said, image], [image]);
            await next();
            // The top row is the first.
            gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
            gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE,
                          new ImageData(new Uint8ClampedArray([1, 2, 3, 255, 4, 5, 6, 255]), 2));
            gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
            gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D,
                                    gl.getParameter(gl.TEXTURE_BINDING_2D), 0);
            postMessage(read());
            await next();
            const others = Array.from({ length: 4 }, () => new OffscreenCanvas(1, 1).getContext('webgl'));
            // It hears of that though it calls nothing.
            await new Promise(done => canvas.addEventListener('webglcontextlost', done));
            postMessage([gl.isContextLost(), ...others.map(other => other.isContextLost())]);
        })();
    "#;
    const RUNS: &str = r#"return (async () => {
        const own = Array.from({ length: 5 }, () => document.createElement('canvas').getContext('webgl'));
        const worker = new Worker('/worker.js');
        const next = () => new Promise(done => worker.onmessage = event => done(event.data));
        const drawn = await next();
        if (!drawn) return [own.every(gl => !gl), null];
        const [said, image] = drawn;
        const to = Object.assign(document.createElement('canvas'), { width: 2, height: 1 }).getContext('2d');
        to.drawImage(image, 0, 0);
        said.push([...to.getImageData(0, 0, 2, 1).data]);
        worker.postMessage(0);
        said.push(await next());
        worker.postMessage(0);
        said.push(await next(), own.some(gl => gl.isContextLost()));
        // One that may wait for the GPU process isn't waited for.
        worker.terminate();
        return said;
    })()"#;
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        ("/worker.js", Route::ok("text/javascript", WORKER)),
    ];
    let server = server(&routes);
    let drawn = [[255, 0, 0, 255], [0, 255, 0, 255]].concat();
    let (nothing, given) = ([0; 8], [1, 2, 3, 255, 4, 5, 6, 255]);
    let lost = [true, false, false, false, false];
    for (switches, wanted) in [
        (
            &[GPU_PROCESS, "--webgl=any"][..],
            json!([drawn, nothing, 0, drawn, given, lost, false]),
        ),
        (&[GPU_PROCESS, "--webgl=off"], json!([true, null])),
    ] {
        let mut browser = Browser::start_with_args_and_env(switches, &[]);
        let session = browser.attach();
        browser.navigate(&session, &server.url("/"));
        let said = script(&mut browser, &session, RUNS, json!([])).unwrap();
        assert_eq!(said, wanted, "{switches:?}");
        assert!(browser.end().success());
    }
}

/// The color at each of `points` of what the tab shows, as its next frame has it.
fn seen<const N: usize>(
    browser: &mut Browser,
    session: &str,
    points: [(u32, u32); N],
) -> [[u8; 3]; N] {
    let shot = browser.call(Some(session), "Page.captureScreenshot", json!({}));
    let ((width, _), pixels) = png(shot.unwrap()["data"].as_str().unwrap());
    points.map(|(x, y)| pixel(&pixels, width, x, y))
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// A canvas of 50 by 30 that is shown as twice that, on blue. `fill` fills what a context's
/// viewport has with a color, and takes its time.
const CANVAS: &str = r#"<!DOCTYPE html>
    <style>
        html, body { margin: 0; background: rgb(0, 0, 255) }
        canvas { display: block; width: 100px; height: 60px }
    </style>
    <canvas id=c width=50 height=30></canvas>
    <script>
        const begin = (canvas, options) => {
            const gl = canvas.getContext('webgl', options);
            if (!gl) return null;
            const program = gl.createProgram();
            for (const [kind, source] of [
                [gl.VERTEX_SHADER, 'attribute vec2 at; void main() { gl_Position = vec4(at, 0, 1); }'],
                [gl.FRAGMENT_SHADER, `precision highp float;
                    void main() {
                        float x = gl_FragCoord.x;
                        for (int i = 0; i < 2000; i++) x = fract(sin(x) * 43758.5);
                        gl_FragColor = vec4(0, x < 2.0 ? 1 : 0, 0, 1);
                    }`],
            ]) {
                const shader = gl.createShader(kind);
                gl.shaderSource(shader, source);
                gl.compileShader(shader);
                gl.attachShader(program, shader);
            }
            gl.linkProgram(program);
            gl.useProgram(program);
            gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
            gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
            gl.enableVertexAttribArray(0);
            gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
            return gl;
        };
        const fill = gl => gl.drawArrays(gl.TRIANGLES, 0, 3);
    </script>"#;

/// What WebGL draws is where its canvas is, the right way up, over what is behind it, and
/// stays there till the page draws again.
#[test]
fn what_webgl_draws_is_on_the_page() {
    let server = server(&[("/", Route::ok("text/html", CANVAS))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let mut does = |source: &str, points: [((u32, u32), [u8; 3]); 4]| {
        script(&mut browser, &session, source, json!([])).unwrap();
        for frame in 0..2 {
            let seen = seen(&mut browser, &session, points.map(|(at, _)| at));
            assert_eq!(seen, points.map(|(_, color)| color), "{frame}: {source}");
        }
    };
    let [upper, lower, last, beside] = [(5, 27), (5, 33), (97, 57), (105, 5)];
    // Its lower half, as far as OpenGL has it.
    does(
        "window.gl = begin(c); gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
         gl.viewport(0, 0, 50, 15); fill(gl)",
        [(upper, RED), (lower, GREEN), (last, GREEN), (beside, BLUE)],
    );
    // The rest is of what was there before.
    does(
        "fill(gl)",
        [(upper, BLUE), (lower, GREEN), (last, GREEN), (beside, BLUE)],
    );
    // What is painted again meanwhile has nothing to do with it.
    does(
        "document.body.append('text')",
        [(upper, BLUE), (lower, GREEN), (last, GREEN), (beside, BLUE)],
    );
    does(
        "c.width = 25",
        [(upper, BLUE), (lower, BLUE), (last, BLUE), (beside, BLUE)],
    );
    // One that isn't there yet is shown as it was drawn once it is.
    does(
        "window.other = document.createElement('canvas');
         window.gl = begin(other, { preserveDrawingBuffer: true, alpha: false });
         gl.viewport(0, 0, 300, 75); fill(gl)",
        [(upper, BLUE), (lower, BLUE), (last, BLUE), (beside, BLUE)],
    );
    let black = [0; 3];
    does(
        "c.replaceWith(other)",
        [
            (upper, black),
            (lower, GREEN),
            (last, GREEN),
            (beside, BLUE),
        ],
    );
    does(
        "gl.viewport(0, 75, 150, 75); fill(gl)",
        [
            (upper, GREEN),
            (lower, GREEN),
            (last, GREEN),
            (beside, BLUE),
        ],
    );
    assert!(browser.end().success());
}

/// What a page draws and what else it changes in one task are on the screen together: its
/// frame waits for what is drawn, however long that takes.
#[test]
fn a_page_changes_with_what_it_draws() {
    const RUNS: &str = "
        c.width = c.height = 600;
        window.gl = begin(c);
        window.frames = 0;
        const next = () => {
            const red = frames++ % 200;
            document.body.style.background = document.documentElement.style.background =
                `rgb(${red}, 0, 0)`;
            fill(gl);
            gl.clearColor(red / 255, 0, 0, 1);
            gl.clear(gl.COLOR_BUFFER_BIT);
            requestAnimationFrame(next);
        };
        next()";
    let server = server(&[("/", Route::ok("text/html", CANVAS))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    script(&mut browser, &session, RUNS, json!([])).unwrap();
    let mut colors = std::collections::HashSet::new();
    for _ in 0..30 {
        let [canvas, body] = seen(&mut browser, &session, [(50, 30), (150, 100)]);
        assert_eq!(canvas, body);
        colors.insert(body);
    }
    assert!(colors.len() > 1, "it goes on");
    assert!(browser.end().success());
}

/// A worker has the canvas `c` of [`CANVAS`]'s page, and draws on it as `runs`, a function of
/// the canvas and its context, says.
fn worker_draws(runs: &str) -> [(&str, Route); 2] {
    let worker = format!(
        "onmessage = ({{ data: canvas }}) => {{
             const gl = canvas.getContext('webgl', {{ antialias: false }});
             const fill = (...color) => {{ gl.clearColor(...color); gl.clear(gl.COLOR_BUFFER_BIT); }};
             ({runs})(canvas, gl, fill);
         }};"
    );
    [
        ("/", Route::ok("text/html", CANVAS)),
        ("/worker.js", Route::ok("text/javascript", worker)),
    ]
}

/// Gives the canvas to a new worker, and waits till that has said something.
const GIVES: &str = "return (async () => {
    window.worker = new Worker('/worker.js');
    window.says = () => new Promise(done => worker.onmessage = event => done(event.data));
    const canvas = c.transferControlToOffscreen();
    worker.postMessage(canvas, [canvas]);
    return says();
})()";

/// Looks at `points` till they are as `wanted`: what a worker draws comes when it does.
fn sees<const N: usize>(
    browser: &mut Browser,
    session: &str,
    points: [(u32, u32); N],
    wanted: [[u8; 3]; N],
) {
    let start = Instant::now();
    loop {
        let seen = seen(browser, session, points);
        if seen == wanted {
            return;
        }
        assert!(start.elapsed() < LONG, "{seen:?}, not {wanted:?}");
    }
}

/// What a worker draws is where the canvas is, the right way up and as large as that is
/// shown, which its page can read; and it is there though the worker has ended.
#[test]
fn what_a_worker_draws_is_on_the_page() {
    // The lower half is green, then all of another size.
    let runs = "(canvas, gl, fill) => {
        fill(1, 0, 0, 1);
        gl.enable(gl.SCISSOR_TEST);
        gl.scissor(0, 0, 50, 15);
        fill(0, 1, 0, 1);
        postMessage(1);
        onmessage = () => {
            canvas.width = 20;
            gl.disable(gl.SCISSOR_TEST);
            fill(0, 1, 0, 1);
            requestAnimationFrame(() => postMessage(2));
        };
    }";
    let server = server(&worker_draws(runs));
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let run = |browser: &mut Browser, body| script(browser, &session, body, json!([])).unwrap();
    let points = [(5, 27), (5, 33), (97, 57), (105, 5)];
    assert_eq!(run(&mut browser, GIVES), json!(1));
    sees(&mut browser, &session, points, [RED, GREEN, GREEN, BLUE]);
    // What the page has of it is what is seen, with the uppermost row first.
    const READS: &str = "
        const to = Object.assign(document.createElement('canvas'), { width: 50, height: 30 });
        const context = to.getContext('2d');
        context.drawImage(c, 0, 0);
        const at = y => [...context.getImageData(0, y, 1, 1).data];
        return [c.width, c.height, at(0), at(14), at(15), at(29), c.toDataURL() === to.toDataURL()]";
    let (red, green) = ([255, 0, 0, 255], [0, 255, 0, 255]);
    let read = json!([50, 30, red, red, green, green, true]);
    assert_eq!(run(&mut browser, READS), read);
    let said = "const said = says(); worker.postMessage(0); return said";
    assert_eq!(run(&mut browser, said), json!(2));
    sees(&mut browser, &session, points, [GREEN, GREEN, GREEN, BLUE]);
    run(
        &mut browser,
        "worker.terminate(); document.body.append('text')",
    );
    // Whatever a page's frame has of it goes with neither.
    for _ in 0..3 {
        let seen = seen(&mut browser, &session, points);
        assert_eq!(seen, [GREEN, GREEN, GREEN, BLUE]);
    }
    let read = json!([20, 30, green, green, green, green, false]);
    assert_eq!(run(&mut browser, READS), read);
    assert!(browser.end().success());
}

/// What a worker draws goes on while its page's thread is busy.
#[test]
fn a_worker_draws_on_while_its_page_is_busy() {
    let runs = "(canvas, gl, fill) => {
        let frames = 0;
        const next = () => {
            fill(frames++ % 200 / 255, 0, 0, 1);
            if (frames == 3) postMessage(1);
            requestAnimationFrame(next);
        };
        next();
    }";
    let gate = Gate::new();
    let mut routes = worker_draws(runs).to_vec();
    routes.push(("/busy", Route::ok("text/plain", "").held(&gate)));
    let server = server(&routes);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    assert_eq!(
        script(&mut browser, &session, GIVES, json!([])).unwrap(),
        json!(1)
    );
    // The page's frame has the canvas by then.
    seen(&mut browser, &session, [(50, 30)]);
    let busy = "setTimeout(() => {
        const request = new XMLHttpRequest();
        request.open('GET', '/busy', false);
        request.send();
    })";
    script(&mut browser, &session, busy, json!([])).unwrap();
    let start = Instant::now();
    let is_busy = || server.requests().iter().any(|one| one.target == "/busy");
    while !is_busy() {
        assert!(start.elapsed() < LONG, "it isn't");
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut colors = std::collections::HashSet::new();
    while colors.len() < 5 {
        assert!(start.elapsed() < LONG, "{colors:?}");
        // The page is as wide as the window, and has its color there.
        let ((width, height), pixels) = browser.capture_now();
        let [width, height] = [width, height].map(|side| u32::try_from(side).unwrap());
        let mut rows = 0..height;
        let is_page = |y: &u32| pixel(&pixels, width, width - 1, *y) == BLUE;
        let top = rows.find(is_page).expect("the page");
        let [red, 0, 0] = pixel(&pixels, width, 50, top + 30) else {
            panic!("not what the worker draws");
        };
        colors.insert(red);
    }
    gate.open();
    assert!(browser.end().success());
}

/// There is nothing on a canvas once the context of who draws on it is lost, till it is
/// back: also of one that draws on the page's own thread.
#[test]
fn what_is_drawn_offscreen_goes_with_the_gpu_process() {
    let runs = "(canvas, gl, fill) => {
        canvas.addEventListener('webglcontextlost', event => {
            event.preventDefault();
            postMessage('lost');
        });
        const told = new Promise(done => onmessage = done);
        canvas.addEventListener('webglcontextrestored', async () => {
            await told;
            fill(1, 0, 0, 1);
            requestAnimationFrame(() => postMessage('drawn'));
        });
        fill(1, 0, 0, 1);
        requestAnimationFrame(() => postMessage('drawn'));
    }";
    let server = server(&worker_draws(runs));
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let run = |browser: &mut Browser, body| script(browser, &session, body, json!([])).unwrap();
    assert_eq!(run(&mut browser, GIVES), json!("drawn"));
    let own = "const own = document.createElement('canvas');
        document.body.append(own);
        const canvas = own.transferControlToOffscreen();
        window.gl = canvas.getContext('webgl');
        gl.clearColor(0, 1, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT)";
    run(&mut browser, own);
    let points = [(50, 30), (50, 90)];
    sees(&mut browser, &session, points, [RED, GREEN]);
    run(
        &mut browser,
        "gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT)",
    );
    sees(&mut browser, &session, points, [RED, [0; 3]]);
    run(
        &mut browser,
        "window.log = []; worker.onmessage = event => log.push(event.data)",
    );
    let crash = json!({ "url": "about:gpucrash" });
    browser
        .call(None, "Machopo.navigateFromAddressBar", crash)
        .unwrap();
    sees(&mut browser, &session, points, [BLUE, BLUE]);
    run(&mut browser, "worker.postMessage(0)");
    sees(&mut browser, &session, points, [RED, BLUE]);
    let log = run(&mut browser, "return log");
    assert_eq!(log, json!(["lost", "drawn"]));
    assert!(browser.end().success());
}

/// A context goes with the GPU process that had it, and a page may have another in the
/// next one. The page is drawn all the while.
#[test]
fn a_context_is_lost_with_its_gpu_process() {
    let server = server(&[("/", Route::ok("text/html", CANVAS))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let run = |browser: &mut Browser, body| script(browser, &session, body, json!([])).unwrap();
    let make = "window.gl = document.createElement('canvas').getContext('webgl');
                return gl && [gl.isContextLost(), gl.getError()]";
    run(&mut browser, "fill(begin(c))");
    assert_eq!(seen(&mut browser, &session, [(50, 30)]), [GREEN]);
    assert_eq!(run(&mut browser, make), json!([false, 0]));
    let before = gpu_pid(&mut browser);
    let crash = json!({ "url": "about:gpucrash" });
    browser
        .call(None, "Machopo.navigateFromAddressBar", crash)
        .unwrap();
    let start = Instant::now();
    let wait = |for_what| {
        assert!(start.elapsed() < LONG, "{for_what}");
        std::thread::sleep(Duration::from_millis(20));
    };
    while gpu_pid(&mut browser) == before {
        wait("it isn't started again");
    }
    let lost = "return gl.isContextLost() && [gl.getError(), gl.getError()]";
    while run(&mut browser, lost) != json!([37442, 0]) {
        wait("the context isn't lost");
    }
    // The page has none till its renderer has its way to the next.
    while run(&mut browser, make) != json!([false, 0]) {
        wait("there is no other");
    }
    // The canvas of the one that is lost shows nothing; another in its place does.
    let point = [(50, 30)];
    assert_eq!(seen(&mut browser, &session, point), [BLUE]);
    run(
        &mut browser,
        "c.replaceWith(window.other = document.createElement('canvas')); fill(begin(other))",
    );
    assert_eq!(seen(&mut browser, &session, point), [GREEN]);
    assert!(browser.end().success());
}

/// A page that says so has its context back once there can be one, and draws again: after
/// the GPU process went, and after others took its place. It may make as many as it likes.
#[test]
fn a_page_draws_again_once_its_context_is_back() {
    const LISTENS: &str = "
        fill(begin(c));
        window.log = [];
        for (const what of ['lost', 'restored'])
            c.addEventListener('webglcontext' + what, event => {
                log.push(what);
                event.preventDefault();
                if (what == 'restored') fill(begin(c));
            });";
    let server = server(&[("/", Route::ok("text/html", CANVAS))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let run = |browser: &mut Browser, body| script(browser, &session, body, json!([])).unwrap();
    let point = [(50, 30)];
    let start = Instant::now();
    let log_is = |browser: &mut Browser, log: Value| {
        while run(browser, "return log") != log {
            assert!(start.elapsed() < LONG, "{log}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    run(&mut browser, LISTENS);
    assert_eq!(seen(&mut browser, &session, point), [GREEN]);
    let crash = json!({ "url": "about:gpucrash" });
    browser
        .call(None, "Machopo.navigateFromAddressBar", crash)
        .unwrap();
    log_is(&mut browser, json!(["lost", "restored"]));
    assert_eq!(seen(&mut browser, &session, point), [GREEN]);

    let made = run(
        &mut browser,
        "window.others = Array.from({ length: 60 }, () => document.createElement('canvas'));
         const all = others.map(canvas => canvas.getContext('webgl'));
         return [all.every(gl => gl), all.filter(gl => !gl.isContextLost()).length]",
    );
    assert_eq!(made, json!([true, 16]));
    log_is(&mut browser, json!(["lost", "restored", "lost"]));
    assert_eq!(seen(&mut browser, &session, point), [BLUE]);
    run(
        &mut browser,
        "others.at(-1).getContext('webgl').getExtension('WEBGL_lose_context').loseContext()",
    );
    log_is(
        &mut browser,
        json!(["lost", "restored", "lost", "restored"]),
    );
    assert_eq!(seen(&mut browser, &session, point), [GREEN]);
    assert!(browser.end().success());
}

/// A page that has the GPU at work for very long has the GPU process's watchdog end it, which
/// says that it is WebGL's thread that is stuck. Another draws the page, and the page draws
/// again. On the CPU, whatever GPU there is, as the driver of one may take the rest of the
/// screen down with it; and on one core of it, for the tests that run meanwhile. Linux may
/// have no more than 64 MiB for a picture there, which 4096 pixels a side are too much for.
#[cfg(target_os = "linux")]
#[test]
fn a_page_that_keeps_the_gpu_busy_is_ended_by_the_watchdog() {
    const BUSY: &str = "
        const gl = begin(document.createElement('canvas'));
        gl.canvas.width = gl.canvas.height = 2048;
        gl.viewport(0, 0, 2048, 2048);
        const pixel = () =>
            gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4));
        pixel();
        if (gl.isContextLost()) return false;
        window.lost = new Promise(done => gl.canvas.addEventListener('webglcontextlost', done));
        setTimeout(() => {
            for (let i = 0; i < 100; i++) fill(gl);
            pixel();
            window.isLost = gl.isContextLost();
        });
        return true;";
    let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join("shell-webgl-busy.log");
    let server = server(&[("/", Route::ok("text/html", CANVAS))]);
    let mut browser = Browser::start_in(
        &[
            GPU_PROCESS,
            "--webgl=any",
            "--gpu-watchdog-timeout-seconds=2",
        ],
        &[
            ("NO_COLOR", OsStr::new("1")),
            ("MACHOPO_GPU_ADAPTER", OsStr::new("cpu")),
            ("LP_NUM_THREADS", OsStr::new("1")),
        ],
        std::fs::File::create(&log).unwrap().into(),
    );
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let run = |browser: &mut Browser, body| script(browser, &session, body, json!([])).unwrap();
    let before = gpu_pid(&mut browser);
    let is_busy = run(&mut browser, BUSY) == json!(true);
    let start = Instant::now();
    while is_busy && start.elapsed() < LONG && gpu_pid(&mut browser) == before {
        std::thread::sleep(Duration::from_millis(20));
    }
    if gpu_pid(&mut browser) == before {
        let log = std::fs::read_to_string(&log).unwrap();
        panic!("it isn't ended, busy: {is_busy}\n{log}");
    }
    assert_eq!(
        run(&mut browser, "return lost.then(() => window.isLost)"),
        json!(true)
    );
    while run(
        &mut browser,
        "window.its = begin(c); return its && !its.isContextLost()",
    ) != json!(true)
    {
        assert!(start.elapsed() < LONG, "there is no other");
        std::thread::sleep(Duration::from_millis(20));
    }
    run(&mut browser, "fill(its)");
    let point = [(50, 30)];
    assert_eq!(seen(&mut browser, &session, point), [GREEN]);
    assert!(browser.end().success());
    let log = std::fs::read_to_string(&log).unwrap();
    let hung: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("the GPU process hung"))
        .collect();
    assert!(hung.len() == 1 && hung[0].contains("WebGL"), "{log}");
}

/// A shared worker draws, though its process has no page.
#[test]
fn a_shared_worker_draws() {
    const WORKER: &str = "onconnect = ({ ports: [port] }) => {
            const gl = new OffscreenCanvas(2, 2).getContext('webgl');
            gl?.clearColor(0, 1, 0, 1);
            gl?.clear(gl.COLOR_BUFFER_BIT);
            const pixel = new Uint8Array(4);
            gl?.readPixels(1, 1, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
            port.postMessage([...pixel]);
        };";
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        ("/worker.js", Route::ok("text/javascript", WORKER)),
    ]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let asks = "return new Promise(done => {
        window.worker = new SharedWorker('/worker.js');
        worker.port.onmessage = event => done(event.data);
    })";
    let pixel = script(&mut browser, &session, asks, json!([]));
    assert_eq!(pixel, Ok(json!([0, 255, 0, 255])));
    assert!(browser.end().success());
}

/// A page under which the GPU process went twice has no WebGL any more, nor have its workers,
/// however it takes itself there again; another site has. The user has it back by going there.
/// However often it goes so, another is started.
#[test]
fn a_site_that_breaks_the_gpu_has_no_webgl_till_the_user_comes_back() {
    const ASK: &str = "let its;
        function ask(canvas) {
            let why = 'there';
            canvas.addEventListener('webglcontextcreationerror', event => {
                why = event.statusMessage;
            });
            its = canvas.getContext('webgl');
            return its ? 'there' : why;
        }";
    const WORKER: &str = "importScripts('/ask.js');
        const answer = port => port.onmessage =
            () => port.postMessage(ask(new OffscreenCanvas(1, 1)));
        onconnect = event => answer(event.ports[0]);
        answer(self);";
    const PAGE: &str = "<!DOCTYPE html><title>a</title><script src=/ask.js></script>";
    const HERE: &str = "return ask(document.createElement('canvas'))";
    const IN_WORKER: &str = "return new Promise(done => {
        const worker = window.worker ??= new Worker('/worker.js');
        worker.onmessage = event => done(event.data);
        worker.postMessage(0);
    })";
    const IN_SHARED: &str = "return new Promise(done => {
        const { port } = window.shared ??= new SharedWorker('/worker.js');
        port.onmessage = event => done(event.data);
        port.postMessage(0);
    })";
    const BLOCKED: &str = "Web page caused context loss and was blocked";
    let server = server(&[
        ("/", Route::ok("text/html", PAGE)),
        ("/ask.js", Route::ok("text/javascript", ASK)),
        ("/worker.js", Route::ok("text/javascript", WORKER)),
    ]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    let its = server.url("/");
    browser.navigate(&session, &its);
    let start = Instant::now();
    let wait = |for_what: &str| {
        assert!(start.elapsed() < 2 * LONG, "{for_what}");
        std::thread::sleep(Duration::from_millis(20));
    };
    // Whoever asks before its renderer has its way to the next GPU process has none either.
    let says = |browser: &mut Browser, asks: &str| loop {
        match script(browser, &session, asks, json!([])).unwrap() {
            Value::String(why) if why.starts_with("WebGL is disabled") => wait(asks),
            Value::String(says) => return says,
            other => panic!("{other}"),
        }
    };
    let crash = |browser: &mut Browser| {
        let before = gpu_pid(browser);
        let crash = json!({ "url": "about:gpucrash" });
        browser
            .call(None, "Machopo.navigateFromAddressBar", crash)
            .unwrap();
        while gpu_pid(browser) == before {
            wait("it isn't started again");
        }
    };
    let goes = |browser: &mut Browser, how: &str| {
        let goes = format!("window.isOld = true; {how}");
        script(browser, &session, &goes, json!([])).unwrap();
        let is_there = "return !window.isOld && document.readyState == 'complete'";
        while script(browser, &session, is_there, json!([])) != Ok(json!(true)) {
            wait("the page isn't there again");
        }
    };
    assert_eq!(says(&mut browser, HERE), "there");
    crash(&mut browser);
    assert_eq!(says(&mut browser, IN_WORKER), "there");
    crash(&mut browser);
    for asks in [HERE, IN_WORKER, IN_SHARED] {
        assert_eq!(says(&mut browser, asks), BLOCKED);
    }
    goes(&mut browser, "location.reload()");
    assert_eq!(says(&mut browser, HERE), BLOCKED);
    browser.navigate(&session, &other_site(&server, "/"));
    assert_eq!(says(&mut browser, HERE), "there");
    goes(&mut browser, &format!("location.href = '{its}'"));
    assert_eq!(says(&mut browser, HERE), BLOCKED);
    browser.navigate(&session, &its);
    for asks in [HERE, IN_WORKER, IN_SHARED] {
        assert_eq!(says(&mut browser, asks), "there");
    }
    crash(&mut browser);
    assert!(browser.end().success());
}

/// On Linux both drivers are open when the process enters its sandbox, on macOS none is.
/// In there WebGL's compiles a shader, makes a context and is given memory of Viz's, and
/// Viz draws what is in it. (On Windows a process's first thread has to begin it, which is
/// libtest's here: `tests/webgl_sandbox_windows.rs`.)
#[cfg(not(windows))]
#[test]
fn webgl_is_drawn_and_shown_in_the_sandbox() {
    const INSIDE: &str = "MACHOPO_TEST_IN_THE_GPU_SANDBOX";
    if std::env::var_os(INSIDE).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("webgl::webgl_is_drawn_and_shown_in_the_sandbox")
            .env(INSIDE, "1")
            .status()
            .unwrap();
        assert!(status.success(), "{status}");
        return;
    }
    #[cfg(target_os = "macos")]
    assert!(matches!(
        shell::gpu_sandbox::enter([]),
        Ok(viz::GpuSandbox::BeforeViz)
    ));
    let images = viz::GpuSharedImages::new();
    let mut renderer = viz::WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
    let webgl = viz::WebGl::new(
        Arc::clone(&images),
        Arc::default(),
        viz::WatchedThread::default(),
        |_| {},
    );
    webgl.open(WebGlDrivers::Any);
    #[cfg(target_os = "linux")]
    shell::gpu_sandbox::linux::enter_or_end();
    assert!(std::fs::File::open("/etc/passwd").is_err(), "it is outside");

    draws_and_shows(&webgl, images, &mut renderer);
}

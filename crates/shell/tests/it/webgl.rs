//! What draws WebGL, in a whole machopo: its GPU process is in its sandbox.

use std::path::Path;
use std::process::{Command, Stdio};
#[cfg(not(windows))]
use std::sync::Arc;
use std::time::{Duration, Instant};

use net::test_server::Route;
#[cfg(not(windows))]
use protocol::gpu_channel::WebGlDrivers;
use serde_json::{Value, json};

use crate::automation_pipe::{Browser, GPU_PROCESS, gpu_pid, script, server};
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

/// ANGLE is opened if a switch says so, and machopo goes on in either case.
#[test]
fn webgls_driver_is_opened_if_a_switch_says_so() {
    for (switches, opens) in [(&["--webgl=any"][..], true), (&[], false)] {
        let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shell-webgl-{opens}.log"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
        command
            .args(["--remote-debugging-pipe", "--headless", GPU_PROCESS])
            .arg(shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH)
            .args(switches)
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
/// back. Without the switch there is none for a page.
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
        (&[GPU_PROCESS], Value::Null),
    ] {
        let mut browser = Browser::start_with_args_and_env(switches, &[]);
        let session = browser.attach();
        browser.navigate(&session, &server.url("/"));
        let said = script(&mut browser, &session, DRAWS, json!([])).unwrap();
        assert_eq!(said, drawn, "{switches:?}");
        assert!(browser.end().success());
    }
}

/// A context goes with the GPU process that had it, and a page may have another in the
/// next one.
#[test]
fn a_context_is_lost_with_its_gpu_process() {
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    let mut browser = Browser::start_with_args_and_env(&[GPU_PROCESS, "--webgl=any"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let run = |browser: &mut Browser, body| script(browser, &session, body, json!([])).unwrap();
    let make = "window.gl = document.createElement('canvas').getContext('webgl');
                return gl && [gl.isContextLost(), gl.getError()]";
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
    let webgl = viz::WebGl::new(Arc::clone(&images), viz::WatchedThread::default(), |_| {});
    webgl.open(WebGlDrivers::Any);
    #[cfg(target_os = "linux")]
    shell::gpu_sandbox::linux::enter_or_end();
    assert!(std::fs::File::open("/etc/passwd").is_err(), "it is outside");

    draws_and_shows(&webgl, images, &mut renderer);
}

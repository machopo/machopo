//! WebGL in the GPU process's sandbox on Windows. A process is started in one, whose first
//! thread hands its token to another before all else (`shell::gpu_sandbox`): libtest's
//! first thread can't, so that this has its own `main`.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

#[cfg(windows)]
#[path = "it/webgl_drawing.rs"]
mod webgl_drawing;

#[cfg(not(windows))]
fn main() {}

/// Heeds what libtest would of the arguments: the names to run, or all, and those to skip.
#[cfg(windows)]
fn main() {
    const NAME: &str = "webgl_is_drawn_and_shown_in_the_sandbox";
    if std::env::var_os(windows::INSIDE).is_some() {
        return windows::inside();
    }
    let (mut named, mut skipped) = (Vec::new(), Vec::new());
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--skip" => skipped.extend(arguments.next()),
            "--test-threads" => drop(arguments.next()),
            switch if switch.starts_with('-') => {}
            _ => named.push(argument),
        }
    }
    let is_one = |names: &[String]| names.iter().any(|name| NAME.contains(name));
    if is_one(&skipped) || !(named.is_empty() || is_one(&named)) {
        println!("test {NAME} ... skipped");
        return;
    }
    for adapter in [None, Some("cpu")] {
        windows::starts(adapter);
        println!("test {NAME} ({}) ... ok", adapter.unwrap_or("gpu"));
    }
}

#[cfg(windows)]
mod windows {
    use std::sync::Arc;

    use protocol::gpu_channel::WebGlDrivers;
    use protocol::video_decoder::DecodedBy;
    use shell::gpu_sandbox::windows::{before_device, policy};

    use crate::webgl_drawing::{SIZE, draws_and_shows};

    pub const INSIDE: &str = "MACHOPO_TEST_IN_THE_GPU_SANDBOX";

    /// Does [`inside`] in a process that is started as a browser starts a GPU process, which
    /// draws by `adapter`, or by what machopo draws by.
    pub fn starts(adapter: Option<&str>) {
        let executable = std::env::current_exe().unwrap();
        let mut command = sunaba::windows::Command::new(executable);
        command.env(INSIDE, "1");
        if let Some(adapter) = adapter {
            command.env("MACHOPO_GPU_ADAPTER", adapter);
        }
        let sandbox = policy(std::process::id(), 0, false);
        let mut inside = command.spawn(Some(&sandbox)).unwrap();
        let status = inside.wait().unwrap();
        assert!(status.success(), "{adapter:?}: {status}");
    }

    /// Both drivers are open when the process lowers itself. After, WebGL's compiles a
    /// shader, makes a context and textures, and Viz draws what is in them.
    pub fn inside() {
        let before_device = before_device(false).unwrap();
        // As `CrGpuMain`, which isn't the first thread either.
        let gpu_main = std::thread::spawn(move || {
            let once_made = before_device();
            // Anyone's to read, but for those who may read nothing.
            let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
            let library = system.join("System32").join("d3d11.dll");
            assert!(std::fs::File::open(&library).is_ok(), "it is inside");
            let images = viz::GpuSharedImages::new();
            let mut renderer = viz::WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
            let webgl = viz::WebGl::new(
                Arc::clone(&images),
                Arc::default(),
                viz::WatchedThread::default(),
                |_| {},
            );
            // By the device that videos are decoded on, but where that is the CPU's.
            let decoders = Box::new(viz::D3dVideoDecoders::default());
            let hardware = DecodedBy::Hardware;
            let decoders = viz::VideoDecoders::new(images.clone(), hardware, decoders, |_| {});
            decoders.open_driver();
            if std::env::var_os("MACHOPO_GPU_ADAPTER").is_some() {
                assert!(decoders.d3d11_device().is_none(), "the CPU's has them");
            }
            webgl.open_beside(Some(&decoders), WebGlDrivers::Any);
            once_made(&viz::MadeDevice { no_gpu: false }).unwrap();
            assert!(std::fs::File::open(&library).is_err(), "it is outside");
            draws_and_shows(&webgl, images, &mut renderer);
        });
        gpu_main.join().unwrap();
    }
}

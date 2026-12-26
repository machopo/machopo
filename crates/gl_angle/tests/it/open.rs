//! Opening ANGLE.

use gl_angle::{Display, Error, Gpu, WebGl, gl};

use crate::angle::with_angle;

#[test]
fn it_is_opened_once() {
    with_angle(|display| {
        assert_eq!(Display::open(Gpu::Any).err(), Some(Error::AlreadyOpen));
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let renderer = gl.renderer();
        println!("on {renderer}");
        assert!(renderer.starts_with("ANGLE ("), "{renderer}");
        assert_eq!(gl.get_graphics_reset_status(), gl::GL_NO_ERROR);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

/// In a process of its own, whose Vulkan finds no driver.
#[cfg(target_os = "linux")]
#[test]
fn without_a_driver_there_is_none() {
    const INSIDE: &str = "GL_ANGLE_TEST_WITHOUT_A_DRIVER";
    if std::env::var_os(INSIDE).is_some() {
        for _ in 0..2 {
            let error = Display::open(Gpu::Any).err();
            assert!(matches!(error, Some(Error::Egl(_))), "{error:?}");
        }
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "open::without_a_driver_there_is_none"])
        .env(INSIDE, "1")
        .env("VK_DRIVER_FILES", "/nonexistent.json")
        .env("VK_ICD_FILENAMES", "/nonexistent.json")
        .status()
        .unwrap();
    assert!(status.success());
}

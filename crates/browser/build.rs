//! On Windows, the integration tests' executable is also the renderer
//! processes some tests start, as a renderer process in its sandbox is
//! started, and the GPU processes others start: so it links Viz's GPU
//! code too (wgpu's, which calls into `user32.dll`, `gdi32.dll` and
//! `opengl32.dll`). As machopo's executable does, it loads the DLLs a
//! renderer process doesn't call when one of them is first called, not
//! as the process starts (the linker's `/DELAYLOAD`): a process with
//! `user32.dll` or `gdi32.dll` loaded at its start doesn't start with
//! the calls into win32k they make as they load turned off.

/// What the executable may link that a renderer process doesn't call:
/// the list machopo's executable delay-loads. One it doesn't link is
/// ignored.
const DELAY_LOADED: &[&str] = &[
    "user32", "gdi32", "imm32", "ole32", "dwmapi", "uxtheme", "shell32", "oleaut32", "setupapi",
    "dxgi", "opengl32", "winmm", "dbghelp", "crypt32", "ws2_32", "userenv", "dwrite", "shlwapi",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = |name: &str| std::env::var(format!("CARGO_CFG_TARGET_{name}")).unwrap_or_default();
    if target("OS") == "windows" && target("ENV") == "msvc" {
        for dll in DELAY_LOADED {
            println!("cargo:rustc-link-arg-tests=/DELAYLOAD:{dll}.dll");
        }
        // The stub that loads one when it is first called.
        println!("cargo:rustc-link-arg-tests=delayimp.lib");
    }
}

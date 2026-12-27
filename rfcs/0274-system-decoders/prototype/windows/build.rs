//! As machopo's executable: what brings in user32 is loaded as it is first called, or the process doesn't start without win32k.
fn main() {
    for dll in ["user32", "gdi32", "ole32", "oleaut32", "shell32", "combase", "mfplat", "propsys"] {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}.dll");
    }
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
}

//! Links ANGLE: the static library and the bindings our fork's CI built
//! (github.com/machopo/mangle), as `mangle.txt` names them.

fn main() {
    prebuilt::link("mangle", include_str!("mangle.txt"), &["mangle"]);
}

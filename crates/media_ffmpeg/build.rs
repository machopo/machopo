//! Links FFmpeg's decoders: the static libraries and the bindings our fork's
//! CI built (github.com/machopo/grempreg), as `grempreg.txt` names them.

fn main() {
    // Each before the ones it calls.
    let libraries = ["avcodec", "swresample", "avutil"];
    prebuilt::link("grempreg", include_str!("grempreg.txt"), &libraries);
}

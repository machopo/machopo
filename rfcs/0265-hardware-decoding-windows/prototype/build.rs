//! Links the FFmpeg that `GREMPREG` names, for the feature `ffmpeg`.
fn main() {
    println!("cargo::rerun-if-env-changed=GREMPREG");
    if std::env::var_os("CARGO_FEATURE_FFMPEG").is_none() { return }
    let at = std::path::PathBuf::from(std::env::var_os("GREMPREG").expect("GREMPREG"));
    println!("cargo::rustc-link-search=native={}", at.join("lib").display());
    for library in ["avcodec", "swresample", "avutil"] { println!("cargo::rustc-link-lib=static={library}"); }
    for library in std::fs::read_to_string(at.join("link.txt")).unwrap().split_whitespace() { println!("cargo::rustc-link-lib={library}"); }
    println!("cargo::rustc-env=GREMPREG_BINDINGS={}", at.join("bindings.rs").display());
}

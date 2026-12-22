//! Links FFmpeg's decoders: the static libraries and the bindings our fork's
//! CI built (github.com/machopo/grempreg), downloaded once and checked
//! against the hashes in `grempreg.txt` every time they are unpacked. With
//! `GREMPREG_DIR` naming a folder that holds one unpacked, that one instead,
//! unchecked: for changing the fork, and for a platform with no build of it.

use std::path::{Path, PathBuf};

#[path = "build/prebuilt.rs"]
mod prebuilt;

const RELEASES: &str = "https://github.com/machopo/grempreg/releases/download";

fn main() {
    if let Err(why) = link() {
        eprintln!("media_ffmpeg: {why}");
        std::process::exit(1);
    }
}

fn link() -> Result<(), String> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/prebuilt.rs");
    println!("cargo:rerun-if-changed=grempreg.txt");
    println!("cargo:rerun-if-env-changed=GREMPREG_DIR");
    let folder = match std::env::var_os("GREMPREG_DIR") {
        Some(folder) => {
            let folder = PathBuf::from(folder);
            println!("cargo:rerun-if-changed={}", folder.display());
            folder
        }
        None => download()?,
    };
    let bindings = folder.join("bindings.rs");
    if !bindings.is_file() {
        return Err(format!("{} isn't there", bindings.display()));
    }
    println!("cargo:rustc-env=GREMPREG_BINDINGS={}", bindings.display());
    println!(
        "cargo:rustc-link-search=native={}",
        folder.join("lib").display()
    );
    // Each before the ones it calls.
    for library in ["avcodec", "swresample", "avutil"] {
        println!("cargo:rustc-link-lib=static={library}");
    }
    for library in prebuilt::system_libraries(&folder)? {
        println!("cargo:rustc-link-lib={library}");
    }
    Ok(())
}

/// The release's build for this target, unpacked in `OUT_DIR`.
fn download() -> Result<PathBuf, String> {
    let variable = |name: &str| std::env::var(name).map_err(|error| format!("{name}: {error}"));
    let release = prebuilt::Release::parse(include_str!("grempreg.txt"))?;
    let target = variable("TARGET")?;
    // `cargo fuzz` builds with `--cfg fuzzing`.
    let fuzzing = std::env::var_os("CARGO_CFG_FUZZING").is_some();
    let build = release.build(&target, fuzzing);
    if fuzzing && build == target {
        println!(
            "cargo:warning=there is no FFmpeg for {target} with the fuzzers' checks: they see \
             only what crashes, and not where they get to"
        );
    }
    let archive = release.archive(&build, RELEASES, &cargo_home()?.join(".grempreg"))?;
    let folder = Path::new(&variable("OUT_DIR")?).join("grempreg");
    prebuilt::unpack(&archive, &folder)?;
    Ok(folder)
}

/// Where cargo keeps what it downloads (the V8 library is there too).
fn cargo_home() -> Result<PathBuf, String> {
    if let Some(home) = std::env::var_os("CARGO_HOME") {
        return Ok(home.into());
    }
    std::env::home_dir()
        .map(|home| home.join(".cargo"))
        .ok_or_else(|| "no home directory to keep the download in: set CARGO_HOME".into())
}

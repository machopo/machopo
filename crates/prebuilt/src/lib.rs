//! Links the static library that the CI of one of our forks built: for the
//! build script of the crate that wraps it. Nothing of machopo's that runs
//! has this in it.
//!
//! Next to that crate's `build.rs`, `<fork>.txt` names a release of
//! `github.com/machopo/<fork>` and the hash of each of its files. This
//! target's is downloaded once, and checked against its hash every time it
//! is unpacked. With `<FORK>_DIR` naming a folder that holds one unpacked,
//! that one is linked instead, unchecked: for changing the fork, and for a
//! platform with no build of it.

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

mod release;

use std::path::{Path, PathBuf};

pub use release::{Release, system_libraries, unpack};

/// Links `fork`'s `libraries`, each before the ones it calls, and what they
/// need of the system's. Their bindings are then at the path in the
/// `<FORK>_BINDINGS` that the crate is compiled with. A build that can't be
/// had ends the build script, with why.
///
/// `list` is what `<fork>.txt` says.
pub fn link(fork: &str, list: &str, libraries: &[&str]) {
    if let Err(why) = try_link(fork, list, libraries) {
        eprintln!("{fork}: {why}");
        std::process::exit(1);
    }
}

fn try_link(fork: &str, list: &str, libraries: &[&str]) -> Result<(), String> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={fork}.txt");
    let own = format!("{}_DIR", fork.to_uppercase());
    println!("cargo:rerun-if-env-changed={own}");
    let folder = match std::env::var_os(own) {
        Some(folder) => {
            let folder = PathBuf::from(folder);
            println!("cargo:rerun-if-changed={}", folder.display());
            folder
        }
        None => download(&Release::parse(fork, list)?)?,
    };
    let bindings = folder.join("bindings.rs");
    if !bindings.is_file() {
        return Err(format!("{} isn't there", bindings.display()));
    }
    println!(
        "cargo:rustc-env={}_BINDINGS={}",
        fork.to_uppercase(),
        bindings.display()
    );
    println!(
        "cargo:rustc-link-search=native={}",
        folder.join("lib").display()
    );
    for library in libraries {
        println!("cargo:rustc-link-lib=static={library}");
    }
    for library in system_libraries(&folder)? {
        println!("cargo:rustc-link-lib={library}");
    }
    Ok(())
}

/// The release's build for this target, unpacked in `OUT_DIR`.
fn download(release: &Release) -> Result<PathBuf, String> {
    let variable = |name: &str| std::env::var(name).map_err(|error| format!("{name}: {error}"));
    let target = variable("TARGET")?;
    // `cargo fuzz` builds with `--cfg fuzzing`.
    let fuzzing = std::env::var_os("CARGO_CFG_FUZZING").is_some();
    let build = release.build(&target, fuzzing);
    if fuzzing && build == target {
        println!(
            "cargo:warning=there is no {} for {target} with the fuzzers' checks: they see only \
             what crashes, and not where they get to",
            release.fork()
        );
    }
    let cache = cargo_home()?.join(format!(".{}", release.fork()));
    let archive = release.archive(&build, &release.url(), &cache)?;
    let folder = Path::new(&variable("OUT_DIR")?).join(release.fork());
    unpack(&archive, &folder)?;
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

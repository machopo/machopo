//! Compiles `locales/` into the crate: every sentence of every language is
//! read and checked here, so that what is wrong with one fails the build, and
//! a program has the sentences in it already read.

mod compile;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    println!("cargo::rerun-if-changed=build");
    println!("cargo::rerun-if-changed=locales");
    if let Err(error) = run() {
        // Not a panic: that would put a backtrace's hint after what is wrong.
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let output = compile::compile(&read(Path::new("locales"))?)?;
    for warning in output.warnings {
        println!("cargo::warning={warning}");
    }
    let folder = PathBuf::from(env::var_os("OUT_DIR").ok_or("no OUT_DIR")?);
    for (locale, bytes) in output.catalogs {
        fs::write(folder.join(format!("{locale}.mf2")), bytes)?;
    }
    fs::write(folder.join("strings.rs"), output.code)?;
    Ok(())
}

/// The files of each language's folder.
fn read(folder: &Path) -> Result<compile::Locales, Box<dyn Error>> {
    let mut locales = compile::Locales::new();
    for locale in fs::read_dir(folder)? {
        let locale = locale?.path();
        let mut files = compile::Files::new();
        for file in fs::read_dir(&locale)? {
            let path = file?.path();
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            files.insert(name(&path)?, text);
        }
        locales.insert(name(&locale)?, files);
    }
    Ok(locales)
}

fn name(path: &Path) -> Result<String, String> {
    let name = path.file_name().and_then(|name| name.to_str());
    let name = name.ok_or_else(|| format!("{}: not a name", path.display()))?;
    Ok(name.to_owned())
}

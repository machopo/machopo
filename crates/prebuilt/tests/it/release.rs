//! How a build script gets the libraries: from a folder here in place of
//! GitHub, whose files `curl` reads the same way.

use std::path::Path;

use base::ScopedTempDir;
use prebuilt::Release;
use sha2::{Digest, Sha256};

const FORK: &str = "ourlib";
const TARGET: &str = "sparc-sun-solaris";
const NAME: &str = "ourlib-sparc-sun-solaris.tar.gz";

fn archive(text: &str) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(text.len() as u64);
    header.set_mode(0o644);
    tar.append_data(&mut header, "link.txt", text.as_bytes())
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

struct Site {
    _temp: ScopedTempDir,
    file: std::path::PathBuf,
    cache: std::path::PathBuf,
    url: String,
}

/// A place to download `archive` from.
fn site(archive: &[u8]) -> Site {
    let temp = ScopedTempDir::new("prebuilt-site").unwrap();
    let file = temp.path().join("site/a-tag").join(NAME);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, archive).unwrap();
    let path = temp
        .path()
        .join("site")
        .to_str()
        .unwrap()
        .replace('\\', "/");
    let url = format!("file:///{}", path.trim_start_matches('/'));
    Site {
        file,
        cache: temp.path().join("cache"),
        url,
        _temp: temp,
    }
}

fn release(archive: &[u8]) -> Release {
    let hash: String = Sha256::digest(archive)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Release::parse(FORK, &format!("# A comment.\ntag a-tag\n{hash}  {NAME}\n")).unwrap()
}

fn kept(site: &Site) -> Vec<String> {
    let Ok(files) = std::fs::read_dir(site.cache.join("a-tag")) else {
        return Vec::new();
    };
    files
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn a_file_is_downloaded_once() {
    let archive = archive("m\n");
    let (site, release) = (site(&archive), release(&archive));
    let get = || release.archive(TARGET, &site.url, &site.cache);
    assert!(get().unwrap() == archive);
    assert_eq!(kept(&site), [NAME]);
    std::fs::remove_file(&site.file).unwrap();
    assert!(get().unwrap() == archive, "kept");
    // What is kept is checked each time, too.
    std::fs::write(site.cache.join("a-tag").join(NAME), &archive[1..]).unwrap();
    let error = get().unwrap_err();
    assert!(error.contains("couldn't download"), "{error}");
}

#[test]
fn another_file_stops_the_build() {
    let (site, release) = (site(&archive("m\nevil\n")), release(&archive("m\n")));
    let error = release.archive(TARGET, &site.url, &site.cache).unwrap_err();
    assert!(error.contains("SHA-256"), "{error}");
    assert!(kept(&site).is_empty(), "{:?}", kept(&site));
}

#[test]
fn a_platform_with_no_build_stops_it() {
    let release = release(&[]);
    let error = release
        .archive("wasm32-wasip1", "file:///nowhere", Path::new("nowhere"))
        .err()
        .unwrap();
    assert!(
        error.contains("wasm32-wasip1") && error.contains("OURLIB_DIR"),
        "{error}"
    );
}

#[test]
fn a_fuzzer_links_the_build_with_checks() {
    let list = format!(
        "tag one\n{0}  ourlib-a.tar.gz\n{0}  ourlib-a-fuzz.tar.gz\n{0}  ourlib-b.tar.gz\n",
        "0".repeat(64)
    );
    let release = Release::parse(FORK, &list).unwrap();
    assert_eq!(
        release.url(),
        "https://github.com/machopo/ourlib/releases/download"
    );
    assert_eq!(release.build("a", true), "a-fuzz");
    assert_eq!(release.build("a", false), "a");
    // Not every target has one.
    assert_eq!(release.build("b", true), "b");
}

#[test]
fn a_list_that_makes_no_sense_stops_it() {
    for list in ["", "abc  a.tar.gz\n", "tag one\nwhat is this\n"] {
        assert!(Release::parse(FORK, list).is_err(), "{list:?}");
    }
}

#[test]
fn unpacked_in_place_of_what_was_there() {
    let temp = ScopedTempDir::new("prebuilt-unpack").unwrap();
    let folder = temp.path().join("ourlib");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("old"), "").unwrap();
    prebuilt::unpack(&archive("pthread\nm\n"), &folder).unwrap();
    assert!(!folder.join("old").exists());
    assert_eq!(
        prebuilt::system_libraries(&folder).unwrap(),
        ["pthread", "m"]
    );
    assert!(prebuilt::unpack(b"not an archive", &folder).is_err());
}

//! The executable itself, before it is a browser: what it says it is, and on
//! Windows what the system reads in it.

use std::process::Command;

const MACHOPO: &str = env!("CARGO_BIN_EXE_machopo");

/// It says so and ends, without a window or a profile.
#[test]
fn it_says_its_version() {
    let said = Command::new(MACHOPO).arg("--version").output().unwrap();
    assert!(said.status.success());
    assert_eq!(
        String::from_utf8(said.stdout).unwrap().trim_end(),
        shell::version_info::version_line()
    );
    assert_eq!(said.stderr, b"");
}

/// The manifest that keeps Windows from opening a console, and every image
/// of the icon, are in it as they are in `resources/`. That Windows finds
/// them there, `scripts/dist.py package` checks.
#[cfg(windows)]
#[test]
fn its_icon_and_manifest_are_in_it() {
    let executable = std::fs::read(MACHOPO).unwrap();
    let resources = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources");
    let has = |data: &[u8]| {
        // The first bytes alone are rare enough to look for one by one.
        let (start, _) = data.split_first_chunk::<8>().unwrap();
        executable
            .windows(8)
            .enumerate()
            .filter(|(_, found)| found == start)
            .any(|(at, _)| executable[at..].starts_with(data))
    };
    let manifest = std::fs::read(resources.join("windows/machopo.manifest")).unwrap();
    assert!(String::from_utf8_lossy(&manifest).contains(">detached</"));
    assert!(has(&manifest));

    let ico = std::fs::read(resources.join("icon/machopo.ico")).unwrap();
    let images = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    assert!(images > 1);
    for entry in ico[6..].as_chunks::<16>().0.iter().take(images) {
        let number = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
        let (size, offset) = (number(8), number(12));
        assert!(
            has(&ico[offset..offset + size]),
            "the image of {size} bytes"
        );
    }
}

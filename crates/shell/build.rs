//! On Windows, machopo's executable loads the DLLs only its browser side
//! calls (windows, drawing, the shell, the network) when one of them is
//! first called, not as the process starts (the linker's `/DELAYLOAD`;
//! Chromium delay-loads `user32.dll` and the like the same way). A
//! renderer process calls none of them, so it never has `user32.dll` or
//! `gdi32.dll`, and can be started with the calls into win32k they make
//! as they load turned off: a process with them loaded at its start
//! doesn't start that way.
//!
//! The executable also has its resources there: the icon, and the manifest
//! that tells Windows not to open a console for it.

use std::path::Path;

/// What the executable links that a renderer process doesn't call:
/// `dwrite.dll` too, as a renderer is given its fonts by the browser.
const DELAY_LOADED: &[&str] = &[
    "user32", "gdi32", "imm32", "ole32", "dwmapi", "uxtheme", "shell32", "oleaut32", "setupapi",
    "dxgi", "opengl32", "winmm", "dbghelp", "crypt32", "ws2_32", "userenv", "dwrite", "shlwapi",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = |name: &str| std::env::var(format!("CARGO_CFG_TARGET_{name}")).unwrap_or_default();
    if target("OS") == "windows" && target("ENV") == "msvc" {
        for dll in DELAY_LOADED {
            println!("cargo:rustc-link-arg-bin=machopo=/DELAYLOAD:{dll}.dll");
        }
        // The stub that loads one when it is first called.
        println!("cargo:rustc-link-arg-bin=machopo=delayimp.lib");
        let folder = std::env::var("OUT_DIR").expect("cargo sets it");
        let resources = Path::new(&folder).join("machopo.res");
        std::fs::write(&resources, resource_file()).expect("OUT_DIR is written to");
        println!("cargo:rustc-link-arg-bin=machopo={}", resources.display());
    }
}

/// What Windows calls the types of resource (`RT_ICON` and so on).
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_MANIFEST: u16 = 24;

/// The resources as the linker takes them, a `.res` file. Written here
/// rather than compiled from a `.rc` by the Windows SDK's `rc.exe`: its
/// format is a list of entries with a header each, and a build then needs
/// no more of the SDK than its libraries.
fn resource_file() -> Vec<u8> {
    let resources = Path::new("../../resources");
    let read = |name: &str| {
        let path = resources.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };
    let mut file = Vec::new();
    // An empty one first says that this is a 32-bit (or later) `.res`.
    push_resource(&mut file, 0, 0, &[]);
    push_icon(&mut file, &read("icon/machopo.ico"));
    // 1 is the manifest of an executable (2 is a DLL's).
    push_resource(&mut file, RT_MANIFEST, 1, &read("windows/machopo.manifest"));
    file
}

/// Adds the resource `id` of the type `kind`: its header (`RESOURCEHEADER`,
/// the type and the name as numbers), then `data`, up to a multiple of four
/// bytes.
fn push_resource(file: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    const HEADER_SIZE: u32 = 32;
    const IS_A_NUMBER: u16 = 0xFFFF;
    // `MOVEABLE | PURE`, which Windows has long ignored but `rc.exe` writes.
    const FLAGS: u16 = 0x0030;
    const ENGLISH_US: u16 = 0x0409;
    let (flags, language) = if kind == 0 {
        (0, 0)
    } else {
        (FLAGS, ENGLISH_US)
    };
    let size = u32::try_from(data.len()).expect("a resource is far under 4 GiB");
    file.extend(size.to_le_bytes());
    file.extend(HEADER_SIZE.to_le_bytes());
    for number in [IS_A_NUMBER, kind, IS_A_NUMBER, id] {
        file.extend(number.to_le_bytes());
    }
    file.extend(0u32.to_le_bytes()); // DataVersion
    file.extend(flags.to_le_bytes());
    file.extend(language.to_le_bytes());
    file.extend(0u32.to_le_bytes()); // Version
    file.extend(0u32.to_le_bytes()); // Characteristics
    file.extend(data);
    file.resize(file.len().next_multiple_of(4), 0);
}

/// Adds the icon in `ico`: each of its images as a resource, numbered from
/// 1, and the group that lists them, the icon proper. The group is the
/// `.ico`'s own directory with each image's number in place of where it is
/// in the file.
fn push_icon(file: &mut Vec<u8>, ico: &[u8]) {
    let (header, rest) = ico
        .split_first_chunk::<6>()
        .expect("an .ico has a header of six bytes");
    let count = u16::from_le_bytes([header[4], header[5]]);
    let mut group = header.to_vec();
    let (entries, _) = rest.as_chunks::<16>();
    for (id, entry) in (1..=count).zip(entries) {
        // Its size, then where it is in the file.
        let [.., s0, s1, s2, s3, o0, o1, o2, o3] = *entry;
        let number = |bytes| usize::try_from(u32::from_le_bytes(bytes)).expect("it is in a file");
        let (size, offset) = (number([s0, s1, s2, s3]), number([o0, o1, o2, o3]));
        let image = ico.get(offset..).and_then(|rest| rest.get(..size));
        push_resource(file, RT_ICON, id, image.expect("each image is in the .ico"));
        group.extend(&entry[..12]);
        group.extend(id.to_le_bytes());
    }
    push_resource(file, RT_GROUP_ICON, 1, &group);
}

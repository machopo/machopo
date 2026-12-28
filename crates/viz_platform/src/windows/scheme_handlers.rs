//! The programs that open URLs of schemes the browser doesn't load, as the
//! shell knows them.

use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::UI::Shell::{
    ASSOCF_IS_PROTOCOL, ASSOCSTR_FRIENDLYAPPNAME, AssocQueryStringW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

/// The name, as the user knows it, of the program that opens URLs of
/// `scheme`; none where none does, or it is gone (Chromium's
/// `GetForSchemeUsingAssocQuery`). Where several do and the user chose none,
/// it is that of the system's list to choose from.
///
/// The shell has names for classes of files, too, that are no schemes
/// (`regfile`): which it is, is the caller's to know. It may read files, and
/// takes some 10 ms.
pub fn application_name_for_scheme(scheme: &str) -> Option<String> {
    // Chromium's: what has a longer name has none.
    const CAPACITY: u32 = 1024;
    let mut name = [0u16; CAPACITY as usize];
    let mut length = CAPACITY;
    // SAFETY: the scheme is a null-terminated string that outlives the call,
    // a null `pszExtra` asks for the class's default verb, and `length` is
    // how many units `name` has room for: a name that needs more is an error.
    unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_FRIENDLYAPPNAME,
            &HSTRING::from(scheme),
            PCWSTR::null(),
            Some(PWSTR(name.as_mut_ptr())),
            &mut length,
        )
    }
    .ok()
    .ok()?;
    known_name(&name)
}

/// The name in `buffer`, up to its null; an empty one is none.
fn known_name(buffer: &[u16]) -> Option<String> {
    let name = buffer.split(|unit| *unit == 0).next()?;
    (!name.is_empty()).then(|| String::from_utf16_lossy(name))
}

/// Has the program that opens `url` do so (Chromium's
/// `platform_util::OpenExternal`), and waits until it is started: not for the
/// UI thread. The caller has escaped `url`, so that no program takes it for
/// more than one argument, and has asked whether one opens it: the system
/// would ask the user to look for one.
pub fn open_url(url: &str) -> Result<(), String> {
    let mut folder = [0u16; MAX_PATH as usize];
    // SAFETY: writes to `folder` only, up to its length.
    let length = unsafe { GetSystemDirectoryW(Some(&mut folder)) };
    // As long as it, it says how much room there should have been.
    if !(1..MAX_PATH).contains(&length) {
        return Err(format!("GetSystemDirectoryW: {length}"));
    }
    let quoted = HSTRING::from(format!("\"{url}\""));
    // What some programs are started by are COM objects for an apartment.
    // SAFETY: the reserved pointer is null; undone below, on this thread, if
    // this did it.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    // In the system's folder rather than this process's: a program keeps the
    // one it is started in, which could be neither removed nor renamed as
    // long as it runs, and may load DLLs from it.
    // SAFETY: both strings are null-terminated (`folder` as it was made of
    // zeros and has room left) and outlive the call; null parameters and no
    // window are none.
    let instance = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &quoted,
            PCWSTR::null(),
            PCWSTR(folder.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    if com.is_ok() {
        // SAFETY: for the `CoInitializeEx` above, on the same thread, which
        // has no COM object.
        unsafe { CoUninitialize() };
    }
    // It is no instance: more than 32, or what went wrong.
    match instance.0.addr() {
        error @ 0..=32 => Err(format!("ShellExecuteW: {error}")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only asked for: no program is started.
    #[test]
    fn the_shell_names_the_program_of_a_scheme() {
        // Every Windows has them: one of its own, without an executable to
        // name, and whichever browser the user chose.
        for scheme in ["ms-settings", "https"] {
            let name = application_name_for_scheme(scheme).unwrap();
            // A name, not where it is to be found (`@{…}`) or a path.
            assert!(!name.contains(['\0', '@', '\\']), "{scheme}: {name:?}");
        }
        for scheme in ["machopo-nobodys-scheme", ""] {
            assert_eq!(application_name_for_scheme(scheme), None, "{scheme:?}");
        }
    }

    /// A program of the test's own, which shows a console for a moment: runs
    /// only with `MACHOPO_WINDOW_TESTS`. No URL, as which the system would
    /// have to know it, but opened the same.
    #[test]
    fn a_program_is_started_in_the_systems_folder() {
        if std::env::var_os("MACHOPO_WINDOW_TESTS").is_none() {
            eprintln!("skipped without MACHOPO_WINDOW_TESTS");
            return;
        }
        let folder = std::env::temp_dir().join(format!("machopo open {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join("where.cmd");
        std::fs::write(
            &program,
            "@cd > \"%~dp0writing\"\r\n@ren \"%~dp0writing\" said",
        )
        .unwrap();
        open_url(program.to_str().unwrap()).unwrap();
        let said = folder.join("said");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !said.exists() {
            assert!(std::time::Instant::now() < deadline, "it wasn't started");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let started_in = std::fs::read_to_string(&said).unwrap().to_lowercase();
        assert!(
            started_in.trim_end().ends_with(r"\system32"),
            "{started_in}"
        );
        let missing = open_url(folder.join("none.cmd").to_str().unwrap());
        assert_eq!(missing, Err("ShellExecuteW: 2".to_owned()));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_name_ends_at_its_null_and_an_empty_one_is_none() {
        let units = |name: &str| name.encode_utf16().collect::<Vec<u16>>();
        let known = |name: &str| known_name(&units(name));
        assert_eq!(known("小算盤\0\0").as_deref(), Some("小算盤"));
        assert_eq!(known("Mail\0left").as_deref(), Some("Mail"));
        assert_eq!(known("Mail").as_deref(), Some("Mail"));
        assert_eq!(known("\0left"), None);
        assert_eq!(known(""), None);
    }
}

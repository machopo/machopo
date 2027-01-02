//! The programs that open URLs of schemes machopo doesn't load (`mailto:`,
//! `slack:`): the system's, and ones that only pretend to be there, for a
//! window that a program drives.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
#[cfg(not(any(target_os = "macos", windows)))]
use std::{
    ffi::OsString,
    process::{Command, Stdio},
};

use browser::ExternalProtocolDelegate;

#[cfg(not(any(target_os = "macos", windows)))]
use crate::{
    desktop_entry::{self, DesktopEntry},
    flatpak,
};

/// The system's (Chromium's `shell_integration::GetApplicationNameForScheme`
/// and `platform_util::OpenExternal`).
pub struct SystemApplications;

#[cfg(target_os = "macos")]
impl ExternalProtocolDelegate for SystemApplications {
    fn application_name(&self, url: &str) -> Option<String> {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::{NSFileManager, NSString, NSURL};

        let url = NSURL::URLWithString(&NSString::from_str(url))?;
        let application = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url)?;
        let path = application.path()?;
        let name = NSFileManager::defaultManager().displayNameAtPath(&path);
        Some(name.to_string())
    }

    fn open(&self, url: &str) {
        use objc2_app_kit::{NSWorkspace, NSWorkspaceOpenConfiguration};
        use objc2_foundation::{NSString, NSURL};

        let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
            return;
        };
        NSWorkspace::sharedWorkspace().openURL_configuration_completionHandler(
            &url,
            &NSWorkspaceOpenConfiguration::configuration(),
            None,
        );
    }
}

#[cfg(windows)]
impl ExternalProtocolDelegate for SystemApplications {
    fn application_name(&self, url: &str) -> Option<String> {
        let (scheme, _) = url.split_once(':')?;
        // Windows has programs for classes of files, too, which are listed
        // with the schemes (`regfile:`, `JSFile:`): only one that says it is a
        // scheme is a page's to ask for (Chromium's `IsValidCustomScheme`).
        let class = windows_registry::CLASSES_ROOT.open(scheme).ok()?;
        class.get_type("URL Protocol").ok()?;
        viz_platform::windows::application_name_for_scheme(scheme)
    }

    fn open(&self, url: &str) {
        if let Err(error) = viz_platform::windows::open_url(url) {
            // Without the URL: a sign-in's says who signs in.
            tracing::warn!(error, "another program didn't open a URL");
        }
    }
}

/// By the two tools of xdg-utils, which know every desktop's ways; with neither
/// there, no program is. A Flatpak has the second alone, which asks its portal.
#[cfg(not(any(target_os = "macos", windows)))]
impl ExternalProtocolDelegate for SystemApplications {
    fn application_name(&self, url: &str) -> Option<String> {
        application_name_by(url, Command::new("xdg-mime"), |name| std::env::var_os(name))
    }

    fn open(&self, url: &str) {
        let mut opener = Command::new("xdg-open");
        // It may run a program that wants a terminal, which there is none for.
        opener.arg(url).env("MM_NOTTTY", "1");
        // What it says is of the URL, and a sign-in's says who signs in.
        let quiet = opener.stdout(Stdio::null()).stderr(Stdio::null());
        match quiet.stdin(Stdio::null()).status() {
            Ok(status) if status.success() => {}
            Ok(status) => tracing::warn!(%status, "another program didn't open a URL"),
            Err(error) => tracing::warn!(%error, "no xdg-open to open a URL with"),
        }
    }
}

/// The name of the program that `xdg_mime` says opens `url`, in the environment
/// that `var` tells of, which is `xdg_mime`'s as well.
#[cfg(not(any(target_os = "macos", windows)))]
fn application_name_by(
    url: &str,
    mut xdg_mime: Command,
    var: impl Fn(&str) -> Option<OsString>,
) -> Option<String> {
    let (scheme, _) = url.split_once(':')?;
    // What is installed is not for it to see: the portal finds the program, or says
    // that there is none. (Chromium asks the portal whether there is one, and names
    // `xdg-open` all the same.)
    if flatpak::id(&var).is_some() {
        return Some(scheme.to_owned());
    }
    let of = format!("x-scheme-handler/{scheme}");
    let asked = xdg_mime.args(["query", "default", &of]);
    let said = asked.stdin(Stdio::null()).output().ok()?.stdout;
    let entry = DesktopEntry::find(
        std::str::from_utf8(&said).ok()?.trim(),
        &desktop_entry::data_dirs(&var),
    )?;
    let name = entry.name(&desktop_entry::languages(&var));
    Some(name.unwrap_or_else(|| scheme.to_owned()))
}

/// Programs that a test says there are: nothing is started, whatever they
/// are to open.
// Shared by who says which there are and the thread that looks for them.
#[derive(Clone, Default)]
pub struct PretendApplications(Arc<Mutex<Pretended>>);

#[derive(Default)]
struct Pretended {
    /// Their names, by the scheme each opens.
    names: HashMap<String, String>,
    last_opened: Option<String>,
}

impl PretendApplications {
    /// `name` opens the URLs of `scheme`, in lower case.
    pub fn register(&self, scheme: String, name: String) {
        self.lock().names.insert(scheme, name);
    }

    /// The URL that one of them last had to open.
    pub fn last_opened(&self) -> Option<String> {
        self.lock().last_opened.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Pretended> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl ExternalProtocolDelegate for PretendApplications {
    fn application_name(&self, url: &str) -> Option<String> {
        let (scheme, _) = url.split_once(':')?;
        self.lock().names.get(scheme).cloned()
    }

    fn open(&self, url: &str) {
        self.lock().last_opened = Some(url.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only asked which it is: a test starts no program.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_names_the_program_of_a_scheme() {
        let name = |url| SystemApplications.application_name(url);
        // Every Mac has a program for it, whichever the user chose.
        let mail = name("mailto:a@b.example").unwrap();
        assert!(!mail.is_empty() && !mail.contains('/'), "{mail:?}");
        assert_eq!(name("machopo-nobodys-scheme:a"), None);
        // As the thread that asks for a tab does.
        let elsewhere = std::thread::spawn(move || name("mailto:a@b.example"));
        assert_eq!(elsewhere.join().unwrap(), Some(mail));
    }

    /// Only asked which it is: a test starts no program.
    #[cfg(windows)]
    #[test]
    fn the_system_names_the_program_of_a_scheme() {
        let name = |url| SystemApplications.application_name(url);
        // Every Windows has a program of its own for it.
        let settings = name("ms-settings:display").unwrap();
        assert!(!settings.is_empty(), "{settings:?}");
        assert_eq!(name("machopo-nobodys-scheme:a"), None);
        // As the thread that asks for a tab does.
        let elsewhere = std::thread::spawn(move || name("ms-settings:display"));
        assert_eq!(elsewhere.join().unwrap(), Some(settings));
    }

    /// Of programs that are there for the test alone, and are only asked for. Where
    /// xdg-utils aren't installed, there is none.
    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn the_desktop_names_the_program_of_a_scheme() {
        let made = base::ScopedTempDir::new("external-protocols").unwrap();
        let applications = made.path().join("applications");
        std::fs::create_dir(&applications).unwrap();
        let write = |name: &str, lines: &[&str]| {
            std::fs::write(applications.join(name), lines.join("\n")).unwrap();
        };
        let (group, runs) = ("[Desktop Entry]", "Exec=sh %u");
        write("a.desktop", &[group, runs, "Name=A", "Name[ja]=あ"]);
        write("b.desktop", &[group, runs, "Name=B"]);
        write("nameless.desktop", &[group, runs]);
        write(
            "mimeinfo.cache",
            &[
                "[MIME Cache]",
                "x-scheme-handler/test-one=a.desktop;",
                "x-scheme-handler/test-two=a.desktop;b.desktop;",
                "x-scheme-handler/test-gone=gone.desktop;",
                "x-scheme-handler/test-nameless=nameless.desktop;",
                "",
            ],
        );
        let chosen = "x-scheme-handler/test-two=b.desktop;";
        write("mimeapps.list", &["[Default Applications]", chosen, ""]);

        let nowhere = made.path().join("nothing");
        let path = std::env::var_os("PATH").unwrap();
        let vars = [
            ("XDG_DATA_HOME", made.path().as_os_str()),
            ("XDG_DATA_DIRS", nowhere.as_os_str()),
            ("XDG_CONFIG_HOME", nowhere.as_os_str()),
            ("XDG_CONFIG_DIRS", nowhere.as_os_str()),
            ("HOME", nowhere.as_os_str()),
            ("LANG", "ja_JP.UTF-8".as_ref()),
            ("PATH", &path),
        ];
        let var = |name: &str| Some(vars.iter().find(|var| var.0 == name)?.1.to_owned());
        let name = |url: &str| {
            let mut xdg_mime = Command::new("xdg-mime");
            xdg_mime.env_clear().envs(vars);
            application_name_by(url, xdg_mime, var)
        };
        if Command::new("xdg-mime").arg("--version").output().is_err() {
            eprintln!("there is no xdg-mime to ask");
            assert_eq!(name("test-one:a"), None);
            return;
        }
        assert_eq!(name("test-one:a").as_deref(), Some("あ"));
        assert_eq!(name("test-two:a:b").as_deref(), Some("B"));
        assert_eq!(name("test-nameless:a").as_deref(), Some("test-nameless"));
        assert_eq!(name("test-gone:a"), None);
        assert_eq!(name("test-nobodys:a"), None);
        assert_eq!(name("no scheme"), None);

        let missing = Command::new(&nowhere);
        assert_eq!(application_name_by("test-one:a", missing, var), None);
    }

    /// Nothing there knows the programs: `xdg-mime` isn't asked.
    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn in_a_flatpak_a_scheme_goes_by_its_own_name() {
        let var = |name: &str| (name == "FLATPAK_ID").then(|| "org.example.App".into());
        let name = |url: &str| application_name_by(url, Command::new("/nowhere"), var);
        assert_eq!(name("mailto:a@b").as_deref(), Some("mailto"));
        assert_eq!(name("no scheme"), None);
    }

    /// Though Windows has a program for it, and its name.
    #[cfg(windows)]
    #[test]
    fn a_class_of_files_is_no_scheme() {
        let editor = viz_platform::windows::application_name_for_scheme("regfile");
        assert!(editor.is_some());
        assert_eq!(SystemApplications.application_name("regfile:a"), None);
    }

    #[test]
    fn a_pretended_program_says_what_it_would_have_opened() {
        let applications = PretendApplications::default();
        assert_eq!(applications.application_name("slack:a"), None);
        applications.register("slack".to_owned(), "Slack".to_owned());
        let name = applications.application_name("slack:a:b");
        assert_eq!(name.as_deref(), Some("Slack"));
        assert_eq!(applications.application_name("slacks:a"), None);
        assert_eq!(applications.last_opened(), None);
        applications.clone().open("slack:a");
        applications.open("slack:b");
        assert_eq!(applications.last_opened().as_deref(), Some("slack:b"));
    }
}

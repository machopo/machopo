//! The programs that open URLs of schemes machopo doesn't load (`mailto:`,
//! `slack:`): the system's, and ones that only pretend to be there, for a
//! window that a program drives.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use browser::ExternalProtocolDelegate;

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

/// None are looked for yet.
#[cfg(not(any(target_os = "macos", windows)))]
impl ExternalProtocolDelegate for SystemApplications {
    fn application_name(&self, _: &str) -> Option<String> {
        None
    }

    fn open(&self, _: &str) {}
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

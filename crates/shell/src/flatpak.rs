//! Whether machopo runs in a Flatpak: some of what it asks a Linux desktop
//! for has another name there, or isn't there to ask.

use std::ffi::OsString;

/// The name that it has as an application there. `var` is the environment's,
/// where Flatpak tells it to everything that it starts.
pub fn id(var: impl Fn(&str) -> Option<OsString>) -> Option<String> {
    let id = var("FLATPAK_ID")?.into_string().ok()?;
    (!id.is_empty()).then_some(id)
}

/// The `app_id` of its windows, which a Wayland desktop finds their icon and
/// their entry among the applications by: the name of the `.desktop` file,
/// which in a Flatpak is the application's. Elsewhere it has none, but for what
/// whoever built it writes: another name keeps that apart from the Flatpak.
pub fn app_id(var: impl Fn(&str) -> Option<OsString>) -> String {
    id(var).unwrap_or_else(|| "machopo".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_named_as_their_desktop_entry() {
        let named = |id: Option<&str>| {
            let id = id.map(OsString::from);
            app_id(move |name| (name == "FLATPAK_ID").then(|| id.clone()).flatten())
        };
        assert_eq!(named(Some("org.example.App")), "org.example.App");
        assert_eq!(named(None), "machopo");
        assert_eq!(named(Some("")), "machopo");
    }
}

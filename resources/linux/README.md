# What a Linux desktop reads

`machopo.desktop` is in the download for Linux, for whoever puts machopo in their applications: the file in `~/.local/share/applications/`, `machopo.svg` in `~/.local/share/icons/hicolor/scalable/apps/`, and `machopo` somewhere on `PATH`. Its name is the `app_id` that machopo's windows have (`crates/shell/src/window.rs`): a Wayland desktop finds a window's icon by it.

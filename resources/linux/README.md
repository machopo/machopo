# What a Linux desktop reads

## `machopo.desktop`

It is in the download for Linux, for whoever puts machopo in their applications: the file in `~/.local/share/applications/`, `machopo.svg` in `~/.local/share/icons/hicolor/scalable/apps/`, and `machopo` somewhere on `PATH`. Its name is the `app_id` that machopo's windows have (`crates/shell/src/window.rs`): a Wayland desktop finds a window's icon by it.

## The Flatpak

`scripts/dist.py flatpak` makes one of that download. Flatpak lets a program give the desktop only files that have its own name, `org.machopo.Machopo.Nightly`, so `machopo.desktop` and the icons are renamed in it, and machopo's windows have that `app_id` there (`FLATPAK_ID`, which Flatpak sets).

- **`org.machopo.Machopo.Nightly.metainfo.xml`** is what Discover and GNOME's Software say of it ([AppStream](https://www.freedesktop.org/software/appstream/docs/)). `appstreamcli validate` checks it. Which day's it is is added as the Flatpak is made.
- **The name stays as it is**: it is how Flatpak finds the one to update, and where machopo's profile is (`~/.var/app/`).
- **What it may do** is `PERMISSIONS` in `scripts/dist.py`. Each more is a hole in its sandbox: a file chooser, a download or a notification needs none, with the desktop's portals.
- **Another runtime**: change `RUNTIME` there, and see that machopo knows the `libavcodec` that the new one's `codecs-extra` has (`crates/media_ffmpeg`): `dist.py try-flatpak` fails if it doesn't. Each is looked after for two years.

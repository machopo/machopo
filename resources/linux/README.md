# What a Linux desktop reads

People have machopo as a Flatpak: `scripts/dist.py package` puts these where a Flatpak has them, and `scripts/dist.py flatpak` makes one of that. Flatpak lets a program give the desktop only files that have its own name, `org.machopo.Machopo.Nightly`.

- **`org.machopo.Machopo.Nightly.desktop`** is its entry among the applications. Its name is the `app_id` that machopo's windows have in the Flatpak (`FLATPAK_ID`, which Flatpak sets; `crates/shell/src/flatpak.rs`): a Wayland desktop finds a window's icon by it. The icon is `resources/icon/`'s, renamed. The windows of a machopo that wasn't started by Flatpak are `machopo`'s, which has no entry.
- **`org.machopo.Machopo.Nightly.metainfo.xml`** is what Discover and GNOME's Software say of it ([AppStream](https://www.freedesktop.org/software/appstream/docs/)). `appstreamcli validate` checks it. Which day's it is is added as it is packed.
- **The name stays as it is**: it is how Flatpak finds the one to update, and where machopo's profile is (`~/.var/app/`).
- **What it may do** is `PERMISSIONS` in `scripts/dist.py`. Each more is a hole in its sandbox: a file chooser, a download or a notification needs none, with the desktop's portals.
- **Another runtime**: change `RUNTIME` there, and see that machopo knows the `libavcodec` that the new one's `codecs-extra` has (`crates/media_ffmpeg`): `dist.py try-flatpak` fails if it doesn't. Each is looked after for two years. Its glibc is to be at least as new as that of the runner that `nightly-release.yml` builds on.

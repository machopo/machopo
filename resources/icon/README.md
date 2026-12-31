# The icon

machopo's own icon: a four-point guiding star above two flowing waves on a
rounded vermilion square (`machopo.org`'s accent color). `python3 scripts/icon.py`
draws every file here from the shapes it embeds; change them there and run it
again, rather than editing a file. They are committed so that a build draws
nothing.

| File | Where it goes |
| --- | --- |
| `machopo.svg` | Linux's icon at any size, and the one to look at |
| `machopo.png` | Linux's icon at 256 pixels, for desktops that want a bitmap |
| `machopo.ico` | Windows: inside `machopo.exe` (`crates/shell/build.rs`) |
| `machopo.icns` | macOS: in `Machopo.app`, with the margin macOS' icons have |

It uses no font and nobody else's drawing; its license is machopo's.

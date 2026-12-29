# The icon

machopo's icon: Google Noto Color Emoji's water wave (`U+1F30A`) centered on a
rounded sky-blue square. `python3 scripts/icon.py` draws every file here from
the shapes and gradient it embeds; change them there and run it again, rather
than editing a file. They are committed so that a build draws nothing.

| File | Where it goes |
| --- | --- |
| `machopo.svg` | Linux's icon at any size, and the one to look at |
| `machopo.png` | Linux's icon at 256 pixels, for desktops that want a bitmap |
| `machopo.ico` | Windows: inside `machopo.exe` (`crates/shell/build.rs`) |
| `machopo.icns` | macOS: in `Machopo.app`, with the margin macOS' icons have |

## Origin and license

The wave paths and radial gradient come from [googlefonts/noto-emoji](https://github.com/googlefonts/noto-emoji)
(`2D/svg/emoji_u1f30a.svg`), downloaded on 2026-12-29:

```
7b0fc7d603b6c324a79f2ed4c0bcb4b0ed9d39ab28811f5e51efa5de182aca01  emoji_u1f30a.svg
```

Upstream lists image resources under the Apache License 2.0 (`LICENSE-APACHE`
at the repository root) and distributes its repository `LICENSE` under the SIL
Open Font License 1.1 (kept verbatim in `Noto-Emoji-OFL.txt` and bundled into
releases by `scripts/licenses.py`).

# machopo

[![CI][ci-badge]][ci-url]
[![WPT & Benchmarks][site-badge]][site-url]
[![Discord][discord-badge]][discord-url]
[![License][license-badge]](#license)

Machopo is a WebAssembly browser engine with a modular DOM supporting both V8 for JavaScript and Wasmtime for WebAssembly.
See [full post](https://machopo.org/news/2026-12-26-machopo/) of Machopo introduction to learn more about its vision.

To try it, you can [download the newest nightly build](https://machopo.org/download/),
for macOS (Apple silicon), Windows 11 and Linux.

The documentation is in `docs/`. Start with
`docs/architecture.md` (how it is built), `docs/limitations.md` (what it
doesn't do yet), `docs/testing.md` (the kinds of tests and how to run them)
and `rfcs/README.md` (the features since the MVP, each an RFC);
`docs/README.md` says what each document holds.

## Building and running

The toolchain is pinned (`rust-toolchain.toml`); rustup installs it. On Linux
it also takes the headers of fontconfig and ALSA (`libfontconfig1-dev` and
`libasound2-dev`, or `fontconfig-devel` and `alsa-lib-devel`). H.264 and AAC
are played there by the system's FFmpeg, of versions 6 to 9 (`libavcodec60`
to `libavcodec63`, or `libavcodec-free`; RPM Fusion's `libavcodec-freeworld`
plays more), which the tests need too.

```sh
cargo run                                  # a window with the built-in demo page
cargo run -- https://example.com/          # a URL (http, https, file, about) or a local file
cargo run -- --remote-debugging-port=9222 https://example.com
                                           # its tabs show up in Chrome's chrome://inspect (CDP)
cargo build -p shell -p driver && target/debug/machopodriver --port 4444
                                           # a WebDriver server
cargo run -- --help                        # every option and environment variable
```

The keyboard and mouse in the window: `crates/shell/README.md`.

## Testing

```sh
cargo test --workspace                     # the unit and integration tests
python3 scripts/test.py reftest            # machopo's own reftests (tests/reftests/)
python3 scripts/test.py wpt [dom/nodes/]   # web-platform-tests, through upstream's wptrunner
python3 scripts/test.py wdspec             # WPT's WebDriver tests
python3 scripts/test.py scenarios          # the scenarios (tests/scenarios/), with no platform window
python3 scripts/test.py scenarios --window # the same in a real window
python3 scripts/sanity.py -h               # checks of the repository's rules
```

Each script's `-h` describes its commands (`ci.py`, `test.py`, `bench.py`,
`sanity.py`). The suites too slow for every push run in the nightly CI, the
GC's `matrix` and `fuzz` among them. WPT's own tests aren't in CI: the whole
of WPT runs every day on the project's own machine, for coverage, and a
change runs the directories it touches.

`python3 scripts/features.py` lists the web platform features machopo lacks,
by how much of the web uses them (`target/features/priority.md`).

## Dependencies and forks

`cargo build` fetches everything it builds: crates.io's crates, a commit of
[Symphonia](https://github.com/pdeljanov/Symphonia) after its last release, and our
forks of [rusty_v8](https://github.com/wusyong/rusty_v8) (V8 itself comes
prebuilt from its releases, for Linux x86-64, macOS arm64 and Windows
x86-64; elsewhere, build it with `ci.py v8`, below),
[taffy](https://github.com/wusyong/taffy),
[vello](https://github.com/wusyong/vello) and
[wasmtime](https://github.com/wusyong/wasmtime), as git dependencies at
the commits `Cargo.toml` pins (rusty_v8's is one its CI makes without
V8's sources). FFmpeg's decoders of VP9 and Opus come prebuilt too, for the same
three platforms, from [our fork's](https://github.com/machopo/grempreg) releases,
through the system's `curl` (`crates/prebuilt/README.md`), and so does
[ANGLE](https://github.com/machopo/mangle). The tests and benchmarks also read WPT, Speedometer and
Blink's perf tests, which `ci.py third-party` checks out in
`../third_party/` at the commits `third_party.toml` pins (`test.py` runs
it first). To change a fork, `ci.py fork` checks it out there and builds
machopo against it; the change lands by pushing the fork and moving
`rev` in `Cargo.toml`, as its `README.machopo.md` says (rusty_v8's
releases too). machopo's own elise and sunaba are crates.io releases:
try a change to one with a `[patch.crates-io]` in a `.cargo/config.toml`
in the repo's parent directory (`docs/README.md` has the lines).

```sh
python3 scripts/ci.py third-party        # ../third_party at the pinned commits
python3 scripts/ci.py fork vello         # check a fork out in ../third_party and build against it
python3 scripts/ci.py fork --off vello   # back to the pinned commit (don't commit Cargo.lock in between)
python3 scripts/ci.py v8                 # after `fork rusty_v8`: build V8 from the checkout, then link
                                         # it with RUSTY_V8_ARCHIVE=$PWD/../third_party/rusty_v8_artifacts
python3 scripts/ci.py ffmpeg TAG         # link another release of our FFmpeg
```

## Contributing

Issues are welcome from everyone; pull requests aren't open to everyone yet.
`CONTRIBUTING.md` says what a good report has in it, and how to report a
security problem; everyone who takes part keeps to `CODE_OF_CONDUCT.md`.

## License

machopo is licensed under either of MIT or Apache 2.0, at your option
(`LICENSE-MIT`, `LICENSE-APACHE`), as is the DOM's interface for wasm
scripts (`crates/dom_wasm/wit/machopo-dom.wit`). The FFmpeg it links is
under the LGPL 2.1 or later. Files copied from other
projects keep their licenses: `crates/dom/fixed_names.txt` is from
web_atoms (`MIT OR Apache-2.0`); `CODE_OF_CONDUCT.md` is adapted from the
Contributor Covenant (CC BY-SA 4.0); the icon, fonts and pages used in
machopo and its tests are listed in `resources/icon/README.md`,
`resources/test_fonts/README.md` and `tests/sites/README.md`.

[ci-badge]: https://img.shields.io/github/actions/workflow/status/machopo/machopo/ci.yml?branch=main&label=CI
[ci-url]: https://github.com/machopo/machopo/actions/workflows/ci.yml
[site-badge]: https://img.shields.io/badge/WPT%20%26%20Benchmarks-machopo.org-blue
[site-url]: https://machopo.org
[discord-badge]: https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white
[discord-url]: https://discord.gg/CwTkBx48kg
[license-badge]: https://img.shields.io/badge/License-MIT%20%2F%20Apache--2.0-blue

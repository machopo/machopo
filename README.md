# machopo

A WebAssembly browser from the future: wasmtime runs WebAssembly scripts,
V8 runs JavaScript, and the DOM lives on its own garbage collector
([elise](https://github.com/wusyong/elise)), which wasm's GC objects share.

The documentation is in Traditional Chinese. Start with
`docs/architecture.md` (how it is built), `docs/limitations.md` (what it
doesn't do yet), `docs/testing.md` (the kinds of tests and how to run them)
and `rfcs/README.md` (the features since the MVP, each an RFC);
`docs/README.md` says what each document holds.

## Getting the dependencies

`cargo build` fetches what machopo builds against: crates.io's crates,
and our forks of rusty_v8, taffy, vello and wasmtime, which `Cargo.toml`
depends on by git, each at a commit of its `machopo` branch (rusty_v8's
at a commit made of one: below). What the tests and benchmarks read is
checked out next to the repo, in `../third_party/`, each at the commit
`third_party.toml` pins:

```text
<some directory>/
  machopo/          this repository
  third_party/
    wpt/            web-platform-tests, upstream, never changed
    speedometer/    Speedometer 3.1, upstream
    blink_perf/     Chromium's third_party/blink/perf_tests, upstream (a download)
```

```sh
python3 scripts/ci.py third-party   # clone what's missing, move the rest to the pinned commits
```

It leaves a checkout with work of its own alone, and says so. Every
`test.py` command runs it first.

The forks are developed on their `machopo` branches
([rusty_v8](https://github.com/wusyong/rusty_v8), whose `v8` submodule is
our fork of V8, [taffy](https://github.com/wusyong/taffy),
[vello](https://github.com/wusyong/vello),
[wasmtime](https://github.com/wusyong/wasmtime), each with a
`README.machopo.md`). To change one, check it out and build machopo
against the checkout:

```sh
python3 scripts/ci.py fork vello         # a whole clone in ../third_party/vello, patched in
python3 scripts/ci.py fork               # which forks are patched in, and their checkouts against the pins
python3 scripts/ci.py fork --off vello   # back to the commit Cargo.toml pins
```

The patch is in the `.cargo/config.toml` of the repo's parent, and
changes `Cargo.lock` while it is there: don't commit that. A change lands
by pushing the fork, then moving its `rev` in `Cargo.toml` (and
`Cargo.lock`) to the pushed commit. taffy's and vello's commits since
their upstream (`upstream_rev` in `third_party.toml`) are also patches in
`patches/<name>/`, exported from the checkout with `python3 scripts/ci.py
patches <name>`; `ci.py third-party` checks that they give the pinned
commit (fetching the two commits when there is no checkout).

machopo's own projects aren't checked out here: machopo builds against
their crates.io releases, which `Cargo.lock` pins. They are elise, the
DOM's GC ([github.com/wusyong/elise](https://github.com/wusyong/elise);
the wasmtime fork builds against the same release, as a store borrows the
DOM's heap), and sunaba, the process's sandbox
([github.com/wusyong/sunaba](https://github.com/wusyong/sunaba); the
renderer's policy is `shell`'s). A change to one is tried in machopo before
it is released by patching the dependency to a checkout of it in
`third_party/`, in a `.cargo/config.toml` in `<some directory>/` (the
repo's own is committed; a path there is from `<some directory>/`):

```toml
[patch.crates-io]
elise = { path = "third_party/elise/crates/elise" }
elise-derive = { path = "third_party/elise/crates/elise-derive" }
sunaba = { path = "third_party/sunaba" }
```

It patches every checkout of machopo in `<some directory>/` and the
wasmtime fork's own builds, and changes `Cargo.lock` while it is there:
take it out, and commit the lock only with the release it pins (`cargo
update -p elise -p elise-derive`, or `-p sunaba`).

V8 isn't built locally: the `v8` crate's build script downloads the V8
that our rusty_v8 fork's CI built, from the fork's GitHub Releases
(`RUSTY_V8_MIRROR` in `.cargo/config.toml`; cached in
`~/.cargo/.rusty_v8`). Prebuilt for Linux x86-64, macOS arm64 and
Windows x86-64 (release only). So `Cargo.toml` pins not a `machopo`
commit of the fork but a commit of its `machopo-crate` branch, made of
one by the fork's CI: the commit's own files, without V8's and
Chromium's submodules (gigabytes), with the few V8 headers `bindings`
reads, and with the release whose prebuilt V8 it goes with
(`machopo-prebuilt-tag`); the commit's message names the `machopo`
commit (`Source:`).

## Building and running

The toolchain is pinned (`rust-toolchain.toml`); rustup installs it.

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

## Working on the V8 fork

`python3 scripts/ci.py fork rusty_v8` checks the fork out at the
`machopo` commit the pinned crate commit names, with all of its
submodules (a few GB), and patches it in. The checkout has no
`machopo-prebuilt-tag`: build with `RUSTY_V8_MIRROR_TAG` set to the
release it says, or, to change rusty_v8's C++ or V8 itself, with a V8
built from it:

```sh
python3 scripts/ci.py v8                   # debug and release V8, into ../third_party/rusty_v8_artifacts
export RUSTY_V8_ARCHIVE=$PWD/../third_party/rusty_v8_artifacts   # link it instead of the prebuilt
```

On macOS, bindgen needs libclang 21.1+ (`brew install llvm`); sccache, if
it's on the `PATH`, caches V8's objects. A change the prebuilt V8 holds
(the C++, `Cargo.toml`, the `v8` submodule) needs a new release of the
fork, which ends with its crate commit; a change to its Rust alone needs
only a crate commit, for the last release. Either way `Cargo.toml`'s `v8`
`rev` then moves to the crate commit: see the fork's `README.machopo.md`,
"Releases".

## License

machopo is licensed under either of MIT or Apache 2.0, at your option
(`LICENSE-MIT`, `LICENSE-APACHE`), as is the DOM's interface for wasm
scripts (`crates/dom_wasm/wit/machopo-dom.wit`). Files copied from other
projects keep their licenses: `crates/dom/fixed_names.txt` is from
web_atoms (`MIT OR Apache-2.0`); the fonts and pages used in tests are
listed in `resources/test_fonts/README.md` and `tests/sites/README.md`.

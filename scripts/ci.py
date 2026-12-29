#!/usr/bin/env python3
"""The tools around the build: V8, the projects in ../third_party, FFmpeg,
ANGLE, and the wasm guests.

    python scripts/ci.py v8        # build V8 (debug and release) from our rusty_v8 fork, to work on the fork
    python scripts/ci.py v8 --check   # fail if the V8 machopo links is over a month behind its branch of Chrome's
    python scripts/ci.py third-party  # sync ../third_party (WPT, Speedometer) to the commits machopo pins
    python scripts/ci.py fork [NAME] [--off]
                                      # check out a fork (rusty_v8, taffy, vello, wasmtime) to work on, and build
                                      # machopo against it; --off: against the commit Cargo.toml pins again
    python scripts/ci.py patches NAME # export a fork's commits since its upstream to patches/NAME
    python scripts/ci.py patches --check [NAME]
                                      # check that patches/<name>/ on upstream_rev gives the commit Cargo.toml pins
    python scripts/ci.py ffmpeg TAG   # link that release of our FFmpeg (grempreg): download it, and write its hashes down
    python scripts/ci.py ffmpeg --check
                                      # fail if FFmpeg has a point release newer than the one machopo links
    python scripts/ci.py angle TAG    # link that release of our ANGLE (mangle), as `ffmpeg` does
    python scripts/ci.py angle --check
                                      # fail if it is over a month behind its branch of Chrome's
    python scripts/ci.py guests    # rebuild the wasm guests (C) with wasi-sdk and wit-bindgen

Everything runs against the V8 that `.cargo/config.toml` names: the prebuilt
one from our rusty_v8 fork's GitHub Release (`RUSTY_V8_MIRROR`), or, with
`RUSTY_V8_ARCHIVE` set in the environment, one `v8` built locally. A plain
build links the release one. The checks of the repo's rules (`unsafe`,
`deps`, `spans`, `boundary`, `tests`, `numerics`, `docs`) are in `sanity.py`; the test runs `cargo test`
leaves out (the GC's `matrix` and `fuzz`, the reftests, the scenarios, in
a window without the platform's or a real one, and WPT) in `test.py`; the benchmarks (Speedometer, the tile
raster) in `bench.py`.

Standard library only. Every command exits non-zero on failure.
"""

from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import os
import random
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, TypeVar

ROOT = Path(__file__).resolve().parent.parent
# Vendored and forked upstream code lives next to the repo, in
# `../third_party`, each project its own repository.
THIRD_PARTY = ROOT.parent / "third_party"
# A fork's commits since its upstream (`upstream_rev`), one `git
# format-patch` file each, in `patches/<name>/`: machopo's history keeps
# each version of each change, and its reviews see them.
PATCHES = ROOT / "patches"
# The repo's parent's Cargo configuration, which `fork` patches a fork's
# crates in with: it isn't machopo's, so the patch can't be committed by
# mistake, and it holds elise's and sunaba's when they are tried out too.
PARENT_CONFIG = ROOT.parent / ".cargo" / "config.toml"


# --- v8 ---------------------------------------------------------------------

V8_ARTIFACTS = THIRD_PARTY / "rusty_v8_artifacts"
# The target directory V8 is built from source in, outside machopo's `target/`:
# `cargo clean` would take ninja's objects with it (a full rebuild, half an
# hour), and machopo's own builds copy the prebuilt over the library there.
V8_BUILD = THIRD_PARTY / "rusty_v8_build"


def v8_feature_suffix() -> str:
    """rusty_v8's artifact name for the features the workspace enables on
    `v8` (its `prebuilt_features_suffix`)."""
    line = next(
        (l for l in (ROOT / "Cargo.toml").read_text(encoding="utf-8").splitlines() if l.startswith("v8 =")),
        "",
    )
    suffix = ""
    if "v8_enable_pointer_compression" in line or "v8_enable_sandbox" in line:
        suffix += "_ptrcomp"
    if "v8_enable_sandbox" in line:
        suffix += "_sandbox"
    return suffix


# V8's own repository, the upstream of our fork of it.
V8 = "https://chromium.googlesource.com/v8/v8.git"


def linked_v8() -> tuple[str, str]:
    """The release of our rusty_v8 fork whose V8 machopo links (which the crate
    commit that `Cargo.toml` pins names), and the version of V8 it is of:
    `machopo-v16.0.141.32-1` is of `16.0.141.32`."""
    pin = fork_pins()["rusty_v8"]
    files = pin.repository.replace("https://github.com/", "https://raw.githubusercontent.com/")
    tag = downloaded(f"{files}/{pin.ref}/{PREBUILT_TAG_FILE}").decode().strip()
    match = re.fullmatch(r"machopo-v(\d+\.\d+\.\d+\.\d+)-\d+", tag)
    if match is None:
        raise SystemExit(f"{tag} isn't named for its V8: the releases are machopo-v<V8's version>-<n>")
    return tag, match[1]


def check_v8() -> int:
    tag, version = linked_v8()
    branch = ".".join(version.split(".")[:2])
    # V8 tags each version, and its branch has a commit for it after each fix.
    commits = commits_since((V8, f"refs/tags/{version}"), (V8, f"refs/branch-heads/{branch}"))
    fixes = [(when, title) for when, title in commits if not re.fullmatch(r"Version [\d.]+", title)]
    to_move = "\"Updating\" in our V8 fork's README.machopo.md and in rusty_v8's, then `v8` in Cargo.toml."
    return check_behind(tag, "v8", branch, fixes, to_move)


def cmd_v8(args: argparse.Namespace) -> int:
    """Builds V8 from the rusty_v8 fork (`V8_FROM_SOURCE=1`) and copies the
    static library and generated binding to `../third_party/rusty_v8_artifacts`
    under the names rusty_v8 looks for; builds link them instead of the
    prebuilt while `RUSTY_V8_ARCHIVE` points there. Builds a debug V8 (with
    V8's `DCHECK`s, for `V8_FORCE_DEBUG=1`) and a release one (what every
    other build links), or only the one `--profile` names. Only for working
    on the fork before it is released, in its checkout (`fork rusty_v8`,
    which checks out all of its submodules). Builds
    in `../third_party/rusty_v8_build`, so ninja rebuilds only what changed;
    with sccache on the `PATH`, V8 compiles through it, so a build directory
    removed since comes back mostly from its cache."""
    if args.check:
        return check_v8()
    # Cargo builds the crate commit Cargo.toml pins, which has none of V8's
    # build: the fork's checkout has to be patched in.
    if "rusty_v8" not in patched_forks():
        print("V8 is built from the fork's checkout: `python scripts/ci.py fork rusty_v8` first")
        return 1
    env = {**os.environ, "V8_FROM_SOURCE": "1", "CARGO_TARGET_DIR": str(V8_BUILD)}
    if not (env.get("SCCACHE") or env.get("CCACHE") or shutil.which("sccache") or shutil.which("ccache")):
        print(f"No sccache or ccache: if {V8_BUILD} is removed, V8 is built again from scratch (`brew install sccache`)")
    target = next(
        l.split(": ", 1)[1]
        for l in subprocess.run(["rustc", "-vV"], capture_output=True, text=True).stdout.splitlines()
        if l.startswith("host: ")
    )
    lib = "rusty_v8.lib" if sys.platform == "win32" else "librusty_v8.a"
    profiles = ["debug", "release"] if args.profile == "both" else [args.profile]
    for profile in profiles:
        start = time.monotonic()
        # Cargo reruns the `v8` build script (which runs gn and ninja) only
        # when something it tracks changed; touching a file it watches makes
        # sure V8 is rebuilt from the fork's current sources.
        os.utime(THIRD_PARTY / "rusty_v8" / "src" / "binding.cc")
        cargo = ["cargo", "build", "-p", "bindings"] + (["--release"] if profile == "release" else [])
        build = subprocess.run(cargo, cwd=ROOT, env=env)
        if build.returncode != 0:
            return build.returncode
        gn_out = V8_BUILD / profile / "gn_out"
        # Built from source, V8's `is_debug` follows cargo's profile; named
        # as rusty_v8 looks the artifact up (`debug` only for
        # `V8_FORCE_DEBUG`). On Windows both are release (rustc can't link a
        # debug V8 there).
        v8_profile = "release" if sys.platform == "win32" else profile
        name = f"{v8_feature_suffix()}_{v8_profile}_{target}"
        lib_name = f"rusty_v8{name}.lib" if sys.platform == "win32" else f"librusty_v8{name}.a"
        V8_ARTIFACTS.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(gn_out / "obj" / lib, V8_ARTIFACTS / lib_name)
        shutil.copyfile(gn_out / "src_binding.rs", V8_ARTIFACTS / f"src_binding{name}.rs")
        print(
            f"{profile} V8 built in {time.monotonic() - start:.0f}s; "
            f"copied {lib_name} and src_binding{name}.rs to {V8_ARTIFACTS}"
        )
    print(f"Link it instead of the prebuilt with RUSTY_V8_ARCHIVE={V8_ARTIFACTS}")
    return 0


# --- third-party ------------------------------------------------------------


@dataclass
class Pin:
    """A project in `../third_party`: its repository, the commit or tag machopo
    builds against, the submodules it needs, and whether its files must be
    upstream's byte for byte (no line-ending conversion)."""

    repository: str
    ref: str
    submodules: list[str] = field(default_factory=list)
    byte_exact: bool = False
    # A folder of the repository rather than a checkout of it: what gitiles
    # gives of it at `ref` as a tarball (`sync_archive`).
    archive: str | None = None
    # A fork's upstream and the upstream commit its branch starts from:
    # `ref` is that commit and the patches in `patches/<name>/`.
    upstream: str | None = None
    upstream_rev: str | None = None


@dataclass
class Fork:
    """One of our forks that Cargo fetches as a git dependency: the
    workspace dependency whose `git` and `rev` pin it, the crates of it
    machopo depends on (each's directory in the fork, which `fork` patches
    it to), and the submodules its own tests need (`.gitmodules` keeps them
    out of Cargo's checkout), or all of them, recursively. A fork pinned by
    a crate commit (rusty_v8's: a commit of only what the prebuilt V8
    needs, made of a `machopo` commit, which its message names) is worked
    on at that `machopo` commit."""

    dependency: str
    crates: dict[str, str]
    submodules: list[str] = field(default_factory=list)
    all_submodules: bool = False
    crate_commits: bool = False


FORKS = {
    "taffy": Fork("taffy", {"taffy": "."}),
    "vello": Fork("vello_cpu", {"vello_cpu": "vello_cpu", "vello_common": "vello_common", "vello_gpu": "vello_gpu", "glifo": "glifo"}),
    "wasmtime": Fork(
        "wasmtime",
        {"wasmtime": "crates/wasmtime", "wasmtime-wasi": "crates/wasi"},
        ["tests/spec_testsuite", "tests/component-model"],
    ),
    # V8 and Chromium's build, to build V8 from source (`v8`).
    "rusty_v8": Fork("v8", {"v8": "."}, all_submodules=True, crate_commits=True),
}
# Where a crate commit names the release whose prebuilt V8 it goes with
# (the fork's `build.rs` reads it).
PREBUILT_TAG_FILE = "machopo-prebuilt-tag"


def fork_pins(manifest: Path | None = None) -> dict[str, Pin]:
    """Each fork's repository and commit, from the workspace's `Cargo.toml`
    (the `git` and `rev` of its dependencies, which must agree), and its
    upstream and `upstream_rev` from `third_party.toml`."""
    import tomllib

    manifest = manifest or ROOT / "Cargo.toml"
    dependencies = tomllib.loads(manifest.read_text(encoding="utf-8"))["workspace"]["dependencies"]
    upstreams = tomllib.loads((ROOT / "third_party.toml").read_text(encoding="utf-8"))
    pins = {}
    for name, fork in FORKS.items():
        sources = {crate: (dependencies.get(crate) or {}) for crate in fork.crates}
        pinned = {(source.get("git"), source.get("rev")) for source in sources.values()}
        if len(pinned) != 1 or None in next(iter(pinned)):
            raise SystemExit(
                f"{name}: Cargo.toml must depend on {', '.join(fork.crates)} with one `git` and one `rev` each "
                f"alike, not {sorted(map(str, pinned))}"
            )
        repository, rev = next(iter(pinned))
        upstream = upstreams.get(name, {})
        pins[name] = Pin(
            repository,
            rev,
            upstream=upstream.get("upstream"),
            upstream_rev=upstream.get("upstream_rev"),
        )
    return pins


def third_party_pins() -> dict[str, Pin]:
    """Each project in `../third_party` that Cargo doesn't fetch (WPT,
    Speedometer, Blink's perf tests), from `third_party.toml`."""
    import tomllib

    pins = tomllib.loads((ROOT / "third_party.toml").read_text(encoding="utf-8"))
    # The git dependencies' upstream commits (`fork_pins`).
    pins = {name: pin for name, pin in pins.items() if name not in FORKS}
    result = {
        name: Pin(
            pin["repository"],
            pin["rev"],
            byte_exact=pin.get("byte_exact", False),
            archive=pin.get("archive"),
            upstream=pin.get("upstream"),
            upstream_rev=pin.get("upstream_rev"),
        )
        for name, pin in pins.items()
    }
    return result


# What a folder downloaded from an archive holds of the commit it is of.
ARCHIVE_REV = ".machopo-rev"
# gitiles' tarballs now and then come back cut short or fail with HTTP 503 /
# 429 when several CI jobs fetch the same archive at once: retry with
# exponential backoff and jitter so parallel jobs spread out.
ARCHIVE_ATTEMPTS = 5
ARCHIVE_RETRY_SECONDS = 5


def archive_retry_delay(attempt: int) -> float:
    base = ARCHIVE_RETRY_SECONDS * (2 ** (attempt - 1))
    return base * random.uniform(0.5, 1.5)


def sync_archive(name: str, path: Path, pin: Pin) -> list[str]:
    """`path` as `pin.archive` (a folder of `pin.repository`) is at
    `pin.ref`: downloaded from gitiles' `+archive` when it is missing, or
    of another commit (its `ARCHIVE_REV`), into a folder of its own, then
    put in place of the old one; a download that fails or comes back cut
    short is tried again (`ARCHIVE_ATTEMPTS`). A folder without
    `ARCHIVE_REV` isn't one this made, so it is left as it is, with why.
    Why it couldn't, if it couldn't."""
    import io
    import zlib

    marker = path / ARCHIVE_REV
    # Named `.kun-rev` before the project was renamed: the same marker.
    if not marker.exists() and (path / ".kun-rev").exists():
        (path / ".kun-rev").rename(marker)
    if marker.is_file() and marker.read_text(encoding="utf-8").strip() == pin.ref:
        return []
    if path.exists() and not marker.is_file():
        return [f"{name}: {path} isn't a download of {pin.archive} ({ARCHIVE_REV} is missing): move it aside"]
    url = f"{pin.repository}/+archive/{pin.ref}/{pin.archive}.tar.gz"
    print(f"{name}: downloading {pin.archive} at {pin.ref[:12]} into {path}")
    fresh = path.with_name(path.name + ".new")
    for attempt in range(1, ARCHIVE_ATTEMPTS + 1):
        try:
            with urllib.request.urlopen(url, timeout=300) as response:
                data = response.read()
            shutil.rmtree(fresh, ignore_errors=True)
            fresh.mkdir(parents=True)
            # Reading the whole archive is what tells a cut-short one:
            # gitiles sends no length to check the download against.
            with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tar:
                tar.extractall(fresh, filter="data")
            break
        except urllib.error.HTTPError as error:
            # Asked for what isn't there (a wrong `rev` or folder):
            # asking again wouldn't change the answer. Rate-limit (429)
            # and server errors (5xx) are transient.
            if error.code < 500 and error.code != 429:
                return [f"{name}: couldn't download {url}: {error}"]
            failure: Exception = error
        except (OSError, EOFError, tarfile.TarError, http.client.HTTPException, zlib.error) as error:
            failure = error
        shutil.rmtree(fresh, ignore_errors=True)
        if attempt == ARCHIVE_ATTEMPTS:
            return [f"{name}: couldn't download {url} in {attempt} tries: {failure}"]
        delay = archive_retry_delay(attempt)
        print(f"{name}: download {attempt} of {ARCHIVE_ATTEMPTS} failed ({failure}); trying again in {delay:.1f}s")
        time.sleep(delay)
    (fresh / ARCHIVE_REV).write_text(pin.ref + "\n", encoding="utf-8", newline="\n")
    if path.exists():
        shutil.rmtree(path)
    fresh.rename(path)
    return []


def git(cwd: Path, *args: str, check: bool = True) -> str:
    out = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True)
    if check and out.returncode != 0:
        raise SystemExit(f"git {' '.join(args)} in {cwd}: {out.stderr.strip()}")
    return out.stdout.strip() if out.returncode == 0 else ""


def fetch_pin(path: Path, pin: Pin, shallow: bool) -> None:
    """Fetches the commit (or tag) `pin` names into the checkout at `path`:
    shallowly into a shallow checkout (one this script cloned), whole into
    a whole one."""
    ref = pin.ref
    # A tag is fetched as itself, so it resolves like in a full clone.
    target = ref if re.fullmatch(r"[0-9a-f]{40}", ref) else f"refs/tags/{ref}:refs/tags/{ref}"
    git(path, "fetch", "--quiet", *(["--depth", "1"] if shallow else []), "origin", target)


def update_submodules(path: Path, pin: Pin) -> None:
    for submodule in pin.submodules:
        # V8 has paths past Windows' 260-character limit.
        git(path, "-c", "core.longpaths=true", "submodule", "update", "--init", "--depth", "1", submodule)


def clone_pin(path: Path, pin: Pin) -> None:
    """A shallow checkout of `pin` at `path`, which doesn't exist yet."""
    path.mkdir(parents=True)
    git(path, "init", "--quiet")
    # WPT has paths past Windows' 260-character limit too.
    git(path, "config", "core.longpaths", "true")
    if pin.byte_exact:
        git(path, "config", "core.autocrlf", "false")
    git(path, "remote", "add", "origin", pin.repository)
    fetch_pin(path, pin, shallow=True)
    git(path, "checkout", "--quiet", "--detach", pin.ref)
    update_submodules(path, pin)


def own_work(path: Path, head: str, want: str) -> str | None:
    """Why the checkout at `path` holds work of its own that switching it to
    `want` would leave, if it does: changes not committed (untracked files
    aside: a fork holds its builds' leftovers), or a HEAD `origin` doesn't
    have. A HEAD `want` descends from (an older pin) is `origin`'s, and so
    is one a remote-tracking branch holds; else `origin` is asked for it.
    (A remote-tracking branch alone won't do: this script's shallow clones
    fetch commits, not branches, so they have none.)"""
    changed = git(path, "status", "--porcelain", "--untracked-files=no", "--ignore-submodules=all")
    if changed:
        # `git` strips the output, the first line's leading space too.
        files = [line.split(maxsplit=1)[1] for line in changed.splitlines()]
        more = f" and {len(files) - 3} more" if len(files) > 3 else ""
        return f"changes not committed ({', '.join(files[:3])}{more})"
    if subprocess.run(["git", "merge-base", "--is-ancestor", head, want], cwd=path, capture_output=True).returncode == 0:
        return None
    if git(path, "branch", "-r", "--contains", head, check=False):
        return None
    if not origin_has(path, head):
        return f"commit {head[:12]}, which origin doesn't have (not pushed), or which origin couldn't be asked for"
    return None


def origin_has(path: Path, commit: str) -> bool:
    """Whether the checkout's `origin` has `commit`: fetched into an empty
    repository, since one that has it answers from its own objects without
    asking; only the commit, not its tree (WPT's is large)."""
    url = git(path, "remote", "get-url", "origin")
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as empty:
        git(Path(empty), "init", "--quiet")
        fetch = ["git", "fetch", "--quiet", "--depth", "1", "--filter=tree:0", url, commit]
        return subprocess.run(fetch, cwd=empty, capture_output=True).returncode == 0


# `git format-patch`'s options, and the configuration that would change its
# output otherwise: the same commits give the same files on every machine
# and every time, so a patch that didn't change shows no diff. Not numbered
# (`[PATCH]`): a commit added doesn't change every subject. Full blob ids:
# abbreviated ones grow with the repository (a shallow checkout's and a
# whole one's differ). Binary files (fonts) are binary diffs, as
# `format-patch` gives them unasked.
FORMAT_PATCH = [
    "-c", "diff.noprefix=false",
    "-c", "diff.mnemonicPrefix=false",
    "-c", "diff.algorithm=myers",
    "-c", "diff.renames=true",
    "-c", "core.quotePath=true",
    "format-patch", "--quiet", "--zero-commit", "--no-signature", "--no-numbered",
    "--full-index", "--no-color",
]  # fmt: skip


def patch_files(directory: Path) -> list[Path]:
    """The patches in `directory`, in the order they apply."""
    return sorted(directory.glob("*.patch")) if directory.is_dir() else []


def has_commit(path: Path, commit: str) -> bool:
    return subprocess.run(["git", "cat-file", "-e", f"{commit}^{{commit}}"], cwd=path, capture_output=True).returncode == 0


def fetch_commit(path: Path, commit: str) -> None:
    """`commit` from `origin` into the checkout at `path`, shallowly into a
    shallow one. A fork on GitHub has its upstream's commits."""
    shallow = git(path, "rev-parse", "--is-shallow-repository") == "true"
    git(path, "fetch", "--quiet", *(["--depth", "1"] if shallow else []), "origin", commit)


def shown(directory: Path) -> str:
    return directory.relative_to(ROOT).as_posix() if directory.is_relative_to(ROOT) else str(directory)


def patched_tree(path: Path, base: str, patches: list[Path]) -> tuple[str | None, str | None]:
    """The tree `patches` make of `base`'s, in a scratch index of the
    checkout at `path` (its own index and files stay as they are), or the
    patch that doesn't apply and why."""
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch:
        env = {**os.environ, "GIT_INDEX_FILE": str(Path(scratch) / "index")}

        def run(*args: str) -> subprocess.CompletedProcess[str]:
            return subprocess.run(["git", *args], cwd=path, env=env, capture_output=True, text=True)

        read = run("read-tree", base)
        if read.returncode != 0:
            return None, f"couldn't read {base[:12]}'s tree: {read.stderr.strip()}"
        for patch in patches:
            applied = run("apply", "--cached", "--whitespace=nowarn", str(patch))
            if applied.returncode != 0:
                return None, f"{patch.name} doesn't apply: {applied.stderr.strip()}"
        written = run("write-tree")
        if written.returncode != 0:
            return None, f"couldn't write the tree: {written.stderr.strip()}"
        return written.stdout.strip(), None


def patch_problems(name: str, path: Path, pin: Pin, directory: Path) -> list[str]:
    """Why the patches in `directory` on `pin.upstream_rev` don't give
    `pin.ref`'s tree, if they don't. The upstream commit is fetched from the
    fork's `origin` when the checkout hasn't it."""
    patches = patch_files(directory)
    if not pin.upstream_rev:
        if patches:
            return [f"{name}: {shown(directory)} has patches, but third_party.toml gives {name} no upstream_rev"]
        return []
    again = f"export them again from the checkout with `python scripts/ci.py patches {name}`"
    if not has_commit(path, pin.upstream_rev):
        try:
            fetch_commit(path, pin.upstream_rev)
        except SystemExit as error:
            return [f"{name}: couldn't fetch upstream_rev {pin.upstream_rev[:12]} into {path}: {error}"]
    tree, why = patched_tree(path, pin.upstream_rev, patches)
    if why:
        return [f"{name}: in {shown(directory)}, {why}; {again}"]
    want = git(path, "rev-parse", f"{pin.ref}^{{tree}}")
    if tree != want:
        changed = git(path, "diff-tree", "-r", "--name-only", tree, want).splitlines()
        more = f" and {len(changed) - 3} more" if len(changed) > 3 else ""
        return [
            f"{name}: upstream_rev {pin.upstream_rev[:12]} and the patches in {shown(directory)} don't give "
            f"{pin.ref[:12]}'s files ({', '.join(changed[:3])}{more} differ); {again}"
        ]
    return []


def export_patches(path: Path, base: str, head: str, directory: Path) -> list[Path]:
    """The commits from `base` to `head` in the checkout at `path`, one patch
    each, in `directory` in place of the ones there. A shallow checkout is
    deepened first: the commits between are needed."""
    if git(path, "rev-parse", "--is-shallow-repository") == "true":
        git(path, "fetch", "--quiet", "--unshallow", "origin", head)
    if subprocess.run(["git", "merge-base", "--is-ancestor", base, head], cwd=path, capture_output=True).returncode != 0:
        raise SystemExit(
            f"{head[:12]} doesn't descend from upstream_rev {base[:12]}: "
            "rebase the fork onto it, or move upstream_rev to the commit it is on"
        )
    for old in patch_files(directory):
        old.unlink()
    directory.mkdir(parents=True, exist_ok=True)
    git(path, *FORMAT_PATCH, "--output-directory", str(directory), f"{base}..{head}")
    return patch_files(directory)


def cmd_patches(args: argparse.Namespace) -> int:
    """With `--check`, checks that each fork's (or `args.name`'s) patches in
    `patches/<name>/` on `upstream_rev` give the commit `Cargo.toml` pins.
    Without `--check`, exports `args.name`'s commits since its upstream
    (`upstream_rev`) to `patches/<name>/`, from its checkout (`fork`), which
    must be at the commit machopo pins (`rev` in Cargo.toml): move the pin
    first, so that the patches and the pin go in the same change. Then checks
    them."""
    if getattr(args, "check", False):
        pins = fork_pins()
        if args.name:
            pin = pins.get(args.name)
            if not pin:
                print(f"{args.name}: not a fork Cargo fetches ({', '.join(pins)})")
                return 1
            selected = {args.name: pin}
        else:
            selected = pins
        problems = []
        for name, pin in selected.items():
            problems += fork_patch_problems(name, pin)
        for problem in problems:
            print(problem)
        if not problems:
            print("the forks' patches match the commits Cargo.toml pins")
        return 1 if problems else 0
    name = args.name
    if not name:
        print("patches: give a fork name to export, or --check to verify")
        return 1
    pin = fork_pins().get(name)
    if not pin or not pin.upstream_rev:
        print(f"{name}: third_party.toml gives it no upstream_rev")
        return 1
    path = THIRD_PARTY / name
    if not (path / ".git").exists():
        print(f"{name}: no checkout at {path}: `python scripts/ci.py fork {name}`")
        return 1
    want = git(path, "rev-parse", "--verify", "--quiet", f"{pin.ref}^{{commit}}", check=False)
    head = git(path, "rev-parse", "HEAD")
    if want != head:
        print(
            f"{name}: {path} is at {head[:12]}, but Cargo.toml pins {pin.ref[:12]}: "
            "move the pin (its `rev`) to the commit to export, or check that one out"
        )
        return 1
    if not has_commit(path, pin.upstream_rev):
        fetch_commit(path, pin.upstream_rev)
    directory = PATCHES / name
    files = export_patches(path, pin.upstream_rev, head, directory)
    problems = patch_problems(name, path, pin, directory)
    for problem in problems:
        print(problem)
    if not problems:
        print(f"{name}: {len(files)} patch{'' if len(files) == 1 else 'es'} in {shown(directory)}, which give {head[:12]}")
    return 1 if problems else 0


def cmd_third_party(args: argparse.Namespace) -> int:
    """Syncs each project in `../third_party` that Cargo doesn't fetch to the
    commit machopo builds and tests against (`third_party.toml` as it is in
    the working tree, committed or not), as `gclient sync` does: clones a missing one (shallow, at that
    commit), and switches one at another commit to it, fetching it first.
    A checkout that holds work of its own (changes not committed, or a
    commit its `origin` doesn't have) is left as it is, with why; push the
    work and move machopo's pin to it, or put it aside. Names the forks
    `fork` patched in. Every `test.py` command runs this first: the tests
    read WPT."""
    problems = []
    for name, pin in third_party_pins().items():
        ref = pin.ref
        path = THIRD_PARTY / name
        if pin.archive:
            problems += sync_archive(name, path, pin)
            continue
        if not path.exists():
            print(f"{name}: cloning {pin.repository} at {ref} into {path}")
            clone_pin(path, pin)
        shallow = git(path, "rev-parse", "--is-shallow-repository") == "true"
        want = git(path, "rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}", check=False)
        if not want:
            try:
                fetch_pin(path, pin, shallow)
            except SystemExit as error:
                problems.append(f"{name}: couldn't fetch {ref} into {path}: {error}")
                continue
            want = git(path, "rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}", check=False)
            if not want:
                problems.append(f"{name}: {ref} isn't in {pin.repository}")
                continue
        head = git(path, "rev-parse", "HEAD")
        if head != want:
            work = own_work(path, head, want)
            if work:
                problems.append(
                    f"{name}: left at {head[:12]} (machopo builds against {ref[:12]}): {path} holds {work}; "
                    "push it and move machopo's pin to it in third_party.toml, or put it aside"
                )
                continue
            print(f"{name}: switching {path} from {head[:12]} to {want[:12]}")
            git(path, "checkout", "--quiet", "--detach", want)
            update_submodules(path, pin)
        problems += patch_problems(name, path, pin, PATCHES / name)
        if pin.byte_exact and git(path, "config", "--get", "core.autocrlf", check=False) in ("true", "input"):
            problems.append(
                f"{name}: core.autocrlf converts line endings in {path}, but its files must be upstream's; "
                f"`git -C {path} config core.autocrlf false`, then `git -C {path} rm -rq --cached .` and `git -C {path} reset -q --hard`"
            )
        for submodule in pin.submodules:
            if not any((path / submodule).iterdir()):
                problems.append(
                    f"{name}: submodule {submodule} is empty; "
                    f"`git -C {path} submodule update --init --depth 1 {submodule}`"
                )
    patched = patched_forks()
    if patched:
        print(f"built against the checkouts in {THIRD_PARTY} of {', '.join(patched)} (`ci.py fork --off <name>` undoes it)")
    for problem in problems:
        print(problem)
    if not problems:
        print("third_party matches third_party.toml")
    return 1 if problems else 0


def fork_patch_problems(name: str, pin: Pin) -> list[str]:
    """`patch_problems` for a fork, in its checkout (`fork`) when there is
    one, else in a scratch bare repository that the pinned and upstream
    commits are fetched into, shallowly: the check reads their trees alone,
    and keeping it out of `target/` avoids CI's Cargo cache cleaning or
    saving it."""
    directory = PATCHES / name
    if not pin.upstream_rev and not patch_files(directory):
        return []
    checkout = THIRD_PARTY / name
    if (checkout / ".git").exists():
        try:
            if not has_commit(checkout, pin.ref):
                fetch_commit(checkout, pin.ref)
        except SystemExit as error:
            return [f"{name}: couldn't fetch {pin.ref[:12]} from {pin.repository} into {checkout}: {error}"]
        return patch_problems(name, checkout, pin, directory)
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch:
        path = Path(scratch) / f"{name}.git"
        path.mkdir()
        try:
            git(path, "init", "--quiet", "--bare")
            git(path, "remote", "add", "origin", pin.repository)
            wanted = list(dict.fromkeys(rev for rev in (pin.ref, pin.upstream_rev) if rev))
            if wanted:
                git(path, "fetch", "--quiet", "--depth", "1", "origin", *wanted)
        except SystemExit as error:
            return [f"{name}: couldn't fetch {pin.ref[:12]} from {pin.repository} into {path}: {error}"]
        return patch_problems(name, path, pin, directory)


# --- fork ---------------------------------------------------------------------

# What `fork` writes into the repo's parent's Cargo configuration for a
# fork, between these lines, so that `--off` takes out only its own.
PATCH_BEGIN = "# ci.py fork {name}: begin"
PATCH_END = "# ci.py fork {name}: end"


def patch_block(name: str, pin: Pin) -> str:
    """The `[patch]` of the fork's crates to its checkout, paths from the
    repo's parent (where the configuration is)."""
    lines = [PATCH_BEGIN.format(name=name), f'[patch."{pin.repository}"]']
    for crate, directory in FORKS[name].crates.items():
        path = Path(os.path.relpath(THIRD_PARTY / name / directory, PARENT_CONFIG.parent.parent)).as_posix()
        lines.append(f'{crate} = {{ path = "{path}" }}')
    lines.append(PATCH_END.format(name=name))
    return "\n".join(lines) + "\n"


def without_block(text: str, name: str) -> str:
    """`text` without the fork's `[patch]` (`patch_block`), if it has it."""
    begin, end = PATCH_BEGIN.format(name=name), PATCH_END.format(name=name)
    out, inside = [], False
    for line in text.splitlines(keepends=True):
        if line.rstrip("\r\n") == begin:
            inside = True
            # The blank line `fork` put before it.
            if out and not out[-1].strip():
                out.pop()
        elif inside and line.rstrip("\r\n") == end:
            inside = False
        elif not inside:
            out.append(line)
    return "".join(out)


def patched_forks() -> list[str]:
    """The forks `fork` patched in, as the configuration says."""
    if not PARENT_CONFIG.exists():
        return []
    text = PARENT_CONFIG.read_text(encoding="utf-8")
    return [name for name in FORKS if PATCH_BEGIN.format(name=name) in text.splitlines()]


def write_parent_config(text: str) -> str | None:
    """Writes the configuration if it is still TOML Cargo reads (a `[patch]`
    of the same repository written by hand makes a second table), or says
    why not."""
    import tomllib

    try:
        tomllib.loads(text)
    except tomllib.TOMLDecodeError as error:
        return f"{PARENT_CONFIG} wouldn't be TOML with it ({error}): take out a `[patch]` of the fork's repository there"
    if text.strip():
        PARENT_CONFIG.parent.mkdir(parents=True, exist_ok=True)
        with open(PARENT_CONFIG, "w", encoding="utf-8", newline="\n") as file:
            file.write(text)
    elif PARENT_CONFIG.exists():
        PARENT_CONFIG.unlink()
    return None


def checkout_for_work(name: str, pin: Pin) -> str | None:
    """A whole (not shallow) checkout of the fork in `../third_party/<name>`,
    with the submodules its tests need: cloned at its `machopo` branch, and
    at the commit machopo pins when the branch is past it. One that exists
    is fetched whole if shallow (the old `third-party`'s), and otherwise left
    where it is. Says where it is against the pin."""
    path = THIRD_PARTY / name
    fork = FORKS[name]
    if not path.exists():
        print(f"{name}: cloning {pin.repository} into {path}")
        path.parent.mkdir(parents=True, exist_ok=True)
        git(path.parent, "clone", "--quiet", "--branch", "machopo", pin.repository, name)
        want = pinned_source(name, path, pin)
        if git(path, "rev-parse", "HEAD") != want:
            print(f"{name}: its machopo branch is past {want[:12]}, which machopo pins: checking that out")
            git(path, "checkout", "--quiet", "--detach", want)
    elif not (path / ".git").exists():
        return f"{name}: {path} isn't a git checkout"
    elif git(path, "rev-parse", "--is-shallow-repository") == "true":
        print(f"{name}: fetching the whole of {path}'s history (it is shallow)")
        git(path, "fetch", "--quiet", "--unshallow", "origin")
    want = pinned_source(name, path, pin)
    # V8 and some of Chromium's have paths past Windows' 260-character limit.
    update = ["-c", "core.longpaths=true", "submodule", "update", "--init", "--checkout", "--depth", "1"]
    if fork.all_submodules and missing_submodules(path):
        print(f"{name}: checking out its submodules (V8's and Chromium's: a few GB)")
        # Without `--checkout`: one `.gitmodules` says `update = none` for
        # (rusty_v8's Windows-only `tools/win`) stays out.
        git(path, *[arg for arg in update if arg != "--checkout"], "--recursive")
    for submodule in fork.submodules:
        directory = path / submodule
        if not directory.is_dir() or not any(directory.iterdir()):
            git(path, *update, submodule)
    print(f"{name}: {path} is {checkout_against_pin(path, want)}")
    if fork.crate_commits:
        tag = git(path, "show", f"{pin.ref}:{PREBUILT_TAG_FILE}")
        print(
            f"{name}: the checkout has no {PREBUILT_TAG_FILE}, which Cargo.toml's crate commit has: build with "
            f"RUSTY_V8_MIRROR_TAG={tag} set (the prebuilt V8 it goes with), or with a V8 built from it "
            "(`python scripts/ci.py v8`, then RUSTY_V8_ARCHIVE)"
        )
    return None


def missing_submodules(path: Path) -> list[str]:
    """The submodules of the checkout at `path` that aren't checked out
    (`git submodule status` marks them with a `-`), but for those its
    `.gitmodules` says `update = none` for."""
    names = git(path, "config", "-f", ".gitmodules", "--get-regexp", r"\.path$", check=False).splitlines()
    skipped = {
        line.split()[1]
        for line in names
        if git(path, "config", "-f", ".gitmodules", line.split()[0].removesuffix(".path") + ".update", check=False)
        == "none"
    }
    return [
        line.split()[1]
        for line in git(path, "submodule", "status").splitlines()
        if line.startswith("-") and line.split()[1] not in skipped
    ]


def pinned_source(name: str, path: Path, pin: Pin) -> str:
    """The `machopo` commit machopo builds of the fork: the commit Cargo.toml
    pins, or, for a fork pinned by a crate commit, the commit it was made
    of, which its message names (`Source:`), fetched into the checkout at
    `path` if it hasn't it."""
    if not FORKS[name].crate_commits:
        return pin.ref
    if not has_commit(path, pin.ref):
        fetch_commit(path, pin.ref)
    message = git(path, "log", "-1", "--format=%B", pin.ref)
    found = re.search(r"^Source: ([0-9a-f]{40})$", message, re.M)
    if not found:
        raise SystemExit(f"{name}: {pin.ref[:12]}, which Cargo.toml pins, names no `Source:` commit")
    return found.group(1)


def checkout_against_pin(path: Path, rev: str) -> str:
    head = git(path, "rev-parse", "HEAD")
    if head == rev:
        return f"at {rev[:12]}, which Cargo.toml pins"
    if not has_commit(path, rev):
        return f"at {head[:12]}; Cargo.toml pins {rev[:12]}, which it hasn't fetched"
    if subprocess.run(["git", "merge-base", "--is-ancestor", rev, head], cwd=path, capture_output=True).returncode == 0:
        ahead = git(path, "rev-list", "--count", f"{rev}..{head}")
        return f"at {head[:12]}, {ahead} commit{'' if ahead == '1' else 's'} past {rev[:12]}, which Cargo.toml pins"
    if subprocess.run(["git", "merge-base", "--is-ancestor", head, rev], cwd=path, capture_output=True).returncode == 0:
        behind = git(path, "rev-list", "--count", f"{head}..{rev}")
        return f"at {head[:12]}, {behind} commit{'' if behind == '1' else 's'} behind {rev[:12]}, which Cargo.toml pins"
    return f"at {head[:12]}, apart from {rev[:12]}, which Cargo.toml pins"


def cmd_fork(args: argparse.Namespace) -> int:
    """A fork to work on: checks it out in `../third_party/<name>`
    (`checkout_for_work`) and patches its crates to the checkout in the
    repo's parent's Cargo configuration, so machopo builds against it
    (Cargo.lock changes while it does: don't commit that). The change lands
    by pushing the fork and moving `rev` in Cargo.toml to its commit; `--off`
    takes the patch out. With no name, says which forks are patched in and
    where their checkouts are."""
    pins = fork_pins()
    if not args.name:
        patched = patched_forks()
        for name, pin in pins.items():
            path = THIRD_PARTY / name
            try:
                where = (
                    checkout_against_pin(path, pinned_source(name, path, pin))
                    if (path / ".git").exists()
                    else "not checked out"
                )
            except SystemExit as error:
                where = f"against its pin unknown: {error}"
            print(f"{name}: {'patched in' if name in patched else 'from Cargo.toml'}; {path} {where}")
        return 0
    name = args.name
    pin = pins.get(name)
    if not pin:
        print(f"{name}: not a fork Cargo fetches ({', '.join(pins)})")
        return 1
    text = PARENT_CONFIG.read_text(encoding="utf-8") if PARENT_CONFIG.exists() else ""
    rest = without_block(text, name)
    if args.off:
        if rest == text:
            print(f"{name}: not patched in")
            return 0
        why = write_parent_config(rest)
        if why:
            print(why)
            return 1
        print(f"{name}: machopo builds against {pin.ref[:12]} again, which Cargo.toml pins; {THIRD_PARTY / name} stays")
        return 0
    why = checkout_for_work(name, pin)
    if why:
        print(why)
        return 1
    why = write_parent_config(rest.rstrip("\n") + ("\n\n" if rest.strip() else "") + patch_block(name, pin))
    if why:
        print(why)
        return 1
    print(
        f"{name}: machopo builds against {THIRD_PARTY / name} ({PARENT_CONFIG}); Cargo.lock changes while it does, "
        f"so don't commit that. Land a change by pushing the fork and moving `rev` in Cargo.toml to "
        f"{'the crate commit its CI makes of it (README.machopo.md)' if FORKS[name].crate_commits else 'it'}, then "
        f"`python scripts/ci.py fork --off {name}`"
    )
    return 0


# --- prebuilt libraries -----------------------------------------------------

# Where the releases of our forks are that a crate links the libraries of. Which
# one it links, and the SHA-256 of each of its files, is in `<fork>.txt` next
# to the crate's build script, which reads it.
OUR_FORKS = "https://github.com/machopo"

T = TypeVar("T")


def wait_to_retry(delay: float) -> None:
    """What the tests replace: not `time.sleep`, by which `subprocess` waits for
    a program too."""
    time.sleep(delay)


def tried(what: str, get: Callable[[], T]) -> T:
    """What `get` gives, asked again (as `sync_archive` does) when it fails
    in a way that may pass."""
    for attempt in range(1, ARCHIVE_ATTEMPTS + 1):
        try:
            return get()
        except urllib.error.HTTPError as error:
            if error.code < 500 and error.code != 429:
                raise SystemExit(f"{what}: {error}") from error
            failure: Exception = error
        except (OSError, http.client.HTTPException, subprocess.TimeoutExpired) as error:
            failure = error
        if attempt < ARCHIVE_ATTEMPTS:
            delay = archive_retry_delay(attempt)
            print(f"{what}: try {attempt} of {ARCHIVE_ATTEMPTS} failed ({failure}); again in {delay:.1f}s", flush=True)
            wait_to_retry(delay)
    raise SystemExit(f"{what}: failed {ARCHIVE_ATTEMPTS} times: {failure}")


def downloaded(url: str) -> bytes:
    def get() -> bytes:
        with urllib.request.urlopen(url, timeout=300) as response:
            return response.read()

    return tried(url, get)


def linked_release(pins: Path) -> str:
    match = re.search(r"^tag (\S+)$", pins.read_text(encoding="utf-8"), re.MULTILINE)
    if match is None:
        raise SystemExit(f"{pins} names no tag")
    return match[1]


def release_files(fork: str, tag: str) -> dict[str, str]:
    """The files of `fork`'s release `tag`, each with its SHA-256: of what was
    downloaded, which must be what the release's own list says."""
    release = f"{OUR_FORKS}/{fork}/releases/download/{tag}"
    listed: dict[str, str] = {}
    for line in downloaded(f"{release}/SHA256SUMS").decode().splitlines():
        match = re.fullmatch(rf"([0-9a-f]{{64}}) [ *]({fork}-[\w.-]+\.tar\.gz)", line)
        if match is None:
            raise SystemExit(f"{tag}'s SHA256SUMS: what is `{line}`?")
        listed[match[2]] = match[1]
    with ThreadPoolExecutor() as pool:
        files = pool.map(lambda name: downloaded(f"{release}/{name}"), listed)
        found = {name: hashlib.sha256(data).hexdigest() for name, data in zip(listed, files, strict=True)}
    for name, digest in found.items():
        if digest != listed[name]:
            raise SystemExit(f"{tag}'s {name} isn't what its SHA256SUMS says: {digest}, not {listed[name]}")
    return found


def link_release(pins: Path, tag: str) -> int:
    """Has the crate that `pins` is of link its fork's release `tag`."""
    old = linked_release(pins)
    found = release_files(pins.stem, tag)
    lines = pins.read_text(encoding="utf-8").splitlines()
    comments = [line for line in lines if line.startswith("#")]
    before = [line.split()[1] for line in lines if line and not line.startswith(("#", "tag "))]
    # A platform would stop building, which only its own build would tell.
    if missing := [name for name in before if name not in found]:
        raise SystemExit(f"{tag} lacks {', '.join(missing)}, which {old} has")
    # In the order they were, so that the diff is the hashes.
    names = before + [name for name in found if name not in before]
    text = "\n".join([*comments, f"tag {tag}", *(f"{found[name]}  {name}" for name in names)]) + "\n"
    pins.write_text(text, encoding="utf-8", newline="\n")
    print(f"{pins.parent.name} links {tag} now, and {old} before")
    return 0


# --- ffmpeg -----------------------------------------------------------------

GREMPREG = ROOT / "crates" / "media_ffmpeg" / "grempreg.txt"
# FFmpeg's mirror of its own, the upstream the fork is rebased on.
FFMPEG = "https://github.com/FFmpeg/FFmpeg.git"

Version = tuple[int, int, int]


def ffmpeg_version(tag: str) -> Version | None:
    """The version FFmpeg's `tag` is the release of (`n9.1`, `n9.1.1`);
    none of another (`n9.2-dev`, where the work on 9.2 began)."""
    match = re.fullmatch(r"n(\d+)\.(\d+)(?:\.(\d+))?", tag)
    return (int(match[1]), int(match[2]), int(match[3] or 0)) if match else None


def ffmpeg_name(version: Version) -> str:
    """As FFmpeg writes it: 9.1, 9.1.1."""
    return ".".join(map(str, version if version[2] else version[:2]))


def grempreg_version(tag: str) -> Version:
    """The version of FFmpeg in our release `tag` (`machopo-v9.1.1-2`)."""
    match = re.fullmatch(r"machopo-v([\d.]+)-\d+", tag)
    version = ffmpeg_version(f"n{match[1]}") if match else None
    if version is None:
        raise SystemExit(f"{tag} isn't a release of grempreg: they are machopo-v<FFmpeg's version>-<n>")
    return version


def ffmpeg_releases() -> set[Version]:
    def get() -> str:
        out = subprocess.run(
            ["git", "ls-remote", "--refs", FFMPEG, "refs/tags/n*"],
            capture_output=True,
            text=True,
            timeout=60,
            # A repository that isn't there is asked a user's name for.
            env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
        )
        if out.returncode != 0:
            raise OSError(out.stderr.strip())
        return out.stdout

    tags = [line.rpartition("refs/tags/")[2] for line in tried(FFMPEG, get).splitlines()]
    return {version for version in map(ffmpeg_version, tags) if version is not None}


def check_ffmpeg() -> int:
    """Whether FFmpeg fixed something since the release machopo links: a
    point release of the same series fails. A later series is only told of:
    it brings features, and the older one still gets the fixes."""
    linked = grempreg_version(linked_release(GREMPREG))
    releases = ffmpeg_releases()
    # Else a list that came back short would pass for nothing new.
    if linked not in releases:
        raise SystemExit(f"{FFMPEG} has no n{ffmpeg_name(linked)}, which machopo links: is that all of its tags?")
    newer = sorted(version for version in releases if version > linked)
    later = [ffmpeg_name(version) for version in newer if version[:2] != linked[:2]]
    if later:
        print(f"of later series: FFmpeg {', '.join(later)}")
    fixes = [ffmpeg_name(version) for version in newer if version[:2] == linked[:2]]
    if not fixes:
        print(f"FFmpeg {ffmpeg_name(linked)}, which machopo links, is the newest of its series")
        return 0
    print(
        f"FFmpeg {', '.join(fixes)} is out, and machopo links {ffmpeg_name(linked)}.\n"
        f"What changed: https://github.com/FFmpeg/FFmpeg/compare/n{ffmpeg_name(linked)}...n{fixes[-1]}\n"
        f'To move: "Updating FFmpeg" in grempreg\'s README.machopo.md, then `ci.py ffmpeg` with its new release.'
    )
    return 1


def cmd_ffmpeg(args: argparse.Namespace) -> int:
    if args.check:
        return check_ffmpeg()
    grempreg_version(args.tag)
    return link_release(GREMPREG, args.tag)


# --- chrome's branches ---------------------------------------------------------

# Which version of Chrome is out, and on which branch of each project's it is.
CHROMIUM_DASH = "https://chromiumdash.appspot.com"
# How long a fix of theirs may wait. There is one nearly every week, and each
# is another release of ours to try on three platforms.
FIX_DAYS = 31


def commits_since(ours: tuple[str, str], theirs: tuple[str, str]) -> list[tuple[float, str]]:
    """What `theirs` (a repository, and a ref of it) has that `ours` hasn't:
    when each commit went in, and its title, the oldest first."""
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch:

        def git(*command: str) -> str:
            out = subprocess.run(
                ["git", *command],
                cwd=scratch,
                capture_output=True,
                encoding="utf-8",
                timeout=300,
                env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
            )
            if out.returncode != 0:
                raise OSError(out.stderr.strip())
            return out.stdout

        git("init", "--quiet", "--bare")
        for name, (url, ref) in (("theirs", theirs), ("ours", ours)):
            # The commits alone, without a file: some seconds.
            command = ["fetch", "--quiet", "--no-tags", "--filter=tree:0", url, f"{ref}:refs/heads/{name}"]
            tried(f"{url} {ref}", lambda command=command: git(*command))
        log = git("log", "--reverse", "--topo-order", "--format=%ct %s", "ours..theirs")
    commits = [line.split(" ", 1) for line in log.splitlines()]
    return [(float(when), title) for when, title in commits]


def chromium_dash(question: str) -> list[dict[str, Any]]:
    return json.loads(downloaded(f"{CHROMIUM_DASH}/{question}"))


def extended_stable(project: str) -> tuple[int, str, float]:
    """Chrome's Extended Stable: its version, the branch of `project`'s (`angle`,
    `v8`) it is on, and since when that version is out."""
    releases = chromium_dash("fetch_releases?channel=Extended&platform=Windows&num=100&offset=0")
    milestone = max(release["milestone"] for release in releases)
    since = min(release["time"] for release in releases if release["milestone"] == milestone)
    [details] = chromium_dash(f"fetch_milestones?mstone={milestone}")
    return milestone, details[f"{project}_branch"], since / 1000


def days_ago(when: float) -> int:
    return int((time.time() - when) // 86400)


def check_behind(tag: str, project: str, branch: str, fixes: list[tuple[float, str]], to_move: str) -> int:
    """Whether our release `tag`, which machopo links, is over `FIX_DAYS` behind:
    one of the `fixes` that `project`'s `branch` has got since, or the branch
    that Chrome's Extended Stable went on to, is that old. Later than that is
    only told of."""

    def number(branch: str) -> list[int]:
        return [int(part) for part in branch.split(".")]

    # Since when each thing that ours lacks was there.
    lacks: list[float] = []
    if fixes:
        lacks.append(min(when for when, _ in fixes))
        print(f"{project}'s branch {branch} has what {tag} lacks, the oldest from {days_ago(lacks[-1])} days ago:")
        print("\n".join(f"  {title}" for _, title in fixes))
    milestone, theirs, since = extended_stable(project)
    if number(theirs) > number(branch):
        lacks.append(since)
        print(f"Chrome's Extended Stable is {milestone}, on branch {theirs}, since {days_ago(since)} days ago")
    if all(days_ago(when) <= FIX_DAYS for when in lacks):
        print(f"{tag}, which machopo links, is no more than {FIX_DAYS} days behind")
        return 0
    print(f"{tag}, which machopo links, is over {FIX_DAYS} days behind.\nTo move: {to_move}")
    return 1


# --- angle ------------------------------------------------------------------

MANGLE = ROOT / "crates" / "gl_angle" / "mangle.txt"
# ANGLE's mirror of its own, the upstream the fork is rebased on.
ANGLE = "https://github.com/google/angle.git"


def mangle_branch(tag: str) -> str:
    """The number of ANGLE's branch that our release `tag` is of:
    `machopo-v8195-1` is of `chromium/8195`."""
    match = re.fullmatch(r"machopo-v(\d+)-\d+", tag)
    if match is None:
        raise SystemExit(f"{tag} isn't a release of mangle: they are machopo-v<ANGLE's branch>-<n>")
    return match[1]


def check_angle() -> int:
    tag = linked_release(MANGLE)
    branch = mangle_branch(tag)
    fixes = commits_since((f"{OUR_FORKS}/mangle", f"refs/tags/{tag}"), (ANGLE, f"refs/heads/chromium/{branch}"))
    to_move = '"Updating ANGLE" in mangle\'s README.machopo.md, then `ci.py angle` with its new release.'
    return check_behind(tag, "angle", branch, fixes, to_move)


def cmd_angle(args: argparse.Namespace) -> int:
    if args.check:
        return check_angle()
    mangle_branch(args.tag)
    return link_release(MANGLE, args.tag)


# --- guests -------------------------------------------------------------------

# The DOM's C guests (`dom_wasm`'s tests): each `<name>.c` there is
# built into `<name>.wasm` next to it, against `machopo:dom`'s WIT
# (`DOM_WIT`, the files of its package) and its world (`GUEST_WORLDS`: the
# tests' own, `wit/test.wit` there, the interface imported and `run`
# exported; or a page's script's), with wasi-sdk's clang into WASI 0.3 components
# (as a page's guests: their stores are async), checked in next to their source (the
# tests don't build them). At these versions only: the builds checked in
# depend on them.
GUESTS = ROOT / "crates" / "dom_wasm" / "tests" / "guests"
DOM_WIT = ROOT / "crates" / "dom_wasm" / "wit"
# Each guest's world, and the name wit-bindgen gives its files and
# functions (the world's own).
GUEST_WORLDS = {
    "dom": ("test", "test"),
    "page": ("machopo:dom/script@0.2.0", "script"),
    "todomvc": ("machopo:dom/script@0.2.0", "script"),
}
WASI_SDK_VERSION = "34.0"
WIT_BINDGEN_VERSION = "0.62.0"
# The same everywhere: the name section stays (traps show function names),
# DWARF doesn't; no checkout paths. The linker's flags apart, for what's
# only compiled (`-Werror` rejects them there).
CLANG_FLAGS = [
    "--target=wasm32-wasip3",
    "-O2",
    "-DNDEBUG",
    "-Wall",
    "-Werror",
    f"-ffile-prefix-map={ROOT}=/machopo",
]
CLANG_LINK_FLAGS = ["-Wl,--strip-debug"]


def wasi_sdk_clang() -> Path | str:
    """wasi-sdk's clang (`WASI_SDK_PATH`, else `../third_party/wasi-sdk-<version>`),
    or why it can't be used."""
    sdk = Path(os.environ.get("WASI_SDK_PATH") or THIRD_PARTY / f"wasi-sdk-{WASI_SDK_VERSION}")
    version_file = sdk / "VERSION"
    if not version_file.exists():
        return f"no wasi-sdk at {sdk} (set WASI_SDK_PATH)"
    version = version_file.read_text().split()[0]
    if version != WASI_SDK_VERSION:
        return f"{sdk} is wasi-sdk {version}, not {WASI_SDK_VERSION}"
    return sdk / "bin" / ("clang.exe" if sys.platform == "win32" else "clang")


def wit_bindgen() -> Path | str:
    """wit-bindgen (`WIT_BINDGEN`, or on PATH), or why it can't be used."""
    found = os.environ.get("WIT_BINDGEN") or shutil.which("wit-bindgen")
    if not found:
        return "wit-bindgen isn't on PATH and WIT_BINDGEN isn't set"
    out = subprocess.run([found, "--version"], capture_output=True, text=True).stdout.split()
    if out[1:2] != [WIT_BINDGEN_VERSION]:
        return f"wit-bindgen is {' '.join(out[1:2]) or 'unknown'}, not {WIT_BINDGEN_VERSION}"
    return Path(found)


def cmd_guests(_args: argparse.Namespace) -> int:
    """Rebuilds every `tests/guests/<name>.c` of `dom_wasm` into
    `<name>.wasm`."""
    clang, bindgen = wasi_sdk_clang(), wit_bindgen()
    for tool in (clang, bindgen):
        if isinstance(tool, str):
            print(tool)
            return 1
    built = build_guests(clang, bindgen)
    if built is None:
        return 1
    for module in built:
        print(f"built {module.relative_to(ROOT)}")
    return 0


def build_guests(clang: Path, bindgen: Path) -> list[Path] | None:
    """Builds the guests (`GUESTS`); what it built, or none if
    it failed."""
    out = ROOT / "target" / "guests" / "dom"
    shutil.rmtree(out, ignore_errors=True)
    wit = out / "wit"
    (wit / "deps").mkdir(parents=True)
    shutil.copyfile(GUESTS / "wit" / "test.wit", wit / "test.wit")
    shutil.copytree(DOM_WIT, wit / "deps" / "machopo-dom")
    # clang runs wasm-opt when it's on PATH: only wasi-sdk's tools, so the
    # build doesn't depend on what else is installed.
    env = {**os.environ, "PATH": str(clang.parent)}
    built = []
    for source in sorted(GUESTS.glob("*.c")):
        world, name = GUEST_WORLDS[source.stem]
        gen = out / "gen" / source.stem
        cmd = [str(bindgen), "c", str(wit), "--world", world, "--out-dir", str(gen)]
        print(" ".join(cmd), flush=True)
        if subprocess.run(cmd, cwd=ROOT).returncode != 0:
            return None
        module = source.with_suffix(".wasm")
        cmd = [
            str(clang),
            *CLANG_FLAGS,
            *CLANG_LINK_FLAGS,
            f"-I{gen}",
            str(source),
            str(gen / f"{name}.c"),
            str(gen / f"{name}_component_type.o"),
            "-o",
            str(module),
        ]
        print(" ".join(cmd), flush=True)
        if subprocess.run(cmd, cwd=ROOT, env=env).returncode != 0:
            return None
        built.append(module)
    return built


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    v8 = sub.add_parser(
        "v8",
        help="build V8 from the rusty_v8 fork, to link with RUSTY_V8_ARCHIVE, or --check that the linked one isn't too old",
    )
    which = v8.add_mutually_exclusive_group()
    which.add_argument(
        "--check",
        action="store_true",
        help=f"fail if V8 has a fix, or Chrome's Extended Stable a later branch, over {FIX_DAYS} days old (asks GitHub, V8's repository and chromiumdash)",
    )
    which.add_argument(
        "--profile",
        choices=["both", "debug", "release"],
        default="both",
        help="which V8 to build: debug (for V8_FORCE_DEBUG=1), release (every other build), or both (default)",
    )
    v8.set_defaults(func=cmd_v8)
    third_party = sub.add_parser(
        "third-party",
        help="sync ../third_party to the commits machopo pins (WPT, Speedometer, Blink's perf tests), leaving work of its own",
    )
    third_party.set_defaults(func=cmd_third_party)
    fork = sub.add_parser(
        "fork",
        help="check out a fork Cargo fetches (rusty_v8, taffy, vello, wasmtime) to work on, and build machopo against it",
    )
    fork.add_argument("name", nargs="?", help="the fork; none: say which are patched in, and their checkouts")
    fork.add_argument("--off", action="store_true", help="build against the commit Cargo.toml pins again")
    fork.set_defaults(func=cmd_fork)
    patches = sub.add_parser(
        "patches",
        help="export a fork's commits since its upstream_rev to patches/NAME, or --check them against Cargo.toml",
    )
    patches.add_argument(
        "name",
        nargs="?",
        help="the fork, as third_party.toml names it (taffy, vello); omit with --check to verify every fork",
    )
    patches.add_argument(
        "--check",
        action="store_true",
        help="check that patches/<name>/ on upstream_rev gives the commit Cargo.toml pins",
    )
    patches.set_defaults(func=cmd_patches)
    ffmpeg = sub.add_parser(
        "ffmpeg",
        help="link another release of our FFmpeg, or --check that FFmpeg has no newer point release",
    )
    which = ffmpeg.add_mutually_exclusive_group(required=True)
    which.add_argument("tag", nargs="?", help="the release of github.com/machopo/grempreg, as machopo-v9.1-1")
    which.add_argument(
        "--check",
        action="store_true",
        help="fail if FFmpeg has a point release newer than the one machopo links (asks GitHub)",
    )
    ffmpeg.set_defaults(func=cmd_ffmpeg)
    angle = sub.add_parser(
        "angle",
        help="link another release of our ANGLE, or --check that the linked one isn't too old",
    )
    which = angle.add_mutually_exclusive_group(required=True)
    which.add_argument("tag", nargs="?", help="the release of github.com/machopo/mangle, as machopo-v8195-1")
    which.add_argument(
        "--check",
        action="store_true",
        help=f"fail if ANGLE has a fix, or Chrome's Extended Stable a later branch, over {FIX_DAYS} days old (asks GitHub and chromiumdash)",
    )
    angle.set_defaults(func=cmd_angle)
    guests = sub.add_parser("guests", help="rebuild dom_wasm's test guests (C) with wasi-sdk and wit-bindgen")
    guests.set_defaults(func=cmd_guests)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""The licenses of what is in a machopo that people download, each in full
(`dist.py package` puts them beside it):

    python3 scripts/licenses.py write TARGET FOLDER   # all of them, into FOLDER
    python3 scripts/licenses.py v8                    # reads V8's again, after another V8

The crates' are read from the crates themselves, as `cargo metadata` has
them for TARGET, so nothing here lists them. What a crate doesn't say is
kept in `resources/licenses/`: the texts of what V8 is built with, which its
prebuilt library comes without, and a text for each license that some crate
names and has no file of.

`write` fails when a crate's license has no text, or isn't one of `ALLOWED`:
someone has to read it before anyone downloads it.

Standard library only, and of Python 3.10, which the Linux runner that builds
the download has.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import re
import subprocess
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KEPT = ROOT / "resources" / "licenses"

# The licenses a crate may have, any of those it offers. MPL 2.0 wants the
# source to be found, which each crate's entry says where.
ALLOWED = {"0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0",
           "IJG", "ISC", "MIT", "MIT-0", "MPL-2.0", "Unicode-3.0", "Unlicense", "Zlib"}
# The files a crate has its license in. Not a source file of a like name.
LICENSE_FILE = re.compile(r"(licen[sc]e|copying|copyright|notice|unlicense)([-_.].*)?", re.IGNORECASE)
SOURCE_FILE = re.compile(r".*\.(rs|c|cc|cpp|h|py|js|toml|json)", re.IGNORECASE)

# A license that something is offered under and machopo doesn't take it under:
# zstd is under the BSD license or GPL 2.
NOT_TAKEN = {("zstd-sys", "zstd/COPYING")}

# What V8's prebuilt library has in it, by the submodule of the fork it is
# (a folder of `v8` for V8's own `third_party`), and the files that hold its
# license there. As `llvm-ar t` lists the library's objects, and the headers
# those include.
V8_PARTS = {
    "v8": ["LICENSE", "LICENSE.v8", "LICENSE.fdlibm", "LICENSE.strongtalk"]
          + [f"third_party/{name}/LICENSE" for name in ("disarm", "fadec", "fp16", "inspector_protocol", "rapidhash-v8",
                                                        "siphash", "utf8-decoder", "v8/builtins", "v8/codegen",
                                                        "valgrind", "vtune")],
    "third_party/abseil-cpp": ["LICENSE"],
    "third_party/dragonbox/src": ["LICENSE-Apache2-LLVM", "LICENSE-Boost"],
    "third_party/fast_float/src": ["LICENSE-MIT"],
    "third_party/fp16/src": ["LICENSE"],
    "third_party/highway/src": ["LICENSE"],
    "third_party/icu": ["LICENSE"],
    "third_party/libc++/src": ["LICENSE.TXT"],
    "third_party/libc++abi/src": ["LICENSE.TXT"],
    "third_party/libunwind/src": ["LICENSE.TXT"],
    "third_party/llvm-libc/src": ["LICENSE.TXT"],
    "third_party/perfetto": ["LICENSE"],
    "third_party/simdutf": ["LICENSE"],
    "third_party/zlib": ["LICENSE"],
}


def choices(expression: str) -> list[set[str]]:
    """The sets of licenses that satisfy an SPDX expression (`A OR B` is two
    sets, `A AND B` one of two), old Cargo's `A/B` too."""
    tokens = re.findall(r"\(|\)|[^\s()]+", expression.replace("/", " OR "))
    at = 0

    def term() -> list[set[str]]:
        nonlocal at
        if at < len(tokens) and tokens[at] == "(":
            at += 1
            found = either()
            if at >= len(tokens) or tokens[at] != ")":
                raise ValueError(f"no license expression: {expression!r}")
            at += 1
            return found
        if at >= len(tokens) or tokens[at] in ("AND", "OR", "WITH", ")"):
            raise ValueError(f"no license expression: {expression!r}")
        name = tokens[at]
        at += 1
        if at + 1 < len(tokens) and tokens[at] == "WITH":
            name += f" WITH {tokens[at + 1]}"
            at += 2
        return [{name}]

    def both() -> list[set[str]]:
        nonlocal at
        found = term()
        while at < len(tokens) and tokens[at] == "AND":
            at += 1
            found = [left | right for right in term() for left in found]
        return found

    def either() -> list[set[str]]:
        nonlocal at
        found = both()
        while at < len(tokens) and tokens[at] == "OR":
            at += 1
            found += both()
        return found

    found = either()
    if at != len(tokens):
        raise ValueError(f"no license expression: {expression!r}")
    return found


def chosen(expression: str) -> set[str]:
    """The licenses machopo takes a crate under: the first choice that is all
    allowed. `ValueError` if there is none."""
    for licenses in choices(expression):
        if licenses <= ALLOWED:
            return licenses
    raise ValueError(f"{expression}: not a license machopo is given out with")


def linked(metadata: dict, root: str) -> list[dict]:
    """The packages that end up in `root`'s executable: what it depends on
    but for tests and build scripts, machopo's own crates aside."""
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    start = next(id for id, package in packages.items() if package["name"] == root and package["source"] is None)
    seen, todo = set(), [start]
    while todo:
        id = todo.pop()
        if id not in seen:
            seen.add(id)
            todo += [dep["pkg"] for dep in nodes[id]["deps"] if any(kind["kind"] is None for kind in dep["dep_kinds"])]
    found = [packages[id] for id in seen if packages[id]["source"] is not None]
    return sorted(found, key=lambda package: (package["name"], package["version"]))


def files_of(folder: Path) -> list[Path]:
    """The license files of the crate in `folder`, those of the C it carries
    too, wherever they are in it."""
    found = []
    for at, folders, names in os.walk(folder):
        folders.sort()
        found += [Path(at) / name for name in sorted(names)
                  if LICENSE_FILE.fullmatch(name) and not SOURCE_FILE.fullmatch(name)]
    return found


def read(path: Path) -> str:
    return path.read_bytes().decode("utf-8", errors="replace").replace("\r\n", "\n").strip("\n")


def crate_entry(package: dict) -> str:
    """What is written of one crate. `ValueError` if its license isn't known
    or has no text."""
    name = f"{package['name']} {package['version']}"
    if not package["license"]:
        raise ValueError(f"{name}: names no license")
    try:
        licenses = chosen(package["license"])
    except ValueError as error:
        raise ValueError(f"{name}: {error}") from None
    folder = Path(package["manifest_path"]).parent
    texts = [(path.relative_to(folder).as_posix(), read(path)) for path in files_of(folder)]
    texts = [(where, text) for where, text in texts if (package["name"], where) not in NOT_TAKEN]
    if not any("/" not in where for where, _ in texts):
        # It says which license it has and leaves the text out.
        for license in sorted(licenses):
            kept = KEPT / "spdx" / f"{license.replace(' ', '-')}.txt"
            if not kept.is_file():
                raise ValueError(f"{name}: has no license file, and {kept.relative_to(ROOT).as_posix()} isn't there")
            authors = ", ".join(package.get("authors") or []) or f"the authors of {package['name']}"
            texts.append((license, read(kept).replace("<copyright holders>", authors)))
    source = package["repository"] or f"https://crates.io/crates/{package['name']}"
    lines = [name, f"License: {package['license']}", f"Source: {source}"]
    if package["source"].startswith("registry+"):
        lines.append(f"Source as built: https://crates.io/crates/{package['name']}/{package['version']}")
    else:
        lines.append(f"Source as built: {package['source'].removeprefix('git+')}")
    return "\n".join(lines) + "".join(f"\n\n--- {where} ---\n\n{text}" for where, text in texts)


def crates(packages: list[dict]) -> str:
    """All the crates', one after the other. `ValueError` names every one
    that can't be written, not the first alone."""
    entries, wrong = [], []
    for package in packages:
        try:
            entries.append(crate_entry(package))
        except ValueError as error:
            wrong.append(str(error))
    if wrong:
        raise ValueError("\n".join(wrong))
    rule = "\n\n" + "=" * 78 + "\n\n"
    return rule.join(["The Rust crates in machopo, and the license of each."] + entries) + "\n"


def v8_version() -> str:
    """The version of rusty_v8 that machopo is built with."""
    lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
    return re.search(r'^name = "v8"\nversion = "(.+)"$', lock, re.MULTILINE)[1]


def v8() -> str:
    """V8's and what it is built with. `ValueError` if the kept ones are
    another V8's."""
    folder = KEPT / "v8"
    kept = (folder / "VERSION").read_text(encoding="utf-8").strip()
    if kept != v8_version():
        raise ValueError(f"resources/licenses/v8 is of V8 {kept}, not {v8_version()}: "
                         "run `python3 scripts/licenses.py v8`")
    rule = "\n\n" + "=" * 78 + "\n\n"
    texts = [f"{path.stem}\n\n{read(path)}" for path in sorted(folder.glob("*.txt"))]
    return rule.join([f"V8 (rusty_v8 {kept}) and what it is built with."] + texts) + "\n"


def write(target: str, folder: Path) -> None:
    """Every license but those of what a build unpacks (FFmpeg, ANGLE), which
    `dist.py` has the place of."""
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
        cwd=ROOT, check=True, capture_output=True).stdout)
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], cwd=ROOT, check=True, capture_output=True, text=True)
    library = Path(sysroot.stdout.strip()) / "share" / "doc" / "rust" / "COPYRIGHT-library.html"
    texts = {
        "machopo-LICENSE-APACHE.txt": read(ROOT / "LICENSE-APACHE") + "\n",
        "machopo-LICENSE-MIT.txt": read(ROOT / "LICENSE-MIT") + "\n",
        "Rust-crates.txt": crates(linked(metadata, "shell")),
        "Rust-standard-library.html": read(library) + "\n",
        "V8.txt": v8(),
        "Lato-font.txt": read(ROOT / "resources" / "test_fonts" / "Lato-OFL.txt") + "\n",
        "Noto-Emoji-icon.txt": read(ROOT / "resources" / "icon" / "Noto-Emoji-OFL.txt") + "\n",
    }
    folder.mkdir(parents=True, exist_ok=True)
    for name, text in texts.items():
        (folder / name).write_text(text, encoding="utf-8", newline="\n")


def _fetch(url: str) -> bytes:
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "licenses.py"}), timeout=60) as reply:
        return reply.read()


def cmd_v8(_: argparse.Namespace) -> int:
    """Reads the texts at the commits the fork's release was built from."""
    fork = "wusyong/rusty_v8"
    manifest = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    rev = re.search(r'^v8 = \{.*\brev = "(\w+)"', manifest, re.MULTILINE)[1]
    tag = _fetch(f"https://raw.githubusercontent.com/{fork}/{rev}/machopo-prebuilt-tag").decode().strip()
    tree = json.loads(_fetch(f"https://api.github.com/repos/{fork}/git/trees/{tag}?recursive=1"))
    commits = {entry["path"]: entry["sha"] for entry in tree["tree"] if entry["type"] == "commit"}
    modules = _fetch(f"https://raw.githubusercontent.com/{fork}/{tag}/.gitmodules").decode()
    urls = {}
    for module in modules.split("[submodule ")[1:]:
        said = dict(re.findall(r"^\s*(\w+) = (\S+)", module, re.MULTILINE))
        urls[said["path"]] = said["url"]
    texts = {}
    for part, names in V8_PARTS.items():
        repository, commit = urls[part].removesuffix(".git"), commits[part]
        for name in names:
            if repository.startswith("https://github.com/"):
                data = _fetch(f"{repository.replace('github.com', 'raw.githubusercontent.com')}/{commit}/{name}")
            else:
                data = base64.b64decode(_fetch(f"{repository}/+/{commit}/{name}?format=TEXT"))
            if part == "v8":
                called = "v8" if "/" not in name else f"v8-{Path(name).parent.as_posix().removeprefix('third_party/')}"
            else:
                called = part.removeprefix("third_party/").removesuffix("/src")
            suffix = Path(name).name.removeprefix("LICENSE").removesuffix(".TXT")
            file = f"{called.replace('/', '-')}{suffix.replace('.', '-')}.txt"
            text = re.sub(r"[ \t\r]+\n", "\n", data.decode("utf-8", errors="replace") + "\n")
            texts[file] = text.strip("\n") + "\n"
            print(f"{file}: {repository} {commit[:12]} {name}")
    # All of them are there: only now the old ones go.
    folder = KEPT / "v8"
    folder.mkdir(parents=True, exist_ok=True)
    for old in folder.glob("*.txt"):
        old.unlink()
    for file, text in texts.items():
        (folder / file).write_text(text, encoding="utf-8", newline="\n")
    (folder / "VERSION").write_text(f"{v8_version()}\n", encoding="utf-8", newline="\n")
    return 0


def cmd_write(args: argparse.Namespace) -> int:
    try:
        write(args.target, args.folder)
    except ValueError as error:
        print(f"FAILED:\n{error}")
        return 1
    for path in sorted(args.folder.iterdir()):
        print(f"{path.name}: {path.stat().st_size:,} bytes")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    write_parser = sub.add_parser("write", help="writes the licenses of what is in machopo for TARGET")
    write_parser.add_argument("target")
    write_parser.add_argument("folder", type=Path)
    write_parser.set_defaults(run=cmd_write)
    sub.add_parser("v8", help="reads V8's licenses again").set_defaults(run=cmd_v8)
    args = parser.parse_args()
    return args.run(args)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.exit(main())

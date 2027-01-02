#!/usr/bin/env python3
"""The machopo that is built for people to download (`nightly-release.yml`
builds it every day):

    python3 scripts/dist.py package         # what this platform's people download, into target/dist/
    python3 scripts/dist.py installer FILE.zip  # the installer that has what Windows's .zip has
    python3 scripts/dist.py smoke FILE      # whether that, or an executable, runs at all
    python3 scripts/dist.py sign FILE.dmg   # signs macOS's as ours, and has Apple check it
    python3 scripts/dist.py sources         # the source it was built from, into target/dist/

`package` builds machopo as it is measured (the `perf` profile), without its
debug info, and puts what it needs and every license beside it: a `.dmg` with
`Machopo.app` on macOS, a `.zip` on Windows, a `.tar.gz` on Linux.
`MACHOPO_NIGHTLY` (a day) and `MACHOPO_COMMIT` in the environment are what it
then says it is.

`installer` puts a `.zip` that `package` made into an installer beside it, with
Inno Setup, which it downloads once: the two have the same files. What it does
on the machine it is run on is in `resources/windows/installer.iss`.

`smoke` unpacks a download first, and starts the machopo in it, with what it
came with rather than what is in `target/`. It has its sandboxes and its GPU
process, as its users have it, but no window (`--headless`), and opens a page
of JS and one whose script is WebAssembly. It says what the pages hold and
what was drawn, rather than that there was a screenshot: one of a page whose
renderer crashed is a fine screenshot, of "This page crashed". Of an installer
it says more: that it installs what the `.zip` beside it has, leaves a machopo
that is open alone, replaces the one before, and removes all it installed. It
doesn't try one where machopo is installed already, which would be replaced.

`sign` puts our signature (a Developer ID) in place of no one's on the
`Machopo.app` in a `.dmg`, has Apple notarize it, and only then writes it
over the one it was given. What it needs is in the environment (`SIGNING`
below), for this command alone: nothing that builds or tries machopo is to be
given it.

`sources` packs machopo's and our FFmpeg's, which the LGPL has us give out in
the place the downloads are given out in.

Standard library only, and of Python 3.10, which the Linux runner that builds
the download has. Exits non-zero on failure.
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import hashlib
import json
import os
import plistlib
import queue
import re
import secrets
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import typing
import urllib.parse
import zipfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "scripts" / "bench"), str(ROOT / "scripts")]

import common  # noqa: E402  (scripts/bench/common.py)
import licenses  # noqa: E402  (scripts/licenses.py)

# What each step waits at most, seconds: far longer than any takes, on a
# runner with neither a GPU nor much of a CPU too.
LIMIT = 60

# The page of JS: nothing but its color.
COLOR = (0, 160, 64)
JS_PAGE = "data:text/html," + urllib.parse.quote(
    "<!DOCTYPE html><style>html{background:#%02x%02x%02x}</style>" % COLOR)
# A loop that V8 compiles as it runs, and a WebAssembly module that adds:
# both need memory that can be written and run, which a signature without
# the right entitlements takes away on macOS.
TIMES = 5_000_000
ADDS = bytes([0, 97, 115, 109, 1, 0, 0, 0, 1, 7, 1, 96, 2, 127, 127, 1, 127, 3, 2, 1, 0, 7, 7, 1, 3, 97, 100, 100,
              0, 0, 10, 9, 1, 7, 0, 32, 0, 32, 1, 106, 11])
SCRIPT = f"""(() => {{
  const sum = (n) => {{ let s = 0; for (let i = 0; i < n; i++) s = (s + i * 7) % 1000003; return s; }};
  let last = 0;
  for (let i = 0; i < 10; i++) last = sum({TIMES});
  const module = new WebAssembly.Module(new Uint8Array({list(ADDS)}));
  return [last, new WebAssembly.Instance(module).exports.add(2, 3)];
}})()"""
ANSWER = [7 * TIMES * (TIMES - 1) // 2 % 1000003, 5]

# The page whose script is WebAssembly, and the text the script adds to it.
WASM_PAGE = ROOT / "tests" / "scenarios" / "pages" / "wasm-hello.html"
WASM_TEXT = "hello from wasm"

# What `canPlayType()` is asked. The first two machopo decodes itself; the
# others are the system's to decode, and not every system can.
OWN_MEDIA = ['video/webm; codecs="vp9"', 'audio/webm; codecs="opus"']
SYSTEM_MEDIA = {"H.264": 'video/mp4; codecs="avc1.42E01E"', "AAC": 'audio/mp4; codecs="mp4a.40.2"'}
MEDIA_SCRIPT = f"""(() => {{
  const video = document.createElement("video");
  return {json.dumps(OWN_MEDIA + list(SYSTEM_MEDIA.values()))}.map((type) => video.canPlayType(type));
}})()"""

OUT = ROOT / "target" / "dist"
RESOURCES = ROOT / "resources"
# What each platform's file is named: with no date in it, so that a link to
# the newest never changes.
ARCHIVES = {"aarch64-apple-darwin": "machopo-aarch64-apple-darwin.dmg",
            "x86_64-pc-windows-msvc": "machopo-x86_64-pc-windows-msvc.zip",
            "x86_64-unknown-linux-gnu": "machopo-x86_64-unknown-linux-gnu.tar.gz"}
# What macOS lets `Machopo.app` do that its hardened runtime doesn't.
ENTITLEMENTS = RESOURCES / "macos" / "machopo.entitlements"
# What `sign` reads in the environment: the certificate with its key (a
# `.p12`, in Base64) and that file's password; and a key of App Store
# Connect's API (the text of its `.p8`), its ID and its issuer's, which is who
# asks Apple to notarize.
SIGNING = ["MACHOPO_SIGNING_CERTIFICATE", "MACHOPO_SIGNING_PASSWORD",
           "MACHOPO_NOTARY_KEY", "MACHOPO_NOTARY_KEY_ID", "MACHOPO_NOTARY_ISSUER"]
# What the Windows executable needs that Windows doesn't have: Microsoft's C
# runtime, which it lets anyone give out with their program.
WINDOWS_RUNTIME = ["vcruntime140.dll", "vcruntime140_1.dll"]
# The installer that is made of Windows's download, and what makes it: Inno
# Setup's own installer, which is of the version the .iss is written for and
# has the messages in every language machopo has.
SETUP = "machopo-x86_64-pc-windows-msvc-setup.exe"
INNO_SETUP = "https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe"
INNO_SETUP_SHA256 = "8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0"
# What an installer made by Inno Setup, and its uninstaller, are told to run
# unseen and unasked, and the exit code of one that leaves all as it was.
UNSEEN = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]
CANT_PROCEED = 7
# What it installs is named, in the Start menu and to Windows.
APP = "Machopo Nightly"
# Our FFmpeg's source, at a tag, and what a source must have for README.txt
# to be right about it: how to build it, and with what.
GREMPREG = "https://github.com/machopo/grempreg/archive/refs/tags/"
SOURCES = {"machopo-source.tar.gz": ["Cargo.lock", "README.md", "crates/media_ffmpeg/build.rs"],
           "grempreg-source.tar.gz": ["COPYING.LGPLv2.1", "README.machopo.md", "configure"]}


def first_row(png: bytes) -> list[tuple[int, ...]]:
    """The pixels of the first row of `png` (8 bits a channel, RGB or RGBA,
    not interlaced: what machopo's screenshots are), without their alpha."""
    if png[:8] != b"\x89PNG\r\n\x1a\n":
        raise RuntimeError("the screenshot isn't a PNG")
    at, header, data = 8, b"", b""
    while at + 8 <= len(png):
        length, kind = struct.unpack(">I4s", png[at:at + 8])
        body = png[at + 8:at + 8 + length]
        if kind == b"IHDR":
            header = body
        elif kind == b"IDAT":
            data += body
        at += length + 12
    width, _, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", header)
    if depth != 8 or color not in (2, 6) or interlace:
        raise RuntimeError(f"the screenshot is a PNG of another kind (depth {depth}, color type {color})")
    channels = 3 if color == 2 else 4
    row = zlib.decompressobj().decompress(data, 1 + width * channels)
    filtered, values = row[0], bytearray(row[1:])
    # Above the first row there is nothing, so what a filter adds is what is
    # to the left (Sub, Paeth), half of it (Average), or nothing (None, Up).
    for i in range(channels, len(values)):
        left = values[i - channels]
        values[i] = (values[i] + {1: left, 3: left // 2, 4: left}.get(filtered, 0)) & 0xFF
    return [tuple(values[i:i + 3]) for i in range(0, len(values), channels)]


def no_crash(pipe) -> None:
    """Fails if a renderer has crashed since this was last asked
    (`Target.targetCrashed`), or the browser has ended."""
    while True:
        try:
            event = pipe.events.get_nowait()
        except queue.Empty:
            return
        if event is None:
            raise RuntimeError("machopo has ended")
        if event.get("method") == "Target.targetCrashed":
            how = event.get("params", {})
            raise RuntimeError(f"a renderer crashed ({how.get('status')}, {how.get('errorCode')})")


def until(pipe, what: str, holds: typing.Callable[[], typing.Any], limit: float = LIMIT) -> None:
    """Asks `holds` until it does; fails when a renderer crashes meanwhile,
    or after `limit` seconds."""
    deadline = time.monotonic() + limit
    while True:
        no_crash(pipe)
        if holds():
            return
        if time.monotonic() > deadline:
            raise RuntimeError(f"{what}: not in {limit} seconds")
        time.sleep(0.05)


def gpu_process(pipe) -> int | None:
    """The GPU process's id; `None` where Viz is machopo's own threads."""
    processes = pipe.call("SystemInfo.getProcessInfo")["processInfo"]
    return next((process["id"] for process in processes if process["type"] == "GPU"), None)


def smoke(pipe, limit: float = LIMIT) -> list[str]:
    """What the machopo behind `pipe` did right, a line each; `RuntimeError`
    at the first thing it doesn't."""
    version = pipe.call("Browser.getVersion")
    commit = os.environ.get("MACHOPO_COMMIT", "")
    if commit not in version["revision"]:
        raise RuntimeError(f"it is of the commit {version['revision']!r}, not {commit}")
    done = [f"runs: {version['product']}{version['revision']}"]
    pipe.call("Target.setDiscoverTargets", {"discover": True})

    session = pipe.navigate(JS_PAGE)
    until(pipe, "the page of JS loads",
          lambda: pipe.evaluate("location.protocol + document.readyState", session) == "data:complete", limit)
    answer = pipe.evaluate(SCRIPT, session)
    if answer != ANSWER:
        raise RuntimeError(f"JS and WebAssembly answer {answer}, not {ANSWER}")
    done.append("runs JS and WebAssembly, compiled")

    plays = pipe.evaluate(MEDIA_SCRIPT, session)
    own, system = plays[:len(OWN_MEDIA)], dict(zip(SYSTEM_MEDIA, plays[len(OWN_MEDIA):]))
    if not all(own):
        raise RuntimeError(f"it can't play what it decodes itself: {dict(zip(OWN_MEDIA, own))}")
    said = ", ".join(f"{name}: {'yes' if answer else 'no'}" for name, answer in system.items())
    done.append(f"plays VP9 and Opus; what the system decodes: {said}")

    def drawn() -> bool:
        shot = pipe.call("Page.captureScreenshot", {}, session, timeout=limit)["data"]
        return set(first_row(base64.b64decode(shot))) == {COLOR}

    until(pipe, "the page of JS is drawn", drawn, limit)
    gpu = gpu_process(pipe)
    done.append(f"draws, in {'a GPU process' if gpu is not None else 'its own process (no GPU process)'}")

    session = pipe.navigate(WASM_PAGE.as_uri())
    until(pipe, "the script that is WebAssembly adds its text",
          lambda: WASM_TEXT in json.dumps(pipe.call("DOM.getDocument", {"depth": -1}, session)), limit)
    done.append("runs a script that is WebAssembly")

    now = gpu_process(pipe)
    if now != gpu:
        raise RuntimeError(f"the GPU process was {gpu} and is {now}: it ended meanwhile")
    no_crash(pipe)
    return done


class Built(typing.NamedTuple):
    """What cargo built: machopo, and the folders with the libraries that it
    is linked with, by the crate whose build script unpacked them there."""
    executable: Path
    unpacked: dict[str, Path]


def built_from(messages: str) -> Built:
    """Reads what `cargo build --message-format=json` says."""
    executable, unpacked = None, {}
    for line in messages.splitlines():
        message = json.loads(line) if line.startswith("{") else {}
        if message.get("reason") == "compiler-artifact" and message["target"]["name"] == "machopo":
            executable = message["executable"] and Path(message["executable"])
        elif message.get("reason") == "build-script-executed":
            # `path+file:///…/crates/media_ffmpeg#0.0.1`
            crate = re.search(r"/crates/(\w+)#", message["package_id"])
            if crate:
                unpacked[crate[1]] = Path(message["out_dir"])
    if executable is None:
        raise RuntimeError("cargo built no machopo")
    return Built(executable, unpacked)


def build() -> Built:
    command = ["cargo", "build", "--locked", "--profile", "perf", "-p", "shell", "--bin", "machopo",
               "--message-format=json-render-diagnostics"]
    result = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, encoding="utf-8")
    if result.returncode:
        raise RuntimeError("machopo doesn't build")
    return built_from(result.stdout)


def host() -> str:
    said = subprocess.run(["rustc", "-vV"], cwd=ROOT, check=True, capture_output=True, text=True).stdout
    return re.search(r"^host: (\S+)$", said, re.MULTILINE)[1]


def check_version(said: str, day: str, commit: str) -> str:
    """What `machopo --version` said, if it is the one to pack: of `day` and
    `commit`, where they are given."""
    said = said.strip()
    if not re.fullmatch(r"machopo \S+( \(.+\))?", said):
        raise RuntimeError(f"`machopo --version` says {said!r}")
    for expected in (f"nightly {day}" if day else "", commit):
        if expected not in said:
            raise RuntimeError(f"it was built as {said!r}, without {expected!r}")
    return said


def grempreg_tag() -> str:
    """The release of our FFmpeg that machopo is linked with."""
    pinned = (ROOT / "crates" / "media_ffmpeg" / "grempreg.txt").read_text(encoding="utf-8")
    return re.search(r"^tag (\S+)$", pinned, re.MULTILINE)[1]


def read_me(version: str, target: str) -> str:
    """What is written beside machopo, in words."""
    ffmpeg = grempreg_tag()
    platform = {
        "aarch64-apple-darwin": "A Mac with Apple silicon. It is built for macOS 11 or later, and tried on 15.",
        "x86_64-pc-windows-msvc": "Windows 11 (x86-64). Before 24H2, a console window opens with it. The two DLLs\n"
                                  "beside machopo.exe are Microsoft's C runtime, which it needs.",
        "x86_64-unknown-linux-gnu": "x86-64, glibc 2.35 or later, a Wayland desktop, and the system's\n"
                                    "libasound, libfontconfig and libgcc_s. H.264 and AAC need FFmpeg's\n"
                                    "libavcodec, version 60 or later, from your distribution.",
    }[target]
    where = ("in `Machopo.app`, in `Contents/Resources/licenses`" if target.endswith("darwin")
             else "in the folder `licenses`")
    return f"""{version}

An experimental web browser: https://machopo.org

It is built every day from what its developers have that day, and tried only
for whether it runs. Don't use it as your main browser.


What it needs

{platform}

Only one machopo runs at a time: started again, it ends at once, saying so in
the terminal it was started in, if it was. For another at the same time, give
that one a folder of its own with --user-data-dir.


Licenses

machopo is under the MIT license or Apache 2.0, as you choose. The licenses of
all that is in it are {where}.

machopo contains the VP9 and Opus decoders of FFmpeg (https://ffmpeg.org), which
is under the GNU Lesser General Public License, version 2.1 or later
(FFmpeg-LGPL-2.1.txt there). You may change FFmpeg and use machopo with yours:

  1. Get the source of our build of it, github.com/machopo/grempreg at the tag
     {ffmpeg}, change it, and build it as its README.machopo.md says.
  2. Get machopo's source, github.com/machopo/machopo at the commit above.
  3. Build machopo with GREMPREG_DIR set to the folder your FFmpeg is in:
     cargo build --profile perf -p shell --bin machopo

Both are also with the release this file came from, as they were for it.
"""


def write_licenses(folder: Path, target: str, built: Built) -> None:
    """Every license there is something of in machopo. Fails without one."""
    licenses.write(target, folder)
    ffmpeg, angle = built.unpacked["media_ffmpeg"] / "grempreg", built.unpacked["gl_angle"] / "mangle"
    for source, name in ((ffmpeg / "COPYING.LGPLv2.1", "FFmpeg-LGPL-2.1.txt"), (ffmpeg / "LICENSE.md", "FFmpeg.md"),
                         (angle / "LICENSES.txt", "ANGLE.txt")):
        if not source.is_file() or source.stat().st_size == 0:
            raise RuntimeError(f"no license at {source}")
        shutil.copyfile(source, folder / name)


def info_plist(said: str, day: str) -> dict:
    """What macOS reads in `Machopo.app`, of the machopo whose `--version`
    said `said`."""
    version = said.split()[1]
    return {
        "CFBundleDevelopmentRegion": "en",
        "CFBundleDisplayName": "Machopo",
        "CFBundleExecutable": "machopo",
        "CFBundleIconFile": "machopo",
        "CFBundleIdentifier": "org.machopo.machopo",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleName": "Machopo",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        # Three numbers at most, each day's more than the last's.
        "CFBundleVersion": day.replace("-", ".") or version,
        "LSApplicationCategoryType": "public.app-category.web-browser",
        "LSMinimumSystemVersion": "11.0",
        "NSHighResolutionCapable": True,
        "NSPrincipalClass": "NSApplication",
        "NSSupportsAutomaticGraphicsSwitching": True,
    }


def run(command: list[str | Path]) -> None:
    subprocess.run([str(part) for part in command], check=True)


def quietly(command: list[str | Path]) -> str:
    """What a command says, where a secret is part of it: when it fails, it is
    named, but not written out as `run`'s is."""
    result = subprocess.run([str(part) for part in command], capture_output=True, encoding="utf-8", errors="replace")
    if result.returncode:
        raise RuntimeError(f"`{command[0]} {command[1]}` failed: {result.stderr.strip()}")
    return result.stdout


def sign_app(app: Path, identity: str = "-") -> None:
    """Signs `Machopo.app` as who `identity` is, or as no one: Apple silicon
    runs nothing without a signature."""
    # The hardened runtime is what Apple asks of what it notarizes. No one's
    # has it too, so that what is tried after a build is held to the same.
    run(["codesign", "--force", "--options", "runtime", "--entitlements", ENTITLEMENTS,
         "--timestamp=none" if identity == "-" else "--timestamp", "--sign", identity, app])
    run(["codesign", "--verify", "--strict", "--verbose=2", app])


def pack_dmg(stage: Path, archive: Path) -> None:
    """Packs the `Machopo.app` in `stage`, with what is seen beside it."""
    os.symlink("/Applications", stage / "Applications")
    shutil.copyfile(stage / "Machopo.app" / "Contents" / "Resources" / "README.txt", stage / "README.txt")
    run(["hdiutil", "create", "-volname", "Machopo", "-srcfolder", stage, "-format", "UDZO", "-ov", archive])


@contextlib.contextmanager
def signing_keychain(folder: Path, certificate: bytes, password: str) -> typing.Iterator[str]:
    """The identity `codesign` knows `certificate` by, for as long as it is in
    a keychain: one of its own in `folder`, deleted at the end with the key."""
    keychain, file, unlocks = folder / "signing.keychain-db", folder / "certificate.p12", secrets.token_hex(16)
    listed = re.findall(r'"(.+)"', quietly(["security", "list-keychains", "-d", "user"]))
    quietly(["security", "create-keychain", "-p", unlocks, keychain])
    try:
        # `codesign` finds a key only in the keychains that are listed.
        quietly(["security", "list-keychains", "-d", "user", "-s", keychain, *listed])
        # With no options: it doesn't lock itself after a while.
        quietly(["security", "set-keychain-settings", keychain])
        quietly(["security", "unlock-keychain", "-p", unlocks, keychain])
        file.write_bytes(certificate)
        quietly(["security", "import", file, "-f", "pkcs12", "-k", keychain, "-P", password,
                 "-T", "/usr/bin/codesign"])
        # Else macOS asks, in a window, whether `codesign` may use the key.
        quietly(["security", "set-key-partition-list", "-S", "apple-tool:,apple:", "-s", "-k", unlocks, keychain])
        # `-v`: those that are valid today.
        said = quietly(["security", "find-identity", "-v", "-p", "codesigning", keychain])
        found = re.findall(r'\b([0-9A-F]{40}) "Developer ID Application: ', said)
        if len(found) != 1:
            raise RuntimeError(f"the certificate has {len(found)} valid Developer ID Application identities, not one")
        yield found[0]
    finally:
        file.unlink(missing_ok=True)
        quietly(["security", "delete-keychain", keychain])
        quietly(["security", "list-keychains", "-d", "user", "-s", *listed])


def notarize(dmg: Path, folder: Path, key: str, key_id: str, issuer: str) -> None:
    """Has Apple check `dmg` and what is in it, and puts its answer in the
    file, where Gatekeeper finds it without a network."""
    file = folder / "notary.p8"
    who = ["--key", file, "--key-id", key_id, "--issuer", issuer]
    try:
        file.write_text(key, encoding="utf-8", newline="\n")
        # Most take minutes. Its answer is read, whatever it exits with.
        command = ["xcrun", "notarytool", "submit", dmg, *who, "--wait", "--timeout", "1h", "--output-format", "json"]
        result = subprocess.run([str(part) for part in command], capture_output=True, encoding="utf-8",
                                errors="replace")
        try:
            answer = json.loads(result.stdout)
        except ValueError:
            raise RuntimeError(f"no answer of Apple's: {result.stderr.strip()}") from None
        status = answer.get("status")
        if status in ("Invalid", "Rejected"):
            print(quietly(["xcrun", "notarytool", "log", answer["id"], *who]))
        if status != "Accepted":
            raise RuntimeError(f"Apple hasn't accepted it: {status} ({answer.get('message')})")
    finally:
        file.unlink(missing_ok=True)
    run(["xcrun", "stapler", "staple", dmg])


def pack_macos(stage: Path, archive: Path, built: Built, version: str, day: str) -> None:
    app = stage / "Machopo.app" / "Contents"
    (app / "MacOS").mkdir(parents=True)
    (app / "Resources").mkdir()
    shutil.copy(built.executable, app / "MacOS" / "machopo")
    # Its debug info alone: a panic's backtrace names the functions still.
    run(["strip", "-S", app / "MacOS" / "machopo"])
    shutil.copyfile(RESOURCES / "icon" / "machopo.icns", app / "Resources" / "machopo.icns")
    for name in ("licenses", "README.txt"):
        shutil.move(stage / name, app / "Resources" / name)
    (app / "Info.plist").write_bytes(plistlib.dumps(info_plist(version, day)))
    sign_app(app.parent)
    pack_dmg(stage, archive)


def check_runtime(executable: bytes) -> None:
    """Whether what is packed with it is what it needs of Visual Studio's
    libraries. The runners have all of them, so trying it there doesn't say."""
    named = re.findall(rb"\b(?:vcruntime|msvcp|concrt|vccorlib|vcomp)\w*\.dll", executable, re.IGNORECASE)
    needs = {name.decode().lower() for name in named}
    if needs != set(WINDOWS_RUNTIME):
        raise RuntimeError(f"machopo.exe needs {sorted(needs)}, and {WINDOWS_RUNTIME} are packed")


def newest(found: list[Path]) -> Path:
    """The folder of the newest C runtime, of the DLLs found in
    `VC/Redist/MSVC/<version>/x64/Microsoft.VC<toolset>.CRT/`: a newer one
    runs what was built for an older one, not the other way."""
    def version(path: Path) -> list[int]:
        return [int(part) for part in path.parents[2].name.split(".") if part.isdigit()]

    if not found:
        raise RuntimeError("Visual Studio has no C runtime to give out")
    return max(found, key=version).parent


def windows_runtime() -> Path:
    """The folder Visual Studio has Microsoft's C runtime in, to give out."""
    vswhere = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
    said = subprocess.run([str(vswhere), "-latest", "-products", "*", "-utf8", "-find",
                           r"VC\Redist\MSVC\**\x64\Microsoft.VC*.CRT\vcruntime140_1.dll"],
                          check=True, capture_output=True, encoding="utf-8").stdout
    return newest([Path(line) for line in said.splitlines()])


def windows_resources(executable: Path) -> set[int]:
    """The types of resource (`RT_ICON` is 3) that Windows finds in it."""
    import ctypes
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.LoadLibraryExW.restype = ctypes.c_void_p
    module = kernel32.LoadLibraryExW(str(executable), None, 0x22)  # as an image of data
    if not module:
        raise ctypes.WinError(ctypes.get_last_error())
    kernel32.FindResourceW.restype = ctypes.c_void_p
    kernel32.FindResourceW.argtypes = [ctypes.c_void_p] * 3
    found = {kind for kind in (3, 14, 24) if kernel32.FindResourceW(module, 1, kind)}
    kernel32.FreeLibrary(ctypes.c_void_p(module))
    return found


def pack_windows(stage: Path, archive: Path, built: Built) -> None:
    # Its debug info is in a file of its own already.
    shutil.copy(built.executable, stage / "machopo.exe")
    if windows_resources(stage / "machopo.exe") != {3, 14, 24}:
        raise RuntimeError("machopo.exe is without its icon or its manifest")
    check_runtime(built.executable.read_bytes())
    runtime = windows_runtime()
    for name in WINDOWS_RUNTIME:
        shutil.copy(runtime / name, stage / name)
    zip_folder(stage, archive)
    # What names the functions in a crash's backtrace here.
    symbols = built.executable.with_suffix(".pdb")
    with zipfile.ZipFile(archive.with_name(f"{archive.stem}-symbols.zip"), "w", zipfile.ZIP_DEFLATED,
                         compresslevel=9) as file:
        file.write(symbols, "machopo.pdb")


def zip_folder(stage: Path, archive: Path) -> None:
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as file:
        for path in sorted(stage.rglob("*")):
            if path.is_file():
                file.write(path, Path("machopo") / path.relative_to(stage))


def pack_linux(stage: Path, archive: Path, built: Built) -> None:
    shutil.copy(built.executable, stage / "machopo")
    run(["strip", "--strip-debug", stage / "machopo"])
    shutil.copyfile(RESOURCES / "linux" / "machopo.desktop", stage / "machopo.desktop")
    for name in ("machopo.svg", "machopo.png"):
        shutil.copyfile(RESOURCES / "icon" / name, stage / name)
    tar_folder(stage, archive)


def tar_folder(stage: Path, archive: Path) -> None:
    def nobodys(entry: tarfile.TarInfo) -> tarfile.TarInfo:
        """Not whoever packed it, whom nobody else's system knows; and the
        executable runs, wherever it was packed."""
        entry.uid = entry.gid = 0
        entry.uname = entry.gname = "root"
        entry.mode = 0o755 if entry.isdir() or entry.name == "machopo/machopo" else 0o644
        return entry

    with tarfile.open(archive, "w:gz", compresslevel=9) as file:
        file.add(stage, "machopo", filter=nobodys)


def unpack(archive: Path, folder: Path) -> Path:
    """Unpacks a download as its people do; the machopo in it."""
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as file:
            file.extractall(folder)
        return folder / "machopo" / "machopo.exe"
    if archive.name.endswith(".tar.gz"):
        with tarfile.open(archive) as file:
            file.extractall(folder, filter="data")
        return folder / "machopo" / "machopo"
    if archive.suffix == ".dmg":
        disk = folder / "disk"
        disk.mkdir()
        run(["hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", disk, archive])
        try:
            # Off the disk image, as into Applications: `ditto` keeps what
            # the signature covers.
            run(["ditto", disk / "Machopo.app", folder / "Machopo.app"])
        finally:
            run(["hdiutil", "detach", disk])
        return folder / "Machopo.app" / "Contents" / "MacOS" / "machopo"
    raise RuntimeError(f"{archive.name}: no download of machopo")


def cmd_package(_: argparse.Namespace) -> int:
    target = host()
    if target not in ARCHIVES:
        print(f"nothing is packed for {target}")
        return 2
    day, commit = os.environ.get("MACHOPO_NIGHTLY", ""), os.environ.get("MACHOPO_COMMIT", "")
    try:
        built = build()
        said = subprocess.run([str(built.executable), "--version"], check=True, capture_output=True, text=True).stdout
        version = check_version(said, day, commit)
        OUT.mkdir(parents=True, exist_ok=True)
        archive = OUT / ARCHIVES[target]
        archive.unlink(missing_ok=True)
        with tempfile.TemporaryDirectory(dir=OUT) as folder:
            stage = Path(folder) / "machopo"
            stage.mkdir()
            (stage / "README.txt").write_text(read_me(version, target), encoding="utf-8", newline="\n")
            write_licenses(stage / "licenses", target, built)
            if target.endswith("darwin"):
                pack_macos(stage, archive, built, version, day)
            elif target.endswith("msvc"):
                pack_windows(stage, archive, built)
            else:
                pack_linux(stage, archive, built)
    except (RuntimeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"FAILED: {error}")
        return 1
    print(version)
    for path in sorted(OUT.glob("machopo-*")):
        print(f"{path.relative_to(ROOT).as_posix()}: {path.stat().st_size:,} bytes")
    return 0


def check_source(archive: Path) -> None:
    """Whether a source is all there: one folder, with what README.txt tells
    people to use of it."""
    with tarfile.open(archive) as file:
        names = {entry.name for entry in file if entry.isfile()}
    folders = {name.split("/")[0] for name in names}
    missing = [name for name in SOURCES[archive.name] if f"{min(folders, default='')}/{name}" not in names]
    if len(folders) != 1 or missing:
        raise RuntimeError(f"{archive.name} has the folders {sorted(folders)}, and not {missing}")


def cmd_sources(_: argparse.Namespace) -> int:
    commit = os.environ.get("MACHOPO_COMMIT", "")
    machopo, grempreg = (OUT / name for name in SOURCES)
    try:
        OUT.mkdir(parents=True, exist_ok=True)
        head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, check=True, capture_output=True,
                              text=True).stdout.strip()
        if not head.startswith(commit):
            raise RuntimeError(f"the source here is of {head}, not {commit}")
        run(["git", "-C", ROOT, "archive", "--format=tar.gz", f"--prefix=machopo-{head[:8]}/", "-o", machopo, "HEAD"])
        run(["curl", "--fail", "--silent", "--show-error", "--location", "--retry", "5", "--output", grempreg,
             f"{GREMPREG}{grempreg_tag()}.tar.gz"])
        for archive in (machopo, grempreg):
            check_source(archive)
            print(f"{archive.relative_to(ROOT).as_posix()}: {archive.stat().st_size:,} bytes")
    except (RuntimeError, OSError, tarfile.TarError, subprocess.CalledProcessError) as error:
        print(f"FAILED: {error}")
        return 1
    return 0


def inno_setup() -> Path:
    """Inno Setup's compiler, downloaded once, into `target/`: in its portable
    mode it leaves nothing elsewhere on the machine."""
    folder = ROOT / "target" / Path(INNO_SETUP).stem
    if not (folder / "ISCC.exe").is_file():
        folder.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=folder.parent) as name:
            setup, unpacked = Path(name) / "setup.exe", Path(name) / "unpacked"
            run(["curl", "--fail", "--silent", "--show-error", "--location", "--retry", "5", "--output", setup,
                 INNO_SETUP])
            check_inno_setup(setup.read_bytes())
            run([setup, "/PORTABLE=1", "/CURRENTUSER", *UNSEEN, f"/DIR={unpacked}"])
            # One that was cut short last time has no compiler.
            shutil.rmtree(folder, ignore_errors=True)
            unpacked.rename(folder)
    return folder / "ISCC.exe"


def check_inno_setup(setup: bytes) -> None:
    """Before it is run: it then writes every installer that we give out."""
    found = hashlib.sha256(setup).hexdigest()
    if found != INNO_SETUP_SHA256:
        raise RuntimeError(f"Inno Setup's hash is {found}, not {INNO_SETUP_SHA256}")


def installer_version(said: str) -> tuple[str, str]:
    """What the installer says it installs, and the same as four numbers, from
    what `machopo --version` said. Later days have the larger numbers."""
    found = re.search(r"\(nightly (\d{4})-(\d\d)-(\d\d), (\w+)\)", said)
    if not found:
        raise RuntimeError(f"{said.strip()!r} is no nightly: build it with MACHOPO_NIGHTLY and MACHOPO_COMMIT")
    year, month, day, commit = found.groups()
    return f"{year}-{month}-{day} ({commit})", f"{int(year)}.{int(month)}.{int(day)}.0"


def cmd_installer(args: argparse.Namespace) -> int:
    file = args.file.resolve()
    if file.suffix != ".zip" or not file.is_file():
        print(f"no .zip at {file}")
        return 2
    try:
        with tempfile.TemporaryDirectory(dir=file.parent) as folder:
            machopo = unpack(file, Path(folder))
            said = subprocess.run([str(machopo), "--version"], check=True, capture_output=True, text=True).stdout
            version, numbers = installer_version(said)
            run([inno_setup(), "/Qp", f"/DFiles={machopo.parent}", f"/DOut={file.parent}",
                 f"/DName={Path(SETUP).stem}", f"/DVersion={version}", f"/DNumbers={numbers}",
                 RESOURCES / "windows" / "installer.iss"])
    except (RuntimeError, OSError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
        print(f"FAILED: {error}")
        return 1
    print(f"{SETUP}: {version}, {(file.parent / SETUP).stat().st_size:,} bytes")
    return 0


def cmd_sign(args: argparse.Namespace) -> int:
    file = args.file.resolve()
    if file.suffix != ".dmg" or not file.is_file():
        print(f"no .dmg at {file}")
        return 2
    # Taken out of the environment: none of the programs below is given them.
    given = {name: os.environ.pop(name, "") for name in SIGNING}
    missing = [name for name in SIGNING if not given[name]]
    if missing:
        print(f"FAILED: not in the environment: {', '.join(missing)}")
        return 1
    certificate, password, *notary = given.values()
    try:
        with tempfile.TemporaryDirectory(dir=file.parent) as name:
            folder = Path(name)
            stage, signed = folder / "machopo", folder / file.name
            stage.mkdir()
            unpacked = unpack(file, folder).parents[2]
            app = unpacked.rename(stage / unpacked.name)
            with signing_keychain(folder, base64.b64decode(certificate), password) as identity:
                sign_app(app, identity)
                pack_dmg(stage, signed)
                run(["codesign", "--timestamp", "--sign", identity, signed])
            notarize(signed, folder, *notary)
            # What Gatekeeper says of each when someone opens it. More verbose,
            # it would write who signed it into a log that anyone can read.
            run(["spctl", "--assess", "--type", "open", "--context", "context:primary-signature", "--verbose=1",
                 signed])
            run(["spctl", "--assess", "--type", "execute", "--verbose=1", app])
            signed.replace(file)
    except (RuntimeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"FAILED: {error}")
        return 1
    print(f"{file.name}: signed and notarized, {file.stat().st_size:,} bytes")
    return 0


def cmd_smoke(args: argparse.Namespace) -> int:
    file = args.file.resolve()
    if not file.is_file():
        print(f"no machopo at {file}")
        return 2
    if file.name == SETUP:
        return smoke_installer(file)
    if not file.name.endswith((".zip", ".tar.gz", ".dmg")):
        return smoke_binary(file)
    with tempfile.TemporaryDirectory(prefix="machopo-dist-", ignore_cleanup_errors=True) as folder:
        return smoke_binary(unpack(file, Path(folder)))


def start(binary: Path, log: typing.IO[bytes]) -> common.CdpPipe:
    process, to_browser, from_browser = common.start_with_pipe(
        [str(binary), "--remote-debugging-pipe", "--headless"],
        stdin=subprocess.DEVNULL, stdout=log, stderr=log, env={**os.environ, "NO_COLOR": "1"})
    pipe = common.CdpPipe(process, to_browser, from_browser)
    pipe.name = "machopo"
    return pipe


def smoke_binary(binary: Path) -> int:
    started = time.monotonic()
    with tempfile.TemporaryFile() as log:
        pipe = start(binary, log)
        failure = None
        try:
            for line in smoke(pipe):
                print(f"  {line}")
        except RuntimeError as error:
            failure = str(error)
        pipe.close()
        if failure is None and pipe.process.returncode != 0:
            failure = f"machopo ended with {pipe.process.returncode}"
        if failure is None:
            print(f"{binary.name} runs ({time.monotonic() - started:.0f} s)")
            return 0
        print(f"FAILED: {failure}\n\nmachopo's log:")
        log.seek(0)
        print(log.read().decode(errors="replace")[-20_000:])
        return 1


def app_entry() -> dict[str, str]:
    """What Windows lists of the installed `APP` (Settings, Apps), by name;
    nothing where it isn't installed."""
    import winreg
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                            rf"Software\Microsoft\Windows\CurrentVersion\Uninstall\{APP}_is1") as key:
            values = [winreg.EnumValue(key, at) for at in range(winreg.QueryInfoKey(key)[1])]
    except FileNotFoundError:
        return {}
    return {name: str(value) for name, value, _ in values}


def unseen(program: str | Path) -> int:
    """Runs an installer, or its uninstaller, with no window; its exit code."""
    return subprocess.run([str(program), *UNSEEN], stdin=subprocess.DEVNULL, timeout=5 * LIMIT).returncode


def check_files(folder: Path, files: dict[str, int], when: str) -> None:
    """Whether `folder` has `files`, by their CRC, and the uninstaller, and
    nothing else."""
    found = {path.relative_to(folder).as_posix(): zlib.crc32(path.read_bytes())
             for path in folder.rglob("*") if path.is_file() and not re.fullmatch(r"unins\d+\.\w+", path.name)}
    differ = sorted(name for name in {*found, *files} if found.get(name) != files.get(name))
    if differ:
        raise RuntimeError(f"{when}, its folder is missing, or has too much, or has another of: {differ}")


def smoke_installer(setup: Path) -> int:
    """Installs what the .zip beside `setup` has, tries it, installs over it
    while it is open and then closed, and removes it."""
    if app_entry():
        print(f"{APP} is installed here: this would replace it, and then remove it")
        return 2
    shortcut = Path(os.environ["APPDATA"], "Microsoft", "Windows", "Start Menu", "Programs", f"{APP}.lnk")
    profile = Path(os.environ["LOCALAPPDATA"], "machopo", "User Data")
    # One that is there is somebody's: nothing is written into it.
    ours = not profile.exists()
    try:
        if ours:
            profile.mkdir(parents=True)
        with zipfile.ZipFile(setup.with_name(ARCHIVES["x86_64-pc-windows-msvc"])) as archive:
            files = {entry.filename.removeprefix("machopo/"): entry.CRC
                     for entry in archive.infolist() if not entry.is_dir()}
        for line in install_and_remove(setup, files, shortcut):
            print(f"  {line}")
        if not profile.exists():
            raise RuntimeError("the profile went with it")
    except (RuntimeError, OSError, zipfile.BadZipFile, subprocess.SubprocessError) as error:
        print(f"FAILED: {error}")
        entry = app_entry()
        if entry:
            unseen(entry["UninstallString"].strip('"'))
        return 1
    finally:
        # Only while they are empty.
        if ours:
            with contextlib.suppress(OSError):
                profile.rmdir()
                profile.parent.rmdir()
    print(f"{setup.name} installs and removes it")
    return 0


def install_and_remove(setup: Path, files: dict[str, int], shortcut: Path) -> typing.Iterator[str]:
    """What is right of the installer, a line each; `RuntimeError` at the
    first thing that isn't."""
    started = time.monotonic()
    code = unseen(setup)
    entry = app_entry()
    if code != 0 or not entry:
        raise RuntimeError(f"it ended with {code}, and {APP} is {'' if entry else 'not '}installed")
    folder = Path(entry["InstallLocation"])
    machopo, uninstaller = folder / "machopo.exe", entry["UninstallString"].strip('"')
    check_files(folder, files, "installed")
    if not shortcut.is_file():
        raise RuntimeError(f"there is no {shortcut}")
    yield f"installs {entry['DisplayName']} {entry['DisplayVersion']} in {time.monotonic() - started:.0f} s"

    if smoke_binary(machopo) != 0:
        raise RuntimeError("what it installed doesn't run")

    # As one of the day before would have left it.
    old = "licenses/of-what-is-no-longer-in-it.txt"
    (folder / old).write_bytes(b"old")
    with_old = {**files, old: zlib.crc32(b"old")}
    with tempfile.TemporaryFile() as log:
        pipe = start(machopo, log)
        try:
            pipe.call("Browser.getVersion")
            code = unseen(setup)
            if code != CANT_PROCEED:
                raise RuntimeError(f"over a machopo that is open it ended with {code}, not {CANT_PROCEED}")
            check_files(folder, with_old, "after it was to install over one that is open")
            pipe.call("Browser.getVersion")
            if unseen(uninstaller) == 0:
                raise RuntimeError("the uninstaller says that it removed a machopo that is open")
            check_files(folder, with_old, "after one that is open was to be removed")
            pipe.call("Browser.getVersion")
        finally:
            pipe.close()
    yield "leaves one that is open alone"

    code = unseen(setup)
    if code != 0:
        raise RuntimeError(f"over the one before it ended with {code}")
    check_files(folder, files, "after it was installed again")
    yield "replaces the one before"

    code = unseen(uninstaller)
    if code != 0:
        raise RuntimeError(f"the uninstaller ended with {code}")
    # It has ended before its copy, which removes it, has.
    until_gone(folder)
    left = [what for what, there in ((str(shortcut), shortcut.exists()), ("its entry among the apps", app_entry()))
            if there]
    if left:
        raise RuntimeError(f"removed, it leaves {left}")
    yield "removes all that it installed"


def until_gone(folder: Path, limit: float = LIMIT) -> None:
    deadline = time.monotonic() + limit
    while folder.exists():
        if time.monotonic() > deadline:
            raise RuntimeError(f"removed, it leaves {sorted(path.name for path in folder.rglob('*')) or folder}")
        time.sleep(0.1)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("package", help="builds and packs what this platform's people download").set_defaults(run=cmd_package)
    smoke_parser = sub.add_parser("smoke", help="whether a machopo runs: JS, a WebAssembly script, drawing; "
                                                "and whether an installer installs and removes it")
    smoke_parser.add_argument("file", type=Path, help="a download, or a machopo")
    smoke_parser.set_defaults(run=cmd_smoke)
    installer_parser = sub.add_parser("installer", help="makes the installer of a .zip that `package` packed (Windows)")
    installer_parser.add_argument("file", type=Path, help="the .zip; the installer is put beside it")
    installer_parser.set_defaults(run=cmd_installer)
    sign_parser = sub.add_parser("sign", help="signs a .dmg as ours and has Apple notarize it (macOS)")
    sign_parser.add_argument("file", type=Path, help="the .dmg, which is replaced")
    sign_parser.set_defaults(run=cmd_sign)
    sub.add_parser("sources", help="packs the source of machopo and its FFmpeg").set_defaults(run=cmd_sources)
    args = parser.parse_args()
    return args.run(args)


if __name__ == "__main__":
    # The log it prints is any language's: a Windows console's code page has
    # no letters for some of it.
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.exit(main())

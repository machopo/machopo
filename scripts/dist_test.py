"""Tests of `dist.py`. `smoke` fails on a machopo that doesn't run JS,
WebAssembly or its GPU process, draws something else, or crashes, and passes
on one that does: the machopo is a stand-in that answers as told. `package`
stops at a license that isn't there or a machopo of another version, and what
it packs is what `smoke` unpacks; `sources` stops at another commit and at a
source with something missing. `installer` runs no Inno Setup but the one it
knows, and its trial sees what a wrong one leaves behind, or takes along:
Windows is a stand-in there. `sign` leaves a download alone until Apple has
accepted it, and leaves no key behind, whatever fails: macOS's tools are
stand-ins, too. `flatpak` puts all that the download has in the Flatpak, which
may do no more than it says, and keeps its key to itself; `try-flatpak` sees
what a wrong one does, with stand-ins for Flatpak and GnuPG. Nothing is built
or downloaded here.

    python3 scripts/dist_test.py [-k NAME]
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import gzip
import hashlib
import importlib.util
import io
import itertools
import json
import os
import plistlib
import queue
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import urllib.error
import urllib.request
import zlib
from pathlib import Path
from unittest import mock
from xml.etree import ElementTree

_spec = importlib.util.spec_from_file_location("machopo_dist_py", Path(__file__).resolve().parent / "dist.py")
dist = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = dist
_spec.loader.exec_module(dist)


def png(rows: list[bytes], width: int, color_type: int, depth: int = 8) -> bytes:
    """A PNG of `rows`, each its filter's byte and its filtered values."""
    def chunk(kind: bytes, body: bytes) -> bytes:
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    header = struct.pack(">IIBBBBB", width, len(rows), depth, color_type, 0, 0, 0)
    data = zlib.compress(b"".join(rows))
    # In two chunks, as an encoder may.
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", data[:5]) + chunk(b"IDAT", data[5:])
            + chunk(b"IEND", b""))


def plain(color: tuple[int, int, int]) -> str:
    return base64.b64encode(png([b"\0" + bytes(color) * 4] * 2, 4, 2)).decode()


class Machopo:
    """A machopo that does everything right, but for what a test changes."""

    def __init__(self) -> None:
        self.events: queue.Queue = queue.Queue()
        self.url = ""
        self.discovers = False
        self.answer = dist.ANSWER
        self.shots = [plain(dist.COLOR)]
        self.gpu = [7, 7]
        self.wasm_text = dist.WASM_TEXT
        self.plays = ["probably", "probably", "maybe", ""]
        self.revision = ""
        self.crash_on: str | None = None

    def crash(self) -> None:
        if self.discovers:
            self.events.put({"method": "Target.targetCrashed", "params": {"status": "crashed", "errorCode": 5}})

    def navigate(self, url: str) -> str:
        self.url = url
        if self.crash_on is not None and self.crash_on in url:
            self.crash()
        return "session"

    def evaluate(self, expression: str, _session: str):
        if expression == dist.SCRIPT:
            return self.answer
        if expression == dist.MEDIA_SCRIPT:
            return self.plays
        return "data:complete"

    def call(self, method: str, _params=None, _session=None, timeout: float = 30) -> dict:
        if method == "Browser.getVersion":
            return {"product": "machopo/0", "revision": self.revision}
        if method == "Target.setDiscoverTargets":
            self.discovers = True
            return {}
        if method == "SystemInfo.getProcessInfo":
            gpu = self.gpu.pop(0)
            return {"processInfo": [{"type": "browser", "id": 1}, *([{"type": "GPU", "id": gpu}] if gpu else [])]}
        if method == "Page.captureScreenshot":
            return {"data": self.shots.pop(0) if len(self.shots) > 1 else self.shots[0]}
        if method == "DOM.getDocument":
            return {"root": {"nodeValue": self.wasm_text}}
        raise AssertionError(method)


class Smoke(unittest.TestCase):
    def fails(self, machopo: Machopo, why: str) -> None:
        with self.assertRaisesRegex(RuntimeError, why):
            dist.smoke(machopo, limit=0.2)

    def test_one_that_runs(self):
        done = dist.smoke(Machopo(), limit=0.2)
        self.assertEqual(done[0], "runs: machopo/0")
        self.assertIn("draws, in a GPU process", done)
        self.assertIn("plays VP9 and Opus; what the system decodes: H.264: yes, AAC: no", done)
        self.assertEqual(len(done), 5)

    def test_what_it_decodes_itself(self):
        for plays in (["", "probably", "maybe", "maybe"], ["probably", "", "maybe", "maybe"]):
            with self.subTest(plays):
                machopo = Machopo()
                machopo.plays = plays
                self.fails(machopo, "can't play")

    def test_what_its_system_decodes_for_sure(self):
        machopo = Machopo()
        machopo.plays = ["probably", "probably", "maybe", ""]
        dist.smoke(machopo, limit=0.2, needs=["H.264"])
        with self.assertRaisesRegex(RuntimeError, "can't play AAC, which its system decodes"):
            dist.smoke(Machopo(), limit=0.2, needs=["H.264", "AAC"])

    def test_the_wasm_page_from_elsewhere(self):
        machopo = Machopo()
        dist.smoke(machopo, limit=0.2, wasm_page="http://127.0.0.1:1/wasm-hello.html")
        self.assertEqual(machopo.url, "http://127.0.0.1:1/wasm-hello.html")

    def test_the_commit_it_was_built_from(self):
        machopo = Machopo()
        machopo.revision = "@d55b693b"
        with mock.patch.dict(os.environ, {"MACHOPO_COMMIT": "d55b693b"}):
            self.assertEqual(dist.smoke(machopo, limit=0.2)[0], "runs: machopo/0@d55b693b")
        machopo = Machopo()
        with mock.patch.dict(os.environ, {"MACHOPO_COMMIT": "d55b693b"}):
            self.fails(machopo, "of the commit ''")

    def test_no_gpu_process_is_said(self):
        machopo = Machopo()
        machopo.gpu = [None, None]
        self.assertIn("draws, in its own process (no GPU process)", dist.smoke(machopo, limit=0.2))

    def test_what_js_answers(self):
        machopo = Machopo()
        machopo.answer = [dist.ANSWER[0], 6]
        self.fails(machopo, "JS and WebAssembly answer")

    def test_a_frame_that_comes_late(self):
        machopo = Machopo()
        machopo.shots = [plain((255, 255, 255)), plain(dist.COLOR)]
        dist.smoke(machopo, limit=5)

    def test_what_is_drawn(self):
        """As a page whose renderer crashed: a screenshot, of something else."""
        machopo = Machopo()
        machopo.shots = [plain((248, 249, 250))]
        self.fails(machopo, "the page of JS is drawn")

    def test_a_wasm_script_that_does_nothing(self):
        machopo = Machopo()
        machopo.wasm_text = "JS did not run"
        self.fails(machopo, "adds its text")

    def test_a_crash_is_said_at_once(self):
        """Not that the page's text never came, after the wait for it."""
        machopo = Machopo()
        machopo.crash_on, machopo.wasm_text = "wasm", ""
        with self.assertRaisesRegex(RuntimeError, r"a renderer crashed \(crashed, 5\)"):
            dist.smoke(machopo, limit=3)

    def test_a_crash_after_everything(self):
        machopo = Machopo()
        gpu_process = machopo.call

        def call(method, *args, **options):
            if method == "SystemInfo.getProcessInfo" and len(machopo.gpu) == 1:
                machopo.crash()
            return gpu_process(method, *args, **options)

        machopo.call = call
        self.fails(machopo, "a renderer crashed")

    def test_a_gpu_process_that_ended(self):
        for before, after in ((7, 8), (7, None)):
            with self.subTest(after=after):
                machopo = Machopo()
                machopo.gpu = [before, after]
                self.fails(machopo, "the GPU process was 7")

    def test_a_browser_that_ended(self):
        machopo = Machopo()
        machopo.events.put(None)
        self.fails(machopo, "machopo has ended")


class FirstRow(unittest.TestCase):
    PIXELS = [(10, 20, 30), (13, 24, 35), (200, 100, 50)]

    def filtered(self, kind: int, channels: int) -> bytes:
        flat = b"".join(bytes(pixel) + b"\xff" * (channels - 3) for pixel in self.PIXELS)
        left = bytes(channels) + flat
        predicted = {0: lambda i: 0, 1: lambda i: left[i], 2: lambda i: 0, 3: lambda i: left[i] // 2,
                     4: lambda i: left[i]}[kind]
        return bytes([kind]) + bytes((value - predicted(i)) & 0xFF for i, value in enumerate(flat))

    def test_every_filter(self):
        for kind in range(5):
            for channels, color_type in ((3, 2), (4, 6)):
                with self.subTest(filter=kind, channels=channels):
                    image = png([self.filtered(kind, channels), bytes(1 + 3 * channels)], 3, color_type)
                    self.assertEqual(dist.first_row(image), self.PIXELS)

    def test_what_it_cant_read(self):
        with self.assertRaisesRegex(RuntimeError, "isn't a PNG"):
            dist.first_row(b"JFIF")
        for color_type, depth in ((3, 8), (2, 16)):
            with self.subTest(color_type=color_type, depth=depth), \
                    self.assertRaisesRegex(RuntimeError, "of another kind"):
                dist.first_row(png([bytes(7)], 3, color_type, depth))


class Build(unittest.TestCase):
    MESSAGES = [
        {"reason": "build-script-executed", "package_id": "path+file:///C:/m/crates/media_ffmpeg#0.0.1", "out_dir": "f"},
        {"reason": "build-script-executed", "package_id": "registry+https://github.com/x#ring@0.17", "out_dir": "r"},
        {"reason": "compiler-artifact", "target": {"name": "shell"}, "executable": None},
        {"reason": "compiler-artifact", "target": {"name": "machopo"}, "executable": "target/perf/machopo"},
        {"reason": "build-finished", "success": True},
    ]

    def said(self, messages: list[dict]) -> str:
        return "not json\n" + "\n".join(json.dumps(message) for message in messages)

    def test_what_cargo_built(self):
        built = dist.built_from(self.said(self.MESSAGES))
        self.assertEqual(built, dist.Built(Path("target/perf/machopo"), {"media_ffmpeg": Path("f")}))

    def test_it_built_no_machopo(self):
        with self.assertRaisesRegex(RuntimeError, "no machopo"):
            dist.built_from(self.said(self.MESSAGES[:3]))

    def test_the_version_it_says(self):
        nightly = "machopo 0.0.1 (nightly 2026-12-27, d55b693b)"
        self.assertEqual(dist.check_version(f"{nightly}\n", "2026-12-27", "d55b693b"), nightly)
        self.assertEqual(dist.check_version("machopo 0.0.1\r\n", "", ""), "machopo 0.0.1")
        for said, day, commit in ((nightly, "2026-12-28", "d55b693b"), (nightly, "2026-12-27", "ffffffff"),
                                  ("machopo 0.0.1", "2026-12-27", "d55b693b"), ("", "", ""), ("other 1", "", "")):
            with self.subTest(said=said, day=day, commit=commit), self.assertRaises(RuntimeError):
                dist.check_version(said, day, commit)


class Package(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.stage = self.folder / "stage"
        (self.stage / "licenses").mkdir(parents=True)
        for name in ("machopo", "machopo.exe", "README.txt", "licenses/V8.txt"):
            (self.stage / name).write_text(name, encoding="utf-8")

    def test_the_licenses_of_what_the_build_unpacks(self):
        files = ["media_ffmpeg/grempreg/COPYING.LGPLv2.1", "media_ffmpeg/grempreg/LICENSE.md",
                 "gl_angle/mangle/LICENSES.txt"]
        for file in files:
            (self.folder / file).parent.mkdir(parents=True, exist_ok=True)
            (self.folder / file).write_text(file, encoding="utf-8")
        built = dist.Built(Path("machopo"), {name: self.folder / name for name in ("media_ffmpeg", "gl_angle")})
        to = self.stage / "licenses"
        with mock.patch.object(dist.licenses, "write") as write:
            dist.write_licenses(to, "a-target", built)
            write.assert_called_once_with("a-target", to)
            self.assertEqual((to / "FFmpeg-LGPL-2.1.txt").read_text(encoding="utf-8"), files[0])
            self.assertEqual((to / "ANGLE.txt").read_text(encoding="utf-8"), files[2])
            for file in files:
                with self.subTest(file):
                    (self.folder / file).write_text("", encoding="utf-8")
                    with self.assertRaisesRegex(RuntimeError, "no license at"):
                        dist.write_licenses(to, "a-target", built)
                    (self.folder / file).unlink()
                    with self.assertRaisesRegex(RuntimeError, "no license at"):
                        dist.write_licenses(to, "a-target", built)
                    (self.folder / file).write_text(file, encoding="utf-8")

    def test_the_words_beside_it(self):
        tag = next(line for line in (dist.ROOT / "crates/media_ffmpeg/grempreg.txt").read_text(encoding="utf-8")
                   .splitlines() if line.startswith("tag ")).removeprefix("tag ")
        for target in dist.ARCHIVES:
            with self.subTest(target):
                said = dist.read_me("machopo 0.0.1 (nightly 2026-12-27, d55b693b)", target)
                self.assertTrue(said.startswith("machopo 0.0.1 (nightly 2026-12-27, d55b693b)\n"))
                self.assertIn(tag, said)
                self.assertIn("GREMPREG_DIR", said)
                self.assertLessEqual(max(map(len, said.splitlines())), 80)

    def test_a_tar(self):
        """What `flatpak` is given: nobody's, with an executable that runs and
        has no debug info."""
        built = self.folder / "perf" / "machopo"
        built.parent.mkdir()
        built.write_bytes(b"machopo with its debug info")
        (self.stage / "machopo").unlink()
        (self.stage / "README.txt").write_text("words", encoding="utf-8")
        ran = []

        def strip(command: list) -> None:
            ran.append(command[:-1])
            command[-1].write_bytes(b"machopo")

        archive = self.folder / dist.UNSIGNED
        with mock.patch.object(dist, "run", strip):
            dist.pack_linux(self.stage, archive, dist.Built(built, {}), NIGHTLY)
        self.assertEqual(ran, [["strip", "--strip-debug"]])
        self.assertEqual(built.read_bytes(), b"machopo with its debug info")
        with tarfile.open(archive) as file:
            entries = {entry.name: entry for entry in file.getmembers()}
            self.assertEqual(file.extractfile("files/bin/machopo").read(), b"machopo")
        self.assertEqual(entries["files/bin/machopo"].mode, 0o755)
        self.assertEqual(entries["files/share/licenses"].mode, 0o755)
        self.assertEqual(entries["files/share/licenses/V8.txt"].mode, 0o644)
        self.assertIn("metadata", entries)
        self.assertEqual({(entry.uid, entry.gid, entry.uname, entry.gname) for entry in entries.values()},
                         {(0, 0, "root", "root")})

    def test_a_source_that_is_all_there(self):
        for name, needs in dist.SOURCES.items():
            for file in needs:
                (self.stage / file).parent.mkdir(parents=True, exist_ok=True)
                (self.stage / file).write_text(file, encoding="utf-8")
            archive = self.folder / name

            def pack(*folders: str) -> None:
                with tarfile.open(archive, "w:gz") as file:
                    for folder in folders:
                        file.add(self.stage, folder)

            pack("a-folder")
            dist.check_source(archive)
            pack("a-folder", "another")
            with self.assertRaisesRegex(RuntimeError, "has the folders"):
                dist.check_source(archive)
            for file in needs:
                with self.subTest(name, without=file):
                    (self.stage / file).unlink()
                    pack("a-folder")
                    with self.assertRaisesRegex(RuntimeError, file.replace(".", r"\.")):
                        dist.check_source(archive)
                    # Nor is a folder that is named like it.
                    (self.stage / file).mkdir()
                    pack("a-folder")
                    with self.assertRaisesRegex(RuntimeError, file.replace(".", r"\.")):
                        dist.check_source(archive)
                    (self.stage / file).rmdir()
                    (self.stage / file).write_text(file, encoding="utf-8")
        with tarfile.open(archive, "w:gz"):
            pass
        with self.assertRaisesRegex(RuntimeError, "has the folders"):
            dist.check_source(archive)

    def sources(self, commit: str) -> tuple[int, str, list[list[str]]]:
        """What `sources` ends with, says and runs, told to pack `commit`."""
        ran, said = [], io.StringIO()
        out = dist.ROOT / "target" / "dist-test"
        self.addCleanup(shutil.rmtree, out, ignore_errors=True)

        def packs(command: list) -> None:
            command = [str(part) for part in command]
            ran.append(command)
            Path(command[command.index("-o" if command[0] == "git" else "--output") + 1]).write_bytes(b"packed")

        with (mock.patch.object(dist, "OUT", out), mock.patch.object(dist, "run", packs),
              mock.patch.object(dist, "check_source") as check,
              mock.patch.dict(os.environ, {"MACHOPO_COMMIT": commit}), contextlib.redirect_stdout(said)):
            code = dist.cmd_sources(None)
        if code == 0:
            self.assertEqual([call.args[0].name for call in check.call_args_list], list(dist.SOURCES))
        return code, said.getvalue(), ran

    def test_the_source_it_was_built_from(self):
        head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=dist.ROOT, check=True, capture_output=True,
                              text=True).stdout.strip()
        code, said, (machopo, grempreg) = self.sources(head[:8])
        self.assertEqual(code, 0, said)
        self.assertIn(f"--prefix=machopo-{head[:8]}/", machopo)
        self.assertEqual(machopo[-1], "HEAD")
        self.assertIn("--fail", grempreg)
        self.assertTrue(grempreg[-1].endswith(f"/machopo/grempreg/archive/refs/tags/{dist.grempreg_tag()}.tar.gz"))
        # Of another commit, nothing is packed.
        code, said, ran = self.sources("0" * 8)
        self.assertEqual((code, ran), (1, []))
        self.assertIn("FAILED: the source here is of", said)

    def test_a_mac_app_is_packed_as_it_will_be_signed(self):
        """As no one, but with the runtime that ours has: what is tried after
        a build would else run where what people get doesn't."""
        ran = []

        def runs(command: list) -> None:
            ran.append([str(part) for part in command])

        with mock.patch.object(dist, "run", runs), mock.patch.object(dist.os, "symlink") as symlink:
            dist.pack_macos(self.stage, self.folder / "machopo.dmg", dist.Built(self.stage / "machopo", {}),
                            "machopo 0.0.1", "")
        signs = next(command for command in ran if command[:2] == ["codesign", "--force"])
        self.assertEqual(signs[signs.index("--options") + 1], "runtime")
        self.assertEqual(signs[signs.index("--entitlements") + 1], str(dist.ENTITLEMENTS))
        self.assertEqual(signs[signs.index("--sign") + 1], "-")
        self.assertEqual(signs[-1], str(self.stage / "Machopo.app"))
        # Signed once all is in it, and packed after.
        self.assertEqual([command[0] for command in ran], ["strip", "codesign", "codesign", "hdiutil"])
        symlink.assert_called_once_with("/Applications", self.stage / "Applications")
        self.assertEqual((self.stage / "README.txt").read_text(encoding="utf-8"), "README.txt")

    def test_what_a_mac_app_may_do(self):
        """Each of them takes some protection away from all of machopo."""
        self.assertEqual(plistlib.loads(dist.ENTITLEMENTS.read_bytes()),
                         {"com.apple.security.cs.allow-jit": True,
                          "com.apple.security.cs.allow-unsigned-executable-memory": True})

    def test_what_macos_reads(self):
        said = "machopo 0.0.1 (nightly 2026-12-27, d55b693b)"
        plist = plistlib.loads(plistlib.dumps(dist.info_plist(said, "2026-12-27")))
        self.assertEqual(plist["CFBundleVersion"], "2026.12.27")
        self.assertEqual(plist["CFBundleShortVersionString"], "0.0.1")
        self.assertTrue((dist.RESOURCES / "icon" / f"{plist['CFBundleIconFile']}.icns").is_file())
        self.assertEqual(dist.info_plist("machopo 0.0.1", "")["CFBundleVersion"], "0.0.1")

    def test_the_c_runtime_it_needs(self):
        dist.check_runtime(b"\0VCRUNTIME140.dll\0VCRUNTIME140_1.dll\0KERNEL32.dll\0")
        for needs in (b"\0VCRUNTIME140.dll\0", b"\0VCRUNTIME140.dll\0VCRUNTIME140_1.dll\0MSVCP140.dll\0"):
            with self.subTest(needs), self.assertRaisesRegex(RuntimeError, "are packed"):
                dist.check_runtime(needs)

    def test_the_newest_c_runtime(self):
        def runtime(version: str) -> Path:
            return Path(f"VC/Redist/MSVC/{version}/x64/Microsoft.VC145.CRT/vcruntime140_1.dll")

        found = [runtime("14.9.30133"), runtime("14.51.36231"), runtime("14.29.30133")]
        self.assertEqual(dist.newest(found), found[1].parent)
        with self.assertRaisesRegex(RuntimeError, "no C runtime"):
            dist.newest([])


class Installer(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def test_the_version_it_says(self):
        self.assertEqual(dist.installer_version("machopo 0.0.1 (nightly 2027-01-02, 48773b8d)\n"),
                         ("2027-01-02 (48773b8d)", "2027.1.2.0"))
        for said in ("machopo 0.0.1\n", "machopo 0.0.1 (48773b8d)\n", "machopo 0.0.1 (nightly 2027-01-02)\n"):
            with self.subTest(said), self.assertRaisesRegex(RuntimeError, "is no nightly"):
                dist.installer_version(said)

    def test_only_the_inno_setup_it_knows(self):
        """Another is neither run nor kept."""
        def run(command: list) -> None:
            self.assertEqual(command[0], "curl", "what was downloaded is run")
            Path(command[command.index("--output") + 1]).write_bytes(b"another")

        with mock.patch.object(dist, "ROOT", self.folder), mock.patch.object(dist, "run", run):
            with self.assertRaisesRegex(RuntimeError, "Inno Setup's hash is"):
                dist.inno_setup()
        self.assertEqual(list((self.folder / "target").iterdir()), [])

    def test_inno_setup_is_kept(self):
        ran = []

        def run(command: list) -> None:
            ran.append(Path(command[0]).name)
            if command[0] == "curl":
                Path(command[command.index("--output") + 1]).write_bytes(b"the one")
            else:
                to = Path(next(word for word in command if str(word).startswith("/DIR=")).removeprefix("/DIR="))
                to.mkdir()
                (to / "ISCC.exe").write_text("", encoding="utf-8")

        # What one that was cut short left.
        (self.folder / "target" / Path(dist.INNO_SETUP).stem).mkdir(parents=True)
        with (mock.patch.object(dist, "ROOT", self.folder), mock.patch.object(dist, "run", run),
              mock.patch.object(dist, "INNO_SETUP_SHA256", hashlib.sha256(b"the one").hexdigest())):
            self.assertTrue(dist.inno_setup().is_file())
            self.assertTrue(dist.inno_setup().is_file())
        self.assertEqual(ran, ["curl", "setup.exe"])

    def test_what_the_compiler_is_given(self):
        """And what it is given is left beside the installer, without what the
        one before had."""
        stage, out = self.folder / "stage", self.folder / "out"
        (stage / "licenses").mkdir(parents=True)
        for name in ("machopo.exe", "licenses/V8.txt"):
            (stage / name).write_text(name, encoding="utf-8")
        (out / dist.INSTALLED / "licenses").mkdir(parents=True)
        (out / dist.INSTALLED / "licenses" / "old.txt").write_text("old", encoding="utf-8")
        compiled = []

        def run(command: list) -> None:
            given = dict(word.removeprefix("/D").split("=", 1) for word in command[2:-1])
            self.assertTrue(Path(given["Files"], "machopo.exe").is_file())
            self.assertTrue(command[-1].is_file())
            compiled.append(given)
            Path(given["Out"], given["Name"] + ".exe").write_text("setup", encoding="utf-8")

        with mock.patch.object(dist, "inno_setup", lambda: Path("ISCC.exe")), mock.patch.object(dist, "run", run):
            dist.pack_setup(stage, out / dist.SETUP, "machopo 0.0.1 (nightly 2027-01-02, 48773b8d)")
        self.assertEqual((compiled[0]["Version"], compiled[0]["Numbers"]), ("2027-01-02 (48773b8d)", "2027.1.2.0"))
        self.assertTrue((out / dist.SETUP).is_file())
        self.assertEqual(dist.files_in(out / dist.INSTALLED), dist.files_in(stage))

    def test_what_is_no_nightly_isnt_built(self):
        """Its installer or its Flatpak would have no version, which is seen
        only once all is built."""
        for target, given in itertools.product(("x86_64-pc-windows-msvc", LINUX), (
                {}, {"MACHOPO_NIGHTLY": "2027-01-02"}, {"MACHOPO_COMMIT": "48773b8d"})):
            with (self.subTest(target=target, given=given), mock.patch.dict(os.environ, given),
                  mock.patch.object(dist, "host", lambda: target),
                  mock.patch.object(dist, "build", side_effect=AssertionError("it is built")),
                  contextlib.redirect_stdout(io.StringIO()) as said):
                for name in {"MACHOPO_NIGHTLY", "MACHOPO_COMMIT"} - given.keys():
                    os.environ.pop(name, None)
                self.assertEqual(dist.cmd_package(argparse.Namespace()), 2)
                self.assertIn("MACHOPO_NIGHTLY and MACHOPO_COMMIT", said.getvalue())


LINUX = "x86_64-unknown-linux-gnu"
NIGHTLY = "machopo 0.0.1 (nightly 2027-01-02, 48773b8d)"


class Release(unittest.TestCase):
    """What `nightly-release.yml` waits for and tells of is what is made."""

    def setUp(self) -> None:
        self.workflow = (dist.ROOT / ".github" / "workflows" / "nightly-release.yml").read_text(encoding="utf-8")

    def test_it_waits_for_every_file(self):
        expected = re.search(r"cat > \.\./expected <<'END'\n(.*?)\n +END\n", self.workflow, re.DOTALL)[1].split()
        # In the order of `LC_ALL=C sort`, which they are compared in.
        self.assertEqual(expected, sorted([*dist.ARCHIVES.values(), dist.SYMBOLS, *dist.SOURCES]))

    def test_it_says_which_is_for_whom(self):
        notes = re.search(r"cat > notes\.md <<END\n(.*?)\n +END\n", self.workflow, re.DOTALL)[1]
        rows = re.findall(r"^ +\| .* \| \\`(\S+)\\` \|$", notes, re.MULTILINE)
        self.assertCountEqual(rows, dist.ARCHIVES.values())

    def test_every_one_is_made_and_tried(self):
        """Linux's as the Flatpak, which is signed on another machine first."""
        files = dict(re.findall(r"- target: (\S+)\n.*\n +file: (\S+)\n", self.workflow))
        self.assertEqual(files | {LINUX: dist.REPOSITORY}, dist.ARCHIVES)
        self.assertNotIn(LINUX, files)
        self.assertIn(f"- target: {LINUX}\n", self.workflow)
        made, tried = (self.workflow.find(f"scripts/dist.py {what}") for what in
                       ("package", 'smoke "target/dist/${{ matrix.file }}"'))
        self.assertTrue(0 < made < tried < self.workflow.find("name: machopo-${{ matrix.target }}"))

    def test_the_flatpak_is_made_and_tried(self):
        """And only then is anything published; what is served is what is."""
        flatpak, tried, publish, pages = (self.job(name) for name in ("flatpak", "try-flatpak", "publish", "pages"))
        self.assertIn(f"target/dist/{dist.UNSIGNED}\n", flatpak)
        for name in (dist.REPOSITORY, dist.FLATPAKREF):
            self.assertIn(f"            target/dist/{name}\n", flatpak)
        self.assertIn(f"scripts/dist.py try-flatpak target/dist/{dist.REPOSITORY}\n", tried)
        self.assertIn("needs: [prepare, flatpak]\n", tried)
        self.assertIn("needs: [prepare, build, try-flatpak]\n", publish)
        self.assertIn(f"rm files/{dist.FLATPAKREF} files/{dist.UNSIGNED}\n", publish)
        self.assertIn("needs: [prepare, publish]\n", pages)
        self.assertIn(f"name={dist.REPOSITORY}\n", pages)
        self.assertIn(f"path: target/dist/{dist.SITE}\n", pages)

    def test_who_has_the_key(self):
        """One step, which is given it under the name that it is read by."""
        self.assertEqual(self.workflow.count("secrets.FLATPAK_KEY"), 1)
        self.assertEqual(self.workflow.count("'linux-signing'"), 1)
        self.assertIn(f"{dist.FLATPAK_KEY}: ${{{{ secrets.FLATPAK_KEY }}}}\n", self.job("flatpak"))
        self.assertIn("environment: ${{ inputs.sign && 'linux-signing' || '' }}\n", self.job("flatpak"))

    def job(self, name: str) -> str:
        return re.search(rf"^  {name}:\n((?:(?:    .*)?\n)+)", self.workflow, re.MULTILINE)[1]


class Windows:
    """What the installer and the uninstaller do, in `folder`; `wrong` is what
    they do that they shouldn't."""

    def __init__(self, folder: Path, wrong: str = "") -> None:
        self.wrong = wrong
        self.app = folder / "Programs" / dist.APP
        self.start_menu = folder / "Roaming" / "Microsoft" / "Windows" / "Start Menu" / "Programs"
        self.start_menu.mkdir(parents=True)
        self.shortcut = self.start_menu / f"{dist.APP}.lnk"
        self.profile = folder / "Local" / "machopo" / "User Data"
        self.setup = folder / dist.SETUP
        self.files = {"machopo.exe": b"machopo", "README.txt": b"read me", "licenses/V8.txt": b"V8"}
        for name, body in self.files.items():
            path = folder / dist.INSTALLED / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(body)
        self.entry, self.open, self.installs = {}, False, 0

    def app_entry(self) -> dict[str, str]:
        return self.entry

    def start(self, machopo: list, log) -> mock.Mock:
        assert machopo == [self.app / "machopo.exe"]
        self.open = True
        pipe = mock.Mock()
        pipe.close.side_effect = lambda: setattr(self, "open", False)

        def call(method: str) -> dict:
            if not self.open:
                raise RuntimeError("machopo ended")
            return {}

        pipe.call.side_effect = call
        return pipe

    def unseen(self, program) -> int:
        return self.install() if program == self.setup else self.remove()

    def install(self) -> int:
        self.installs += 1
        if self.wrong == "fails" or (self.wrong == "fails again" and self.installs == 3):
            return 1
        if self.open:
            if self.wrong == "installs over one that is open":
                (self.app / "machopo.exe").write_bytes(b"newer")
                return dist.CANT_PROCEED
            if self.wrong == "ends one that is open":
                self.open = False
            return 0 if self.wrong == "says it installed" else dist.CANT_PROCEED
        if self.wrong != "keeps what is old":
            shutil.rmtree(self.app / "licenses", ignore_errors=True)
        for name, body in self.files.items():
            (self.app / name).parent.mkdir(parents=True, exist_ok=True)
            (self.app / name).write_bytes(body)
        if self.wrong == "leaves one out":
            (self.app / "README.txt").unlink()
        if self.wrong == "changes one":
            (self.app / "README.txt").write_bytes(b"READ ME")
        (self.app / "unins000.exe").write_bytes(b"")
        if self.wrong != "makes no shortcut":
            self.shortcut.write_bytes(b"")
        if self.wrong != "isn't listed":
            self.entry = {"DisplayName": dist.APP, "DisplayVersion": "2027-01-02 (48773b8d)",
                          "InstallLocation": f"{self.app}\\" if os.name == "nt" else f"{self.app}/",
                          "UninstallString": f'"{self.app / "unins000.exe"}"'}
        return 0

    def remove(self) -> int:
        if self.open:
            return 0 if self.wrong == "says it removed one that is open" else 1
        if self.wrong == "isn't removed":
            return 1
        if self.wrong != "leaves the folder":
            shutil.rmtree(self.app, ignore_errors=True)
        if self.wrong != "leaves the shortcut":
            self.shortcut.unlink(missing_ok=True)
        if self.wrong == "takes the profile":
            shutil.rmtree(self.profile)
        if self.wrong != "stays listed":
            self.entry = {}
        return 0


class SmokeInstaller(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def smoke(self, wrong: str = "", runs: int = 0, before=lambda windows: None) -> tuple[int, str, Windows]:
        folder = Path(tempfile.mkdtemp(dir=self.folder))
        windows = Windows(folder, wrong)
        windows.setup.write_bytes(b"")
        before(windows)
        until_gone = dist.until_gone
        said = io.StringIO()
        with (mock.patch.multiple(dist, app_entry=windows.app_entry, unseen=windows.unseen, start=windows.start,
                                  smoke_binary=lambda binary: runs,
                                  until_gone=lambda folder: until_gone(folder, 0)),
              mock.patch.dict(os.environ, {"APPDATA": str(folder / "Roaming"), "LOCALAPPDATA": str(folder / "Local")}),
              contextlib.redirect_stdout(said)):
            code = dist.cmd_smoke(argparse.Namespace(file=windows.setup))
        return code, said.getvalue(), windows

    def test_one_that_is_right(self):
        code, said, windows = self.smoke()
        self.assertEqual(code, 0, said)
        self.assertIn("installs Machopo Nightly 2027-01-02 (48773b8d)", said)
        self.assertEqual(windows.installs, 3)
        # The one it made to see that it stays.
        self.assertFalse(windows.profile.parent.exists())

    def test_what_is_wrong(self):
        for wrong, said_to_be in {
            "fails": "ended with 1, and Machopo Nightly is not installed",
            "isn't listed": "ended with 0, and Machopo Nightly is not installed",
            "leaves one out": r"installed, its folder .*README\.txt",
            "changes one": r"installed, its folder .*README\.txt",
            "makes no shortcut": r"there is no .*Machopo Nightly\.lnk",
            "installs over one that is open": r"over one that is open, its folder .*machopo\.exe",
            "says it installed": "over a machopo that is open it ended with 0, not 7",
            "ends one that is open": "machopo ended",
            "says it removed one that is open": "the uninstaller says that it removed",
            "fails again": "over the one before it ended with 1",
            "keeps what is old": r"installed again, its folder .*no-longer-in-it\.txt",
            "isn't removed": "the uninstaller ended with 1",
            "leaves the folder": r"it leaves .*unins000\.exe",
            "leaves the shortcut": r"it leaves .*Machopo Nightly\.lnk",
            "stays listed": "it leaves .*its entry among the apps",
            "takes the profile": "the profile went with it",
        }.items():
            with self.subTest(wrong):
                code, said, _ = self.smoke(wrong)
                self.assertEqual(code, 1)
                self.assertRegex(said, f"FAILED: .*{said_to_be}")

    def test_one_that_doesnt_run_is_removed(self):
        code, said, windows = self.smoke(runs=1)
        self.assertEqual(code, 1)
        self.assertIn("what it installed doesn't run", said)
        self.assertFalse(windows.app.exists())

    def test_one_that_is_installed_is_somebodys(self):
        code, said, windows = self.smoke(before=lambda windows: windows.entry.update(DisplayName=dist.APP))
        self.assertEqual(code, 2)
        self.assertEqual(windows.installs, 0)

    def test_one_that_nothing_is_said_of(self):
        """Without what was put in it, anything that it installs would do."""
        code, said, windows = self.smoke(before=lambda windows: shutil.rmtree(windows.setup.with_name(dist.INSTALLED)))
        self.assertEqual(code, 2)
        self.assertIn("doesn't say what it is to install", said)
        self.assertEqual(windows.installs, 0)

    def test_a_profile_is_somebodys(self):
        def before(windows: Windows) -> None:
            windows.profile.mkdir(parents=True)
            (windows.profile / "Cookies").write_bytes(b"theirs")

        code, said, windows = self.smoke(before=before)
        self.assertEqual(code, 0, said)
        self.assertEqual([path.name for path in windows.profile.iterdir()], ["Cookies"])


IDENTITY = "0123456789ABCDEF0123456789ABCDEF01234567"
FOUND = f'''  1) {IDENTITY} "Developer ID Application: Someone (TEAM123456)"
     1 valid identities found
'''


# What `gpg --list-secret-keys --with-colons` says of two keys, the first with
# a subkey.
SECRET_KEYS = """sec:u:4096:1:AAAA0000AAAA0000:1767340000:::u:::scESC:::+:::23::0:
fpr:::::::::1111000011110000111100001111AAAA0000AAAA0000:
grp:::::::::5555555555555555555555555555555555555555:
uid:u::::1767340000::666666666666::Machopo Nightly::::::::::0:
ssb:u:4096:1:BBBB0000BBBB0000:1767340000::::::e:::+:::23:
fpr:::::::::2222000022220000222200002222BBBB0000BBBB0000:
grp:::::::::7777777777777777777777777777777777777777:
sec:u:4096:1:CCCC0000CCCC0000:1767340000:::u:::scESC:::+:::23::0:
fpr:::::::::3333000033330000333300003333CCCC0000CCCC0000:
"""
FIRST, SECOND = "1111000011110000111100001111AAAA0000AAAA0000", "3333000033330000333300003333CCCC0000CCCC0000"


def linux_stage(folder: Path) -> None:
    """What `package` puts together for Linux, in `folder`."""
    (folder / "licenses").mkdir(parents=True)
    for name in ("machopo", "README.txt", "licenses/V8.txt", "licenses/ANGLE.txt"):
        (folder / name).write_bytes(name.encode() * 50)


def unsigned(archive: Path) -> None:
    """What `package` packs of that, at `archive`."""
    with tempfile.TemporaryDirectory() as name:
        linux_stage(Path(name, "machopo"))
        dist.lay_out(Path(name, "machopo"), Path(name, "build"), NIGHTLY)
        dist.tar_folder(Path(name, "build"), archive)


class LayOut(unittest.TestCase):
    """Where a Flatpak has what was built."""

    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.stage, self.build = self.folder / "machopo", self.folder / "build"
        linux_stage(self.stage)

    def lay_out(self, version: str = NIGHTLY) -> Path:
        shutil.rmtree(self.build, ignore_errors=True)
        dist.lay_out(self.stage, self.build, version)
        return self.build / "files"

    def test_it_has_what_was_built(self):
        files = self.lay_out()
        has = {path.read_bytes() for path in files.rglob("*") if path.is_file()}
        for path in self.stage.rglob("*"):
            if path.is_file():
                self.assertIn(path.read_bytes(), has, path)
        self.assertEqual((files / "bin/machopo").read_bytes(), (self.stage / "machopo").read_bytes())
        self.assertTrue((files / "share/licenses/V8.txt").is_file())

    def test_one_that_lacks_something(self):
        for name in ("machopo", "README.txt", "licenses"):
            with self.subTest(name):
                (self.stage / name).rename(self.folder / "away")
                with self.assertRaises(OSError):
                    self.lay_out()
                (self.folder / "away").rename(self.stage / name)

    def test_what_it_may_do(self):
        """No more than what it says it needs, whatever is added one day."""
        ran: list[list[str]] = []
        unsigned(self.folder / dist.UNSIGNED)
        with mock.patch.object(dist, "run", lambda command, **_: ran.append([str(part) for part in command])):
            dist.unpack_build(self.folder / dist.UNSIGNED, self.build)
        (flatpak, finish, build, *options), = ran
        self.assertEqual((flatpak, finish, build), ("flatpak", "build-finish", str(self.build)))
        self.assertCountEqual(options, [
            "--command=machopo", "--share=network", "--socket=wayland", "--socket=pulseaudio", "--device=dri",
            "--talk-name=org.freedesktop.secrets", "--env=PULSE_COOKIE=/app/share/machopo/pulse-cookie"])
        self.assertEqual((self.build / "files/share/machopo/pulse-cookie").read_bytes(), bytes(256))

    def test_what_it_runs_on(self):
        self.lay_out()
        self.assertEqual((self.build / "metadata").read_text(encoding="utf-8").splitlines(), [
            "[Application]", "name=org.machopo.Machopo.Nightly", "runtime=org.freedesktop.Platform/x86_64/26.08",
            "sdk=org.freedesktop.Sdk/x86_64/26.08"])

    def test_what_a_desktop_reads(self):
        """Flatpak lets a program give the desktop only files of its name."""
        share = self.lay_out() / "share"
        entry = (share / "applications/org.machopo.Machopo.Nightly.desktop").read_text(encoding="utf-8").splitlines()
        self.assertEqual(entry[0], "[Desktop Entry]")
        for line in ("Name=Machopo Nightly", "Exec=machopo %u", "Icon=org.machopo.Machopo.Nightly",
                     "StartupWMClass=org.machopo.Machopo.Nightly"):
            self.assertIn(line, entry)
        self.assertTrue((share / "icons/hicolor/scalable/apps/org.machopo.Machopo.Nightly.svg").is_file())
        self.assertTrue((share / "icons/hicolor/256x256/apps/org.machopo.Machopo.Nightly.png").is_file())

    def test_what_a_software_center_reads(self):
        share = self.lay_out() / "share"
        own = ElementTree.parse(share / "metainfo/org.machopo.Machopo.Nightly.metainfo.xml").getroot()
        with gzip.open(share / "app-info/xmls/org.machopo.Machopo.Nightly.xml.gz") as file:
            told, = ElementTree.parse(file).getroot()
        for component in (own, told):
            self.assertEqual(component.findtext("id"), "org.machopo.Machopo.Nightly")
            self.assertEqual(component.findtext("launchable"), "org.machopo.Machopo.Nightly.desktop")
            self.assertEqual(component.findtext("name"), dist.APP)
            release, = component.find("releases")
            self.assertEqual((release.get("version"), release.get("date")), ("2027-01-02 (48773b8d)", "2027-01-02"))
        self.assertIsNone(own.find("icon"))
        for icon in told.findall("icon"):
            size = int(icon.get("width"))
            drawn = (share / f"app-info/icons/flatpak/{size}x{size}" / icon.text).read_bytes()
            self.assertEqual(struct.unpack(">II", drawn[16:24]), (size, size))
        self.assertEqual([icon.get("height") for icon in told.findall("icon")], ["64", "128"])

    def test_one_that_is_no_nightly(self):
        with self.assertRaisesRegex(RuntimeError, "is no nightly"):
            self.lay_out("machopo 0.0.1")


class Signing:
    """`gpg` and `flatpak`, as `flatpak` and `try-flatpak` call them: a
    repository is a commit, a file that is served, and who signed it."""

    def __init__(self, keys: str = "") -> None:
        self.keys, self.made, self.given = keys, 0, b""
        self.ran: list[list[str]] = []
        self.env: list[dict] = []
        self.fails: list[str] | None = None

    def call(self, command: list, **options) -> subprocess.CompletedProcess:
        command = [str(part) for part in command]
        self.ran.append(command)
        self.env.append(dict(os.environ))
        failed = bool(self.fails) and set(self.fails) <= set(command)
        if failed and options.get("check"):
            raise subprocess.CalledProcessError(1, command)
        return subprocess.CompletedProcess(command, int(failed), b"" if failed else self.does(command, options), b"no")

    def does(self, command: list[str], options: dict) -> bytes:
        if "--import" in command:
            self.given = options["input"]
            self.keys = SECRET_KEYS.partition("sec:u:4096:1:CCCC")[0] if not self.keys else self.keys
        elif "--quick-generate-key" in command:
            self.made += 1
            self.keys += f"sec:u:2048:1:{self.made}::::::::\nfpr:::::::::{self.made:040}:\n"
        elif "--list-secret-keys" in command:
            return self.keys.encode()
        elif "--export" in command:
            return b"public " + command[-1].encode()
        elif command[:2] == ["flatpak", "build-export"]:
            repository, build = Path(command[-3]), Path(command[-2])
            binary = (build / "files/bin/machopo").read_bytes()
            commit = repository / "refs/heads/app/org.machopo.Machopo.Nightly/x86_64/nightly"
            commit.parent.mkdir(parents=True)
            commit.write_text(hashlib.sha256(binary).hexdigest() + "\n", encoding="ascii")
            for name, body in {"objects/aa/1.filez": b"small", "objects/bb/2.filez": binary, "tmp/cache": b"",
                               "state/x": b"", ".lock": b"", "config": b""}.items():
                (repository / name).parent.mkdir(parents=True, exist_ok=True)
                (repository / name).write_bytes(body)
            (repository / "commit.sig").write_text(signers(command), encoding="ascii")
        elif command[:2] == ["flatpak", "build-update-repo"]:
            repository = Path(command[-1])
            (repository / "summary.sig").write_text(signers(command), encoding="ascii")
            gives = [Path(part.split("=")[1]).read_bytes() for part in command if part.startswith("--gpg-import=")]
            (repository / "gives").write_bytes(b"\n".join(gives))
        return b""


def signers(command: list[str]) -> str:
    return "\n".join(part.split("=")[1] for part in command if part.startswith("--gpg-sign="))


class MakeFlatpak(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.unsigned = self.folder / dist.UNSIGNED
        unsigned(self.unsigned)

    def make(self, tools: Signing, key: str = "", throwaway: bool = False) -> tuple[int, str]:
        said = io.StringIO()
        with (mock.patch.object(dist.subprocess, "run", tools.call), contextlib.redirect_stdout(said),
              mock.patch.object(dist, "SIGNER", FIRST), mock.patch.dict(os.environ, {dist.FLATPAK_KEY: key})):
            code = dist.cmd_flatpak(argparse.Namespace(file=self.unsigned, throwaway_key=throwaway))
        # Whatever came of it, no key is left, and none was said.
        left = {self.unsigned.name} if code else {self.unsigned.name, dist.REPOSITORY, dist.FLATPAKREF}
        self.assertEqual({path.name for path in self.folder.iterdir()}, left, said.getvalue())
        if key:
            self.assertNotIn(key, said.getvalue())
        return code, said.getvalue()

    def test_signed_with_the_key_it_is_given(self):
        tools = Signing()
        code, said = self.make(tools, key="the key")
        self.assertEqual(code, 0, said)
        self.assertEqual(tools.given, b"the key")
        self.assertIn(FIRST, said)
        with tarfile.open(self.folder / dist.REPOSITORY) as file:
            entries = {entry.name: entry for entry in file.getmembers()}
            signed = [file.extractfile(name).read().decode() for name in ("commit.sig", "summary.sig")]
        self.assertEqual(signed, [FIRST, FIRST])
        self.assertIn("objects/bb/2.filez", entries)
        self.assertFalse({"tmp", "state", ".lock", "tmp/cache"} & set(entries))
        self.assertEqual({(entry.uid, entry.uname, entry.mode) for entry in entries.values() if entry.isfile()},
                         {(0, "root", 0o644)})
        ref = (self.folder / dist.FLATPAKREF).read_text(encoding="utf-8").splitlines()
        self.assertEqual(ref[0], "[Flatpak Ref]")
        for line in ("Name=org.machopo.Machopo.Nightly", "Branch=nightly", "IsRuntime=false",
                     "Url=https://pkg.machopo.org/flatpak/",
                     "GPGKey=" + base64.b64encode(b"public " + FIRST.encode()).decode()):
            self.assertIn(line, ref)

    def test_no_program_is_given_the_key(self):
        """Nor is machopo run where it is."""
        tools = Signing()
        self.make(tools, key="the key")
        for command, env in zip(tools.ran, tools.env):
            self.assertNotIn(dist.FLATPAK_KEY, env, command)
            self.assertNotIn("the key", " ".join(command))
            self.assertIn(command[0], ("gpg", "gpgconf", "flatpak"))

    def test_a_key_is_made_only_if_asked_for(self):
        code, said = self.make(Signing(), throwaway=True)
        self.assertEqual(code, 0, said)
        for key, throwaway in (("", False), ("the key", True)):
            with self.subTest(key):
                for name in (dist.REPOSITORY, dist.FLATPAKREF):
                    (self.folder / name).unlink(missing_ok=True)
                tools = Signing()
                code, said = self.make(tools, key=key, throwaway=throwaway)
                self.assertEqual((code, tools.ran), (1, []))
                self.assertIn(dist.FLATPAK_KEY, said)

    def test_it_isnt_our_key(self):
        """Nobody's Flatpak would take what it signs: it signs nothing."""
        tools = Signing(SECRET_KEYS.replace("1111", "2222").partition("sec:u:4096:1:CCCC")[0])
        code, said = self.make(tools, key="another key")
        self.assertEqual(code, 1)
        self.assertIn(f"which isn't ours, {FIRST}", said)
        self.assertFalse([command for command in tools.ran if "build-export" in command])

    def test_it_isnt_one_key(self):
        code, said = self.make(Signing(SECRET_KEYS), key="two keys")
        self.assertEqual(code, 1)
        self.assertIn("has 2 keys to sign with, not one", said)

    def test_whatever_fails(self):
        for fails in (["--import"], ["build-finish"], ["build-export"], ["build-update-repo"], ["--export"]):
            with self.subTest(fails):
                tools = Signing()
                tools.fails = fails
                code, said = self.make(tools, key="the key")
                self.assertEqual(code, 1)
                self.assertIn("FAILED: ", said)
                # The agent, which has the key, isn't left running.
                if fails != ["build-finish"]:
                    self.assertEqual(tools.ran[-1][0], "gpgconf")

    def test_what_is_no_tar(self):
        said = io.StringIO()
        with mock.patch.object(dist.subprocess, "run") as run, contextlib.redirect_stdout(said):
            for file in (self.folder / "another" / dist.UNSIGNED, Path(__file__)):
                self.assertEqual(dist.cmd_flatpak(argparse.Namespace(file=file, throwaway_key=True)), 2)
        run.assert_not_called()

    def test_the_keys_it_has(self):
        """A key's own fingerprint, not its subkey's."""
        keys = dist.Keys(self.folder / "keys")
        with mock.patch.object(dist.subprocess, "run", Signing(SECRET_KEYS).call):
            self.assertEqual(keys.secret(), [FIRST, SECOND])


class Site(unittest.TestCase):
    """What is served when some days' repositories are one."""

    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()

    def day(self, name: str, **files: str) -> Path:
        """A day's repository: what every day's has, with its own in it."""
        repository = self.folder / name
        ref = "refs/heads/app/org.machopo.Machopo.Nightly/x86_64/nightly"
        for path, body in {"config": "the same", "summary": name, "summary.idx": name, "summary.idx.sig": name,
                           ref: name, "objects/00/shared.filez": "shared", f"objects/01/{name}.filez": name,
                           f"summaries/{name}.gz": name, **files}.items():
            (repository / path).parent.mkdir(parents=True, exist_ok=True)
            (repository / path).write_text(body, encoding="utf-8")
        dist.pack_repository(repository, self.folder / f"{name}.tar")
        return self.folder / f"{name}.tar"

    def site(self, *files: Path) -> tuple[int, str]:
        said = io.StringIO()
        with (mock.patch.object(dist, "OUT", self.folder / "out"), mock.patch.object(dist, "ROOT", self.folder),
              contextlib.redirect_stdout(said)):
            return dist.cmd_flatpak_site(argparse.Namespace(files=list(files))), said.getvalue()

    def test_the_newest_with_what_the_others_indexes_name(self):
        days = [self.day(name) for name in ("third", "second", "first")]
        # One that is no longer among the days, of the time before.
        self.site(self.day("long ago"))
        code, said = self.site(*days)
        self.assertEqual(code, 0, said)
        site = self.folder / "out" / "flatpak-site"
        self.assertIn(b"https://machopo.org/download/", (site / "index.html").read_bytes())
        served = site / "flatpak"
        self.assertTrue(f"/{served.name}/" == dist.urllib.parse.urlsplit(dist.SERVED_AT).path)
        for name in ("summary", "summary.idx", "summary.idx.sig"):
            self.assertEqual((served / name).read_text(encoding="utf-8"), "third")
        self.assertEqual(dist.commit_in(served), "third")
        for name in ("third", "second", "first"):
            self.assertEqual((served / f"objects/01/{name}.filez").read_text(encoding="utf-8"), name)
            self.assertEqual((served / f"summaries/{name}.gz").read_text(encoding="utf-8"), name)
        self.assertEqual(len([path for path in served.rglob("*") if path.is_file()]), 5 + 1 + 3 + 3)

    def test_what_only_an_older_one_has(self):
        """Is nothing of today's."""
        self.site(self.day("new"), self.day("old", **{"refs/heads/app/gone": "old"}))
        self.assertFalse((self.folder / "out/flatpak-site/flatpak/refs/heads/app/gone").exists())

    def test_what_is_no_repository(self):
        code, said = self.site(self.day("new"), self.folder / "none.tar")
        self.assertEqual(code, 2)
        self.assertIn("none.tar", said)
        for name in ("empty", "broken"):
            with self.subTest(name):
                file = self.folder / f"{name}.tar"
                if name == "empty":
                    tarfile.open(file, "w").close()
                else:
                    file.write_bytes(b"not a tar")
                code, said = self.site(file)
                self.assertEqual(code, 1)
                self.assertIn("FAILED: ", said)


class Somebodys(dist.Installed):
    """Flatpak as it is on somebody's machine: it takes what one of the keys
    it knows has signed, and every new key that comes with that. `wrong` is
    what it, or the machopo it has, does that it shouldn't."""

    wrong = ""

    def __init__(self, pages, env) -> None:
        super().__init__(pages, env)
        self.has, self.known, self.remotes = "", [], {"flathub"}
        self.cookies, self.storage, self.running = "", None, False

    def flatpak(self, *args: str, fails: bool = False) -> str:
        served = self.pages.folder
        if args[0] == "list":
            return dist.FLATPAK if self.has else ""
        if args[0] == "info":
            return self.has if "--show-commit" in args else "machopo-nightly"
        if args[0] == "remotes":
            return "\n".join(self.remotes)
        if args[0] == "remote-delete":
            self.remotes.remove(args[-1])
        elif args[0] == "uninstall":
            self.has = self.has if self.wrong == "isn't removed" else ""
        elif args[0] == "install":
            if self.has:
                raise RuntimeError("it is installed already")
            # With the keys of one that was there before, it would know those.
            assert self.remotes == {"flathub"}
            self.remotes.add("machopo-nightly")
            ref = (served / dist.FLATPAKREF).read_text(encoding="utf-8")
            assert f"\nUrl={self.pages.url}/flatpak/\n" in ref
            self.known = [base64.b64decode(re.search("^GPGKey=(.*)$", ref, re.MULTILINE)[1])]
            self.take(served)
        elif args[:2] == ("update", "--appstream"):
            self.write_catalog(dist.ROOT / "target/flatpak/appstream/machopo-nightly/x86_64/active")
        elif args[0] == "update":
            self.take(served)
        return ""

    def take(self, served: Path) -> None:
        signed = {f"public {key}".encode() for key in (served / "summary.sig").read_text(encoding="ascii").split("\n")}
        ours = signed & set(self.known) or self.wrong == "takes a stranger's"
        commit = dist.commit_in(served)
        whole = commit == hashlib.sha256((served / "objects/bb/2.filez").read_bytes()).hexdigest()
        if not ours or not (whole or self.wrong == "takes a changed one"):
            return
        if self.wrong == "isn't updated while it is open" and self.running:
            return
        if self.wrong != "isn't given the next key":
            self.known += (served / "gives").read_bytes().split(b"\n")
        self.has = commit

    def write_catalog(self, folder: Path) -> None:
        shutil.rmtree(folder, ignore_errors=True)
        for size in ("64x64", "128x128"):
            (folder / "icons" / size).mkdir(parents=True)
            if self.wrong != "has no icon":
                (folder / "icons" / size / "i.png").write_bytes(b"")
        name = "" if self.wrong == "has no name" else dist.APP
        (folder / "appstream.xml").write_text(
            f"<components><component><id>{dist.FLATPAK}</id><name>{name}</name><summary>A browser</summary>"
            "<icon>i.png</icon><bundle>app/a</bundle></component></components>", encoding="utf-8")

    def start(self, log) -> mock.Mock:
        self.running = True
        pipe, updated_from = mock.Mock(), self.has
        pipe.events.get_nowait.side_effect = dist.queue.Empty
        path = [""]

        def navigate(url: str) -> str:
            path[0] = url.removeprefix(self.pages.url)
            if path[0] == "/login":
                self.cookies = "login=yes"
            return "a page"

        def evaluate(script: str, _: str):
            if "readyState" in script:
                return f"{path[0]}complete"
            if "innerText" in script:
                old = self.wrong == "opens no tab once it was updated" and self.has != updated_from
                return "" if old else "a new tab"
            if script.startswith("localStorage.there ="):
                self.storage = "yes"
                return "yes"
            return [self.cookies, self.storage]

        def close() -> None:
            self.running = False
            self.cookies = "" if self.wrong == "keeps no cookie" else self.cookies
            self.storage = None if self.wrong == "keeps no storage" else self.storage

        pipe.navigate.side_effect, pipe.evaluate.side_effect, pipe.close.side_effect = navigate, evaluate, close
        pipe.call.return_value = {"targetId": "a tab", "sessionId": "a page"}
        return pipe


class TryFlatpak(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.dist = self.folder / "target" / "dist"
        self.dist.mkdir(parents=True)
        unsigned(self.dist / dist.UNSIGNED)
        with (mock.patch.object(dist.subprocess, "run", Signing().call), contextlib.redirect_stdout(io.StringIO()),
              mock.patch.object(dist, "SIGNER", FIRST), mock.patch.dict(os.environ, {dist.FLATPAK_KEY: "the key"})):
            given = argparse.Namespace(file=self.dist / dist.UNSIGNED, throwaway_key=False)
            self.assertEqual(dist.cmd_flatpak(given), 0)
        self.runs = 0

    def smoke_started(self, name, starts, wasm_page: str, needs) -> int:
        with urllib.request.urlopen(wasm_page) as page:
            self.assertEqual(page.headers["Content-Type"], "text/html")
            self.assertIn(b"application/wasm", page.read())
        self.assertEqual(set(needs), {"H.264", "AAC"})
        return self.runs

    def try_it(self, wrong: str = "") -> tuple[int, str]:
        said = io.StringIO()
        real = dist.ROOT

        class Served(dist.PagesHandler):
            """The repo's pages are still those of the repo."""
            def do_GET(self) -> None:
                with mock.patch.object(dist, "ROOT", real):
                    super().do_GET()

        with (mock.patch.object(dist.subprocess, "run", Signing().call), contextlib.redirect_stdout(said),
              mock.patch.object(dist, "session", lambda folder: contextlib.nullcontext({"HOME": str(folder)})),
              mock.patch.object(dist, "Installed", type("Wrong", (Somebodys,), {"wrong": wrong})),
              mock.patch.object(dist, "smoke_started", self.smoke_started),
              mock.patch.object(dist, "PagesHandler", Served), mock.patch.object(dist, "OUT", self.dist),
              mock.patch.object(dist, "WASM_PAGE", self.folder / dist.WASM_PAGE.relative_to(real)),
              mock.patch.object(dist, "ROOT", self.folder), mock.patch.object(dist, "LIMIT", 0.2),
              mock.patch.object(dist.until, "__defaults__", (0.2,))):
            code = dist.cmd_try_flatpak(argparse.Namespace(file=self.dist / dist.REPOSITORY))
        return code, said.getvalue()

    def test_one_that_is_right(self):
        code, said = self.try_it()
        self.assertEqual(code, 0, said)
        self.assertEqual(len(said.splitlines()), 8, said)
        self.assertEqual({path.name for path in (self.folder / "target").iterdir()}, {"dist", "flatpak"})

    def test_what_is_wrong(self):
        for wrong, why in (
                ("isn't removed", "it is installed already"),
                ("takes a stranger's", "after one signed with a stranger's key, there is"),
                ("takes a changed one", "after one that was changed on its way, there is"),
                ("isn't updated while it is open", "updated while machopo was open, there is"),
                ("opens no tab once it was updated", "a new tab opens: not in"),
                ("isn't given the next key", "signed with the next key alone, there is"),
                ("has no name", "a software center would be told"),
                ("has no icon", "a software center would be told"),
                ("keeps no cookie", r"at /login/again .* \['', 'yes'\]"),
                ("keeps no storage", r"at /login/again .* \['login=yes', None\]")):
            with self.subTest(wrong):
                code, said = self.try_it(wrong)
                self.assertEqual(code, 1, said)
                self.assertRegex(said, f"FAILED: .*{why}")

    def test_one_that_doesnt_run(self):
        self.runs = 1
        code, said = self.try_it()
        self.assertEqual(code, 1)
        self.assertIn("what it installed doesn't run", said)

    def test_what_it_leaves_on_the_desktop(self):
        exported = self.folder / "target/flatpak/exports/share/applications" / f"{dist.FLATPAK}.desktop"
        exported.parent.mkdir(parents=True)
        exported.write_bytes(b"")
        code, said = self.try_it()
        self.assertEqual(code, 1)
        self.assertIn(f"removed, it leaves {[str(exported)]}", said)

    def test_what_it_was_made_of_isnt_there(self):
        (self.dist / dist.UNSIGNED).unlink()
        code, said = self.try_it()
        self.assertEqual(code, 2)
        self.assertIn("no Flatpak to try", said)

    def test_smoke_isnt_for_it(self):
        """Which would run the file."""
        for name in (dist.UNSIGNED, dist.REPOSITORY):
            with self.subTest(name), contextlib.redirect_stdout(io.StringIO()) as said:
                self.assertEqual(dist.cmd_smoke(argparse.Namespace(file=self.dist / name)), 2)
                self.assertIn("try-flatpak", said.getvalue())

    def test_what_is_served(self):
        pages = dist.Pages(self.folder / "pages")
        self.addCleanup(pages.close)
        (self.folder / "pages").mkdir()
        (self.folder / "pages" / "summary").write_bytes(b"a summary")
        with urllib.request.urlopen(f"{pages.url}/flatpak/summary") as answer:
            self.assertEqual(answer.read(), b"a summary")
        with urllib.request.urlopen(f"{pages.url}/login") as answer:
            self.assertTrue(answer.headers["Set-Cookie"].startswith("login=yes; Max-Age="))
        with urllib.request.urlopen(f"{pages.url}/login/again") as answer:
            self.assertIsNone(answer.headers["Set-Cookie"])
        for path in ("/flatpak/none", "/flatpak/%2E%2E/target/dist/" + dist.REPOSITORY, "/summary"):
            with self.subTest(path), self.assertRaises(urllib.error.HTTPError) as error:
                urllib.request.urlopen(pages.url + path)
            self.assertEqual(error.exception.code, 404)
            error.exception.close()


class Mac:
    """macOS's own tools, as `sign` calls them: each does what is right, but
    for what a test changes."""

    def __init__(self) -> None:
        self.ran: list[list[str]] = []
        self.env: list[dict] = []
        self.listed = ["/Users/someone/login.keychain-db"]
        self.keychains: set[str] = set()
        self.found = FOUND
        self.answer = json.dumps({"id": "a-submission", "status": "Accepted", "message": "Processing complete"})
        # The command that fails: what it starts with.
        self.fails: list[str] | None = None

    def call(self, command: list, **options) -> subprocess.CompletedProcess:
        command = [str(part) for part in command]
        self.ran.append(command)
        self.env.append(dict(os.environ))
        if self.fails and command[:len(self.fails)] == self.fails:
            if options.get("check"):
                raise subprocess.CalledProcessError(1, command)
            return subprocess.CompletedProcess(command, 1, "", "it broke")
        said = self.does(command)
        return subprocess.CompletedProcess(command, 0, said or "", "")

    def does(self, command: list[str]) -> str | None:
        if command[0] == "codesign" and IDENTITY in command:
            # It finds a key in the keychains that are listed, of which the
            # login one has what else someone's machine signs with meanwhile.
            assert set(self.listed) == self.keychains | {"/Users/someone/login.keychain-db"}
        if command[:2] == ["hdiutil", "attach"]:
            binary = Path(command[command.index("-mountpoint") + 1]) / "Machopo.app/Contents/MacOS/machopo"
            binary.parent.mkdir(parents=True)
            binary.write_text("no one's", encoding="utf-8")
            (binary.parents[1] / "Resources").mkdir()
            (binary.parents[1] / "Resources" / "README.txt").write_text("words", encoding="utf-8")
        elif command[0] == "ditto":
            shutil.copytree(command[1], command[2])
        elif command[:2] == ["codesign", "--force"]:
            (Path(command[-1]) / "Contents/MacOS/machopo").write_text("ours", encoding="utf-8")
        elif command[:2] == ["hdiutil", "create"]:
            stage = Path(command[command.index("-srcfolder") + 1])
            shutil.copy(stage / "Machopo.app/Contents/MacOS/machopo", command[-1])
        elif command[:2] == ["security", "list-keychains"]:
            if "-s" in command:
                self.listed = command[command.index("-s") + 1:]
            return "".join(f'    "{keychain}"\n' for keychain in self.listed)
        elif command[:2] == ["security", "create-keychain"]:
            self.keychains.add(command[-1])
        elif command[:2] == ["security", "delete-keychain"]:
            self.keychains.remove(command[-1])
        elif command[:2] == ["security", "import"]:
            assert Path(command[2]).read_bytes() == b"a certificate"
        elif command[:2] == ["security", "find-identity"]:
            return self.found
        elif command[:3] == ["xcrun", "notarytool", "submit"]:
            assert Path(command[command.index("--key") + 1]).read_text(encoding="utf-8") == "the\nkey\n"
            # By now the key that signs is gone.
            assert not self.keychains
            return self.answer
        elif command[:3] == ["xcrun", "notarytool", "log"]:
            return "why Apple says no"
        return None

    def named(self, *start: str) -> list[list[str]]:
        return [command for command in self.ran if command[:len(start)] == list(start)]


class Sign(unittest.TestCase):
    GIVEN = {"MACHOPO_SIGNING_CERTIFICATE": base64.b64encode(b"a certificate").decode() + "\n",
             "MACHOPO_SIGNING_PASSWORD": "a password", "MACHOPO_NOTARY_KEY": "the\nkey\n",
             "MACHOPO_NOTARY_KEY_ID": "KEY1234567", "MACHOPO_NOTARY_ISSUER": "an-issuer"}

    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.dmg = self.folder / "machopo.dmg"
        self.dmg.write_text("no one's", encoding="utf-8")

    def sign(self, mac: Mac, given: dict | None = None) -> tuple[int, str]:
        said = io.StringIO()
        with (mock.patch.object(dist.subprocess, "run", mac.call), mock.patch.object(dist.os, "symlink"),
              mock.patch.dict(os.environ, self.GIVEN if given is None else given), contextlib.redirect_stdout(said)):
            code = dist.cmd_sign(argparse.Namespace(file=self.dmg))
        # Whatever came of it, no key is left, nor a file one was in, and
        # whoever ran it has their keychains as they were.
        self.assertEqual(mac.keychains, set())
        self.assertEqual(mac.listed, ["/Users/someone/login.keychain-db"])
        self.assertEqual(list(self.folder.iterdir()), [self.dmg])
        for secret in ("a password", "the\nkey", self.GIVEN["MACHOPO_SIGNING_CERTIFICATE"].strip(), "Someone"):
            self.assertNotIn(secret, said.getvalue())
        self.assertEqual(self.dmg.read_text(encoding="utf-8"), "no one's" if code else "ours")
        return code, said.getvalue()

    def test_signed_and_notarized(self):
        mac = Mac()
        code, said = self.sign(mac)
        self.assertEqual(code, 0, said)
        app, dmg = (command for command in mac.named("codesign") if "--sign" in command)
        for command in (app, dmg):
            self.assertEqual(command[command.index("--sign") + 1], IDENTITY)
            self.assertIn("--timestamp", command)
        self.assertEqual(app[app.index("--options") + 1], "runtime")
        self.assertEqual(app[app.index("--entitlements") + 1], str(dist.ENTITLEMENTS))
        # The file that Apple has seen is the one that is stapled, and the one
        # that is asked about before it replaces the other.
        submit, = mac.named("xcrun", "notarytool", "submit")
        self.assertIn("--wait", submit)
        self.assertEqual({submit[submit.index("--key-id") + 1], submit[submit.index("--issuer") + 1]},
                         {"KEY1234567", "an-issuer"})
        self.assertEqual(mac.named("xcrun", "stapler", "staple"), [["xcrun", "stapler", "staple", submit[3]]])
        self.assertEqual(dmg[-1], submit[3])
        asked = mac.named("spctl")
        self.assertEqual([command[-1] for command in asked], [submit[3], app[-1]])
        self.assertLess(mac.ran.index(mac.named("xcrun", "stapler")[0]), mac.ran.index(asked[0]))

    def test_no_program_is_given_the_secrets(self):
        mac = Mac()
        self.sign(mac)
        for command, env in zip(mac.ran, mac.env):
            self.assertFalse(set(self.GIVEN) & set(env), command)

    def test_a_secret_that_isnt_there(self):
        for name in self.GIVEN:
            with self.subTest(name):
                mac = Mac()
                code, said = self.sign(mac, {**self.GIVEN, name: ""})
                self.assertEqual((code, mac.ran), (1, []))
                self.assertIn(name, said)

    def test_whatever_fails(self):
        for fails in (["hdiutil", "attach"], ["security", "create-keychain"], ["security", "import"],
                      ["security", "set-key-partition-list"], ["codesign", "--force"], ["codesign", "--verify"],
                      ["hdiutil", "create"], ["codesign", "--timestamp"], ["xcrun", "stapler"], ["spctl"]):
            with self.subTest(fails):
                mac = Mac()
                mac.fails = fails
                code, said = self.sign(mac)
                self.assertEqual(code, 1)
                self.assertIn("FAILED: ", said)

    def test_a_certificate_that_isnt_one_of_ours(self):
        for found in ("     0 valid identities found\n",
                      FOUND.replace("Developer ID Application", "Apple Development"),
                      FOUND + FOUND.replace("0123", "4567")):
            with self.subTest(found):
                mac = Mac()
                mac.found = found
                code, said = self.sign(mac)
                self.assertEqual((code, mac.named("codesign")), (1, []))
                self.assertIn("valid Developer ID Application identities, not one", said)

    def test_apple_says_no(self):
        for status, reasons in (("Invalid", True), ("Rejected", True), ("In Progress", False), (None, False)):
            with self.subTest(status):
                mac = Mac()
                mac.answer = json.dumps({"id": "a-submission", "status": status, "message": "a message"})
                code, said = self.sign(mac)
                self.assertEqual(code, 1)
                self.assertIn(f"Apple hasn't accepted it: {status} (a message)", said)
                self.assertEqual("why Apple says no" in said, reasons)
                self.assertEqual(mac.named("xcrun", "stapler"), [])

    def test_apple_says_nothing(self):
        mac = Mac()
        mac.fails = ["xcrun", "notarytool", "submit"]
        code, said = self.sign(mac)
        self.assertEqual(code, 1)
        self.assertIn("no answer of Apple's: it broke", said)

    def test_what_is_no_dmg(self):
        said = io.StringIO()
        with mock.patch.object(dist.subprocess, "run") as run, contextlib.redirect_stdout(said):
            for file in (self.folder / "another.dmg", Path(__file__)):
                self.assertEqual(dist.cmd_sign(argparse.Namespace(file=file)), 2)
        run.assert_not_called()


if __name__ == "__main__":
    unittest.main()

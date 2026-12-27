"""Tests of `dist.py`. `smoke` fails on a machopo that doesn't run JS,
WebAssembly or its GPU process, draws something else, or crashes, and passes
on one that does: the machopo is a stand-in that answers as told. `package`
stops at a license that isn't there or a machopo of another version, and what
it packs is what `smoke` unpacks; `sources` stops at another commit and at a
source with something missing. Nothing is built or downloaded here.

    python3 scripts/dist_test.py [-k NAME]
"""

from __future__ import annotations

import base64
import contextlib
import importlib.util
import io
import json
import os
import plistlib
import queue
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
import zlib
from pathlib import Path
from unittest import mock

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

    def test_a_zip(self):
        archive = self.folder / "machopo.zip"
        dist.zip_folder(self.stage, archive)
        with zipfile.ZipFile(archive) as file:
            self.assertIn("machopo/licenses/V8.txt", file.namelist())
        machopo = dist.unpack(archive, self.folder / "out")
        self.assertEqual(machopo.read_text(encoding="utf-8"), "machopo.exe")

    def test_a_tar(self):
        archive = self.folder / "machopo.tar.gz"
        dist.tar_folder(self.stage, archive)
        with tarfile.open(archive) as file:
            entries = {entry.name: entry for entry in file.getmembers()}
        self.assertEqual(entries["machopo/machopo"].mode, 0o755)
        self.assertEqual(entries["machopo/licenses"].mode, 0o755)
        self.assertEqual(entries["machopo/licenses/V8.txt"].mode, 0o644)
        self.assertEqual({(entry.uid, entry.gid, entry.uname, entry.gname) for entry in entries.values()},
                         {(0, 0, "root", "root")})
        machopo = dist.unpack(archive, self.folder / "out")
        self.assertEqual(machopo.read_text(encoding="utf-8"), "machopo")

    def test_what_is_no_download(self):
        with self.assertRaisesRegex(RuntimeError, "no download"):
            dist.unpack(self.folder / "machopo.rar", self.folder)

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

    def test_what_a_linux_desktop_reads(self):
        """The names it uses are those of the files beside it."""
        desktop = (dist.RESOURCES / "linux" / "machopo.desktop").read_text(encoding="utf-8")
        self.assertIn("\nExec=machopo %u\n", desktop)
        self.assertIn("\nIcon=machopo\n", desktop)


if __name__ == "__main__":
    unittest.main()

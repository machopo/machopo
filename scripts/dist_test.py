"""Tests of `dist.py smoke`: that it fails on a machopo that doesn't run
JS, WebAssembly or its GPU process, draws something else, or crashes, and
passes on one that does. The machopo is a stand-in that answers as told.

    python3 scripts/dist_test.py [-k NAME]
"""

from __future__ import annotations

import base64
import importlib.util
import queue
import struct
import sys
import unittest
import zlib
from pathlib import Path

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
        return "data:complete"

    def call(self, method: str, _params=None, _session=None, timeout: float = 30) -> dict:
        if method == "Browser.getVersion":
            return {"product": "machopo/0"}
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
        self.assertEqual(len(done), 4)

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


if __name__ == "__main__":
    unittest.main()

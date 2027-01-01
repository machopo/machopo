#!/usr/bin/env python3
"""Tests of `bench.py canvas` (`canvas.py`): how long a GPU worked as its
driver tells, what a frame took, the report, and a run of machopo (the dev
profile, headless) of each of the page's kinds, its canvas drawn by the CPU
and by the GPU process.

    python3 scripts/bench/canvas/canvas_test.py
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import canvas  # noqa: E402
import common  # noqa: E402


def client(number: int, gfx: int, compute: int, vram: int) -> str:
    return (f"pos:\t0\ndrm-driver:\tamdgpu\ndrm-client-id:\t{number}\ndrm-pdev:\t0000:c1:00.0\n"
            f"drm-engine-gfx:\t{gfx} ns\ndrm-engine-compute:\t{compute} ns\ndrm-engine-capacity-compute:\t4\n"
            f"drm-memory-vram:\t7 KiB\ndrm-resident-vram:\t{vram} KiB\ndrm-resident-gtt:\t1 MiB\n"
            f"drm-resident-cpu:\t9 KiB\n")


class Reading(unittest.TestCase):
    def test_a_client_counts_once_and_a_childs_too(self):
        with tempfile.TemporaryDirectory() as made:
            proc = Path(made)
            for pid, children, infos in (("10", "11 12", ["pos:\t0\n"]), ("11", "", [client(3, 5_000_000, 0, 1024)] * 2),
                                         ("12", "13", []), ("13", "", [client(4, 1_000_000, 2_000_000, 0)]),
                                         ("14", "", [client(5, 9_000_000, 0, 0)])):
                (proc / pid / "task" / pid).mkdir(parents=True)
                (proc / pid / "task" / pid / "children").write_text(children)
                (proc / pid / "fdinfo").mkdir()
                for fd, info in enumerate(infos):
                    (proc / pid / "fdinfo" / str(fd)).write_text(info)
            busy, memory = canvas.gpu_use(10, proc)
            self.assertAlmostEqual(busy, 0.008)
            self.assertEqual(memory, 3 << 20)
            self.assertEqual(canvas.gpu_use(12, proc), (0.003, 1 << 20))
            (proc / "11" / "fdinfo" / "0").unlink()
            (proc / "11" / "fdinfo" / "1").unlink()
            self.assertIsNone(canvas.gpu_use(11, proc))

    def test_what_a_frame_took(self):
        before, after = (10.0, 100, 1.0, (2.0, 5)), (15.0, 350, 2.0, (2.5, 3 << 20))
        self.assertEqual(canvas.per_frame(before, after), {"fps": 50, "cpu": 4, "gpu": 2, "memory": 3})
        untold = canvas.per_frame((10.0, 100, None, None), (15.0, 350, None, None))
        self.assertEqual(untold, {"fps": 50, "cpu": None, "gpu": None, "memory": None})
        with self.assertRaises(SystemExit):
            canvas.per_frame(before, (15.0, 100, 2.0, None))

    def test_the_report_has_each_browsers_median(self):
        def runs(*cpu: float) -> dict:
            return canvas.together([{"size": "20×10", "fps": 60, "cpu": ms, "gpu": None, "memory": 40} for ms in cpu])

        env = {"date": "2027-01-01", "machopo": "abc", "profile": "perf", "chrome": "160", "os": "Linux", "cpu": "a CPU",
               "power": "AC"}
        text = canvas.report({"chart 2": {"machopo, CPU": runs(8, 90, 10), "Chrome": runs(1, 2, 3)}}, env, 3, 5)
        self.assertIn("In each cell: machopo, CPU / Chrome.", text)
        self.assertIn("| chart | 20×10 | 10.0 / 2.0 | — / — | 40 / 40 | 60 / 60 |\n", text)


class Running(unittest.TestCase):
    """The GPU is this machine's, or a CPU that stands in for one."""

    def test_each_kind_is_drawn_by_whom_it_is_to_be(self):
        binary = common.machopo_binary()
        # The video is decoded by the CPU, as all tests have it.
        both = ["--webgl=any", "--disable-accelerated-video-decode"]
        by_any = {"machopo, GPU": ["--gpu-raster=any", "--gpu-canvas", *both],
                  "machopo, CPU": ["--gpu-raster=off", *both]}
        video = common.ROOT / "crates" / "media" / "tests" / "data" / "moving.webm"
        with mock.patch.object(canvas, "SETTLE", 1.0), mock.patch.dict(canvas.SWITCHES, by_any):
            for kind in canvas.KINDS:
                got = canvas.measure("machopo, GPU", binary, kind, 1, 0.3, video)
                self.assertEqual(got["size"], "1280×726", kind)
                self.assertGreater(got["fps"], 0, kind)
            canvas.measure("machopo, CPU", binary, "blank", 1, 0.3)
            # Nor are those of what is read back to be drawn.
            with mock.patch.object(canvas, "READ", canvas.ON_GPU):
                with self.assertRaisesRegex(SystemExit, "was read for canvas"):
                    canvas.measure("machopo, GPU", binary, "canvas", 1, 0.3)
            # The CPU's numbers aren't taken for the GPU's.
            with mock.patch.dict(canvas.SWITCHES, {"machopo, GPU": ["--gpu-raster=off", "--gpu-canvas"]}):
                with self.assertRaisesRegex(SystemExit, "the CPU drew the canvas of blank"):
                    canvas.measure("machopo, GPU", binary, "blank", 1, 0.3)


if __name__ == "__main__":
    unittest.main()

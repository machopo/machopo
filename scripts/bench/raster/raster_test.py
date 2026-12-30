#!/usr/bin/env python3
"""Tests of `bench.py raster` (`raster.py`): what it reads from a trace and
the compositor's log, its report, and a run of machopo (the dev profile,
headless) on a tall page of its own, scrolled and resized a few steps.

    python3 scripts/bench/raster/raster_test.py
"""

from __future__ import annotations

import argparse
import contextlib
import io
import json
import os
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import raster  # noqa: E402
import replay  # noqa: E402
import speedometer  # noqa: E402


class ReadingTests(unittest.TestCase):
    """What the tool makes of a trace's slices and of the log."""

    def test_named_slices_with_their_spans(self):
        slices = [(0, "TileManager::PrepareTiles"), (1, "raster::playback"), (3, None), (4, "raster::playback"),
                  (6, None), (7, None), (8, "Other"), (9, None)]
        self.assertEqual(raster.spans(slices, {"TileManager::PrepareTiles", "raster::playback"}),
                         [("raster::playback", 1, 3), ("raster::playback", 4, 6), ("TileManager::PrepareTiles", 0, 7)])

    def test_a_phase_counts_what_began_in_it(self):
        found = [("A", 0, 2_000_000), ("A", 10_000_000, 13_500_000), ("A", 30_000_000, 31_000_000),
                 ("A", 40_000_000, 49_000_000), ("B", 10_000_000, 90_000_000)]
        # From 10 ms to 30 ms: the two As that begin in it (the last one at
        # its edge), not those before or after it, nor the B.
        self.assertEqual(raster.summary(found, "A", (10_000_000, 30_000_000)),
                         {"count": 2, "total_ms": 4.5, "max_ms": 3.5})
        self.assertEqual(raster.summary(found, "C", (0, 1)), {"count": 0, "total_ms": 0, "max_ms": 0})

    def test_the_logs_tiles_in_a_phase(self):
        log = "\n".join([
            "\x1b[2m2026-10-18T10:00:00.500000Z\x1b[0m \x1b[34mDEBUG\x1b[0m Compositor compositor::layer_tree_host_impl: "
            "prepared tiles rastered=180 solid=171 skipped=3 kept=2985",
            "2026-10-18T10:00:01.000000Z DEBUG Compositor compositor::layer_tree_host_impl: "
            "prepared tiles rastered=20 solid=5 skipped=40 kept=10 gpu=12",
            "2026-10-18T10:00:01.000000Z  INFO main browser: something else",
            "2026-10-18T10:00:03.000000Z DEBUG Compositor compositor::layer_tree_host_impl: "
            "prepared tiles rastered=7 solid=7 kept=0",
            # Before tiles were skipped, the log didn't say.
        ])
        start = 1792317600.0  # 2026-10-18T10:00:00Z
        none = dict.fromkeys(raster.COUNTS, 0)
        # What the log didn't say yet is 0.
        self.assertEqual(raster.tiles_in_log(log, (start, start + 2)),
                         {**none, "rastered": 200, "solid": 176, "skipped": 43, "gpu": 12})
        self.assertEqual(raster.tiles_in_log(log, (start + 2.5, start + 4)), {**none, "rastered": 7, "solid": 7})

    def test_the_logs_frames_on_their_way_to_the_screen(self):
        at = "2026-10-18T10:00:0"
        log = "\n".join([
            # The browser's UI's own, on its thread and its sink: not the tab's.
            f"{at}0.000000Z DEBUG main compositor::layer_tree_host_impl: frame submitted frame_token=1",
            f"{at}0.000100Z DEBUG VizCompositorThread viz::display: viz: frame arrived client_id=0 sink_id=1 "
            "frame_token=1",
            f"\x1b[2m{at}1.000000Z\x1b[0m DEBUG Compositor compositor::layer_tree_host_impl: frame submitted "
            "frame_token=1",
            f"{at}1.000500Z DEBUG VizCompositorThread viz::display: viz: frame arrived client_id=2 sink_id=1 "
            "frame_token=1",
            f"{at}1.001000Z DEBUG Compositor compositor::layer_tree_host_impl: frame submitted frame_token=2",
            f"{at}1.001200Z DEBUG VizCompositorThread viz::display: viz: frame arrived client_id=2 sink_id=1 "
            "frame_token=2",
            # One draw, of the browser's frame and the tab's second: the
            # first was never on the screen itself.
            f"{at}1.003000Z DEBUG VizCompositorThread viz::display: viz: frame drawn client_id=0 sink_id=1 "
            "frame_token=1",
            f"{at}1.003000Z DEBUG VizCompositorThread viz::display: viz: frame drawn client_id=2 sink_id=1 "
            "frame_token=2",
            # The same frame drawn again (the browser's own changed).
            f"{at}1.009000Z DEBUG VizCompositorThread viz::display: viz: frame drawn client_id=2 sink_id=1 "
            "frame_token=2",
            f"{at}2.000000Z DEBUG Compositor compositor::layer_tree_host_impl: frame submitted frame_token=3",
            f"{at}2.010000Z DEBUG VizCompositorThread viz::display: viz: frame drawn client_id=2 sink_id=1 "
            "frame_token=3",
            f"{at}3.000000Z  INFO main browser: a frame of something else",
        ])
        start = 1792317600.0  # 2026-10-18T10:00:00Z
        frames = raster.frames_in_log(log)
        self.assertEqual([token for _, token in frames["submitted"]], [1, 2, 3])
        self.assertEqual([token for _, token in frames["arrived"]], [1, 2])
        self.assertEqual([token for _, token in frames["drawn"]], [2, 2, 3])
        # The frames submitted in the second from 1 s: both took until the
        # draw at 1.003 (3 ms and 2 ms), and 0.5 ms and 0.2 ms to Viz.
        took = raster.frame_latency(frames, (start + 0.5, start + 1.5))
        self.assertEqual(took["to_screen"], {"count": 2, "median_ms": 3.0, "p95_ms": 3.0, "max_ms": 3.0})
        self.assertEqual(took["to_viz"], {"count": 2, "median_ms": 0.5, "p95_ms": 0.5, "max_ms": 0.5})
        # The third: 10 ms; it never said it arrived.
        took = raster.frame_latency(frames, (start + 1.5, start + 2.5))
        self.assertEqual(took["to_screen"], {"count": 1, "median_ms": 10.0, "p95_ms": 10.0, "max_ms": 10.0})
        self.assertEqual(took["to_viz"]["count"], 0)
        # A frame no draw followed counts for nothing.
        del frames["drawn"][-1]
        self.assertEqual(raster.frame_latency(frames, (start + 1.5, start + 2.5))["to_screen"]["count"], 0)
        self.assertEqual(raster.percentile([], 0.5), 0.0)
        self.assertEqual(raster.percentile([1.0, 2.0, 3.0, 4.0], 0.95), 4.0)

    def test_a_renderer_processs_traces_are_beside_the_browsers(self):
        with tempfile.TemporaryDirectory() as folder:
            trace = Path(folder) / "page.pftrace"
            for name in ("page.pftrace", "page.pftrace.412", "page.pftrace.97", "page.pftrace.old", "page.log",
                         "other.pftrace.5"):
                (Path(folder) / name).write_bytes(b"")
            self.assertEqual([path.name for path in raster.child_traces(trace)],
                             ["page.pftrace.412", "page.pftrace.97"])

    def test_a_threads_name_is_cut_as_linux_and_macos_cut_it(self):
        # Windows's trace has Viz's thread's whole name, the others' 15
        # bytes of it: the same thread, read under the cut name.
        traces = {Path("windows"): {"VizCompositorThread": [(1, "Display::DrawAndSwap"), (2, None)],
                                    "Chrome_IOThread": [(1, "ChannelHost::OnMessage"), (2, None)]},
                  Path("macos"): {"VizCompositorTh": [(3, "Display::DrawAndSwap"), (4, None)]}}
        with mock.patch.object(speedometer, "perfetto_slices", side_effect=traces.get):
            slices = raster.thread_slices(list(traces))
        self.assertEqual(slices, {"VizCompositorTh": [(1, "Display::DrawAndSwap"), (2, None),
                                                      (3, "Display::DrawAndSwap"), (4, None)],
                                  raster.IO_THREAD: [(1, "ChannelHost::OnMessage"), (2, None)]})
        # A character that doesn't fit whole is left out, as Linux's
        # `pthread_setname_np` takes bytes.
        self.assertEqual(raster.thread_name("VizCompositorTé"), "VizCompositorT")

    def test_the_cpu_time_of_the_threads_that_draw(self):
        # `browser`'s children: a renderer, a GPU process, and one of another
        # kind; and a renderer of another machopo's.
        def process(proc, pid, parent, kind, threads):
            (proc / str(pid)).mkdir()
            (proc / str(pid) / "cmdline").write_bytes(f"/a/machopo\0--type={kind}\0".encode())
            (proc / str(pid) / "stat").write_text(f"{pid} (a) name) S {parent} 1 1 0\n", encoding="utf-8")
            for tid, (name, ns) in enumerate(threads.items(), pid):
                thread = proc / str(pid) / "task" / str(tid)
                thread.mkdir(parents=True)
                (thread / "comm").write_text(name + "\n", encoding="utf-8")
                (thread / "schedstat").write_text(f"{ns} 7 3\n", encoding="utf-8")

        with tempfile.TemporaryDirectory() as folder:
            proc = Path(folder)
            process(proc, 20, 10, "renderer", {"CrRendererMain": 100, "Compositor": 30})
            process(proc, 30, 10, "renderer", {"CrRendererMain": 1, "Compositor": 2})
            process(proc, 40, 10, "gpu", {"CrGpuMain": 500, "Compositor": 60})
            process(proc, 50, 10, "utility", {"CrGpuMain": 7000})
            process(proc, 60, 11, "renderer", {"Compositor": 7000})
            # One that has just ended, and what isn't a process.
            (proc / "70").mkdir()
            (proc / "self").mkdir()
            clock = {20: 131, 30: 3, 40: 561}
            spent = raster.cpu_time(10, proc, clock.__getitem__)
            self.assertEqual(spent, {("renderer", 20): 131, ("Compositor", 20): 30, ("renderer", 30): 3,
                                     ("Compositor", 30): 2, ("gpu", 40): 561, ("CrGpuMain", 40): 500})
            self.assertEqual(raster.cpu_time(10, proc / "none"), {})
        # Since then one renderer has ended, and another begun.
        after = {**spent, ("renderer", 20): 200, ("Compositor", 20): 35, ("renderer", 80): 7, ("Compositor", 80): 1}
        del after["renderer", 30], after["Compositor", 30]
        self.assertEqual(raster.cpu_between(spent, after), {"Compositor": 6, "CrGpuMain": 0, "renderer": 76, "gpu": 0})

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux's")
    def test_the_clock_of_a_process(self):
        # Its threads that have ended too.
        def work():
            until = time.thread_time_ns() + 20_000_000
            while time.thread_time_ns() < until:
                pass

        before = raster.process_clock(os.getpid())
        thread = threading.Thread(target=work)
        thread.start()
        thread.join()
        self.assertGreaterEqual(raster.process_clock(os.getpid()) - before, 20_000_000)
        with self.assertRaises(OSError):
            raster.process_clock(2**22 + 1)

    def test_the_window_shrinks_and_grows_back(self):
        sizes = raster.resize_sizes()
        self.assertEqual(len(sizes), 2 * raster.RESIZE_STEPS)
        self.assertEqual((sizes[0], sizes[raster.RESIZE_STEPS - 1], sizes[-1]),
                         (raster.WINDOW, raster.SMALLEST, raster.WINDOW))

    @unittest.skipUnless(sys.platform == "darwin" or sys.platform.startswith("linux"), "macOS's or Linux's")
    def test_the_trace_clock_is_perfettos(self):
        clock = time.CLOCK_UPTIME_RAW if sys.platform == "darwin" else time.CLOCK_BOOTTIME
        before = time.clock_gettime_ns(clock)
        now = raster.trace_now()
        self.assertLessEqual(before, now)
        self.assertLess(now - before, 1_000_000_000)

    def test_the_report(self):
        results = {"page": {
            "scroll": {"prepare_tiles": {"count": 4, "total_ms": 10.0, "max_ms": 5.0},
                       "raster": {"count": 8, "total_ms": 8.0, "max_ms": 1.0},
                       "main_frames": {"count": 4, "total_ms": 2.0, "max_ms": 1.0},
                       "parts": {"raster::scene": {"count": 8, "total_ms": 5.0, "max_ms": 1.0},
                                 "raster::render": {"count": 8, "total_ms": 2.0, "max_ms": 1.0},
                                 "TileManager::ScanTile": {"count": 8, "total_ms": 0.5, "max_ms": 0.1},
                                 "TileManager::UploadTile": {"count": 2, "total_ms": 1.0, "max_ms": 0.6},
                                 "SharedImage::Write": {"count": 2, "total_ms": 0.6, "max_ms": 0.4},
                                 "SharedImage::Submit": {"count": 2, "total_ms": 0.3, "max_ms": 0.2}},
                       "browser": {"ChannelHost::OnMessage": {"count": 30, "total_ms": 1.5, "max_ms": 0.2},
                                   "FrameSinkChannel::OnMessage": {"count": 9, "total_ms": 0.9, "max_ms": 0.3},
                                   "SharedImage::Write": {"count": 2, "total_ms": 0.6, "max_ms": 0.4},
                                   "SharedImage::StageTexture": {"count": 1, "total_ms": 0.1, "max_ms": 0.1},
                                   "SharedImage::Submit": {"count": 2, "total_ms": 0.4, "max_ms": 0.3},
                                   "GpuRaster::Images": {"count": 1, "total_ms": 0.4, "max_ms": 0.4},
                                   "GpuRaster::Draw": {"count": 2, "total_ms": 1.6, "max_ms": 0.9},
                                   "CrGpuMain::DrawFrame": {"count": 4, "total_ms": 3.0, "max_ms": 1.0}},
                       "frames": {"to_viz": {"count": 4, "median_ms": 0.05, "p95_ms": 0.2, "max_ms": 0.2},
                                  "to_screen": {"count": 4, "median_ms": 1.2, "p95_ms": 2.5, "max_ms": 2.5}},
                       "cpu_ms": {"Compositor": 5.5, "CrGpuMain": 2.25, "renderer": 7.0, "gpu": 3.0},
                       "tiles": {"rastered": 8, "solid": 6, "skipped": 12, "gpu": 4, "on_gpu": 3}},
            "resize": {"prepare_tiles": {"count": 0, "total_ms": 0, "max_ms": 0},
                       "raster": {"count": 0, "total_ms": 0, "max_ms": 0},
                       "main_frames": {"count": 0, "total_ms": 0, "max_ms": 0},
                       "cpu_ms": {"Compositor": 0.0, "CrGpuMain": 0.0, "renderer": 0.0, "gpu": 0.0},
                       "tiles": {"rastered": 0, "solid": 0, "skipped": 0, "on_gpu": 0}},
        }}
        env = {"os": "macOS", "cpu": "arm", "power": "AC"}
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(raster, "RESULTS", Path(folder)):
            text = raster.write_report(results, env, False, 2.0).read_text(encoding="utf-8")
            self.assertTrue((Path(folder) / "raster.json").exists())
            threaded = raster.write_report(results, env, False, 2.0, 3).read_text(encoding="utf-8")
            named = Path(folder) / "another"
            named.mkdir()
            old = Path("/old/machopo")
            other = raster.write_report(results, env, False, 2.0, None, True, named, old)
            single = other.read_text(encoding="utf-8")
            other = raster.write_report(results, env, False, 2.0, None, False, named, old)
            self.assertEqual(other, named / "raster.md")
            other = other.read_text(encoding="utf-8")
            threads = raster.write_report(results, env, False, 2.0, None, False, named, None, False)
            threads = threads.read_text(encoding="utf-8")
            on_gpu = raster.write_report(results, env, False, 2.0, gpu_raster="any").read_text(encoding="utf-8")
            for phase in results["page"].values():
                phase["cpu_ms"] = dict.fromkeys(phase["cpu_ms"], 0.0)
            untold = raster.write_report(results, env, False, 2.0).read_text(encoding="utf-8")
        self.assertIn("a renderer process for the tab, Viz in a GPU process, headless", text)
        self.assertIn("a renderer process for the tab, Viz in the browser's process, headless", threads)
        # The path as this platform writes it (`\old\machopo` on Windows).
        self.assertIn(f"machopo at `{old}`, the renderer in the browser's process, Viz in the browser's process, "
                      "headless", single)
        self.assertIn(f"machopo at `{old}`, a renderer process for the tab, Viz in a GPU process, headless", other)
        # The browser's side and the GPU process's, and the frames' way to
        # the screen; none of either in a run from before they were told.
        self.assertIn("| page | scroll | 30, 1.5, 0.2 | 9, 0.9, 0.3 | 2, 0.6, 0.4 | 1, 0.1, 0.1 | 4, 3.0, 1.0 | 4 "
                      "| 0.05, 0.2, 0.2 | 1.2, 2.5, 2.5 |", text)
        self.assertIn("| page | resize | 0, 0, 0 | 0, 0, 0 | 0, 0, 0 | 0, 0, 0 | 0, 0, 0 | 0 | 0, 0, 0 | 0, 0, 0 |",
                      text)
        self.assertIn("headless, device scale factor 2, the default raster threads;", text)
        self.assertIn("headless, device scale factor 2, 3 raster threads;", threaded)
        self.assertIn("| page | scroll | 4 | 10.0 | 2.5, 5.0 | 2.0 | 8 | 1250 | 6 (75%) | 12 |", text)
        self.assertIn("| page | resize | 0 | 0 | 0.0, 0 | 0 | 0 |  | 0 | 0 |", text)
        self.assertIn("One run;", text)
        self.assertNotIn("From recordings", text)
        self.assertIn("the default raster threads, --gpu-raster=any;", on_gpu)
        # Where the CPU time is told.
        # `PrepareTiles` (10.0), the uploads (0.6 and 0.4), and there the images (0.4)
        # and what is drawn with them (1.6).
        self.assertIn("| page | scroll | 13.0 | 1625 | 1.6 | 3 | 5.5 | 2.25 | 7.0 | 3.0 |", text)
        self.assertIn("| page | resize | 0.0 |  | 0 | 0 |  |  |  |  |", text)
        # Where no CPU time can be read, the rest is told.
        self.assertIn("| page | scroll | 13.0 | 1625 | 1.6 | 3 |  |  |  |  |", untold)
        # The parts of the raster, of `PrepareTiles`; the tiles, of those rastered.
        self.assertIn("| page | scroll | 5.0 (50%) | 2.0 (20%) | 0.5 (5%) | 1.0 (10%) (0.6, 0.3) | 4 (50%) |",
                      text)
        # A run from before the parts were told has none.
        self.assertIn("| page | resize | 0 | 0 | 0 | 0 (0, 0) | 0 |", text)

    def test_several_runs_as_one(self):
        def run(total, count, solid):
            return {"scroll": {"prepare_tiles": {"count": count, "total_ms": total, "max_ms": 1.0},
                               "main_frames": {"count": 1, "total_ms": 1.0, "max_ms": 1.0},
                               "tiles": {"rastered": 10, "solid": solid, "skipped": 0}}}

        three = raster.together([run(9.0, 3, 1), run(4.0, 5, 9), run(5.0, 4, 2)])
        self.assertEqual(three["scroll"]["prepare_tiles"], {"count": 4, "total_ms": 5.0, "max_ms": 1.0})
        self.assertEqual(three["scroll"]["tiles"], {"rastered": 10, "solid": 2, "skipped": 0})
        self.assertEqual(three["scroll"]["raster_runs_ms"], [9.0, 4.0, 5.0])
        # Two: halfway, a count still a whole number if that is one.
        two = raster.together([run(4.0, 3, 1), run(5.0, 5, 2)])
        self.assertEqual(two["scroll"]["prepare_tiles"]["total_ms"], 4.5)
        self.assertEqual(repr(two["scroll"]["prepare_tiles"]["count"]), "4")
        self.assertEqual(two["scroll"]["tiles"]["solid"], 1.5)
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(raster, "RESULTS", Path(folder)):
            env = {"os": "Linux", "cpu": "x", "power": "AC"}
            alone = raster.write_report({"page": raster.together([run(5.0, 4, 2)])}, env, False, 2.0).read_text(
                encoding="utf-8")
            text = raster.write_report({"page": three}, env, False, 2.0, runs=3,
                                       replayed={"page": "https://a.test/, recorded"}).read_text(encoding="utf-8")
        self.assertIn("Each number is the median of 3 runs;", text)
        self.assertIn("| page | scroll | 4 | 5.0 (4.0–9.0) | 1.2, 1.0 | 1.0 | 10 | 500 | 2 (20%) | 0 |", text)
        # One run has no least and most.
        self.assertIn("| page | scroll | 4 | 5.0 | 1.2, 1.0 |", alone)
        self.assertIn("From recordings:\n\n- page: https://a.test/, recorded\n", text)

    def test_what_a_replayed_page_asked_for(self):
        pages = mock.Mock(same=7, close_to=2, missing=[])
        self.assertEqual(raster.asked_text(pages),
                         "asked 9: 7 as recorded, 2 answered with the closest URL's, 0 not recorded")
        pages.missing = ["GET https://a.test/x"] * 2 + [f"GET https://b.test/{i}" for i in range(6)]
        self.assertEqual(raster.asked_text(pages),
                         "asked 17: 7 as recorded, 2 answered with the closest URL's, 8 not recorded (GET "
                         "https://a.test/x; GET https://b.test/0; GET https://b.test/1; GET https://b.test/2; GET "
                         "https://b.test/3; and 2 more)")

    def refused(self, **arguments) -> str:
        """What `bench.py raster` says as it refuses its `arguments`."""
        args = argparse.Namespace(**{"window": False, "scale": 2.0, "raster_threads": None, **arguments})
        said = io.StringIO()
        with tempfile.TemporaryDirectory() as empty, mock.patch.object(replay, "RECORDINGS", Path(empty)), \
                contextlib.redirect_stdout(said):
            self.assertEqual(raster.cmd_raster(args), 2)
        return said.getvalue()

    def test_pages_it_cant_measure(self):
        self.assertIn("no page nowhere;", self.refused(pages="nowhere"))
        # A site has to be recorded before, and only sites are.
        self.assertIn("no recording of wikipedia:", self.refused(pages="gutenberg,wikipedia"))
        self.assertIn("no site gutenberg;", self.refused(pages="gutenberg", record=True))


class RunTests(unittest.TestCase):
    """machopo (the dev profile, headless) on a tall, narrow page, scrolled
    and resized a few steps."""

    @classmethod
    def setUpClass(cls):
        cls.binary = speedometer.machopo_binary()

    def test_a_page_scrolled_and_resized(self):
        page = "<!DOCTYPE html><body style='margin:0'>" + "".join(
            f"<p style='width:300px;height:300px;background:#{i % 9}{i % 7}{i % 5}'>line {i}</p>" for i in range(40))
        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(raster, "SCROLL_STEPS", 8), mock.patch.object(raster, "RESIZE_STEPS", 3):
            path = Path(folder) / "tall.html"
            path.write_text(page, encoding="utf-8")
            # Two raster threads: they raster the tiles, from machopo's flag.
            # The renderer in the browser's process, from the other.
            run = raster.run_page(self.binary, path.as_uri(), Path(folder), "tall", False, 2.0, 2, True)
            self.assertEqual(raster.child_traces(run["trace"]), [])
            self.assertTrue(run["trace"].exists())
            results = raster.analyze(run)
        self.assertEqual(set(results), {"scroll", "resize"})
        for phase in ("scroll", "resize"):
            # Each phase rastered tiles on the compositor thread, which the
            # log counts too; the backgrounds are one color a tile or not.
            r = results[phase]
            self.assertGreater(r["prepare_tiles"]["count"], 0, phase)
            self.assertGreater(r["raster"]["count"], 0, phase)
            # The two raster threads, and the compositor thread too if an
            # update had one tile only, which it rasters itself.
            self.assertIn(r["raster_threads"], (2, 3), phase)
            self.assertGreater(r["tiles"]["rastered"], 0, phase)
            self.assertLessEqual(r["tiles"]["solid"], r["tiles"]["rastered"], phase)
            # Right of the paragraphs, nothing draws: those tiles aren't
            # rastered.
            self.assertGreater(r["tiles"]["skipped"], 0, phase)
            # Its frames were drawn, each after it was submitted, and Viz
            # put its tiles on the GPU; in the browser's process, no
            # channel's messages are handled.
            self.assertGreater(r["frames"]["to_screen"]["count"], 0, phase)
            self.assertGreater(r["frames"]["to_screen"]["median_ms"], 0, phase)
            self.assertGreaterEqual(r["frames"]["to_screen"]["median_ms"], r["frames"]["to_viz"]["median_ms"], phase)
            self.assertGreater(r["browser"]["CrGpuMain::DrawFrame"]["count"], 0, phase)
            self.assertEqual(r["browser"]["ChannelHost::OnMessage"]["count"], 0, phase)
            self.assertEqual(r["browser"]["FrameSinkChannel::OnMessage"]["count"], 0, phase)
        # Resizing lays the page out again on the main thread.
        self.assertGreater(results["resize"]["main_frames"]["count"], 0)

    def test_a_site_recorded_and_measured_without_it(self):
        # Its script is on another host, at a URL that differs each time,
        # and makes the page tall and red.
        page = b"""<!DOCTYPE html><body style="margin:0"><script>
            const script = document.createElement("script");
            script.src = `https://cdn.other.test/x.js?v=1&r=${Math.random()}`;
            document.body.append(script);
            </script>"""
        script = b"""document.body.innerHTML = "<p style='height:300px;background:red'>red</p>".repeat(20)"""
        asked = []

        def site(method, url, headers, body):
            asked.append(url)
            kind, answer = ("text/javascript", script) if "/x.js" in url else ("text/html", page)
            return replay.Exchange(method, url, "", "", 200, [["Content-Type", kind]], answer)

        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(replay, "RECORDINGS", Path(folder) / "recordings"), \
                mock.patch.object(raster, "RESULTS", Path(folder)), \
                mock.patch.object(raster, "SITES", {"site": "https://www.site.test/"}), \
                mock.patch.object(replay, "ask_site", site), \
                mock.patch.object(raster, "SCROLL_STEPS", 4), mock.patch.object(raster, "RESIZE_STEPS", 2), \
                contextlib.redirect_stdout(io.StringIO()) as said:
            args = argparse.Namespace(pages="site", window=False, scale=1.0, raster_threads=None, single_process=False,
                                      binary=str(self.binary), name=None, record=True, runs=2)
            self.assertEqual(raster.cmd_raster(args), 0)
            self.assertIn("https://www.site.test/", asked)
            self.assertIn("1 answered with the closest URL's, 0 not recorded", said.getvalue())
            live, recorded = ((Path(folder) / f"site-{label}.png").read_bytes() for label in ("live", "recorded"))
            self.assertEqual(live, recorded)
            self.assertFalse((Path(folder) / "raster.json").exists(), "nothing was measured")
            asked.clear()
            args.record = False
            self.assertEqual(raster.cmd_raster(args), 0)
            self.assertEqual(asked, [])
            results = json.loads((Path(folder) / "raster.json").read_text(encoding="utf-8"))
            text = (Path(folder) / "raster.md").read_text(encoding="utf-8")
        # The recording's page: the script ran, or nothing would scroll.
        self.assertGreater(results["site"]["scroll"]["tiles"]["rastered"], 0)
        self.assertEqual(len(results["site"]["resize"]["raster_runs_ms"]), 2)
        self.assertIn("- site: https://www.site.test/, recorded ", text)

    def test_a_renderer_in_a_process_of_its_own(self):
        page = "<!DOCTYPE html><body style='margin:0'>" + "".join(
            f"<p style='height:300px;background:#{i % 9}{i % 7}{i % 5}'>line {i}</p>" for i in range(20))
        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(raster, "SCROLL_STEPS", 4), mock.patch.object(raster, "RESIZE_STEPS", 2):
            path = Path(folder) / "tall.html"
            path.write_text(page, encoding="utf-8")
            # Its tiles drawn here, or no pixels would go to the GPU process.
            run = raster.run_page(self.binary, path.as_uri(), Path(folder), "tall", False, 2.0, gpu_raster="off")
            # Its threads are in a trace of its own, as the GPU process's,
            # read with the browser's.
            self.assertEqual(len(raster.child_traces(run["trace"])), 2)
            results = raster.analyze(run)
        for phase in ("scroll", "resize"):
            r = results[phase]
            self.assertGreater(r["prepare_tiles"]["count"], 0, phase)
            self.assertGreater(r["raster"]["count"], 0, phase)
            self.assertEqual(r["raster_threads"], 1, phase)
            self.assertGreater(r["frames"]["to_screen"]["count"], 0, phase)
            # Its frames' messages are handled on the GPU process's IO
            # thread, its tiles' pixels come in shared memory, and Viz
            # draws there.
            self.assertGreater(r["browser"]["FrameSinkChannel::OnMessage"]["count"], 0, phase)
            self.assertGreater(r["browser"]["SharedImage::StageTexture"]["count"], 0, phase)
            self.assertGreater(r["browser"]["CrGpuMain::DrawFrame"]["count"], 0, phase)

    def test_tiles_drawn_by_the_gpu_process(self):
        page = "<!DOCTYPE html><body style='margin:0'>" + "".join(
            f"<p style='height:300px;background:#{i % 9}{i % 7}{i % 5}'>line {i}</p>" for i in range(20))
        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(raster, "SCROLL_STEPS", 4), mock.patch.object(raster, "RESIZE_STEPS", 2):
            path = Path(folder) / "tall.html"
            path.write_text(page, encoding="utf-8")
            run = raster.run_page(self.binary, path.as_uri(), Path(folder), "tall", False, 2.0, gpu_raster="any")
            results = raster.analyze(run)
        for phase in ("scroll", "resize"):
            tiles, cpu_ms = results[phase]["tiles"], results[phase]["cpu_ms"]
            self.assertGreater(tiles["on_gpu"], 0, phase)
            self.assertLessEqual(tiles["on_gpu"], tiles["rastered"], phase)
            self.assertGreater(results[phase]["browser"]["GpuRaster::Draw"]["total_ms"], 0, phase)
            if sys.platform.startswith("linux"):
                self.assertGreater(cpu_ms["Compositor"], 0, phase)
                self.assertGreater(cpu_ms["renderer"], cpu_ms["Compositor"], phase)
                self.assertGreater(cpu_ms["gpu"], cpu_ms["CrGpuMain"], phase)
                self.assertGreater(cpu_ms["CrGpuMain"], 0, phase)

    def test_tiles_are_rastered_on_the_compositor_thread_unless_asked(self):
        # With Viz threads of the browser's, as the renderer is a process of
        # its own.
        page = "<!DOCTYPE html><body style='margin:0'>" + "".join(
            f"<p style='height:300px;background:#{i % 9}{i % 7}{i % 5}'>line {i}</p>" for i in range(20))
        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(raster, "SCROLL_STEPS", 4), mock.patch.object(raster, "RESIZE_STEPS", 2):
            path = Path(folder) / "tall.html"
            path.write_text(page, encoding="utf-8")
            run = raster.run_page(self.binary, path.as_uri(), Path(folder), "tall", False, 2.0, gpu_process=False)
            self.assertEqual(len(raster.child_traces(run["trace"])), 1)
            results = raster.analyze(run)
        for phase in ("scroll", "resize"):
            r = results[phase]
            self.assertGreater(r["raster"]["count"], 0, phase)
            self.assertEqual((r["raster_threads"], r["tiles"]["on_gpu"]), (1, 0), phase)
            # The renderer's messages, its frames' too, are handled on the
            # browser's IO thread, and Viz draws in the browser's process.
            self.assertGreater(r["browser"]["ChannelHost::OnMessage"]["count"], 0, phase)
            self.assertEqual(r["browser"]["FrameSinkChannel::OnMessage"]["count"], 0, phase)
            self.assertGreater(r["browser"]["SharedImage::StageTexture"]["count"], 0, phase)


if __name__ == "__main__":
    unittest.main()

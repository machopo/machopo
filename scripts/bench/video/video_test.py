#!/usr/bin/env python3
"""Tests of `bench.py video` (`video.py`): what it makes of what the test
says or a trace has, the CPU time of a process, and its reports.

    python3 scripts/bench/video/video_test.py
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import video  # noqa: E402


def message(*fields) -> bytes:
    """A protobuf message of `(number, value)`, all of them small: an int, or
    bytes."""
    return b"".join(bytes([number << 3, value]) if isinstance(value, int)
                    else bytes([number << 3 | 2, len(value)]) + value for number, value in fields)


class Video(unittest.TestCase):
    def test_what_the_test_says_is_found_after_its_name(self):
        said = 'running 1 test\ntest videos::bench_video ... bench_video: {"pictures": 300, "unseen": [1, 7], "late": 1}\nok\n'
        self.assertEqual(video.parse(said), {"pictures": 300, "unseen": [1, 7], "late": 1})
        self.assertIsNone(video.parse("test videos::bench_video ... ok\n"))

    def test_a_videos_cost_is_past_its_own_pages(self):
        runs = {
            "none-still-main": [{"cpu": 1.0}, {"cpu": 9.0}, {"cpu": 1.5}],
            "none-scrolls-main": [{"cpu": 4.0}] * 3,
            "4k30-still-main": [{"cpu": cpu, "pictures": 150, "unseen": unseen, "late": 0}
                                for cpu, unseen in ((2.0, []), (2.5, [4, 5, 9]), (8.0, [1]))],
        }
        self.assertEqual(video.summary(runs), {"4k30-still-main": {
            "pictures": 150, "unseen": 1, "unseen_most": 3, "late": 0, "late_most": 0, "cpu": 0.2}})

    def test_the_time_a_process_took_is_its_own(self):
        busy = "import time\nwhile time.process_time() < 0.3: pass"
        took = video.cpu_seconds(subprocess.Popen([sys.executable, "-c", busy]))
        self.assertGreaterEqual(took, 0.25)
        idle = video.cpu_seconds(subprocess.Popen([sys.executable, "-c", "import time; time.sleep(0.5)"]))
        self.assertLess(idle, 0.4)

    def test_every_case_is_in_the_report(self):
        got = {"pictures": 300, "unseen": 0, "unseen_most": 1, "late": 0, "late_most": 0, "cpu": 0.25}
        text = video.report(dict.fromkeys(video.CASES, got), 3, "perf")
        self.assertEqual(text.count("| 0 (1) | 0 (0) | 25.0% |"), len(video.CASES))

    def test_a_picture_is_seen_as_viz_says_so(self):
        # A `TrackEvent`'s type and track, and its name, whose number has two bytes.
        def packet(at: int, name: bytes) -> bytes:
            event = message((9, 1), (11, 7)) + b"\xba\x01" + bytes([len(name)]) + name
            return message((1, message((10, 1), (8, at), (11, event))))

        with tempfile.TemporaryDirectory() as folder:
            trace = Path(folder) / "t.pftrace"
            trace.write_bytes(packet(30, b"Receive VideoFramesShown") + packet(10, b"Receive BeginFrame")
                              + packet(20, b"Receive VideoFramesShown") + packet(40, b"Send VideoFramesShown"))
            self.assertEqual(video.shown_at(trace), [20, 30])

    def test_what_nobody_saw_of_a_file(self):
        # Ten a second, of which the first is seen before it plays.
        every = [100 * n * 10**6 for n in range(1, 10)]
        self.assertEqual(video.of_file([1, *every], 2, 10), {"seen": 10, "unseen": 0, "stood": []})
        # The fifth isn't, and the ninth is late.
        some = [at for at in every if at != 400 * 10**6]
        some[-2] += 60 * 10**6
        self.assertEqual(video.of_file(some, 2, 10), {"seen": 9, "unseen": 1, "stood": [(0.2, 200.0), (0.6, 160.0)]})
        with self.assertRaises(SystemExit):
            video.of_file([1], 2, 10)

    def test_every_file_is_in_the_report(self):
        run = {"seen": 10, "unseen": 0, "stood": [], "cpu": None}
        worst = {"seen": 7, "unseen": 3, "stood": [(0.2, 200.0), (0.6, 160.0)], "cpu": 0.5}
        text = video.files_report({"a.mp4": [run, worst, run], "b.webm": [run]}, True, False)
        self.assertIn("| a.mp4 | 3 | 10 | 0 (3) | 0 (2) | 200 ms | 50% |\n", text)
        self.assertIn("| b.webm | 1 | 10 | 0 (0) | 0 (0) | — | — |\n", text)
        self.assertIn("in a real window, decoding on the GPU what it can;", text)
        self.assertIn("headless, decoding on the CPU;", video.files_report({"b.webm": [run]}, False, True))


if __name__ == "__main__":
    unittest.main()

#!/usr/bin/env python3
"""Tests of `bench.py video` (`video.py`): what it makes of what the test
says, the CPU time of a process, and its report.

    python3 scripts/bench/video/video_test.py
"""

from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import video  # noqa: E402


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


if __name__ == "__main__":
    unittest.main()

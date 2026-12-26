"""Tests of `ci.py angle`: when the ANGLE that machopo links is too old. ANGLE and
our fork are repositories made for each test, and what chromiumdash says is
given. What linking another release writes is `ci_ffmpeg_test.py`'s: both do the
same.

    python3 scripts/ci_angle_test.py [-k NAME]
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

_spec = importlib.util.spec_from_file_location("machopo_ci_py", Path(__file__).resolve().parent / "ci.py")
ci = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = ci
_spec.loader.exec_module(ci)

DAY = 86400
TAG = "machopo-v8195-2"


class Angle(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.pins = self.root / "mangle.txt"
        self.pins.write_text(f"# Why.\ntag {TAG}\n", encoding="utf-8", newline="\n")
        self.upstream = self.root / "angle"
        self.fork = self.root / "forks" / "mangle"
        self.sleeps: list[float] = []
        self.now = time.time()
        # Chrome's versions: each with its branch of ANGLE's and the days since it is out.
        self.chrome = {156: (8078, 80)}
        for patch in (
            mock.patch.object(ci, "MANGLE", self.pins),
            mock.patch.object(ci, "ANGLE", str(self.upstream)),
            mock.patch.object(ci, "OUR_FORKS", str(self.root / "forks")),
            mock.patch.object(ci, "chromium_dash", self.chromium_dash),
            mock.patch.object(ci, "wait_to_retry", self.sleeps.append),
        ):
            patch.start()
            self.addCleanup(patch.stop)
        self.upstream.mkdir()
        self.git(self.upstream, "init", "-q", "-b", "chromium/8195")
        self.commit(self.upstream, "[M160] What ours has", 60)
        self.git(self.root, "clone", "-q", str(self.upstream), str(self.fork))
        self.commit(self.fork, "machopo: build one static library", 50)
        self.git(self.fork, "tag", TAG)

    def git(self, folder: Path, *command: str, when: float | None = None) -> None:
        config = ["-c", "user.name=Test", "-c", "user.email=test@example.com"]
        when = when or self.now
        # Written long before: a fix is picked from `main`.
        dates = {"GIT_AUTHOR_DATE": when - 100 * DAY, "GIT_COMMITTER_DATE": when}
        env = {**os.environ, **{name: f"{int(date)} +0000" for name, date in dates.items()}}
        subprocess.run(["git", *config, *command], cwd=folder, check=True, capture_output=True, env=env)

    def commit(self, folder: Path, title: str, days: float) -> None:
        self.git(folder, "commit", "-q", "--allow-empty", "-m", title, when=self.now - days * DAY)

    def chromium_dash(self, question: str) -> list[dict[str, object]]:
        if question.startswith("fetch_milestones?mstone="):
            return [{"angle_branch": str(self.chrome[int(question.rpartition("=")[2])][0])}]
        self.assertIn("channel=Extended", question)
        # Each version has several releases, the newest first.
        return [
            {"milestone": milestone, "time": (self.now - (days - later) * DAY) * 1000}
            for milestone, (_, days) in sorted(self.chrome.items(), reverse=True)
            for later in (days / 2, 0)
        ]

    def check(self) -> tuple[int | str | None, str]:
        """What `ci.py angle --check` exits with, and prints."""
        return self.run_it("--check")

    def run_it(self, *args: str) -> tuple[int | str | None, str]:
        out = io.StringIO()
        with (
            mock.patch.object(sys, "argv", ["ci.py", "angle", *args]),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(out),
        ):
            try:
                code: int | str | None = ci.main()
            except SystemExit as exit:
                code = exit.code
        return code, out.getvalue()

    def test_nothing_new(self) -> None:
        code, out = self.check()
        self.assertEqual(code, 0)
        self.assertEqual(out, f"{TAG}, which machopo links, is no more than 31 days behind\n")

    def test_a_fix_may_wait_a_month(self) -> None:
        self.commit(self.upstream, "[M160] Vulkan: a fix", 31.5)
        self.commit(self.upstream, "[M160] Metal: another", 2)
        code, out = self.check()
        self.assertEqual(code, 0)
        self.assertIn("the oldest from 31 days ago:\n  [M160] Vulkan: a fix\n  [M160] Metal: another\n", out)

    def test_and_no_longer(self) -> None:
        self.commit(self.upstream, "[M160] Vulkan: a fix", 32.5)
        self.commit(self.upstream, "[M160] Metal: another", 2)
        code, out = self.check()
        self.assertEqual(code, 1)
        self.assertIn(f"{TAG}, which machopo links, is over 31 days behind", out)
        self.assertNotIn("What ours has", out)

    def test_a_later_extended_stable(self) -> None:
        for days, code in ((31.5, 0), (32.5, 1)):
            self.chrome[164] = (8290, days)
            found, out = self.check()
            self.assertEqual(found, code, out)
            self.assertIn(f"Extended Stable is 164, on chromium/8290, since {int(days)} days ago", out)

    def test_an_extended_stable_on_our_branch(self) -> None:
        self.chrome[160] = (8195, 40)
        self.assertEqual(self.check()[0], 0)

    def test_no_answer_is_a_failure(self) -> None:
        self.git(self.upstream, "branch", "-m", "main")
        code, _ = self.check()
        self.assertIn("chromium/8195: failed 5 times", str(code))
        self.assertEqual(len(self.sleeps), 4)

    def test_not_a_release_of_ours(self) -> None:
        for tag in ("8195", "machopo-v8195", "machopo-v9.1-1", "machopo-v8195-1/.."):
            code, _ = self.run_it(tag)
            self.assertIn("isn't a release of mangle", str(code))


if __name__ == "__main__":
    unittest.main()

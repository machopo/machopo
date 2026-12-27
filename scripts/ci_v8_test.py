"""Tests of `ci.py v8 --check`: when the V8 that machopo links is too old. V8 is a
repository made for each test, and what GitHub and chromiumdash say is given.
How old is too old is `ci_angle_test.py`'s: both ask the same.

    python3 scripts/ci_v8_test.py [-k NAME]
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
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
REV = "0123456789abcdef0123456789abcdef01234567"
TAG = "machopo-v16.0.141.2-1"


class V8(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(scratch.cleanup)
        self.upstream = Path(scratch.name) / "v8"
        self.now = time.time()
        self.tag = TAG
        # Chrome's Extended Stable: its version, its branch of V8's, and the days since it is out.
        self.chrome = (160, "16.0", 40.0)
        for patch in (
            mock.patch.object(ci, "V8", str(self.upstream)),
            mock.patch.object(ci, "fork_pins", lambda: {"rusty_v8": ci.Pin("https://github.com/us/rusty_v8", REV)}),
            mock.patch.object(ci, "downloaded", self.downloaded),
            mock.patch.object(ci, "wait_to_retry", lambda _: None),
        ):
            patch.start()
            self.addCleanup(patch.stop)
        self.upstream.mkdir()
        self.git("init", "-q", "-b", "main")
        self.version("16.0.141.1", 60)
        self.commit("[M160] A fix that ours has", 50)
        self.version("16.0.141.2", 50)

    def git(self, *command: str, when: float | None = None) -> None:
        config = ["-c", "user.name=Test", "-c", "user.email=test@example.com"]
        date = f"{int(when or self.now)} +0000"
        env = {**os.environ, "GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date}
        subprocess.run(["git", *config, *command], cwd=self.upstream, check=True, capture_output=True, env=env)

    def commit(self, title: str, days: float) -> None:
        self.git("commit", "-q", "--allow-empty", "-m", title, when=self.now - days * DAY)
        # What V8 keeps its branches as: not under `refs/heads`.
        self.git("update-ref", "refs/branch-heads/16.0", "HEAD")

    def version(self, version: str, days: float) -> None:
        self.commit(f"Version {version}", days)
        self.git("tag", version)

    def downloaded(self, url: str) -> bytes:
        milestone, branch, days = self.chrome
        if url == f"https://raw.githubusercontent.com/us/rusty_v8/{REV}/machopo-prebuilt-tag":
            return f"{self.tag}\n".encode()
        if url.endswith(f"/fetch_milestones?mstone={milestone}"):
            # ANGLE's branch is another number.
            return json.dumps([{"angle_branch": "8195", "v8_branch": branch}]).encode()
        self.assertIn("channel=Extended", url)
        return json.dumps([{"milestone": milestone, "time": (self.now - days * DAY) * 1000}]).encode()

    def check(self) -> tuple[int | str | None, str]:
        """What `ci.py v8 --check` exits with, and prints."""
        out = io.StringIO()
        with mock.patch.object(sys, "argv", ["ci.py", "v8", "--check"]), contextlib.redirect_stdout(out):
            try:
                code: int | str | None = ci.main()
            except SystemExit as exit:
                code = exit.code
        return code, out.getvalue()

    def test_nothing_new(self) -> None:
        self.assertEqual(self.check(), (0, f"{TAG}, which machopo links, is no more than 31 days behind\n"))

    def test_a_fix_may_wait_a_month_and_no_longer(self) -> None:
        self.commit("[M160] [maglev] A fix", 32.5)
        self.version("16.0.141.3", 32.5)
        code, out = self.check()
        self.assertEqual(code, 1)
        # The version's own commit isn't a fix.
        self.assertIn("the oldest from 32 days ago:\n  [M160] [maglev] A fix\nmachopo", out)
        self.assertIn(f"{TAG}, which machopo links, is over 31 days behind", out)
        # Moved to the version with it.
        self.tag = "machopo-v16.0.141.3-1"
        self.assertEqual(self.check()[0], 0)

    def test_a_version_alone_is_no_fix(self) -> None:
        self.version("16.0.141.3", 40)
        self.assertEqual(self.check()[0], 0)

    def test_a_later_extended_stable(self) -> None:
        # The parts are numbers: 16.10 is later than 16.0, and 9.10 isn't.
        for branch, days, code in (("16.10", 31.5, 0), ("16.10", 32.5, 1), ("9.10", 40, 0)):
            self.chrome = (170, branch, days)
            found, out = self.check()
            self.assertEqual(found, code, out)
            self.assertEqual(f"Extended Stable is 170, on branch {branch}" in out, branch == "16.10", out)

    def test_a_release_not_named_for_its_v8(self) -> None:
        self.tag = "machopo-v152.2.0-37"
        code, _ = self.check()
        self.assertIn("machopo-v152.2.0-37 isn't named for its V8", str(code))


if __name__ == "__main__":
    unittest.main()

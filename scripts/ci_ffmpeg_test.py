"""Tests of `ci.py ffmpeg`: which of FFmpeg's tags are point releases newer
than the one machopo links, and what linking another release of our FFmpeg
writes to `grempreg.txt`. FFmpeg is a repository made for each test, and the
releases a folder.

    python3 scripts/ci_ffmpeg_test.py [-k NAME]
"""

from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import subprocess
import sys
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

_spec = importlib.util.spec_from_file_location("machopo_ci_py", Path(__file__).resolve().parent / "ci.py")
ci = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = ci
_spec.loader.exec_module(ci)

WINDOWS, MAC, LINUX = (f"grempreg-{name}.tar.gz" for name in ("windows", "mac", "linux"))


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class Ffmpeg(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.pins = self.root / "grempreg.txt"
        self.releases = self.root / "forks" / "grempreg" / "releases" / "download"
        self.upstream = self.root / "ffmpeg"
        self.sleeps: list[float] = []
        for patch in (
            mock.patch.object(ci, "GREMPREG", self.pins),
            mock.patch.object(ci, "OUR_FORKS", (self.root / "forks").as_uri()),
            mock.patch.object(ci, "FFMPEG", str(self.upstream)),
            mock.patch.object(ci, "wait_to_retry", self.sleeps.append),
        ):
            patch.start()
            self.addCleanup(patch.stop)
        # The order isn't the names' own: a release's list has that one.
        self.link("machopo-v9.1-1", {WINDOWS: "1" * 64, MAC: "2" * 64})

    def link(self, tag: str, files: dict[str, str]) -> None:
        lines = ["# Why.", "# And how.", f"tag {tag}", *(f"{digest}  {name}" for name, digest in files.items())]
        self.pins.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")

    def tags(self, *names: str) -> None:
        def git(*args: str) -> None:
            config = ["-c", "user.name=Test", "-c", "user.email=test@example.com"]
            subprocess.run(["git", *config, *args], cwd=self.upstream, check=True, capture_output=True)

        self.upstream.mkdir()
        git("init", "-q")
        git("commit", "-q", "--allow-empty", "-m", "FFmpeg")
        for name in names:
            # Annotated, as FFmpeg's are.
            git("tag", "-a", "-m", name, name)

    def release(self, tag: str, files: dict[str, bytes], sums: str | None = None) -> None:
        folder = self.releases / tag
        folder.mkdir(parents=True)
        for name, data in files.items():
            (folder / name).write_bytes(data)
        if sums is None:
            sums = "".join(f"{sha256(data)}  {name}\n" for name, data in sorted(files.items()))
        (folder / "SHA256SUMS").write_text(sums, encoding="utf-8", newline="\n")

    def run_it(self, *args: str) -> tuple[int | str | None, str]:
        """What `ci.py ffmpeg` exits with, and prints."""
        out = io.StringIO()
        with (
            mock.patch.object(sys, "argv", ["ci.py", "ffmpeg", *args]),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(out),
        ):
            try:
                code: int | str | None = ci.main()
            except SystemExit as exit:
                code = exit.code
        return code, out.getvalue()

    # --- --check

    def test_the_newest_of_its_series(self) -> None:
        self.tags("n9.0.3", "n9.1", "n9.1-dev", "n9.2-dev", "v9.1.7")
        code, out = self.run_it("--check")
        self.assertEqual(code, 0)
        self.assertIn("FFmpeg 9.1, which machopo links, is the newest", out)
        self.assertNotIn("later series", out)

    def test_a_point_release_fails(self) -> None:
        self.tags("n9.1", "n9.1.1", "n9.1.2", "n9.1.10")
        code, out = self.run_it("--check")
        self.assertEqual(code, 1)
        # By number: 10 is after 2.
        self.assertIn("FFmpeg 9.1.1, 9.1.2, 9.1.10 is out, and machopo links 9.1.", out)
        self.assertIn("/compare/n9.1...n9.1.10", out)

    def test_only_what_is_newer_than_the_linked_one(self) -> None:
        self.link("machopo-v9.1.1-2", {WINDOWS: "1" * 64})
        self.tags("n9.1", "n9.1.1")
        self.assertEqual(self.run_it("--check")[0], 0)

    def test_a_later_series_is_only_told_of(self) -> None:
        self.tags("n9.1", "n9.2", "n10.0.1")
        code, out = self.run_it("--check")
        self.assertEqual(code, 0)
        self.assertIn("of later series: FFmpeg 9.2, 10.0.1", out)

    def test_a_list_without_the_linked_one_is_not_believed(self) -> None:
        self.tags("n9.0.3")
        code, _ = self.run_it("--check")
        self.assertIn("has no n9.1", str(code))

    def test_no_answer_is_a_failure(self) -> None:
        code, _ = self.run_it("--check")
        self.assertIn("failed 5 times", str(code))
        self.assertEqual(len(self.sleeps), 4)

    # --- TAG

    def test_another_release_is_linked(self) -> None:
        self.release("machopo-v9.1.1-1", {MAC: b"mac", WINDOWS: b"windows", LINUX: b"linux"})
        code, _ = self.run_it("machopo-v9.1.1-1")
        self.assertEqual(code, 0)
        self.assertEqual(
            self.pins.read_bytes().decode(),
            "# Why.\n# And how.\ntag machopo-v9.1.1-1\n"
            f"{sha256(b'windows')}  {WINDOWS}\n{sha256(b'mac')}  {MAC}\n{sha256(b'linux')}  {LINUX}\n",
        )

    def refused(self, tag: str, why: str) -> None:
        before = self.pins.read_bytes()
        code, _ = self.run_it(tag)
        self.assertIn(why, str(code))
        self.assertEqual(self.pins.read_bytes(), before)

    def test_a_file_that_is_not_the_listed_one(self) -> None:
        files = {WINDOWS: b"windows", MAC: b"mac"}
        self.release("machopo-v9.1.1-1", files, f"{sha256(b'windows')}  {WINDOWS}\n{'3' * 64}  {MAC}\n")
        self.refused("machopo-v9.1.1-1", f"{MAC} isn't what its SHA256SUMS says")

    def test_a_release_without_a_platform(self) -> None:
        self.release("machopo-v9.1.1-1", {WINDOWS: b"windows"})
        self.refused("machopo-v9.1.1-1", f"lacks {MAC}")

    def test_a_list_of_something_else(self) -> None:
        self.release("machopo-v9.1.1-1", {}, f"{'3' * 64}  ../{MAC}\n")
        self.refused("machopo-v9.1.1-1", "what is")

    def test_not_a_release_of_ours(self) -> None:
        for tag in ("n9.1.1", "machopo-v9.1.1", "machopo-v9-1", "machopo-v9.1-1/.."):
            self.refused(tag, "isn't a release of grempreg")

    def test_a_release_that_is_not_there(self) -> None:
        missing = urllib.error.HTTPError("url", 404, "Not Found", None, None)
        with mock.patch.object(ci.urllib.request, "urlopen", side_effect=missing):
            self.refused("machopo-v9.1.1-1", "404")
        self.assertEqual(self.sleeps, [])

    def test_a_download_that_fails_once(self) -> None:
        self.release("machopo-v9.1.1-1", {WINDOWS: b"windows", MAC: b"mac"})
        real = ci.urllib.request.urlopen
        failures = [urllib.error.HTTPError("url", 503, "Unavailable", None, None)]

        def urlopen(*args: object, **options: object) -> object:
            if failures:
                raise failures.pop()
            return real(*args, **options)

        with mock.patch.object(ci.urllib.request, "urlopen", side_effect=urlopen):
            self.assertEqual(self.run_it("machopo-v9.1.1-1")[0], 0)
        self.assertEqual(len(self.sleeps), 1)


if __name__ == "__main__":
    unittest.main()

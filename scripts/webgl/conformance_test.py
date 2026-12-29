#!/usr/bin/env python3
"""Tests of the parts of `test.py webgl` that need no browser and nothing from
the network.

    python3 scripts/webgl/conformance_test.py [-k NAME]
"""

import json
import queue
import subprocess
import tempfile
import unittest
import urllib.request
from pathlib import Path
from unittest import mock

import conformance


def folder(test: unittest.TestCase) -> Path:
    made = tempfile.TemporaryDirectory()
    test.addCleanup(made.cleanup)
    return Path(made.name)


def write(root: Path, files: dict[str, str]) -> Path:
    for path, text in files.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text(text, encoding="utf-8", newline="\n")
    return root


class Fetch(unittest.TestCase):
    def test_a_commits_tests_are_fetched_once(self) -> None:
        root = folder(self)
        upstream = write(root / "upstream", {"sdk/tests/a.html": "a\n", "specs/b.html": "b\n"})

        def git(*arguments: str) -> str:
            identity = ["-c", "user.name=a", "-c", "user.email=a@localhost", "-c", "commit.gpgsign=false"]
            return subprocess.run(["git", "-C", str(upstream), *identity, *arguments], check=True,
                                  capture_output=True, text=True).stdout.strip()

        git("init", "--quiet")
        git("config", "uploadpack.allowAnySHA1InWant", "true")
        git("add", ".")
        git("commit", "--quiet", "-m", "a")
        commit = git("rev-parse", "HEAD")
        with mock.patch("builtins.print"):
            tests = conformance.fetch_tests(root / "out", upstream.as_uri(), commit)
            self.assertEqual((tests / "a.html").read_text(), "a\n")
            self.assertFalse((tests.parents[1] / "specs").exists())
            # It isn't asked again.
            again = conformance.fetch_tests(root / "out", "file:///none", commit)
            self.assertEqual(again, tests)
            with self.assertRaises(conformance.Problem):
                conformance.fetch_tests(root / "out", upstream.as_uri(), "0" * 40)
        self.assertEqual([path.name for path in (root / "out").iterdir()], [commit[:12]])


class Lists(unittest.TestCase):
    def test_a_versions_pages(self) -> None:
        tests = write(folder(self), {
            "00_test_list.txt": "// a comment\n\none/00_list.txt\n--min-version 2.0.0 two/00_list.txt\n",
            "one/00_list.txt": "a.html\n  --min-version 1.0.4 --slow b.html  \n--min-version 1.0.5 c.html\n"
                               "--max-version 1.9.9 deeper/d.html?x=1\n# no.html\n; no.html\n",
            "two/00_list.txt": "e.html\n--min-version 2.0.2 f.html\n--max-version 2.0.0 g.html\n",
        })
        one = ["one/a.html", "one/b.html"]
        self.assertEqual(conformance.pages(tests, 1), [*one, "one/deeper/d.html?x=1"])
        self.assertEqual(conformance.pages(tests, 2), [*one, "one/c.html", "two/e.html"])

    def test_an_option_that_isnt_known(self) -> None:
        tests = write(folder(self), {"00_test_list.txt": "--other a.html\n"})
        with self.assertRaisesRegex(conformance.Problem, "--other"):
            conformance.pages(tests, 1)

    def test_what_is_expected_to_fail(self) -> None:
        text = "# Why.\na.html\nb.html 1\n\nc.html 2 # and why\nd.html 1 2\ne/f/ 2\ng.html ?\nh/ 1 ?\n"
        pages = ["a.html", "b.html", "c.html", "d.html", "e/f/i.html", "e/f/g/i.html", "e/fi.html", "e/a.html",
                 "i/e/f/i.html"]
        for version, fail in [(1, ["a.html", "b.html", "d.html"]),
                              (2, ["a.html", "c.html", "d.html", "e/f/i.html", "e/f/g/i.html"])]:
            expected = conformance.Expected(text, version, "linux")
            for page in pages:
                self.assertEqual(expected.is_as_expected(page, False), page in fail, page)
                self.assertEqual(expected.is_as_expected(page, True), page not in fail, page)
            for is_ok in [False, True]:
                self.assertTrue(expected.is_as_expected("g.html", is_ok))
            self.assertTrue(expected.is_as_expected("h/a.html", True))
            self.assertEqual(expected.is_as_expected("h/a.html", False), version == 1)

    def test_what_is_expected_to_fail_on_one_system(self) -> None:
        text = "a.html windows\nb.html 2 macos windows\nc.html linux ?\n"
        fail = {(1, "windows"): ["a.html"], (2, "windows"): ["a.html", "b.html"], (2, "macos"): ["b.html"]}
        for version in [1, 2]:
            for system in conformance.SYSTEMS.values():
                expected = conformance.Expected(text, version, system)
                for page in ["a.html", "b.html"]:
                    is_ok = page not in fail.get((version, system), [])
                    self.assertTrue(expected.is_as_expected(page, is_ok), (version, system, page))
                    self.assertFalse(expected.is_as_expected(page, not is_ok), (version, system, page))
                self.assertTrue(expected.is_as_expected("c.html", True))
                self.assertEqual(expected.is_as_expected("c.html", False), system == "linux")


class Serving(unittest.TestCase):
    def test_the_page_and_the_tests_and_nothing_else(self) -> None:
        root = write(folder(self), {"tests/a b.html": "a", "tests/v.mp4": "v", "secret.txt": "s"})
        server = conformance.Server(root / "tests")
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        url = server.url("x/y.html?z=1", 2)
        self.assertTrue(url.endswith("/page.html?x/y.html?z=1&webglVersion=2&quiet=1"), url)
        self.assertIn("/page.html?y.html?webglVersion=1&", server.url("y.html", 1))
        with urllib.request.urlopen(url) as response:
            self.assertIn(b"webglTestHarness", response.read())
        base = url.split("/page.html")[0]
        with urllib.request.urlopen(f"{base}/tests/a%20b.html?webglVersion=1") as response:
            self.assertEqual((response.read(), response.headers["Content-Type"]), (b"a", "text/html; charset=utf-8"))
        self.assertEqual(server.get("tests/v.mp4"), (b"v", "video/mp4"))
        for path in ("tests/../secret.txt", "tests/none.html", "tests", "secret.txt", "a b.html"):
            self.assertIsNone(server.get(path), path)


class Pipe:
    """A browser whose page says these things, one each time it is asked."""

    name = "machopo"

    def __init__(self, says: list, events: tuple[dict | None, ...] = ()) -> None:
        self.says = says
        self.events: queue.SimpleQueue[dict | None] = queue.SimpleQueue()
        self.later = events
        self.shown: list[str] = []
        self.closed = False

    def navigate(self, url: str, front: bool) -> str:
        return "session"

    def call(self, method: str, params: dict, session: str) -> dict:
        if method == "Page.navigate":
            self.shown.append(params["url"])
        return {}

    def evaluate(self, expression: str, session: str) -> str:
        for event in self.later:
            self.events.put(event)
        self.later = ()
        said = self.says.pop(0) if len(self.says) > 1 else self.says[0]
        if isinstance(said, Exception):
            raise said
        return said

    def close(self) -> None:
        self.closed = True


def told(passed: int, messages: tuple[str, ...] = (), finished: bool = True) -> str:
    return json.dumps({"passed": passed, "skipped": 0, "failed": len(messages), "messages": list(messages),
                       "finished": finished})


class Pages(unittest.TestCase):
    def browser(self, *pipes: Pipe) -> conformance.Browser:
        server = mock.Mock(url=lambda page, version: page)
        browser = conformance.Browser(server, 1, Path("machopo"), None)
        browser.start = mock.Mock(side_effect=pipes)
        return browser

    def test_a_page_after_another_in_the_same_browser(self) -> None:
        pipe = Pipe(["", told(1, finished=False), told(3), told(2, ("no",))])
        browser = self.browser(pipe)
        first, second = browser.show("a"), browser.show("b")
        self.assertEqual((first.passed, first.is_ok()), (3, True))
        self.assertEqual((second.passed, second.failed, second.messages, second.is_ok()), (2, 1, ["no"], False))
        self.assertEqual((pipe.shown, pipe.closed), (["a", "b"], False))
        self.assertIn("FAIL b: 2 passed, 1 failed", second.text())
        self.assertIn("\n    no", second.text())

    def test_a_browser_that_ends_or_says_nothing_is_started_anew(self) -> None:
        ends, silent, last = Pipe([RuntimeError("it has ended")]), Pipe([told(1, finished=False)]), Pipe([told(1)])
        browser = self.browser(ends, silent, last)
        self.assertEqual(browser.show("a").cut_short, "it has ended")
        with mock.patch.object(conformance, "SILENT_SECONDS", 0.05):
            said = browser.show("b")
        self.assertIn("said nothing", said.cut_short)
        self.assertEqual((said.passed, said.is_ok()), (1, False))
        self.assertTrue(browser.show("c").is_ok())
        self.assertEqual([ends.closed, silent.closed, last.closed], [True, True, False])

    def test_a_page_whose_own_script_failed_isnt_waited_for(self) -> None:
        def thrown(text: str) -> dict:
            details = {"text": "Uncaught", "exception": {"description": f"{text}\n    at a.js"}}
            return {"method": "Runtime.exceptionThrown", "params": {"exceptionDetails": details}}

        other = {"method": "Runtime.consoleAPICalled", "params": {}}
        with mock.patch.object(conformance, "AFTER_AN_EXCEPTION", 0.05):
            pipe = Pipe([told(1, finished=False)], (other, thrown("no gl"), thrown("nor this")))
            self.assertEqual(self.browser(pipe).show("a").cut_short, "nothing caught no gl")
            # One that goes on has caught itself.
            goes_on = [told(count, finished=False) for count in range(20)]
            self.assertTrue(self.browser(Pipe([*goes_on, told(20)], (thrown("no gl"),))).show("a").is_ok())
        pipe = Pipe([told(1, finished=False)], (None,))
        self.assertEqual(self.browser(pipe).show("a").cut_short, "machopo has ended")

    def test_a_page_that_goes_on_forever(self) -> None:
        pipe = Pipe([told(count, finished=False) for count in range(100_000)])
        with mock.patch.object(conformance, "PAGE_SECONDS", 0.05):
            self.assertIn("wasn't done", self.browser(pipe).show("a").cut_short)

    def test_all_are_run_by_as_many_browsers_and_in_order(self) -> None:
        results = folder(self)
        browsers = [self.browser(Pipe([told(1)])) for _ in range(3)]
        asked = [f"a/{number}.html?x=1" for number in range(20)]
        said = conformance.run_pages(asked, results, browsers)
        self.assertEqual([one.page for one in said], asked)
        self.assertEqual(len(list(results.iterdir())), 20)
        self.assertTrue((results / "a_7.html_x_1.txt").read_text().startswith("ok a/7.html?x=1"))
        self.assertTrue(all(browser.pipe is None for browser in browsers))

    def test_what_isnt_as_expected_is_said(self) -> None:
        ok = conformance.Said("a/b/ok.html", passed=1)
        wrong = conformance.Said("a/b/wrong.html", failed=1, messages=["why\nand more"])
        lines, is_expected = conformance.report([ok, wrong], conformance.Expected("a/b/wrong.html", 1, "linux"))
        self.assertEqual((lines, is_expected), ([f"{'a/b':36} 1 of 2"], True))
        lines, is_expected = conformance.report([ok, wrong], conformance.Expected("a/b/ok.html", 1, "linux"))
        self.assertFalse(is_expected)
        self.assertEqual(lines[:2], ["a/b/ok.html: passes, and is in expected.txt", "a/b/wrong.html: why"])


if __name__ == "__main__":
    unittest.main()

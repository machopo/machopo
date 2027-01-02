#!/usr/bin/env python3
"""Tests of `bench.py memory` (`memory.py`): how the processes are added up,
the report's lines, the steps a run takes, what is refused, and how a
window a person uses is asked.

    python3 scripts/bench/memory/memory_test.py
"""

from __future__ import annotations

import contextlib
import io
import json
import socket
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import memory  # noqa: E402

MB = 2**20
ENV = {"date": "2027-01-01", "cpu": "a CPU", "os": "a system", "machopo": "abc"}


def process(kind: str, total: float, rust: float = 1, in_use: float | None = None, parts: dict | None = None,
            unanswered: int = 0) -> dict:
    source = {"name": "Rust", "held": int(rust * MB), "inTotal": True}
    if in_use is not None:
        source["inUse"] = int(in_use * MB)
    said = {"type": kind, "pid": 7, "total": int(total * MB), "peak": int(2 * total * MB), "sources": [source],
            "unaccounted": int((total - rust) * MB), "unanswered": unanswered}
    if parts is not None:
        said["parts"] = [{"name": name, "inUse": int(size * MB)} for name, size in parts.items()]
    return said


def sample(step: str, *processes: dict, at: float = 0, took: float = 10) -> dict:
    return {"at": at, "took": took, "step": step, "processes": list(processes)}


def values(lines: list, name: str) -> list[list]:
    return [list(map(memory.megabytes, each)) for line, each in lines if line == name]


class Browser:
    """One that has as many renderers as pages it was sent to, and says it
    has ended after `answers` answers."""

    def __init__(self, answers: int = 1000) -> None:
        self.visited: list[str] = []
        self.answers = answers

    def navigate(self, url: str) -> None:
        self.visited.append(url)

    def call(self, method: str) -> dict:
        assert method == "Machopo.getMemory"
        self.answers -= 1
        if self.answers < 0:
            raise RuntimeError("machopo has ended")
        return {"processes": [process("browser", 10), *(process("renderer", 5) for _ in self.visited)]}


class Clock:
    """Time that passes only by sleeping, or as much as each answer takes."""

    def __init__(self) -> None:
        self.now = 100.0

    def monotonic(self) -> float:
        """As coarse as Windows'."""
        return self.now // (1 / 64) / 64

    def perf_counter(self) -> float:
        return self.now - 90

    def sleep(self, seconds: float) -> None:
        self.now += seconds


class MemoryTests(unittest.TestCase):
    def run_with(self, browser: Browser, what, *arguments):
        @contextlib.contextmanager
        def started(_binary, _parts, switches, _log, window=False):
            # A window is opened at its page, rather than sent there.
            browser.visited += switches if window else []
            yield browser

        with mock.patch.object(memory, "started", started), mock.patch.object(memory, "time", Clock()):
            return what(*arguments)

    def test_megabytes(self):
        self.assertEqual([memory.megabytes(size) for size in (None, 0, MB, 1.26 * MB, -1000, -2 * MB)],
                         ["–", "0.0", "1.0", "1.3", "0.0", "-2.0"])

    def test_the_processes_of_a_kind_are_added_up(self):
        kinds = memory.by_kind([process("browser", 10, 4), process("renderer", 20, 6, 3, {"Style": 2, "Other": 1}),
                                process("renderer", 30, 8, 5, {"Style": 5}, unanswered=2)])
        renderers = kinds["renderer"]
        self.assertEqual((renderers["count"], renderers["total"], renderers["unaccounted"], renderers["unanswered"]),
                         (2, 50 * MB, 36 * MB, 2))
        self.assertEqual(renderers["sources"], {"Rust": {"held": 14 * MB, "inUse": 8 * MB, "inTotal": True,
                                                         "within": {"Style": 7 * MB, "Other": MB}}})
        self.assertIsNone(kinds["browser"]["sources"]["Rust"]["inUse"])
        self.assertEqual(memory.whole(kinds), 60 * MB)

    def test_a_process_that_said_nothing_is_in_the_total_alone(self):
        kinds = memory.by_kind([process("renderer", 20, 6), {"type": "renderer", "pid": 9, "total": 5 * MB}])
        self.assertEqual((kinds["renderer"]["total"], kinds["renderer"]["unanswered"]), (25 * MB, 1))
        self.assertEqual(kinds["renderer"]["unaccounted"], 14 * MB)
        # One that has just gone: the system had nothing to say of it.
        self.assertEqual(memory.whole(memory.by_kind([{"type": "renderer", "pid": 9}])), 0)

    def test_the_lines_are_each_kinds_total_and_what_it_is_made_of(self):
        lines = memory.rows([memory.by_kind([process("browser", 10, 4)]),
                             memory.by_kind([process("browser", 11, 4), process("renderer", 20, 6, 3,
                                                                                {"Style": 1, "Layout": 2})])])
        self.assertEqual([name for name, _ in lines],
                         ["**All**", "**Browser**", "Rust", "Unaccounted", "**Renderers**", "Rust", "– in use",
                          "– Layout", "– Style", "Unaccounted"])
        self.assertEqual(values(lines, "**All**"), [["10.0", "31.0"]])
        self.assertEqual(values(lines, "**Renderers**"), [["–", "20.0"]])
        self.assertEqual(values(lines, "Rust"), [["4.0", "4.0"], ["–", "6.0"]])
        self.assertEqual(values(lines, "– Layout"), [["–", "2.0"]])

    def test_what_the_gpus_memory_is_for_is_under_it(self):
        def gpu(**kinds: int) -> dict:
            said = process("GPU", 10, 4, 3, {"Viz": 3})
            said["sources"].append({"name": "GPU", "inUse": 9 * MB, "held": 9 * MB, "inTotal": True,
                                    "kinds": [{"name": name, "inUse": size * MB} for name, size in kinds.items()]})
            return said

        both = memory.by_kind([gpu(Tiles=2, Other=7), gpu(Tiles=3, Video=6)])
        self.assertEqual(both["GPU"]["sources"]["GPU"]["within"], {"Tiles": 5 * MB, "Other": 7 * MB, "Video": 6 * MB})
        lines = memory.rows([both, memory.by_kind([gpu(Tiles=9)])])
        self.assertEqual([name for name, _ in lines][2:],
                         ["Rust", "– in use", "– Viz", "GPU", "– in use", "– Tiles", "– Other", "– Video",
                          "Unaccounted"])
        self.assertEqual(values(lines, "– Video"), [["6.0", "–"]])

    def test_what_is_next_to_nothing_has_no_line(self):
        nothing = process("browser", 10, 10)
        nothing["sources"].append({"name": "GPU", "held": 1000, "inTotal": False})
        names = [name for name, _ in memory.rows([memory.by_kind([nothing])])]
        self.assertEqual(names, ["**All**", "**Browser**", "Rust"])
        nothing["sources"][-1]["held"] = MB
        names = [name for name, _ in memory.rows([memory.by_kind([nothing])])]
        self.assertIn("GPU (not in the total)", names)

    def test_what_says_only_what_is_in_use_has_its_line_too(self):
        # Else that looks like the line before's.
        only = process("browser", 10, 4)
        only["sources"].append({"name": "Shared memory", "inUse": MB, "inTotal": False})
        lines = memory.rows([memory.by_kind([only])])
        self.assertEqual([name for name, _ in lines][3:5], ["Shared memory (not in the total)", "– in use"])
        self.assertEqual(values(lines, "Shared memory (not in the total)"), [["–"]])

    def test_the_kinds_of_what_nobody_says_how_much_there_is_of_are_under_it(self):
        only = process("GPU", 10, 4)
        only["sources"].append({"name": "GPU", "inTotal": False, "kinds": [{"name": "Tiles", "inUse": MB}]})
        lines = memory.rows([memory.by_kind([only])])
        self.assertEqual([name for name, _ in lines][3:5], ["GPU (not in the total)", "– Tiles"])
        self.assertEqual(values(lines, "GPU (not in the total)"), [["–"]])

    def test_a_run_is_blank_the_page_and_blank_once_a_second(self):
        browser = Browser()
        samples = self.run_with(browser, memory.run, Path("machopo"), "https://a.example/", None, 5, True, None)
        self.assertEqual(browser.visited, ["about:blank", "https://a.example/", "about:blank"])
        self.assertEqual([sum(each["step"] == step for each in samples) for step in ("blank", "page", "after")],
                         [memory.BLANK_SECONDS, 5, memory.AFTER_SECONDS])
        self.assertEqual([each["at"] for each in samples[:4]], [1, 2, 3, 4])
        # Less than a second is asked of once, at its end.
        samples = self.run_with(Browser(), memory.run, Path("machopo"), "a:b", None, 0.5, True, None)
        self.assertEqual([each["at"] for each in samples if each["step"] == "page"], [3.5])

    def test_the_report_has_the_end_of_each_step_and_the_most(self):
        samples = [sample("blank", process("browser", 10)), sample("page", process("browser", 900)),
                   sample("page", process("browser", 20)), sample("after", process("browser", 15), took=109.4)]
        text = memory.report(samples, ENV, "https://a.example/", True)
        self.assertIn("Asked 4 times, they answered in 10 ms, the slowest in 109 ms.", text)
        self.assertIn("| **Browser** | 10.0 | 20.0 | 15.0 |", text)
        self.assertIn("The most there was at once: 900.0 MB.", text)
        self.assertNotIn("Busy", text)
        self.assertNotIn("--no-parts", text)
        self.assertIn("what the HTTP cache keeps is in Network", text)
        samples[1]["processes"].append({"type": "renderer", "pid": 9})
        text = memory.report(samples, ENV, "https://a.example/", False)
        self.assertIn("missing from 1 of 4 seconds", text)
        self.assertIn("--no-parts", text)
        self.assertNotIn("HTTP cache", text)

    def test_how_long_an_answer_took_is_from_its_question(self):
        clock = Clock()
        browser = mock.Mock()
        browser.call.side_effect = lambda _: clock.sleep(0.01) or {"processes": []}
        with mock.patch.object(memory, "time", clock):
            said = memory.ask(browser, 90, "page")
        self.assertAlmostEqual(said.pop("took"), 10)
        self.assertEqual(said, {"at": 10, "step": "page", "processes": []})

    def test_two_versions_are_compared_by_their_middle_runs(self):
        def went(size: float) -> list[dict]:
            return [sample("blank", process("browser", 10)), sample("page", process("browser", size)),
                    sample("after", process("browser", 12))]

        runs = {"against": [went(size) for size in (40, 90, 50)], "current": [went(size) for size in (30, 20, 25)]}
        text = memory.compare_report(runs, ENV, "a page", True, "which two")
        self.assertIn("-50.0% (50.0 to 25.0 MB, the middle of 3 runs each: 40.0–90.0 and 20.0–30.0)", text)
        self.assertIn("| **Browser** | 50.0 | 25.0 |", text)
        self.assertIn("| **Browser** | 12.0 | 12.0 |", text)
        self.assertIn("which two", text)

    def test_watching_goes_on_until_the_browser_ends(self):
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            samples = self.run_with(Browser(3), memory.watch, Path("machopo"), "https://a.example/", True, None)
        self.assertEqual([each["at"] for each in samples], [0, 1, 2])
        self.assertEqual(said.getvalue().splitlines()[-1], "      2 s  15.0 MB: Browser 10.0, Renderers 5.0")
        samples[1]["processes"].append(process("renderer", 100))
        text = memory.watch_report(samples, ENV, True)
        self.assertIn("| MB | the last (2 s) | the most (1 s) |", text)
        self.assertIn("| **All** | 15.0 | 115.0 |", text)

    def test_a_window_to_watch_is_one_a_person_can_use(self):
        commands = []

        def run(command, **_):
            commands.append(command)
            return mock.Mock()

        with tempfile.NamedTemporaryFile("w") as log, mock.patch.object(memory.subprocess, "Popen", run), \
                mock.patch.object(memory.common, "devtools_url", lambda *_: "ws://127.0.0.1:1/"), \
                mock.patch.object(memory.common, "CdpSocket") as connection:
            with memory.started(Path("machopo"), True, ["https://a.example/"], log, window=True) as browser:
                self.assertIs(browser, connection.return_value)
            browser.close.assert_called_once()
            # One that can't be asked isn't left open.
            connection.side_effect = RuntimeError
            with mock.patch.object(memory.common, "end") as end, self.assertRaises(RuntimeError):
                with memory.started(Path("machopo"), True, [], log, window=True):
                    pass
            end.assert_called_once()
        self.assertIn("--remote-debugging-port=0", commands[0])
        self.assertIn("--use-mock-keychain", commands[0])
        self.assertIn("https://a.example/", commands[0])
        for switch in ("--remote-debugging-pipe", "--headless"):
            self.assertNotIn(switch, commands[0])

    def test_a_version_that_cant_say_is_told_apart_from_one_that_ended(self):
        browser = mock.Mock()
        browser.call.side_effect = RuntimeError("Machopo.getMemory: 'Machopo.getMemory' wasn't found")
        with self.assertRaises(SystemExit):
            memory.ask(browser, 0, "page")
        browser.call.side_effect = RuntimeError("machopo has ended")
        with self.assertRaises(RuntimeError):
            memory.ask(browser, 0, "page")

    def test_what_makes_no_sense_is_refused(self):
        def refused(**given) -> bool:
            args = SimpleNamespace(**{"page": None, "watch": False, "against": None, "no_parts": False,
                                      "single_process": False, **given})
            with mock.patch.object(memory, "recorded", lambda: ["youtube"]), \
                    mock.patch.object(memory.common, "environment", side_effect=InterruptedError), \
                    contextlib.redirect_stdout(io.StringIO()):
                try:
                    return memory.cmd_memory(args) == 2
                except InterruptedError:
                    return False

        self.assertTrue(refused(page="nowhere"))
        self.assertTrue(refused(page="youtube", watch=True))
        self.assertTrue(refused(watch=True, against="main"))
        self.assertFalse(refused())
        self.assertFalse(refused(page="youtube"))
        self.assertFalse(refused(page="https://a.example/"))
        self.assertFalse(refused(watch=True))
        self.assertFalse(refused(page="https://a.example/", watch=True))


class SocketTests(unittest.TestCase):
    """`common.CdpSocket`, with a server that answers each command with what
    it was sent."""

    def serve(self, status: bytes = b"101 Switching Protocols") -> str:
        listener = socket.create_server(("127.0.0.1", 0))
        self.addCleanup(listener.close)

        def frame(head: int, text: bytes) -> bytes:
            size = len(text)
            if size < 126:
                return bytes([head, size]) + text
            if size < 1 << 16:
                return bytes([head, 126]) + size.to_bytes(2, "big") + text
            return bytes([head, 127]) + size.to_bytes(8, "big") + text

        def answer() -> None:
            connection, _ = listener.accept()
            with connection, connection.makefile("rb") as read:
                self.asked = [line.strip().decode() for line in iter(read.readline, b"\r\n")]
                connection.sendall(b"HTTP/1.1 " + status + b"\r\nUpgrade: websocket\r\n\r\n")
                while len(head := read.read(2)) == 2 and head[0] == 0x81:
                    size = head[1] - 0x80
                    if size >= 126:
                        size = int.from_bytes(read.read(2 if size == 126 else 8), "big")
                    mask = read.read(4)
                    command = json.loads(bytes(byte ^ mask[i % 4] for i, byte in enumerate(read.read(size))))
                    if command["method"] == "Browser.close":
                        connection.sendall(frame(0x88, b""))
                        return
                    text = json.dumps({"id": command["id"], "result": command["params"]}).encode()
                    # An event, and the answer in two pieces with a ping between.
                    connection.sendall(frame(0x81, b'{"method": "An.event", "params": {"a": 1}}')
                                       + frame(0x01, text[:5]) + frame(0x89, b"?") + frame(0x80, text[5:]))

        thread = threading.Thread(target=answer, daemon=True)
        thread.start()
        self.addCleanup(thread.join, 10)
        return f"ws://127.0.0.1:{listener.getsockname()[1]}/devtools/browser/x"

    def test_commands_are_answered_whatever_their_length(self):
        process = mock.Mock()
        browser = memory.common.CdpSocket(process, self.serve())
        for size in (0, 50, 126, 300, 1 << 16, 100_000):
            self.assertEqual(browser.call("A.method", {"text": "x" * size}, timeout=10), {"text": "x" * size})
        self.assertEqual(browser.event("An.event", timeout=10), {"a": 1})
        self.assertEqual(self.asked[0], "GET /devtools/browser/x HTTP/1.1")
        # Only a page has an origin, and no page is let in.
        self.assertFalse([line for line in self.asked if line.lower().startswith("origin")])
        with self.assertRaisesRegex(RuntimeError, "has ended"):
            browser.call("Browser.close", timeout=10)
        browser.close()
        process.wait.assert_called()

    def test_who_refuses_the_connection_is_told_of(self):
        with self.assertRaisesRegex(RuntimeError, "no websocket: HTTP/1.1 403 Forbidden"):
            memory.common.CdpSocket(mock.Mock(), self.serve(b"403 Forbidden"))

    def test_where_it_listens_is_read_from_what_it_said(self):
        with tempfile.TemporaryDirectory() as made:
            log = Path(made) / "log"
            log.write_text("INFO\n\nDevTools listening on ws://127.0.0.1:5/devtools/browser/y\n\n", encoding="utf-8")
            process = mock.Mock()
            process.poll.return_value = None
            self.assertEqual(memory.common.devtools_url(log, process), "ws://127.0.0.1:5/devtools/browser/y")
            log.write_text("INFO\n", encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, "listens nowhere"):
                memory.common.devtools_url(log, process, timeout=0.1)
            process.poll.return_value = 1
            # One that has ended isn't waited for.
            with mock.patch.object(memory.common.time, "sleep", side_effect=AssertionError), \
                    self.assertRaisesRegex(RuntimeError, "the browser ended"):
                memory.common.devtools_url(log, process)


if __name__ == "__main__":
    unittest.main()

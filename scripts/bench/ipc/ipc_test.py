#!/usr/bin/env python3
"""Tests of `bench.py ipc` (`ipc.py`): the cases' pages and bodies, what it
makes of what a page posted, its reports, and each case run in machopo (the
dev profile, headless; its renderers processes and threads) and Chrome for
Testing, small.

    python3 scripts/bench/ipc/ipc_test.py
"""

from __future__ import annotations

import argparse
import contextlib
import io
import json
import shutil
import sys
import tempfile
import unittest
import urllib.error
import urllib.request
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ipc  # noqa: E402
import common  # noqa: E402  (beside ipc's folder: on the path ipc made)


class PageTests(unittest.TestCase):
    """What the server serves: each case's page, the frame, the bodies."""

    def setUp(self):
        self.server = ipc.Server()
        self.addCleanup(self.server.close)

    def get(self, path: str, data: bytes | None = None) -> tuple[int, bytes, str]:
        try:
            with urllib.request.urlopen(self.server.url(path), data) as response:
                return response.status, response.read(), response.headers["Content-Type"]
        except urllib.error.HTTPError as e:
            with e:
                return e.code, b"", ""

    def test_each_case_is_a_page_of_its_own(self):
        for case in ipc.CASES:
            status, body, kind = self.get(f"/case/{case}")
            self.assertEqual((status, kind), (200, "text/html; charset=utf-8"), case)
            text = body.decode()
            # Its own script, the harness, the place it posts to.
            self.assertIn(f"<title>{case}</title>", text)
            self.assertIn("async function main()", text)
            self.assertIn(ipc.RESULTS_PATH, text)
            self.assertNotIn("%(", text, case)
        # The frame is another site's: the same server at `localhost`.
        self.assertIn(f'"http://localhost:{self.server.port}/frame"',
                      self.get("/case/post-message")[1].decode())
        self.assertIn('parent.postMessage("ready", "*")', self.get("/frame")[1].decode())
        # So is the frame that loads: its scripts are as long as the case says.
        self.assertIn(f'"http://localhost:{self.server.port}/loader"',
                      self.get("/case/cookie-round-trip-while-loading")[1].decode())
        with mock.patch.object(ipc, "LOADING_SCRIPT_BYTES", 4321):
            loader = self.get("/loader")[1].decode()
        self.assertIn("`/script/4321?loader-${loaded}`", loader)
        self.assertNotIn("%(", loader)

    def test_the_sizes_are_the_pages(self):
        with mock.patch.object(ipc, "FETCH_BYTES", 1234), mock.patch.object(ipc, "ITERATIONS", 7), \
                mock.patch.object(ipc, "WARMUP", 3):
            text = self.get("/case/fetch-body")[1].decode()
        self.assertIn("const N = 1234;", text)
        self.assertIn("i < 3 + 7", text)
        self.assertIn("if (i >= 3)", text)
        with mock.patch.object(ipc, "SMALL_SCRIPTS", 12), mock.patch.object(ipc, "SMALL_SCRIPT_BYTES", 345), \
                mock.patch.object(ipc, "MEDIUM_SCRIPTS", 6), mock.patch.object(ipc, "MEDIUM_SCRIPT_BYTES", 789), \
                mock.patch.object(ipc, "WS_RECEIVE_COUNT", 9), mock.patch.object(ipc, "WS_RECEIVE_BYTES", 2048), \
                mock.patch.object(ipc, "WS_SMALL_COUNT", 33), mock.patch.object(ipc, "WS_SMALL_BYTES", 16):
            small = self.get("/case/small-scripts")[1].decode()
            medium = self.get("/case/medium-scripts")[1].decode()
            ws_receive = self.get("/case/websocket-receive")[1].decode()
            ws_small = self.get("/case/websocket-small-messages")[1].decode()
        self.assertIn("const COUNT = 12;\nconst N = 345;", small)
        self.assertIn("const COUNT = 6;\nconst N = 789;", medium)
        self.assertIn("const COUNT = 9;\nconst N = 2048;", ws_receive)
        self.assertIn(f"ws://127.0.0.1:{self.server.ws_port}/ws/", ws_receive)
        self.assertIn("const COUNT = 33;\nconst N = 16;", ws_small)
        with mock.patch.object(ipc, "UPLOAD_BYTES", 2345), mock.patch.object(ipc, "SMALL_UPLOADS", 7), \
                mock.patch.object(ipc, "SMALL_UPLOAD_BYTES", 678), mock.patch.object(ipc, "OBJECT_URL_BYTES", 9012):
            upload = self.get("/case/upload-body")[1].decode()
            uploads = self.get("/case/small-uploads")[1].decode()
            object_url = self.get("/case/object-url-fetch")[1].decode()
        self.assertIn("const N = 2345;", upload)
        self.assertIn("const COUNT = 7;\nconst N = 678;", uploads)
        self.assertIn("const N = 9012;", object_url)
        # The uploads go to the server's sink.
        for text in (upload, uploads):
            self.assertIn(f"fetch(`{ipc.SINK_PATH}?", text)
        canvases = {"canvases-shown-small": (3, 400, 300, 20, 15), "canvas-one-to-one": (1, 640, 480, 640, 480)}
        with mock.patch.object(ipc, "CANVASES", canvases), mock.patch.object(ipc, "FRAMES", 7), \
                mock.patch.object(ipc, "WARMUP", 3):
            small = self.get("/case/canvases-shown-small")[1].decode()
            one = self.get("/case/canvas-one-to-one")[1].decode()
        self.assertIn("const FRAMES = 7;\nconst [COUNT, W, H, CW, CH] = [3, 400, 300, 20, 15];", small)
        self.assertIn("const [COUNT, W, H, CW, CH] = [1, 640, 480, 640, 480];", one)
        # A random hue, a percentage CSS takes (not `%(`'s leftovers).
        self.assertIn("`hsl(${60 + Math.random() * 240}, 50%, 50%)`", one)

    def test_the_canvas_cases_mark_where_their_timing_begins(self):
        with mock.patch.object(ipc, "WARMUP", 3):
            for case in ipc.CASES:
                text = self.get(f"/case/{case}")[1].decode()
                marked = "if (i === 3) await report({ mark: true });" in text
                self.assertEqual(marked, case in ipc.MARKED, case)
        self.assertEqual(ipc.MARKED, {"canvases-shown-small", "canvas-one-to-one"})
        # What the page posts is what the runner takes for the mark.
        self.assertEqual(json.dumps({"mark": True}, separators=(",", ":")).encode(), common.MARK)

    def test_the_bodies_are_as_long_as_their_paths_say(self):
        status, body, kind = self.get("/bytes/1000")
        self.assertEqual((status, len(body), kind), (200, 1000, "application/octet-stream"))
        status, body, kind = self.get("/script/1000?3")
        self.assertEqual((status, len(body), kind), (200, 1000, "text/javascript"))
        self.assertTrue(body.startswith(b"globalThis.ran = (globalThis.ran || 0) + 1;/*"), body[:60])
        self.assertTrue(body.endswith(b"*/\n"))
        self.assertEqual(body.count(b"*/"), 1)

    def test_what_isnt_there(self):
        for path in ("/case/nothing", "/bytes/many", "/script/", "/other", "/case/fetch-body/more", ipc.SINK_PATH):
            self.assertEqual(self.get(path)[0], 404, path)

    def test_an_upload_is_answered_with_its_length_not_taken_as_a_report(self):
        body = b"a" * (3 * 1024 * 1024 + 5)
        self.assertEqual(self.get(f"{ipc.SINK_PATH}?7-1", body), (200, str(len(body)).encode(), "text/plain"))
        self.assertEqual(self.get(ipc.SINK_PATH, b""), (200, b"0", "text/plain"))
        self.assertTrue(self.server.posted.empty())
        # What a page posts anywhere else is its report.
        self.assertEqual(self.get(ipc.RESULTS_PATH, b'{"values": []}')[0], 204)
        self.assertEqual(self.server.posted.get_nowait(), b'{"values": []}')

    def test_a_script_too_short_for_its_count(self):
        with self.assertRaises(ValueError):
            ipc.script_body(10)


class ResultTests(unittest.TestCase):
    """What a run gave, from what its page posted."""

    def posted(self, value) -> dict:
        return {"body": json.dumps(value).encode()}

    def test_the_pages_values(self):
        values = [float(i + 1) for i in range(ipc.ITERATIONS)]
        self.assertEqual(ipc.result(self.posted({"values": values})), {"values": values})

    def test_what_isnt_a_result(self):
        n = ipc.ITERATIONS
        for posted, error in (
            ({"error": "Error: the frame got 0 bytes"}, "Error: the frame got 0 bytes"),
            ({"values": [1.0] * (n - 1)}, f"not {n} values"),
            # A value of 0: a time under the timer's resolution.
            ({"values": [0] + [1.0] * (n - 1)}, f"not {n} values"),
            ({"values": ["1"] * n}, f"not {n} values"),
            ({}, f"not {n} values"),
        ):
            self.assertTrue(ipc.result(self.posted(posted))["error"].startswith(error), posted)
        self.assertTrue(ipc.result({"body": b"<html>"})["error"].startswith("not JSON"))
        self.assertEqual(ipc.result({"error": "no report in 120 s"}), {"error": "no report in 120 s"})

    def test_the_cpu_time_a_frame(self):
        values = [1.0] * ipc.ITERATIONS
        got = {"body": json.dumps({"values": values}).encode(), "cpu": [2.5, 4.0]}
        # 1.5 s over 300 frames.
        self.assertEqual(ipc.result(got, 300), {"values": values, "cpu": 5.0})
        # Not read (no mark came), or not a marked case: no CPU time.
        for cpu, frames in (([None, None], 300), ([2.5, None], 300), ([2.5, 4.0], None)):
            self.assertEqual(ipc.result({**got, "cpu": cpu}, frames), {"values": values}, (cpu, frames))
        self.assertEqual(ipc.result({"body": got["body"]}, 300), {"values": values})

    def test_each_side_runs_its_case_marked_or_not(self):
        # Each side's run is asked for the mark only for a canvas case, and
        # its CPU time is over every timed frame: 6 iterations of 5.
        values = [1.0] * 6
        posted = {"body": json.dumps({"values": values}).encode(), "cpu": [1.0, 1.6]}
        with mock.patch.object(ipc, "ITERATIONS", 6), mock.patch.object(ipc, "FRAMES", 5), \
                mock.patch.object(common, "run_in_machopo", return_value=posted) as machopo, \
                mock.patch.object(common, "run_in_chrome", return_value=posted) as chrome:
            for browser, runner in (("machopo", machopo), ("Chrome", chrome)):
                got = ipc.run_case("canvas-one-to-one", browser, Path("machopo"), mock.Mock(), 1, None)
                self.assertEqual(got["values"], values)
                self.assertAlmostEqual(got["cpu"], 20.0)
                self.assertTrue(runner.call_args.kwargs["marked"], browser)
                got = ipc.run_case("fetch-body", browser, Path("machopo"), mock.Mock(), 1, None)
                self.assertEqual(got, {"values": values})
                self.assertFalse(runner.call_args.kwargs["marked"], browser)


class CpuTests(unittest.TestCase):
    """The CPU time of a browser's processes."""

    @staticmethod
    def stat(pid: int, name: str, parent: int, utime: int, stime: int) -> str:
        # The fields after the name: state, ppid, then 9 more before utime.
        return f"{pid} ({name}) S {parent} 1 1 0 -1 4194560 100 0 0 0 {utime} {stime} 0 0 20 0 1 0"

    def test_a_process_and_those_under_it(self):
        stats = {
            1: self.stat(1, "init", 0, 1000, 1000),
            10: self.stat(10, "machopo", 1, 100, 50),
            # Names with spaces and parentheses: read after the last `)`.
            11: self.stat(11, "Renderer (a) b)", 10, 30, 20),
            12: self.stat(12, "x", 11, 5, 5),
            # Another process's, not under it.
            20: self.stat(20, "other", 1, 999, 999),
        }
        self.assertEqual(common.linux_tree_cpu(stats, 10, 100), 2.1)
        self.assertEqual(common.linux_tree_cpu(stats, 11, 100), 0.6)
        # Gone (or never there): nothing.
        self.assertEqual(common.linux_tree_cpu(stats, 30, 100), 0.0)
        # One whose stat is cut short isn't counted, nor are those under it.
        self.assertEqual(common.linux_tree_cpu({**stats, 11: "11 (Renderer) S 10"}, 10, 100), 1.5)

    def test_this_process_and_its_child(self):
        import os
        import subprocess
        work = "import time\nwhile time.process_time() < 0.3: pass\nprint(flush=True)\ninput()"
        before = common.process_tree_cpu(os.getpid())
        with subprocess.Popen([sys.executable, "-c", work], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
            child.stdout.readline()
            after = common.process_tree_cpu(os.getpid())
            its = common.process_tree_cpu(child.pid)
            child.communicate(b"\n")
        self.assertGreaterEqual(its, 0.2)
        self.assertGreaterEqual(after - before, 0.2)
        # Ended when the child had used 0.3 s: of s, not of a clock's ticks.
        self.assertLess(its, 3)


class ReportTests(unittest.TestCase):
    """The reports' tables."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        patch = mock.patch.object(ipc, "RESULTS", Path(folder.name))
        patch.start()
        self.addCleanup(patch.stop)
        self.env = {"date": "2026-12-13", "machopo": "abc", "profile": "perf", "chrome": "152", "os": "Linux",
                    "cpu": "a CPU", "power": "AC", "renderers": "processes of their own",
                    "viz": "a GPU process of its own (--gpu-process)"}

    def test_machopo_against_chrome(self):
        by_case = {
            # A rate: machopo half Chrome's, its time twice.
            "fetch-body": {"machopo": [{"values": [100.0, 100.0]}, {"values": [100.0]}],
                           "Chrome": [{"values": [200.0, 200.0, 200.0]}]},
            # A time: machopo's a quarter of Chrome's.
            "frame-round-trip": {"machopo": [{"values": [10.0]}], "Chrome": [{"values": [40.0]}]},
            "post-message": {"machopo": [{"values": [1.0]}], "Chrome": [{"error": "no report in 120 s\nmore"}]},
            "script": {"machopo": [], "Chrome": [{"values": [1.0]}]},
        }
        text = ipc.write_report(by_case, self.env, 2).read_text(encoding="utf-8")
        self.assertIn("| Case | Unit | machopo | Chrome | machopo's time ÷ Chrome's |", text)
        self.assertIn("| `fetch-body` | MiB/s | 100.0 | 200.0 | 2.00 |", text)
        self.assertIn("| `frame-round-trip` | µs | 10.0 | 40.0 | 0.25 |", text)
        self.assertIn("## Not compared\n\n- `post-message`: Chrome: no report in 120 s\n- `script`: machopo: not run",
                      text)
        self.assertIn("2 runs each", text)
        self.assertIn("machopo's renderers: processes of their own; its Viz: a GPU process of its own (--gpu-process).",
                      text)

    def test_the_cpu_time_a_frame_a_row_of_its_own(self):
        by_case = {
            "canvas-one-to-one": {"machopo": [{"values": [16.7], "cpu": 8.0}, {"values": [16.7], "cpu": 8.0}],
                                  "Chrome": [{"values": [16.7], "cpu": 4.0}]},
            # A run without it: no row.
            "canvases-shown-small": {"machopo": [{"values": [40.0], "cpu": 60.0}],
                                     "Chrome": [{"values": [30.0]}]},
        }
        text = ipc.write_report(by_case, self.env, 2).read_text(encoding="utf-8")
        self.assertIn("| `canvas-one-to-one` | ms | 16.7 | 16.7 | 1.00 |\n"
                      "| `canvas-one-to-one` | CPU ms | 8.00 | 4.00 | 2.00 |", text)
        self.assertIn("| `canvases-shown-small` | ms | 40.0 | 30.0 | 1.33 |", text)
        self.assertNotIn("| `canvases-shown-small` | CPU ms", text)

    def test_two_versions(self):
        by_case = {"cookie-round-trip": {"against": [{"values": [20.0]}], "current": [{"values": [30.0]}]}}
        with mock.patch.object(common, "versions_text", lambda rev: f"`against` is {rev}"):
            text = ipc.write_compare_report("main", by_case, self.env, 1).read_text(encoding="utf-8")
        self.assertIn("`against` is main", text)
        self.assertIn("| Case | Unit | against | current | current's time ÷ against's |", text)
        self.assertIn("| `cookie-round-trip` | µs | 20.0 | 30.0 | 1.50 |", text)

    def test_a_median_and_its_interval(self):
        values = [float(v) for v in range(1, 31)]
        low, high = common.median_interval(values)
        self.assertEqual(ipc.interval_text(values), f"15.5 ({ipc.number(low)}–{ipc.number(high)})")
        self.assertEqual(ipc.interval_text([0.5]), "0.50")


class CommandTests(unittest.TestCase):

    def test_a_case_that_failed_fails_the_command(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        env = {"date": "2026-12-13", "machopo": "abc", "profile": "perf", "chrome": "152", "os": "Linux",
               "cpu": "a CPU", "power": "AC", "renderers": "processes of their own",
               "viz": "a GPU process of its own (--gpu-process)"}
        args = argparse.Namespace(cases="script", runs=1, timeout=1, against=None, single_process=False)
        for got, status in (({"values": [1.0]}, 0), ({"error": "no report in 1 s"}, 1)):
            by_case = {"script": {"machopo": [{"values": [1.0]}], "Chrome": [got]}}
            with mock.patch.object(ipc, "RESULTS", Path(folder.name)), \
                    mock.patch.object(common, "environment", lambda profile: dict(env)), \
                    mock.patch.object(common, "chrome_binary", lambda: Path("chrome")), \
                    mock.patch.object(common, "machopo_binary", lambda profile: Path("machopo")), \
                    mock.patch.object(ipc, "run_cases", lambda *_: by_case), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(ipc.cmd_ipc(args), status, got)
            # Its runs are kept, whichever.
            saved = json.loads((Path(folder.name) / "ipc.json").read_text(encoding="utf-8"))
            self.assertEqual(saved["cases"], by_case)

    def test_an_unknown_case(self):
        args = argparse.Namespace(cases="fetch-body,nothing", runs=1, timeout=1, against=None, single_process=False)
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(ipc.cmd_ipc(args), 2)
        self.assertIn("no case nothing", out.getvalue())


class RunTests(unittest.TestCase):
    """Each case, small, in machopo (the dev build; its renderers processes
    of their own, then threads) and Chrome for Testing."""

    # Each iteration a millisecond or more: one of 0.1 ms (the timer's
    # resolution) can be timed 0, which isn't a value. The canvas cases'
    # timed frames, 60, take 90 ms of CPU or more (1.5 ms a frame, the
    # least either browser took): Linux counts it in hundredths of a
    # second, and 6 frames' could be counted 0.
    SIZES = {"FETCH_BYTES": 1024 * 1024, "SCRIPT_BYTES": 1024 * 1024, "MESSAGE_BYTES": 4 * 1024 * 1024,
             "SMALL_SCRIPTS": 20, "MEDIUM_SCRIPTS": 4, "ROUND_TRIPS": 50, "WAITS": 100,
             "WS_RECEIVE_COUNT": 4, "WS_RECEIVE_BYTES": 256 * 1024, "WS_SMALL_COUNT": 500, "WS_SMALL_BYTES": 64,
             "WARMUP": 1, "ITERATIONS": 2, "LOADING_SCRIPT_BYTES": 1024 * 1024, "UPLOAD_BYTES": 1024 * 1024,
             "SMALL_UPLOADS": 10, "SMALL_UPLOAD_BYTES": 64 * 1024, "OBJECT_URL_BYTES": 1024 * 1024,
             "FRAMES": 30,
             "CANVASES": {"canvases-shown-small": (2, 256, 256, 16, 16), "canvas-one-to-one": (1, 300, 200, 300, 200)}}

    @classmethod
    def setUpClass(cls):
        cls.stack = contextlib.ExitStack()
        folder = tempfile.mkdtemp(prefix="machopo-ipc-test-")
        cls.stack.callback(shutil.rmtree, folder, ignore_errors=True)
        cls.stack.enter_context(mock.patch.object(ipc, "RESULTS", Path(folder)))
        for name, value in cls.SIZES.items():
            cls.stack.enter_context(mock.patch.object(ipc, name, value))
        cls.binary = common.machopo_binary("dev")

    @classmethod
    def tearDownClass(cls):
        cls.stack.close()

    def run_all(self, sides: dict) -> dict:
        with contextlib.redirect_stdout(io.StringIO()):
            return ipc.run_cases(list(ipc.CASES), sides, 1, 60)

    def assert_values(self, by_case: dict, side: str):
        for case, runs in by_case.items():
            got = runs[side][0]
            self.assertEqual(len(got.get("values", [])), 2, (case, side, got))
            # The canvas cases' CPU time a frame, where it is read.
            if case in ipc.MARKED and sys.platform != "darwin":
                # Windows counts it in 64ths of a second, as each comes: so few
                # frames can be between two.
                least = 0 if sys.platform == "win32" else 1e-9
                self.assertGreaterEqual(got.get("cpu", -1), least, (case, side, got))
            else:
                self.assertNotIn("cpu", got, (case, side))

    def test_each_case_in_machopo(self):
        self.assert_values(self.run_all({"machopo": self.binary}), "machopo")

    def test_each_case_with_machopos_renderers_threads(self):
        with mock.patch.object(common, "SINGLE_PROCESS", True):
            self.assert_values(self.run_all({"machopo": self.binary}), "machopo")

    def test_each_case_in_chrome(self):
        if not common.chrome_path().exists():
            self.skipTest("no Chrome for Testing yet: `bench.py speedometer` downloads it")
        self.assert_values(self.run_all({"Chrome": None}), "Chrome")

    def test_a_crossing_gone_wrong_is_an_error(self):
        # The frame answers -1 to everything, the bodies are a byte short,
        # the scripts don't count their runs: each case says so, not a
        # number.
        frame = ('<!DOCTYPE html><script>addEventListener("message", () => parent.postMessage(-1, "*")); '
                 'parent.postMessage("ready", "*")</script>')
        get = ipc.Server.get

        def wrong(server, path):
            body, kind = get(server, path)
            if path.startswith("/bytes/"):
                body = body[:-1]
            elif path.startswith("/script/"):
                body = body.replace(b"+ 1;", b"+ 0;", 1)
            return body, kind

        cases = ["fetch-body", "script", "small-scripts", "medium-scripts", "frame-round-trip", "post-message",
                 "websocket-receive", "websocket-small-messages"]
        ws_frame = ipc.Server.ws_frame

        def wrong_ws(server, size):
            return ws_frame(server, max(size - 1, 0))

        with mock.patch.object(ipc, "FRAME", frame), mock.patch.object(ipc.Server, "get", wrong), \
                mock.patch.object(ipc.Server, "ws_frame", wrong_ws), \
                contextlib.redirect_stdout(io.StringIO()):
            by_case = ipc.run_cases(cases, {"machopo": self.binary}, 1, 60)
        n = self.SIZES["FETCH_BYTES"]
        ws_n = self.SIZES["WS_RECEIVE_BYTES"]
        ws_small_n = self.SIZES["WS_SMALL_BYTES"]
        for case, error in (("fetch-body", f"Error: {n - 1} bytes, not {n}"),
                            ("script", "Error: the script ran 0 times, not 1"),
                            ("small-scripts", f"Error: 0 of the {self.SIZES['SMALL_SCRIPTS']} scripts ran"),
                            ("medium-scripts", f"Error: 0 of the {self.SIZES['MEDIUM_SCRIPTS']} scripts ran"),
                            ("frame-round-trip", "Error: answered -1, not 0"),
                            ("post-message", f"Error: the frame got -1 bytes, not {self.SIZES['MESSAGE_BYTES']}"),
                            ("websocket-receive", f"Error: message 1: {ws_n - 1} bytes, not {ws_n}"),
                            ("websocket-small-messages",
                             f"Error: message 1: {ws_small_n - 1} bytes, not {ws_small_n}")):
            got = by_case[case]["machopo"][0]
            self.assertTrue(got.get("error", "").startswith(error), (case, got))

    def test_an_upload_or_blob_a_byte_short_is_an_error(self):
        # Each page sends or makes one byte less than it checks for.
        scripts = {
            "upload-body": ipc.SCRIPTS["upload-body"].replace("new Uint8Array(N)", "new Uint8Array(N - 1)"),
            "small-uploads": ipc.SCRIPTS["small-uploads"].replace("new Uint8Array(N)", "new Uint8Array(N - 1)"),
            "object-url-fetch": ipc.SCRIPTS["object-url-fetch"].replace("new Blob([bytes])",
                                                                        "new Blob([bytes.subarray(1)])"),
        }
        for case, script in scripts.items():
            self.assertNotEqual(script, ipc.SCRIPTS[case], case)
        with mock.patch.dict(ipc.SCRIPTS, scripts), contextlib.redirect_stdout(io.StringIO()):
            by_case = ipc.run_cases(list(scripts), {"machopo": self.binary}, 1, 60)
        upload, small, blob = (self.SIZES[name] for name in ("UPLOAD_BYTES", "SMALL_UPLOAD_BYTES",
                                                             "OBJECT_URL_BYTES"))
        for case, error in (("upload-body", f"Error: the server got {upload - 1} bytes, not {upload}"),
                            ("small-uploads", f"Error: the server got {small - 1} bytes, not {small}"),
                            ("object-url-fetch", f"Error: {blob - 1} bytes, not {blob}")):
            got = by_case[case]["machopo"][0]
            self.assertTrue(got.get("error", "").startswith(error), (case, got))

    def test_a_canvas_not_drawn_or_a_page_failing_before_its_mark_is_an_error(self):
        # The canvases are never drawn; the page fails before its mark (its
        # report, not a mark, comes first: taken as its report, at once);
        # a frame doesn't come after the one before.
        one, small = (ipc.SCRIPTS[case] for case in ("canvas-one-to-one", "canvases-shown-small"))
        for scripts, errors in (
            ({"canvas-one-to-one": one.replace("context.fillRect(0, 0, W, H);", ""),
              "canvases-shown-small": small.replace("async function setup() {",
                                                    "async function setup() {\n  throw new Error('no setup');")},
             {"canvas-one-to-one": "Error: the canvas is 0, 0, 0, 0", "canvases-shown-small": "Error: no setup"}),
            ({"canvas-one-to-one": one.replace("new Promise(resolve => requestAnimationFrame(resolve))",
                                               "Promise.resolve(0)")},
             {"canvas-one-to-one": "Error: a frame at 0, after one at 0"}),
        ):
            for case, script in scripts.items():
                self.assertNotEqual(script, ipc.SCRIPTS[case], case)
            with mock.patch.dict(ipc.SCRIPTS, scripts), contextlib.redirect_stdout(io.StringIO()):
                by_case = ipc.run_cases(list(scripts), {"machopo": self.binary}, 1, 60)
            for case, error in errors.items():
                got = by_case[case]["machopo"][0]
                self.assertTrue(got.get("error", "").startswith(error), (case, got))

    def test_a_cookie_read_back_otherwise_is_an_error(self):
        # Another cookie the page has: what it reads isn't what it wrote.
        script = ipc.SCRIPTS["cookie-round-trip"].replace(
            "async function setup() {}", "async function setup() { document.cookie = 'other=1'; }")
        with mock.patch.dict(ipc.SCRIPTS, {"cookie-round-trip": script}), contextlib.redirect_stdout(io.StringIO()):
            by_case = ipc.run_cases(["cookie-round-trip"], {"machopo": self.binary}, 1, 60)
        got = by_case["cookie-round-trip"]["machopo"][0]
        self.assertTrue(got.get("error", "").startswith("Error: read other=1; ipc=0-0, not ipc=0-0"), got)

    def test_a_frame_that_didnt_load_is_an_error(self):
        # Its scripts aren't there; it is ready, but loads no more.
        case = "cookie-round-trip-while-loading"
        get = ipc.Server.get

        def none(server, path):
            return (None, "") if path.startswith("/script/") else get(server, path)

        idle = ('<!DOCTYPE html><script>addEventListener("message", () => parent.postMessage(1, "*")); '
                'parent.postMessage("ready", "*")</script>')
        for patch, error in ((mock.patch.object(ipc.Server, "get", none), "Error: the frame: script 1 didn't load"),
                             (mock.patch.object(ipc, "LOADER", idle),
                              "Error: the frame loaded no script after it was ready")):
            with patch, contextlib.redirect_stdout(io.StringIO()):
                by_case = ipc.run_cases([case], {"machopo": self.binary}, 1, 60)
            got = by_case[case]["machopo"][0]
            self.assertTrue(got.get("error", "").startswith(error), (error, got))

if __name__ == "__main__":
    unittest.main()

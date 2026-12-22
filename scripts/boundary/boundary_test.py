"""Tests of the boundary suite's parts that need no browser: its scenarios'
format, how a run's tags are read and compared, and its server.

Run as: python3 scripts/boundary/boundary_test.py
"""

import dataclasses
import mmap
import os
import socket
import tempfile
import threading
import time
import unittest
import urllib.request
import zlib
from pathlib import Path

import boundary
import processes
import run
import suite
from server import MIB, Server

SECTIONS = {"網路", "隔離"}


def scenario(text: str, platform: str = "linux", page: bool = True) -> suite.Scenario:
    folder = Path(tempfile.mkdtemp())
    (folder / "pages").mkdir()
    if page:
        (folder / "pages" / "p.html").write_text("<!DOCTYPE html>", encoding="utf-8")
    path = folder / "s.toml"
    path.write_text(text, encoding="utf-8")
    return suite.parse_scenario(path, platform, SECTIONS)


class Format(unittest.TestCase):
    def test_a_scenario_with_no_expectation_is_to_pass(self):
        s = scenario('page = "p.html"')
        self.assertEqual(s.expected.results, (frozenset(),))
        self.assertEqual((s.timeout, s.memory_limit_mib, s.files_limit), (60, 128, 256))

    def test_its_page_is_a_file_of_pages(self):
        with self.assertRaisesRegex(suite.ScenarioError, "pages/"):
            scenario('page = "p.html"', page=False)
        with self.assertRaisesRegex(suite.ScenarioError, "unknown keys"):
            scenario('page = "p.html"\nwait = 3')

    def test_its_numbers_are_numbers(self):
        for wrong in ["timeout = 0", 'timeout = "60"', "memory_limit_mib = 0", "memory_limit_mib = 1.5",
                      "files_limit = 0", "files_limit = 2.5"]:
            with self.assertRaisesRegex(suite.ScenarioError, "`", msg=wrong):
                scenario(f'page = "p.html"\n{wrong}')
        s = scenario('page = "p.html"\ntimeout = 2.5\nmemory_limit_mib = 512\nfiles_limit = 4000')
        self.assertEqual((s.timeout, s.memory_limit_mib, s.files_limit), (2.5, 512, 4000))

    def test_a_seed_is_in_its_pages_url(self):
        self.assertEqual(scenario('page = "p.html"').url_path(), "/pages/p.html")
        s = scenario('page = "p.html"\nseed = 4294967295')
        self.assertEqual(s.url_path(), "/pages/p.html?seed=4294967295")
        for wrong in ["seed = -1", "seed = 4294967296", 'seed = "1"', "seed = 1.5"]:
            with self.assertRaisesRegex(suite.ScenarioError, "`seed`", msg=wrong):
                scenario(f'page = "p.html"\n{wrong}')

    def test_new_seeds_run_as_the_scenarios_of_their_page_and_are_to_pass(self):
        folder = Path(tempfile.mkdtemp())
        (folder / "pages").mkdir()
        (folder / "pages" / boundary.EXPLORED_PAGE).write_text("<!DOCTYPE html>", encoding="utf-8")
        (folder / "pages" / "p.html").write_text("<!DOCTYPE html>", encoding="utf-8")
        (folder / "a.toml").write_text('page = "p.html"', encoding="utf-8")
        (folder / "b.toml").write_text(f'page = "{boundary.EXPLORED_PAGE}"\nseed = 1\ntimeout = 90\n'
                                       'memory_limit_mib = 200\n[expected]\nresult = ["not-done"]\n'
                                       'limitation = "網路"', encoding="utf-8")
        kept = suite.scenarios([], folder)
        explored = boundary.explored(2, kept, iter([7, 8, 9]))
        self.assertEqual([(s.name, s.seed, s.page) for s in explored],
                         [("explored-seed-7", 7, boundary.EXPLORED_PAGE), ("explored-seed-8", 8, boundary.EXPLORED_PAGE)])
        self.assertEqual({(s.timeout, s.memory_limit_mib) for s in explored}, {(90, 200)})
        # Each is to pass, or to fail as a kept one is expected to.
        expected = explored[0].expected
        self.assertEqual(expected.results, (frozenset(), frozenset({"not-done"})))
        self.assertEqual(expected.limitation, "網路")
        self.assertTrue(expected.intermittent)
        self.assertFalse(expected.allows(frozenset({"browser-memory"})))
        self.assertEqual(len({s.seed for s in boundary.explored(20, kept)}), 20)
        with self.assertRaisesRegex(suite.ScenarioError, "no scenario of"):
            boundary.explored(1, kept[:1])
        # Where the kept ones pass, so are the new ones to.
        passing = [dataclasses.replace(kept[1], expected=suite.Expectation())]
        self.assertEqual(boundary.explored(1, passing)[0].expected, suite.Expectation())

    def test_the_seeds_endings_are_counted(self):
        outcomes = [suite.Outcome(frozenset()), suite.Outcome(frozenset({"not-done", "watchdog"})),
                    suite.Outcome(frozenset()), suite.Outcome(frozenset({"browser-memory"}))]
        self.assertEqual(boundary.endings(outcomes), ["2 pass", "1 browser-memory", "1 not-done, watchdog"])

    def test_an_expected_failure_names_its_section_of_the_limitations(self):
        failing = 'page = "p.html"\n[expected]\nresult = ["browser-memory"]\n'
        with self.assertRaisesRegex(suite.ScenarioError, "section"):
            scenario(failing)
        with self.assertRaisesRegex(suite.ScenarioError, "no section"):
            scenario(failing + 'limitation = "繪圖"')
        s = scenario(failing + 'limitation = "網路"')
        self.assertEqual(s.expected.results, (frozenset({"browser-memory"}),))

    def test_only_tags_a_run_ends_with_are_expected(self):
        for tag in ["renderer-gone:page:killed:Channel", "renderer-gone:iframe:crashed", "page:a check", "browser-files",
                    "not-done", "unresponsive", "watchdog", "browser-ended"]:
            scenario(f'page = "p.html"\n[expected]\nresult = ["{tag}"]\nlimitation = "網路"')
        for tag in ["renderer-gone:tab:killed", "crash", "page:"]:
            with self.assertRaisesRegex(suite.ScenarioError, "no tag"):
                scenario(f'page = "p.html"\n[expected]\nresult = ["{tag}"]\nlimitation = "網路"')

    def test_an_intermittent_one_says_why(self):
        both = 'page = "p.html"\n[expected]\nresult = [["watchdog"], []]\nlimitation = "網路"\n'
        with self.assertRaisesRegex(suite.ScenarioError, "intermittent"):
            scenario(both)
        s = scenario(both + 'intermittent = "which of two threads is first"')
        self.assertTrue(s.expected.allows(frozenset({"watchdog"})))
        self.assertTrue(s.expected.allows(frozenset()))
        self.assertFalse(s.expected.allows(frozenset({"not-done"})))
        with self.assertRaisesRegex(suite.ScenarioError, "single"):
            scenario('page = "p.html"\n[expected]\nresult = ["watchdog"]\nlimitation = "網路"\nintermittent = "x"')

    def test_a_platform_has_its_own_expectation(self):
        text = ('page = "p.html"\n[expected]\nresult = ["browser-memory"]\nlimitation = "網路"\n'
                '[expected.win]\nresult = ["renderer-gone:page:oom"]\nlimitation = "隔離"\n')
        self.assertEqual(scenario(text, "linux").expected.results, (frozenset({"browser-memory"}),))
        on_windows = scenario(text, "win").expected
        self.assertEqual(on_windows.results, (frozenset({"renderer-gone:page:oom"}),))
        self.assertEqual(on_windows.limitation, "隔離")
        with self.assertRaisesRegex(suite.ScenarioError, "unknown key"):
            scenario('page = "p.html"\n[expected.mac]\nresults = []\n')
        with self.assertRaisesRegex(suite.ScenarioError, "unknown keys"):
            scenario('page = "p.html"\n[expected]\nresults = []\n')
        # A platform overriding an intermittent default with a single result
        # does not inherit `intermittent`; overriding with multiple results
        # must give its own `intermittent` reason.
        intermittent_default = (
            'page = "p.html"\n[expected]\nresult = [["watchdog"], []]\n'
            'intermittent = "varies on linux"\nlimitation = "網路"\n'
            '[expected.mac]\nresult = ["browser-memory"]\n'
        )
        on_mac = scenario(intermittent_default, "mac").expected
        self.assertEqual(on_mac.results, (frozenset({"browser-memory"}),))
        self.assertIsNone(on_mac.intermittent)
        with self.assertRaisesRegex(suite.ScenarioError, "intermittent"):
            scenario(
                'page = "p.html"\n[expected]\nresult = [["watchdog"], []]\n'
                'intermittent = "varies on linux"\nlimitation = "網路"\n'
                '[expected.mac]\nresult = [["browser-memory"], []]\n',
                "mac",
            )

    def test_the_platforms_names(self):
        self.assertEqual([suite.platform_name(p) for p in ("linux", "darwin", "win32")], ["linux", "mac", "win"])

    def test_the_limitations_sections_are_its_second_level_headings(self):
        text = "# 已知限制\n\n## 網路\n\n- x\n\n### 不是\n\n## 隔離 \n"
        self.assertEqual(suite.limitation_sections(text), {"網路", "隔離"})

    def test_the_suites_scenarios_are_right(self):
        for platform in suite.PLATFORMS:
            self.assertTrue(suite.scenarios([], platform=platform))

    def test_scenarios_are_chosen_by_name(self):
        every = [s.name for s in suite.scenarios([])]
        self.assertEqual(every, sorted(every))
        self.assertEqual([s.name for s in suite.scenarios(["nothing"])], ["nothing"])
        self.assertEqual(suite.scenarios(["no scenario is called this"]), [])


class Results(unittest.TestCase):
    def test_a_renderer_gone_is_tagged_with_how(self):
        self.assertEqual(suite.renderer_gone_tag("page", {"status": "crashed", "errorCode": 6}),
                         "renderer-gone:page:crashed")
        self.assertEqual(
            suite.renderer_gone_tag("iframe", {"status": "killed", "badMessageReason": "Channel"}),
            "renderer-gone:iframe:killed:Channel")
        # A reason with a detail is tagged by its name.
        self.assertEqual(
            suite.renderer_gone_tag("page", {"status": "killed", "badMessageReason": "FrameSink(NoRenderPass)"}),
            "renderer-gone:page:killed:FrameSink")
        # What waited past a queue's limit: the browser's to it, or its own.
        self.assertEqual(suite.renderer_gone_tag("page", {"status": "killed", "queueFull": True}),
                         "renderer-gone:page:killed:QueueFull")
        self.assertEqual(suite.renderer_gone_tag("page", {"status": "abnormal", "queueFull": True}),
                         "renderer-gone:page:abnormal:QueueFull")
        self.assertEqual(suite.renderer_gone_tag("page", {"status": "normal", "queueFull": False}),
                         "renderer-gone:page:normal")
        # Chrome's "oom", "failed to launch": its words, which tags take.
        self.assertTrue(suite.TAG.fullmatch(suite.renderer_gone_tag("page", {"status": "failed to launch"})))

    def test_a_budget_past_its_limit_is_tagged(self):
        reading = {"renderers": [
            {"rendererId": 1, "ended": False, "budgets": [
                {"name": "blobs", "used": 3, "peak": 11, "limit": 10}]},
            {"rendererId": 2, "ended": False, "budgets": [{"name": "blobs", "used": 0, "peak": 10, "limit": 10}]},
        ]}
        self.assertEqual(suite.budgets_over(reading), {"budget:blobs:over"})
        self.assertEqual(suite.budgets_over({"renderers": []}), set())
        self.assertTrue(all(suite.TAG.fullmatch(tag) for tag in suite.budgets_over(reading)))

    def test_what_an_ended_renderer_holds_is_tagged(self):
        reading = {"renderers": [
            {"rendererId": 1, "ended": True, "budgets": [
                {"name": "blobs", "used": 3, "peak": 5, "limit": 10}]},
            # Not the scenario's: the blank tab's.
            {"rendererId": 3, "ended": False, "budgets": [{"name": "blobs", "used": 4, "peak": 4, "limit": 10}]},
        ]}
        self.assertEqual(suite.budgets_held(reading, {1, 2}), ({"budget:blobs:held"}, True))
        # One not ended yet: what it holds isn't counted until it has.
        still = {"renderers": [{"rendererId": 2, "ended": False,
                                "budgets": [{"name": "blobs", "used": 4, "peak": 4, "limit": 10}]}]}
        self.assertEqual(suite.budgets_held(still, {1, 2}), (set(), False))
        # Ended and given back: not in the answer.
        self.assertEqual(suite.budgets_held({"renderers": []}, {1, 2}), (set(), True))
        self.assertTrue(suite.TAG.fullmatch("budget:blobs:held"))
        self.assertTrue(suite.TAG.fullmatch("budget:playingSounds:held"))

    def test_each_renderers_budgets_are_noted(self):
        reading = {"renderers": [{"rendererId": 4, "pid": 77, "ended": False, "budgets": [
            {"name": "blobs", "used": 0, "peak": 3 << 20, "limit": 256 << 20},
            {"name": "playingSounds", "used": 0, "peak": 2, "limit": 64}]}]}
        self.assertEqual(suite.budget_notes(reading),
                         ["renderer 4 (pid 77) kept at most: blobs 3.0 of 256 MiB, playingSounds 2 of 64"])

    def test_growth_is_from_the_start_to_the_peak_in_the_scenario(self):
        # The process's peak before the scenario is no part of it.
        self.assertEqual(suite.memory_growth(100, 500, 500, [120, 150, 130]), 50)
        # Past it: the system's peak, between samples.
        self.assertEqual(suite.memory_growth(100, 500, 900, [120, 600]), 800)
        # No peak to read (Chrome's processes, summed).
        self.assertEqual(suite.memory_growth(100, None, None, [90, 300]), 200)
        self.assertEqual(suite.memory_growth(100, None, None, []), 0)
        # Smaller than at the start: no growth.
        self.assertEqual(suite.memory_growth(100, None, None, [90, 80]), 0)

    def test_a_run_is_expected_unexpectedly_failing_or_passing(self):
        s = scenario('page = "p.html"\n[expected]\nresult = ["browser-memory"]\nlimitation = "網路"')
        self.assertEqual(suite.verdict(s, suite.Outcome(frozenset({"browser-memory"}))), "expected")
        self.assertEqual(suite.verdict(s, suite.Outcome(frozenset())), "unexpected pass")
        # Failing another way, or another way too, is no failure expected.
        self.assertEqual(suite.verdict(s, suite.Outcome(frozenset({"not-done"}))), "unexpected failure")
        self.assertEqual(suite.verdict(s, suite.Outcome(frozenset({"browser-memory", "not-done"}))),
                         "unexpected failure")
        self.assertEqual(suite.verdict(scenario('page = "p.html"'), suite.Outcome(frozenset())), "expected")

    def test_tags_are_told_in_order(self):
        # Enough of them that a set's own order is hardly ever this one.
        tags = ["browser-ended", "browser-memory", "not-done", "page:a", "unresponsive", "watchdog"]
        self.assertEqual(suite.describe(frozenset(reversed(tags))), ", ".join(tags))
        self.assertEqual(suite.describe(frozenset()), "pass")

    def test_repeated_server_events_are_folded(self):
        self.assertEqual(run.folded_notes(["a", "b", "a", "a"]), ["a (3 times)", "b"])
        self.assertEqual(run.folded_notes([]), [])


class Processes(unittest.TestCase):
    def test_this_process_is_read(self):
        now, peak = processes.memory(os.getpid()), processes.peak_memory(os.getpid())
        self.assertGreater(now, 1 << 20)
        self.assertGreaterEqual(peak, now)
        before = processes.open_handles(os.getpid())
        # Unbuffered: a buffered reader allocates a thread lock, which is a
        # second kernel handle on Windows.
        with open(__file__, "rb", buffering=0):
            self.assertEqual(processes.open_handles(os.getpid()), before + 1)

    def test_memory_now_is_not_the_peak(self):
        # Anonymous mmap returns pages to the OS on close across platforms
        # (macOS's malloc retains freed multi-MiB Python `bytes` in phys_footprint).
        chunk = b"\x01" * MIB
        with mmap.mmap(-1, 64 * MIB) as block:
            for offset in range(0, 64 * MIB, MIB):
                block[offset:offset + MIB] = chunk
            grown = processes.memory(os.getpid())
        self.assertLess(processes.memory(os.getpid()), grown - 32 * MIB)
        # Linux updates the peak a little after the memory now.
        self.assertGreater(processes.peak_memory(os.getpid()), grown - 8 * MIB)

    def test_raise_open_file_limit_does_not_lower_it(self):
        if processes.resource is None or not hasattr(processes.resource, "RLIMIT_NOFILE"):
            return
        before_soft, before_hard = processes.resource.getrlimit(processes.resource.RLIMIT_NOFILE)
        processes.raise_open_file_limit(4096)
        after_soft, after_hard = processes.resource.getrlimit(processes.resource.RLIMIT_NOFILE)
        self.assertEqual(after_hard, before_hard)
        self.assertGreaterEqual(after_soft, before_soft)
        if before_hard == processes.resource.RLIM_INFINITY or before_hard >= 4096:
            self.assertGreaterEqual(after_soft, 4096)

    def test_a_process_that_ended_is_not_read(self):
        ended = processes.subprocess.Popen([os.sys.executable, "-c", ""])
        ended.wait()
        self.assertIsNone(processes.memory(ended.pid))
        self.assertIsNone(processes.open_handles(ended.pid))


class ServerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = Path(tempfile.mkdtemp())
        (cls.folder / "pages").mkdir()
        (cls.folder / "pages" / "p.html").write_text("<p>page", encoding="utf-8")
        (cls.folder / "pages" / "a b.html").write_text("<p>a b", encoding="utf-8")
        (cls.folder / "harness.js").write_text("// harness", encoding="utf-8")
        cls.server = Server(cls.folder)

    @classmethod
    def tearDownClass(cls):
        cls.server.close()

    def get(self, path: str, host: str = "127.0.0.1", data: bytes | None = None) -> bytes:
        with urllib.request.urlopen(urllib.request.Request(self.server.url(path, host), data=data), timeout=10) as r:
            return r.read()

    def test_it_serves_the_pages_and_the_harness(self):
        self.assertEqual(self.get("/pages/p.html"), b"<p>page")
        self.assertEqual(self.get("/pages/a%20b.html"), b"<p>a b")
        self.assertEqual(self.get("/harness.js"), b"// harness")
        # The other site is the same server.
        self.assertEqual(self.get("/tiny", host="localhost"), b"ok")
        # Nothing outside pages/.
        for path in ["/pages/../harness.js", "/pages/%2e%2e/harness.js", "/pages/"]:
            with self.assertRaises(urllib.error.HTTPError, msg=path) as refused:
                self.get(path)
            with refused.exception:
                self.assertEqual(refused.exception.code, 404)

    def test_a_body_is_made_as_it_is_sent(self):
        self.server.reset()
        self.assertEqual(self.get("/big?mib=2.5"), bytes(int(2.5 * MIB)))
        self.assertEqual(self.server.snapshot().sent, int(2.5 * MIB))

    def test_a_script_body_is_spaces_then_its_script(self):
        got = self.get("/big?mib=1.5&js")
        self.assertEqual(len(got), int(1.5 * MIB))
        script = got.lstrip(b" ")
        self.assertTrue(script.startswith(b"if (self.postMessage)"), script[:40])
        self.assertTrue(script.endswith(b"postMessage('ran');\n"), script[-40:])

    def test_a_body_is_sent_at_its_rate(self):
        began = time.monotonic()
        self.assertEqual(len(self.get("/big?mib=3&rate=8")), 3 * MIB)
        self.assertGreaterEqual(time.monotonic() - began, 0.2)

    def test_a_stalled_body_stops_short_of_its_end(self):
        with socket.create_connection(("127.0.0.1", self.server.port), timeout=10) as conn:
            conn.sendall(b"GET /big?mib=1&stall HTTP/1.1\r\nHost: x\r\n\r\n")
            got = b""
            conn.settimeout(1)
            try:
                while piece := conn.recv(65536):
                    got += piece
            except TimeoutError:
                pass
        head, body = got.split(b"\r\n\r\n", 1)
        self.assertIn(b"Content-Length: " + str(MIB).encode(), head)
        # For a page of the other site.
        self.assertIn(b"Access-Control-Allow-Origin: *", head)
        self.assertEqual(len(body), MIB - 1)

    def raw(self, request: bytes, seconds: float = 1) -> bytes:
        """What the server sends for `request` until it stops for `seconds`."""
        with socket.create_connection(("127.0.0.1", self.server.port), timeout=10) as conn:
            conn.sendall(request)
            conn.settimeout(seconds)
            got = b""
            try:
                while piece := conn.recv(1 << 20):
                    got += piece
            except TimeoutError:
                pass
            return got

    def test_a_gzip_body_is_small_on_the_wire(self):
        self.server.reset()
        got = self.raw(b"GET /big?mib=8&gzip HTTP/1.1\r\nHost: x\r\n\r\n")
        head, body = got.split(b"\r\n\r\n", 1)
        self.assertIn(b"Content-Encoding: gzip", head)
        self.assertIn(b"Access-Control-Allow-Origin: *", head)
        chunks, wire = b"", body
        while True:
            size, wire = wire.split(b"\r\n", 1)
            if int(size, 16) == 0:
                break
            chunks, wire = chunks + wire[:int(size, 16)], wire[int(size, 16) + 2:]
        self.assertEqual(zlib.decompress(chunks, 31), bytes(8 * MIB))
        self.assertLess(self.server.snapshot().sent, 64 * 1024)

    def test_a_silent_server_answers_nothing(self):
        with socket.create_connection(("127.0.0.1", self.server.port), timeout=10) as conn:
            conn.sendall(b"GET /hang HTTP/1.1\r\nHost: x\r\n\r\n")
            conn.settimeout(0.3)
            with self.assertRaises(TimeoutError):
                conn.recv(1)

    def test_a_page_redirects_once_its_switch_is_on(self):
        self.server.reset()
        path = "/pages/p.html?flip=later&to=http://localhost/elsewhere"
        self.assertEqual(self.get(path), b"<p>page")
        self.assertEqual(self.get("/flip?name=later"), b"ok")
        got = self.raw(f"GET {path} HTTP/1.1\r\nHost: x\r\n\r\n".encode())
        self.assertTrue(got.startswith(b"HTTP/1.1 302"), got)
        self.assertIn(b"Location: http://localhost/elsewhere\r\n", got)
        self.server.reset()
        self.assertEqual(self.get(path), b"<p>page")

    def test_a_header_can_be_huge(self):
        got = self.raw(b"GET /bigheader?mib=2 HTTP/1.1\r\nHost: x\r\n\r\n")
        self.assertIn(b"X-Big: " + b"a" * (2 * MIB) + b"\r\n", got)

    def test_a_websocket_sends_its_messages(self):
        key = b"dGhlIHNhbXBsZSBub25jZQ=="
        hello = b"GET /ws?mib=%s HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: " + key + b"\r\n\r\n"
        got = self.raw(hello.replace(b"%s", b"1&count=2"))
        head, frames = got.split(b"\r\n\r\n", 1)
        # RFC 6455's example key and its answer.
        self.assertIn(b"Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", head)
        frame = bytes([0x82, 127]) + MIB.to_bytes(8, "big") + bytes(MIB)
        self.assertEqual(frames, frame * 2)
        stalled = self.raw(hello.replace(b"%s", b"1&count=2&stall")).split(b"\r\n\r\n", 1)[1]
        self.assertEqual(stalled, frame[:-1])
        small = self.raw(hello.replace(b"%s", b"0.0001")).split(b"\r\n\r\n", 1)[1]
        self.assertEqual(small, bytes([0x82, 104]) + bytes(104))
        middle = self.raw(hello.replace(b"%s", b"0.01")).split(b"\r\n\r\n", 1)[1]
        self.assertEqual(middle[:4], bytes([0x82, 126]) + (10485).to_bytes(2, "big"))

    def test_an_upload_is_counted(self):
        self.server.reset()
        self.assertEqual(self.get("/sink", data=bytes(3 * MIB)), b"3 MiB")
        self.assertEqual(self.server.snapshot().received, 3 * MIB)

    def test_a_stalled_upload_is_read_once_its_switch_is_on(self):
        self.server.reset()
        answer = []
        upload = threading.Thread(
            target=lambda: answer.append(self.get("/sink?stall=go", data=bytes(2 * MIB))))
        upload.start()
        # Nothing is read while the switch is off.
        time.sleep(0.3)
        self.assertEqual(self.server.snapshot().received, 0)
        self.assertEqual(answer, [])
        self.get("/flip?name=go")
        upload.join(10)
        self.assertEqual(answer, [b"2 MiB"])
        self.assertEqual(self.server.snapshot().received, 2 * MIB)

    def test_the_page_reports_its_checks_and_that_it_is_done(self):
        self.server.reset()
        self.get("/report?check=a%20check&state=pending")
        self.get("/report?check=b&state=fail&detail=never%20settled")
        self.assertEqual(self.server.snapshot().checks,
                         {"a check": ("pending", ""), "b": ("fail", "never settled")})
        self.assertFalse(self.server.snapshot().done)
        self.get("/report?tab=http%3A%2F%2Flocalhost%2Fp")
        self.assertEqual(self.server.snapshot().tabs, ["http://localhost/p"])
        self.get("/report?error=TypeError%3A%20x")
        self.get("/report?error=TypeError%3A%20x")
        self.assertEqual(self.server.snapshot().errors, {"TypeError: x": 2})
        self.get("/report?done")
        self.assertTrue(self.server.snapshot().done)
        self.server.reset()
        self.assertEqual(self.server.snapshot().checks, {})

    def test_the_furthest_step_a_page_started_is_kept(self):
        self.server.reset()
        self.assertIsNone(self.server.snapshot().step)
        self.get("/report?step=5&of=1000&action=frame")
        # Reports may arrive out of order.
        self.get("/report?step=3&of=1000&action=socket")
        self.assertEqual(self.server.snapshot().step, (5, 1000, "frame"))
        self.get("/report?step=12&of=1000&action=removeFrame")
        self.assertEqual(self.server.snapshot().step, (12, 1000, "removeFrame"))
        self.server.reset()
        self.assertIsNone(self.server.snapshot().step)


if __name__ == "__main__":
    unittest.main()

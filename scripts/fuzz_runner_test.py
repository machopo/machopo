"""Tests of how `test.py` runs a crate's cargo-fuzz targets (`ipc fuzz`,
`browser fuzz`, `media_ffmpeg fuzz`): built once first, one after another or side by side
(each one's last status line printed), each in one process or several (libFuzzer's fork mode, with running out
of memory and hanging still failures), the input a failure left named (not
a slow one), and the corpora shrunk after, failure or not. A small Python
program stands in for cargo; rustc is the real one.

    python3 scripts/fuzz_runner_test.py [-k NAME]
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
import unittest
from pathlib import Path
from unittest import mock

# `test` is the standard library's test package: loaded by its path.
_spec = importlib.util.spec_from_file_location("machopo_test_py", Path(__file__).resolve().parent / "test.py")
test_py = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = test_py
_spec.loader.exec_module(test_py)

# Does what the plan (`FAKE_FUZZ`, JSON) says for each target, and writes
# each call, with when it started and ended, to `FAKE_FUZZ_CALLS`.
FAKE_CARGO = """\
import json, os, sys, time
from pathlib import Path

plan = json.loads(os.environ["FAKE_FUZZ"])
args = sys.argv[1:]
started = time.time()
code = 0
if args[:2] == ["fuzz", "build"]:
    code = plan.get("build", 0)
elif args[:2] == ["fuzz", "run"]:
    split = args.index("--")
    target, corpus = args[split - 2], Path(args[split - 1])
    step = plan["run"].get(target, {})
    print(f"the fake fuzzer of {target}", flush=True)
    for status in step.get("status", []):
        print(status, flush=True)
    time.sleep(step.get("sleep", 0))
    prefix = next(flag for flag in args[split + 1:] if flag.startswith("-artifact_prefix="))
    for name in step.get("leave", []):
        Path(prefix.split("=", 1)[1] + name).write_text(name)
        time.sleep(0.05)
    for name in step.get("find", []):
        (corpus / name).write_text(name)
    code = step.get("exit", 0)
elif args[:2] == ["fuzz", "cmin"]:
    split = args.index("--")
    target, corpus = args[split - 2], Path(args[split - 1])
    code = plan.get("cmin", {}).get(target, 0)
    if code == 0:
        for path in sorted(corpus.iterdir())[1:]:
            path.unlink()
with open(os.environ["FAKE_FUZZ_CALLS"], "a") as calls:
    calls.write(json.dumps({"args": args, "started": started, "ended": time.time()}) + "\\n")
sys.exit(code)
"""


class RunFuzzers(unittest.TestCase):
    def setUp(self) -> None:
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(self.dir))
        bin_dir = self.dir / "bin"
        bin_dir.mkdir()
        cargo = bin_dir / "cargo"
        cargo.write_text(f"#!{sys.executable}\n{FAKE_CARGO}")
        cargo.chmod(0o755)
        self.fuzz = self.dir / "fuzz"
        self.fuzz.mkdir()
        self.calls_file = self.dir / "calls.jsonl"
        self.environ = {
            "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
            "FAKE_FUZZ_CALLS": str(self.calls_file),
        }
        patcher = mock.patch.object(test_py, "ROOT", self.dir)
        patcher.start()
        self.addCleanup(patcher.stop)

    def work(self, target: str) -> Path:
        return self.dir / "target" / "crate-fuzz" / target

    def run_fuzzers(self, plan: dict, **options) -> tuple[int, str]:
        output = io.StringIO()
        environ = dict(self.environ, FAKE_FUZZ=json.dumps(plan))
        with mock.patch.dict(os.environ, environ), contextlib.redirect_stdout(output):
            code = test_py.run_fuzzers("crate", self.fuzz, ["one", "two"], 0.5, **options)
        return code, output.getvalue()

    def calls(self, kind: str) -> list[dict]:
        calls = [json.loads(line) for line in self.calls_file.read_text().splitlines()]
        return [call for call in calls if call["args"][:2] == ["fuzz", kind]]

    def test_built_once_then_each_in_turn_in_one_process(self) -> None:
        code, _ = self.run_fuzzers({"run": {"one": {"sleep": 0.3}, "two": {"sleep": 0.3}}})
        self.assertEqual(code, 0)
        calls = [json.loads(line) for line in self.calls_file.read_text().splitlines()]
        self.assertEqual([call["args"][1] for call in calls], ["build", "run", "run"])
        # The build is of every target (cargo fuzz builds one or all).
        self.assertNotIn("one", calls[0]["args"])
        one, two = self.calls("run")
        self.assertGreaterEqual(two["started"], one["ended"])
        for call in (one, two):
            self.assertIn("--jobs=1", call["args"])
            self.assertIn("-max_total_time=30", call["args"])
            self.assertNotIn("-ignore_ooms=0", call["args"])
        self.assertFalse((self.work("one") / "fuzz.log").exists())
        self.assertEqual(self.calls("cmin"), [])

    def test_side_by_side_in_several_processes(self) -> None:
        code, _ = self.run_fuzzers(
            {"run": {"one": {"sleep": 1}, "two": {"sleep": 1}}}, jobs=2, side_by_side=True
        )
        self.assertEqual(code, 0)
        one, two = sorted(self.calls("run"), key=lambda call: call["started"])
        self.assertLess(two["started"], one["ended"])
        for call in (one, two):
            self.assertIn("--jobs=2", call["args"])
            # Fork mode would go on past these.
            self.assertIn("-ignore_ooms=0", call["args"])
            self.assertIn("-ignore_timeouts=0", call["args"])
        self.assertEqual((self.work("one") / "fuzz.log").read_text(), "the fake fuzzer of one\n")
        self.assertEqual((self.work("two") / "fuzz.log").read_text(), "the fake fuzzer of two\n")

    def test_side_by_side_tells_how_far_each_got(self) -> None:
        plan = {
            "run": {
                "one": {"status": ["#10: cov: 1 ft: 2 corp: 3", "#20: cov: 4 ft: 5 corp: 6", "INFO: done"]},
                "two": {},
            }
        }
        code, output = self.run_fuzzers(plan, side_by_side=True)
        self.assertEqual(code, 0)
        self.assertIn("one: #20: cov: 4 ft: 5 corp: 6\n", output)
        self.assertIn("two: no status line\n", output)

    def test_no_run_when_the_build_fails(self) -> None:
        code, output = self.run_fuzzers({"build": 1, "run": {}})
        self.assertEqual(code, 1)
        self.assertIn("didn't build", output)
        self.assertEqual(self.calls("run"), [])

    def test_a_failure_names_its_input_not_a_slow_one(self) -> None:
        for side_by_side in (False, True):
            with self.subTest(side_by_side=side_by_side):
                plan = {"run": {"one": {"exit": 1, "leave": ["crash-1", "slow-unit-2"]}}}
                code, output = self.run_fuzzers(plan, side_by_side=side_by_side)
                self.assertEqual(code, 1)
                self.assertIn(f"one: failing input: {self.work('one') / 'artifacts' / 'crash-1'}", output)
                self.assertIn("failed: one\n", output)
                if side_by_side:
                    # Its output, which went to its log.
                    self.assertIn("the fake fuzzer of one", output)

    def test_a_failure_that_left_only_a_slow_input(self) -> None:
        # One an earlier run left isn't this run's.
        artifacts = self.work("two") / "artifacts"
        artifacts.mkdir(parents=True)
        (artifacts / "crash-0").write_text("earlier")
        os.utime(artifacts / "crash-0", (0, 0))
        code, output = self.run_fuzzers({"run": {"two": {"exit": 1, "leave": ["slow-unit-3"]}}})
        self.assertEqual(code, 1)
        self.assertIn("two: the fuzzer failed without leaving an input", output)

    def test_shrunk_after_even_when_a_fuzzer_failed(self) -> None:
        plan = {"run": {"one": {"exit": 1, "find": ["a", "b", "c"]}, "two": {"find": ["d", "e"]}}}
        code, output = self.run_fuzzers(plan, shrink=True)
        self.assertEqual(code, 1)
        self.assertEqual(len(self.calls("cmin")), 2)
        self.assertEqual(sorted(path.name for path in (self.work("one") / "corpus").iterdir()), ["a"])
        self.assertIn("one: corpus shrunk from 3 inputs to 1", output)
        self.assertIn("two: corpus shrunk from 2 inputs to 1", output)

    def test_a_target_has_flags_of_its_own(self) -> None:
        self.run_fuzzers({"run": {}}, flags={"two": ["-timeout=60"]})
        one, two = self.calls("run")
        self.assertNotIn("-timeout=60", one["args"])
        self.assertEqual(two["args"][-1], "-timeout=60")

    def test_a_corpus_that_did_not_shrink_fails_the_run(self) -> None:
        code, output = self.run_fuzzers({"run": {}, "cmin": {"two": 1}}, shrink=True)
        self.assertEqual(code, 1)
        self.assertIn("two: its corpus didn't shrink", output)
        self.assertIn("failed: two\n", output)


class BrowserFuzzArguments(unittest.TestCase):
    def test_the_options_reach_the_runner(self) -> None:
        given = {}

        def run_fuzzers(crate, fuzz, targets, minutes, **options):
            given.update(crate=crate, targets=targets, minutes=minutes, **options)
            return 0

        argv = ["test.py", "browser", "fuzz", "--minutes", "30", "--jobs", "2", "--side-by-side", "--shrink"]
        with (
            mock.patch.object(sys, "argv", argv),
            mock.patch.object(test_py, "sync_third_party", lambda: True),
            mock.patch.object(test_py, "run_fuzzers", run_fuzzers),
        ):
            self.assertEqual(test_py.main(), 0)
        self.assertEqual(
            given,
            {
                "crate": "browser",
                "targets": ["renderer_message", "compromised_renderer", "gpu_message", "renderer_to_gpu", "gpu_to_renderer"],
                "minutes": 30,
                "jobs": 2,
                "side_by_side": True,
                "shrink": True,
            },
        )


class MediaFfmpegFuzz(unittest.TestCase):
    """The fuzzers start from the clips, and what they kept is run again."""

    def main(self, fuzzers: int, replay: str) -> tuple[int, dict, dict, str]:
        given, replayed = {}, {}

        def run_fuzzers(crate, fuzz, targets, minutes, **options):
            given.update(crate=crate, targets=targets, minutes=minutes, **options)
            return fuzzers

        def run(command, **options):
            replayed.update(command=command, env=options["env"])
            return subprocess.CompletedProcess(command, 1 if replay else 0, stderr=replay)

        argv = ["test.py", "media_ffmpeg", "fuzz", "--minutes", "30", "--side-by-side", "--shrink"]
        output = io.StringIO()
        with (
            mock.patch.object(sys, "argv", argv),
            mock.patch.dict(os.environ, {"GREMPREG_DIR": "/checked"}),
            mock.patch.object(test_py, "sync_third_party", lambda: True),
            mock.patch.object(test_py, "run_fuzzers", run_fuzzers),
            mock.patch.object(test_py.subprocess, "run", run),
            contextlib.redirect_stdout(output),
        ):
            return test_py.main(), given, replayed, output.getvalue()

    def test_from_the_clips_and_then_with_what_machopo_links(self) -> None:
        code, given, replayed, _ = self.main(0, "")
        self.assertEqual(code, 0)
        self.assertEqual((given["crate"], given["minutes"], given["jobs"]), ("media_ffmpeg", 30, 1))
        self.assertTrue(given["side_by_side"] and given["shrink"])
        self.assertEqual(given["targets"], ["vp9", "opus"])
        seeds = {target: flags[0].removeprefix("-seed_inputs=").split(",") for target, flags in given["flags"].items()}
        for target, paths in seeds.items():
            self.assertTrue(all(Path(path).is_file() for path in paths), paths)
            self.assertIn(f"{target}.packets", [Path(path).name for path in paths])
        self.assertIn("vp9_hidden.packets", [Path(path).name for path in seeds["vp9"]])
        # Not the one the fuzzers were given.
        self.assertNotIn("GREMPREG_DIR", replayed["env"])
        self.assertTrue(replayed["env"]["MEDIA_FFMPEG_CORPORA"].endswith("media_ffmpeg-fuzz"))

    def test_from_what_was_found_before(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            found = Path(folder) / "fuzz" / "regressions" / "vp9" / "found.bin"
            found.parent.mkdir(parents=True)
            found.touch()
            with mock.patch.object(test_py, "MEDIA_FFMPEG", Path(folder)):
                _, given, _, _ = self.main(0, "")
        self.assertEqual(given["flags"]["vp9"][0], f"-seed_inputs={found}")

    def test_either_failing_fails_it(self) -> None:
        code, _, replayed, _ = self.main(1, "")
        self.assertEqual(code, 1)
        self.assertTrue(replayed, "what they kept runs still")
        code, _, _, output = self.main(0, "corpus/one\ncorpus/two\n")
        self.assertEqual(code, 1)
        self.assertIn("corpus/two", output)


if __name__ == "__main__":
    unittest.main()

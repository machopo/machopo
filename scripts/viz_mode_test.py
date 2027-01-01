"""Tests of where `test.py` has machopo's Viz run: a GPU process of its own
unless the run says otherwise or can't have one, said in the environment
rather than left to machopo's default; and a GPU process asked for with
`--single-process`, which machopo refuses, refused first. And of whether it
draws the pages (`reftest --gpu-raster`): asked of machopo, refused where
there is no GPU process, and a failure if it didn't.

    python3 scripts/viz_mode_test.py [-k NAME]
"""

from __future__ import annotations

import argparse
import importlib.util
import io
import json
import sys
import tempfile
import unittest
import unittest.mock
from contextlib import redirect_stdout
from pathlib import Path

# `test` is the standard library's test package: loaded by its path.
_spec = importlib.util.spec_from_file_location("machopo_test_py", Path(__file__).resolve().parent / "test.py")
test_py = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = test_py
_spec.loader.exec_module(test_py)


class WhereVizRuns(unittest.TestCase):
    def test_a_gpu_process_unless_said_or_the_run_cant(self):
        env = test_py.gpu_process_env
        self.assertEqual(env(None), {"MACHOPO_GPU_PROCESS": "1"})
        self.assertEqual(env(True), {"MACHOPO_GPU_PROCESS": "1"})
        self.assertEqual(env(False), {"MACHOPO_GPU_PROCESS": "0"})
        # A run that can't have one has machopo's default, its only way,
        # but for what it is told.
        self.assertEqual(env(None, can_be_process=False), {})
        self.assertEqual(env(False, can_be_process=False), {"MACHOPO_GPU_PROCESS": "0"})

    def test_a_real_window_has_one_too(self):
        """`scenarios`, with the platform's window or without, is told a GPU
        process, but for what the run says."""
        def told(**said) -> str | None:
            args = argparse.Namespace(**{"filter": ["none"], "gpu_process": None, "single_process": False,
                                         "window": True, **said})
            with unittest.mock.patch.object(test_py, "run_slow_test", return_value=True) as ran, \
                    unittest.mock.patch.object(test_py.subprocess, "Popen"):
                self.assertEqual(test_py.cmd_scenarios(args), 1)
            return ran.call_args.args[2].get("MACHOPO_GPU_PROCESS")

        self.assertEqual(told(), "1")
        self.assertEqual(told(gpu_process=False), "0")
        self.assertIsNone(told(single_process=True))

    def test_not_with_single_process(self):
        def refused(**args) -> bool:
            with redirect_stdout(io.StringIO()):
                return test_py.gpu_process_with_single_process(argparse.Namespace(**args))

        self.assertTrue(refused(gpu_process=True, single_process=True))
        self.assertFalse(refused(gpu_process=None, single_process=True))
        self.assertFalse(refused(gpu_process=False, single_process=True))
        self.assertFalse(refused(gpu_process=True, single_process=False))
        # The boundary suite has no `--single-process`.
        self.assertFalse(refused(gpu_process=True))

    def test_the_wptrunner_commands_refuse_both(self):
        build = test_py.Build(build=False, single_process=True, gpu_process=True)
        with redirect_stdout(io.StringIO()) as said:
            self.assertEqual(test_py.run_wptrunner("wpt-results", ["testharness"], None, [], [], build), 2)
        self.assertIn("--single-process", said.getvalue())


def said_by_a_browser(line: str) -> dict:
    return {"action": "process_output", "data": f"INFO GpuRasterCompile viz::gpu_raster: {line}"}


DRAWS = said_by_a_browser("viz: the shaders that draw tiles are compiled ms=45.1")
DRAWS_NONE = said_by_a_browser("viz: no tiles are drawn on the GPU: its shaders didn't compile")


class WhoDrawsThePages(unittest.TestCase):
    def run_reftests(self, *switches: str, log: list[dict]) -> tuple[int, list[str], dict, str]:
        """What `test.py reftest` with `switches` returns once its browsers have
        logged `log` and its tests have passed, wptrunner's command and
        environment, and what it says."""
        with tempfile.TemporaryDirectory() as tmp:
            ran = []

            def run(cmd, **kwargs):
                ran.append((cmd, kwargs["env"]))
                out = Path(cmd[cmd.index("--out") + 1])
                self.assertEqual(out.parent, Path(tmp) / "target")
                (out / "raw.log").write_text("".join(json.dumps(entry) + "\n" for entry in log), encoding="utf-8")
                return argparse.Namespace(returncode=0)

            with unittest.mock.patch.multiple(
                test_py, ROOT=Path(tmp), stale_wpt_entries=lambda *_: [], uncommented_intermittents=lambda _: [],
                wptrunner_python=lambda: "python", checkout_untouched=lambda: True, include_list_unmet=lambda *_: False,
                sync_third_party=lambda: True,
            ), unittest.mock.patch.object(test_py.subprocess, "run", run), \
                    unittest.mock.patch.object(test_py.Path, "is_file", return_value=True), \
                    unittest.mock.patch.dict(test_py.os.environ, {"RUST_LOG": "error"}), \
                    unittest.mock.patch.object(sys, "argv", ["test.py", "reftest", "--no-build", "--processes=1", *switches]), \
                    redirect_stdout(io.StringIO()) as said:
                status = test_py.main()
            cmd, env = ran[0] if ran else ([], {})
            return status, cmd, env, said.getvalue()

    def test_the_renderers_unless_said(self):
        status, cmd, env, _ = self.run_reftests(log=[])
        self.assertEqual(status, 0)
        self.assertFalse([arg for arg in cmd if "gpu-raster" in arg])
        self.assertEqual(env["RUST_LOG"], "error")

    def test_the_gpu_process_if_told_to(self):
        status, cmd, env, _ = self.run_reftests("--gpu-raster", log=[DRAWS])
        self.assertEqual(status, 0)
        self.assertIn("--machopo-arg=--gpu-raster=any", cmd)
        self.assertIn("--machopo-arg=--gpu-canvas", cmd)
        # The other run's results stay.
        self.assertTrue(cmd[cmd.index("--out") + 1].endswith("reftest-gpu-raster-results"))
        # For its browsers to say whether it does.
        self.assertEqual(env["RUST_LOG"], "error,viz::gpu_raster=info")

    def test_a_run_that_it_didnt_draw_fails(self):
        for log in ([], [DRAWS_NONE], [DRAWS, DRAWS_NONE]):
            status, _, _, said = self.run_reftests("--gpu-raster", log=log)
            self.assertEqual(status, 1, log)
            self.assertIn("the GPU process didn't draw all of the pages", said)
            self.assertEqual("its shaders didn't compile" in said, DRAWS_NONE in log)

    def test_not_without_a_gpu_process(self):
        for switch in ("--single-process", "--in-process-gpu"):
            status, cmd, _, said = self.run_reftests("--gpu-raster", switch, log=[DRAWS])
            self.assertEqual((status, cmd), (2, []))
            self.assertIn(switch, said)


if __name__ == "__main__":
    unittest.main()

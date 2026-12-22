"""Tests of where `test.py` has machopo's Viz run: a GPU process of its own
unless the run says otherwise or can't have one, said in the environment
rather than left to machopo's default; and a GPU process asked for with
`--single-process`, which machopo refuses, refused first.

    python3 scripts/viz_mode_test.py [-k NAME]
"""

from __future__ import annotations

import argparse
import importlib.util
import io
import sys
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


if __name__ == "__main__":
    unittest.main()

#!/usr/bin/env python3
"""Unit tests for `scripts/dashboard.py` and `wptrunner_machopo.run` options:
full WPT outcome classification, synthetic subtest units, dual All/Enrolled
views, static metadata expectations, sharding of large directories, message
truncation, regression / improvement / enroll-candidate detection, exclude-list
validation, chunk resume checks, and wptrunner CLI flag wiring.

    python3 scripts/dashboard_test.py [-k NAME]
"""

from __future__ import annotations

import gzip
import http.client
import importlib.util
import io
import json
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parent.parent


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


dashboard = _load_module("machopo_dashboard_py", ROOT / "scripts" / "dashboard.py")
wpt_run = _load_module(
    "machopo_wptrunner_run",
    ROOT / "tests" / "wpt" / "wptrunner_machopo" / "wptrunner_machopo" / "run.py",
)


class ClassificationTests(unittest.TestCase):
    def test_six_outcomes_and_synthetic_units(self):
        # Testharness OK with all PASS subtests -> pass, counts real subtests.
        outcome, code, sub_counts, compact = dashboard.classify_test(
            "OK",
            [
                {"name": "a", "status": "PASS", "message": None},
                {"name": "b", "status": "PASS", "message": ""},
            ],
        )
        self.assertEqual((outcome, code), ("pass", 0))
        self.assertEqual(sub_counts["pass"], 2)
        self.assertEqual(sub_counts["total"], 2)
        self.assertEqual(compact, [["a", 0], ["b", 0]])

        # Testharness OK with one failing and one NOTRUN subtest -> fail.
        outcome, code, sub_counts, compact = dashboard.classify_test(
            "OK",
            [
                {"name": "ok", "status": "PASS"},
                {"name": "bad", "status": "FAIL", "message": "expected 1 got 2"},
                {"name": "never", "status": "NOTRUN"},
            ],
        )
        self.assertEqual((outcome, code), ("fail", 1))
        self.assertEqual(sub_counts["pass"], 1)
        self.assertEqual(sub_counts["fail"], 2)
        self.assertEqual(sub_counts["total"], 3)
        self.assertEqual(compact, [["ok", 0], ["bad", 1, "expected 1 got 2"], ["never", 6]])

        # Reftest/crashtest PASS with no subtests -> 1 synthetic pass unit.
        outcome, code, sub_counts, compact = dashboard.classify_test("PASS", [])
        self.assertEqual((outcome, code), ("pass", 0))
        self.assertEqual(sub_counts["pass"], 1)
        self.assertEqual(sub_counts["total"], 1)
        self.assertEqual(compact, [])

        # Harness ERROR / TIMEOUT / CRASH / SKIP before subtests -> 1 synthetic unit each.
        for raw, expected_outcome, expected_code in (
            ("ERROR", "error", 2),
            ("TIMEOUT", "timeout", 3),
            ("CRASH", "crash", 4),
            ("SKIP", "skip", 5),
            ("FAIL", "fail", 1),
            ("PRECONDITION_FAILED", "fail", 1),
        ):
            outcome, code, sub_counts, compact = dashboard.classify_test(raw, [])
            self.assertEqual((outcome, code), (expected_outcome, expected_code), raw)
            self.assertEqual(sub_counts[expected_outcome], 1, raw)
            self.assertEqual(sub_counts["total"], 1, raw)
            self.assertEqual(compact, [], raw)

    def test_message_truncation_at_300_chars(self):
        exact = "x" * 300
        self.assertEqual(dashboard.truncate_message(exact), exact)
        over = "a" * 301
        truncated = dashboard.truncate_message(over)
        assert truncated is not None
        self.assertEqual(len(truncated), 300)
        self.assertTrue(truncated.endswith("..."))
        self.assertEqual(truncated, "a" * 297 + "...")
        self.assertEqual(dashboard.truncate_message("line1\r\nline2  \n"), "line1\nline2")
        self.assertIsNone(dashboard.truncate_message(""))
        self.assertIsNone(dashboard.truncate_message("   \n"))


class ExcludeListTests(unittest.TestCase):
    def test_exclude_list_requires_inline_reason(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "full-exclude.txt"
            p.write_text(
                "# header comment\n\nfoo/hang.html  # hangs past timeout\n/bar/oom/ # OOMs worker\n",
                encoding="utf-8",
            )
            self.assertEqual(dashboard.load_exclude_list(p), ["foo/hang.html", "bar/oom/"])

            p.write_text("foo/no-reason.html\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                dashboard.load_exclude_list(p)

            p.write_text("foo/empty-reason.html #\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                dashboard.load_exclude_list(p)

    def test_repo_full_exclude_file_is_valid(self):
        excludes = dashboard.load_exclude_list(dashboard.DEFAULT_EXCLUDE_FILE)
        self.assertIn("infrastructure/server/test-pac.html", excludes)
        self.assertIn("preload/preconnect.html", excludes)


class IncludeAndMetadataTests(unittest.TestCase):
    def test_include_matcher_handles_dirs_files_and_variants(self):
        matcher = dashboard.IncludeMatcher([
            "# comment",
            "dom/nodes/",
            "css/box.html  # single file",
            "fetch/foo.any.js",
            "html/dir-without-slash",
        ])
        self.assertTrue(matcher.matches("dom/nodes/Node-appendChild.html", "/dom/nodes/Node-appendChild.html"))
        self.assertTrue(matcher.matches("css/box.html", "/css/box.html"))
        self.assertTrue(matcher.matches("fetch/foo.any.js", "/fetch/foo.any.worker.html?v=1"))
        self.assertTrue(matcher.matches("html/dir-without-slash/a.html", "/html/dir-without-slash/a.html"))
        self.assertFalse(matcher.matches("dom/other/x.html", "/dom/other/x.html"))
        self.assertFalse(matcher.matches("css/box-extra.html", "/css/box-extra.html"))

    def test_metadata_expectations_and_os_conditions(self):
        with tempfile.TemporaryDirectory() as tmp:
            meta = Path(tmp)
            (meta / "disabled_dir").mkdir()
            (meta / "disabled_dir" / "__dir__.ini").write_text("disabled: not implemented\n", encoding="utf-8")
            (meta / "dom").mkdir()
            (meta / "dom" / "win-only.html.ini").write_text(
                '[win-only.html]\n  disabled:\n    if os == "win": windows timer\n',
                encoding="utf-8",
            )
            (meta / "dom" / "known-fail.html.ini").write_text(
                "[known-fail.html]\n  [sub 1]\n    expected: FAIL\n",
                encoding="utf-8",
            )
            (meta / "dom" / "flaky.html.ini").write_text(
                "# intermittent\n[flaky.html]\n  expected: [OK, ERROR]\n",
                encoding="utf-8",
            )
            (meta / "dom" / "fallback.html.ini").write_text(
                '[fallback.html]\n  expected:\n    if os == "win": TIMEOUT\n    FAIL\n',
                encoding="utf-8",
            )

            index = dashboard.MetadataIndex(meta, target_os="linux")
            self.assertEqual(index.classify_expectation("/dom/a.html", "dom/a.html", False, "fail"), "unenrolled")
            self.assertEqual(
                index.classify_expectation("/disabled_dir/a.html", "disabled_dir/a.html", True, "pass"),
                "disabled",
            )
            # Windows-only disabled does not disable Linux.
            self.assertEqual(
                index.classify_expectation("/dom/win-only.html", "dom/win-only.html", True, "pass"),
                "expected",
            )
            win_index = dashboard.MetadataIndex(meta, target_os="win")
            self.assertEqual(
                win_index.classify_expectation("/dom/win-only.html", "dom/win-only.html", True, "pass"),
                "disabled",
            )
            # Known failing subtest: fail is expected, pass is unexpected, crash is unexpected.
            self.assertEqual(
                index.classify_expectation("/dom/known-fail.html", "dom/known-fail.html", True, "fail"),
                "expected",
            )
            self.assertEqual(
                index.classify_expectation("/dom/known-fail.html", "dom/known-fail.html", True, "pass"),
                "unexpected",
            )
            self.assertEqual(
                index.classify_expectation("/dom/known-fail.html", "dom/known-fail.html", True, "crash"),
                "unexpected",
            )
            # Intermittent [OK, ERROR]: both pass and error are expected.
            self.assertEqual(
                index.classify_expectation("/dom/flaky.html", "dom/flaky.html", True, "pass"),
                "expected",
            )
            self.assertEqual(
                index.classify_expectation("/dom/flaky.html", "dom/flaky.html", True, "error"),
                "expected",
            )
            # Bare fallback value without `:` under conditional expected block.
            self.assertEqual(
                index.classify_expectation("/dom/fallback.html", "dom/fallback.html", True, "fail"),
                "expected",
            )
            self.assertEqual(
                index.classify_expectation("/dom/fallback.html", "dom/fallback.html", True, "pass"),
                "unexpected",
            )


class AggregateEndToEndTests(unittest.TestCase):
    def _write_manifest(self, path: Path, items: dict) -> None:
        path.write_text(
            json.dumps({"url_base": "/", "version": 9, "items": items}),
            encoding="utf-8",
        )

    def test_full_aggregation_dual_views_sharding_and_diff(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = root / "MANIFEST.json"
            self._write_manifest(
                manifest,
                {
                    "testharness": {
                        "dom": {
                            "ok.html": ["h1", [None, {}]],
                            "fail.html": ["h2", [None, {}]],
                            "skipped.html": ["h3", [None, {}]],
                            "multi.any.js": [
                                "h4",
                                ["dom/multi.any.html", {}],
                                ["dom/multi.any.worker.html", {}],
                            ],
                        },
                        "good_unenrolled": {
                            f"t{i}.html": [f"hg{i}", [None, {}]] for i in range(5)
                        },
                        "crash_unenrolled": {
                            f"c{i}.html": [f"hc{i}", [None, {}]] for i in range(5)
                        },
                        "big": {
                            "sub1": {f"a{i}.html": [f"ha{i}", [None, {}]] for i in range(3)},
                            "sub2": {f"b{i}.html": [f"hb{i}", [None, {}]] for i in range(3)},
                            "top.html": ["htop", [None, {}]],
                        },
                    },
                    "reftest": {
                        "css": {
                            "ref-pass.html": ["hr1", [None, [], {}]],
                            "ref-fail.html": ["hr2", [None, [], {}]],
                        }
                    },
                    "crashtest": {
                        "dom": {
                            "no-crash.html": ["hc0", [None, {}]],
                        }
                    },
                },
            )

            include = root / "include.txt"
            include.write_text("dom/\ncss/ref-pass.html\n", encoding="utf-8")
            metadata = root / "metadata"
            (metadata / "dom").mkdir(parents=True)
            (metadata / "dom" / "fail.html.ini").write_text(
                "[fail.html]\n  [s2]\n    expected: FAIL\n",
                encoding="utf-8",
            )

            # Split results across two chunk reports.
            report1 = root / "chunk1.json"
            report1.write_text(
                json.dumps({
                    "time_start": 1000,
                    "time_end": 4000,
                    "results": [
                        {
                            "test": "/dom/ok.html",
                            "status": "OK",
                            "duration": 15,
                            "subtests": [{"name": "s1", "status": "PASS"}],
                        },
                        {
                            "test": "/dom/fail.html",
                            "status": "OK",
                            "duration": 25,
                            "subtests": [
                                {"name": "s1", "status": "PASS"},
                                {"name": "s2", "status": "FAIL", "message": "m" * 350},
                            ],
                        },
                        {
                            "test": "/dom/multi.any.html",
                            "status": "ERROR",
                            "duration": 5,
                            "message": "syntax error",
                            "subtests": [],
                        },
                        {
                            "test": "/dom/multi.any.worker.html",
                            "status": "TIMEOUT",
                            "duration": 10000,
                            "subtests": [],
                        },
                        {"test": "/dom/no-crash.html", "status": "PASS", "duration": 10, "subtests": []},
                        {"test": "/css/ref-pass.html", "status": "PASS", "duration": 12, "subtests": []},
                        {"test": "/css/ref-fail.html", "status": "FAIL", "duration": 14, "subtests": []},
                    ],
                }),
                encoding="utf-8",
            )

            report2 = root / "chunk2.json"
            report2_results = []
            # good_unenrolled: 4 pass + 1 fail (80% >= 70%, 5 files, 0 crash -> enroll candidate!)
            for i in range(4):
                report2_results.append({
                    "test": f"/good_unenrolled/t{i}.html",
                    "status": "OK",
                    "subtests": [{"name": "ok", "status": "PASS"}],
                })
            report2_results.append({
                "test": "/good_unenrolled/t4.html",
                "status": "OK",
                "subtests": [{"name": "bad", "status": "FAIL"}],
            })
            # crash_unenrolled: 4 pass + 1 crash -> NOT an enroll candidate because crash > 0.
            for i in range(4):
                report2_results.append({
                    "test": f"/crash_unenrolled/c{i}.html",
                    "status": "OK",
                    "subtests": [{"name": "ok", "status": "PASS"}],
                })
            report2_results.append({
                "test": "/crash_unenrolled/c4.html",
                "status": "CRASH",
                "subtests": [],
            })
            # big/: 7 files (> shard_limit=6 below -> splits into big/sub1, big/sub2, big/_root).
            for i in range(3):
                report2_results.append({"test": f"/big/sub1/a{i}.html", "status": "OK", "subtests": []})
                report2_results.append({"test": f"/big/sub2/b{i}.html", "status": "FAIL", "subtests": []})
            report2_results.append({"test": "/big/top.html", "status": "FAIL", "subtests": []})

            report2.write_text(
                json.dumps({"time_start": 4000, "time_end": 9000, "results": report2_results}),
                encoding="utf-8",
            )

            # Previous run status: /dom/fail.html was PASS (2/2) -> regression;
            # /css/ref-pass.html was FAIL (0/1) -> improvement;
            # /dom/skipped.html was PASS (1/1) -> skipped now, NOT a regression.
            prev_gz = root / "prev.json.gz"
            dashboard.save_prev_status(
                prev_gz,
                {
                    "/dom/ok.html": [0, 1, 1],
                    "/dom/fail.html": [0, 2, 2],
                    "/dom/skipped.html": [0, 1, 1],
                    "/css/ref-pass.html": [1, 0, 1],
                },
            )

            out = root / "staging"
            latest = dashboard.aggregate_wpt(
                report_paths=[report1, report2],
                manifest_path=manifest,
                include_file=include,
                metadata_dir=metadata,
                out_dir=out,
                prev_status_path=prev_gz,
                machopo_rev="1234567890abcdef",
                wpt_rev="fedcba0987654321",
                machine="steam-machine",
                profile="release",
                timestamp="2026-11-29T18:00:00Z",
                shard_limit=6,
            )

            run = latest["run"]
            self.assertEqual(run["id"], "20261129T180000Z-12345678")
            self.assertEqual(run["duration_s"], 8)

            # Total files in manifest: dom(6) + good(5) + crash(5) + big(7) + css(2) = 25.
            af = run["all"]["files"]
            self.assertEqual(af["total"], 25)
            # pass: dom/ok, dom/no-crash, css/ref-pass, good(4), crash(4), big/sub1(3) = 14
            self.assertEqual(af["pass"], 14)
            # fail: dom/fail, css/ref-fail, good(1), big/sub2(3), big/top(1) = 7
            self.assertEqual(af["fail"], 7)
            self.assertEqual(af["error"], 1)    # dom/multi.any.html
            self.assertEqual(af["timeout"], 1)  # dom/multi.any.worker.html
            self.assertEqual(af["crash"], 1)    # crash_unenrolled/c4.html
            self.assertEqual(af["skip"], 1)     # dom/skipped.html (missing from reports)

            # Enrolled: dom(6) + css/ref-pass(1) = 7 files.
            ef = run["enrolled"]["files"]
            self.assertEqual(ef["total"], 7)
            self.assertEqual(ef["pass"], 3)
            self.assertEqual(ef["fail"], 1)
            self.assertEqual(ef["error"], 1)
            self.assertEqual(ef["timeout"], 1)
            self.assertEqual(ef["skip"], 1)

            # Diff: regression (/dom/fail.html) and improvement (/css/ref-pass.html), NOT /dom/skipped.html.
            diff = json.loads((out / "data" / "wpt" / "diff.json").read_text(encoding="utf-8"))
            self.assertEqual([r["id"] for r in diff["regressions"]], ["/dom/fail.html"])
            self.assertEqual(diff["regressions"][0]["delta"], -1)
            self.assertEqual([r["id"] for r in diff["improvements"]], ["/css/ref-pass.html"])
            self.assertEqual(diff["improvements"][0]["delta"], 1)

            # Enroll candidates: good_unenrolled qualifies; crash_unenrolled excluded (crash > 0);
            # big/sub1 only has 3 files (< 5) so excluded.
            self.assertEqual([c["dir"] for c in diff["enroll_candidates"]], ["good_unenrolled"])

            # Sharding: `dom` (6 <= 6) is a single shard; `big` (7 > 6) splits into `big/sub1`, `big/sub2`, `big/_root`.
            dirs_out = out / "data" / "wpt" / "dirs"
            self.assertTrue((dirs_out / "dom.json").is_file())
            self.assertTrue((dirs_out / "big" / "sub1.json").is_file())
            self.assertTrue((dirs_out / "big" / "sub2.json").is_file())
            self.assertTrue((dirs_out / "big" / "_root.json").is_file())
            self.assertFalse((dirs_out / "big.json").exists())

            tree = json.loads((out / "data" / "wpt" / "tree.json").read_text(encoding="utf-8"))
            self.assertEqual(tree["directories"]["big"]["shards"], ["big/_root", "big/sub1", "big/sub2"])
            self.assertEqual(tree["directories"]["big/sub1"]["shards"], ["big/sub1"])

            # Check truncated 300-char subtest message inside dom.json shard.
            dom_shard = json.loads((dirs_out / "dom.json").read_text(encoding="utf-8"))
            fail_rec = next(f for f in dom_shard["files"] if f["id"] == "/dom/fail.html")
            self.assertEqual(fail_rec["expected"], "expected")
            self.assertEqual(len(fail_rec["subtests"][1][2]), 300)
            self.assertTrue(fail_rec["subtests"][1][2].endswith("..."))

            # Verify wpt-prev-status.json.gz round-trip and latest.md creation.
            with gzip.open(out / "wpt-prev-status.json.gz", "rt", encoding="utf-8") as f:
                saved_prev = json.load(f)
            self.assertEqual(saved_prev["/dom/fail.html"], [1, 1, 2])
            self.assertEqual(saved_prev["/dom/skipped.html"], [5, 0, 1])
            md = (out / "data" / "wpt" / "latest.md").read_text(encoding="utf-8")
            self.assertIn("14/25", md)
            self.assertIn("good_unenrolled/", md)

            # History append and delta calculation on second run.
            history_file = out / "data" / "wpt" / "history.json"
            latest2 = dashboard.aggregate_wpt(
                report_paths=[report1, report2],
                manifest_path=manifest,
                include_file=include,
                metadata_dir=metadata,
                out_dir=out,
                history_path=history_file,
                machopo_rev="abcdef1234567890",
                wpt_rev="fedcba0987654321",
                machine="steam-machine",
                profile="release",
                timestamp="2026-11-30T18:00:00Z",
                shard_limit=6,
            )
            history_after = json.loads(history_file.read_text(encoding="utf-8"))
            self.assertEqual(len(history_after["runs"]), 2)
            self.assertEqual(latest2["delta"]["all_files_pass"], 0)


class EnrollCandidatePruningTests(unittest.TestCase):
    def test_ancestor_candidate_prunes_descendants_and_subtest_threshold_works(self):
        def node(files_pass, files_total, sub_pass, sub_total, *, crash=0, enrolled_total=0):
            return {
                "all": {
                    "files": {"pass": files_pass, "fail": files_total - files_pass - crash, "error": 0, "timeout": 0, "crash": crash, "skip": 0, "total": files_total},
                    "subtests": {"pass": sub_pass, "fail": sub_total - sub_pass, "error": 0, "timeout": 0, "crash": 0, "skip": 0, "total": sub_total},
                },
                "enrolled": {
                    "files": {"pass": 0, "fail": 0, "error": 0, "timeout": 0, "crash": 0, "skip": 0, "total": enrolled_total},
                    "subtests": {"pass": 0, "fail": 0, "error": 0, "timeout": 0, "crash": 0, "skip": 0, "total": enrolled_total},
                },
            }

        dirs = {
            "parent": node(8, 10, 80, 100),
            "parent/child": node(5, 5, 50, 50),
            # Low file pass rate (40%) but high subtest pass rate (85% >= 80%) qualifies.
            "high_subtests": node(2, 5, 85, 100),
            # Already partially enrolled -> excluded.
            "partial_enrolled": node(10, 10, 100, 100, enrolled_total=1),
            # Below min_files (4 < 5) -> excluded.
            "too_small": node(4, 4, 40, 40),
        }
        candidates = dashboard.find_enroll_candidates(dirs)
        self.assertEqual([c["dir"] for c in candidates], ["parent", "high_subtests"])


class ChunkResumeTests(unittest.TestCase):
    def test_chunk_is_complete_checks_revs_profile_and_time_end(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            report = d / "1-of-8.json"
            meta = d / "1-of-8.meta.json"
            self.assertFalse(
                dashboard.chunk_is_complete(report, meta, machopo_rev="aaa", wpt_rev="bbb", profile="release")
            )

            report.write_text(json.dumps({"time_start": 1, "time_end": 2, "results": []}), encoding="utf-8")
            meta.write_text(
                json.dumps({"machopo_rev": "aaa", "wpt_rev": "bbb", "profile": "release", "suite_end": True}),
                encoding="utf-8",
            )
            self.assertTrue(
                dashboard.chunk_is_complete(report, meta, machopo_rev="aaa", wpt_rev="bbb", profile="release")
            )
            # Commit or profile mismatch invalidates cached chunk.
            self.assertFalse(
                dashboard.chunk_is_complete(report, meta, machopo_rev="ccc", wpt_rev="bbb", profile="release")
            )
            self.assertFalse(
                dashboard.chunk_is_complete(report, meta, machopo_rev="aaa", wpt_rev="bbb", profile="ci")
            )
            # Missing time_end means incomplete wptreport.
            report.write_text(json.dumps({"time_start": 1, "results": []}), encoding="utf-8")
            self.assertFalse(
                dashboard.chunk_is_complete(report, meta, machopo_rev="aaa", wpt_rev="bbb", profile="release")
            )


class WptrunnerRunOptionsTests(unittest.TestCase):
    def _parse(self, extra: list[str]):
        base = [
            "--wpt", "/tmp/wpt",
            "--out", "/tmp/out",
            "--metadata", "/tmp/meta",
            "--machopo", "/tmp/machopo",
            "--machopodriver", "/tmp/driver",
        ]
        args = wpt_run.build_parser().parse_args(base + extra)
        args.metadata_copy = "/tmp/out/metadata"
        args.manifest = "/tmp/out/MANIFEST.json"
        return args

    def test_defaults_preserve_existing_behavior(self):
        args = self._parse(["--this-chunk", "1", "--total-chunks", "4"])
        self.assertEqual(args.reftest_screenshot, "fail")
        self.assertEqual(args.chunk_type, "dir_hash")
        self.assertFalse(args.no_restart_on_unexpected)
        self.assertFalse(args.no_fail_on_unexpected)

        argv = wpt_run.wptrunner_argv(args, update_manifest=False)
        self.assertNotIn("--no-restart-on-unexpected", argv)
        self.assertNotIn("--no-fail-on-unexpected", argv)
        idx = argv.index("--reftest-screenshot")
        self.assertEqual(argv[idx + 1], "fail")
        cidx = argv.index("--chunk-type")
        self.assertEqual(argv[cidx + 1], "dir_hash")

    def test_full_sweep_flags_wire_through_to_wptrunner(self):
        args = self._parse([
            "--no-restart-on-unexpected",
            "--no-fail-on-unexpected",
            "--reftest-screenshot", "none",
            "--this-chunk", "2",
            "--total-chunks", "8",
            "--chunk-type", "hash",
            "--exclude", "foo/bar.html",
        ])
        argv = wpt_run.wptrunner_argv(args, update_manifest=False)
        self.assertIn("--no-restart-on-unexpected", argv)
        self.assertIn("--no-fail-on-unexpected", argv)
        self.assertIn("--no-fail-on-unexpected-pass", argv)
        idx = argv.index("--reftest-screenshot")
        # Passed as "unexpected" to satisfy wptcommandline's parser before
        # wptrunner_kwargs overrides kwargs["reftest_screenshot"] = "none".
        self.assertEqual(argv[idx + 1], "unexpected")
        cidx = argv.index("--chunk-type")
        self.assertEqual(argv[cidx + 1], "hash")
        eidx = argv.index("--exclude")
        self.assertEqual(argv[eidx + 1], "foo/bar.html")

        # Verify wptrunner_kwargs sets kwargs["reftest_screenshot"] = "none".
        fake_wptcommandline = SimpleNamespace(
            create_parser=lambda: SimpleNamespace(
                parse_args=lambda raw: SimpleNamespace(reftest_screenshot="unexpected", raw=raw)
            ),
            check_args=lambda kw: None,
        )
        fake_pkg = SimpleNamespace(wptcommandline=fake_wptcommandline)
        prev_pkg = sys.modules.get("wptrunner")
        prev_cmd = sys.modules.get("wptrunner.wptcommandline")
        sys.modules["wptrunner"] = fake_pkg
        sys.modules["wptrunner.wptcommandline"] = fake_wptcommandline
        try:
            kwargs = wpt_run.wptrunner_kwargs(args, update_manifest=False)
        finally:
            if prev_pkg is None:
                sys.modules.pop("wptrunner", None)
            else:
                sys.modules["wptrunner"] = prev_pkg
            if prev_cmd is None:
                sys.modules.pop("wptrunner.wptcommandline", None)
            else:
                sys.modules["wptrunner.wptcommandline"] = prev_cmd
        self.assertEqual(kwargs["reftest_screenshot"], "none")

    def test_quiet_disables_mach_stdout_and_emits_compact_progress(self):
        default_args = self._parse([])
        self.assertFalse(default_args.quiet)
        self.assertEqual(wpt_run.logger_defaults(default_args), {"mach": sys.stdout})

        quiet_args = self._parse(["--quiet"])
        self.assertTrue(quiet_args.quiet)
        self.assertEqual(wpt_run.logger_defaults(quiet_args), {})

        # Verify ProgressHandler emits suite_start, interval & heartbeat progress,
        # ERROR/CRITICAL (skipping WARNING/INFO), and suite_end summary.
        ticks = iter([100.0, 105.0, 110.0, 175.0, 180.0])
        buf = io.StringIO()
        handler = wpt_run.ProgressHandler(stream=buf, interval=2, heartbeat_s=60.0, clock=lambda: next(ticks))
        handler({"action": "suite_start", "tests": {"testharness": ["a", "b", "c"]}})
        handler({"action": "log", "level": "WARNING", "message": "noisy testdriver warning"})
        handler({"action": "log", "level": "INFO", "message": "verbose info"})
        handler({"action": "test_end", "status": "OK"})
        handler({"action": "test_end", "status": "FAIL"})
        handler({"action": "log", "level": "CRITICAL", "message": "Max restarts exceeded"})
        handler({"action": "test_end", "status": "TIMEOUT"})
        handler({"action": "suite_end"})

        lines = buf.getvalue().splitlines()
        self.assertEqual(lines[0], "suite_start: 3 tests")
        self.assertIn("progress: 2/3", lines[1])
        self.assertEqual(lines[2], "CRITICAL: Max restarts exceeded")
        self.assertIn("progress: 3/3", lines[3])
        self.assertIn("suite_end: 3/3 tests in 80.0s (FAIL=1, OK=1, TIMEOUT=1)", lines[4])
        self.assertNotIn("noisy testdriver warning", buf.getvalue())
        self.assertNotIn("verbose info", buf.getvalue())

    def test_wpt_full_runner_cmd_passes_quiet_and_excludes(self):
        cmd = dashboard.wpt_full_runner_cmd(
            python=Path("/venv/bin/python"),
            wpt=Path("/wpt"),
            chunk_out=Path("/out/run-1-of-8"),
            empty_metadata=Path("/out/empty"),
            manifest=Path("/out/MANIFEST.json"),
            machopo_bin=Path("/bin/machopo"),
            driver_bin=Path("/bin/machopodriver"),
            timeout_multiplier=1.0,
            processes_args=["--processes", "12"],
            excludes=["infrastructure/server/test-pac.html"],
            chunk_idx=1,
            total_chunks=8,
            tests=[],
        )
        self.assertIn("--quiet", cmd)
        self.assertIn("--no-restart-on-unexpected", cmd)
        self.assertIn("--no-fail-on-unexpected", cmd)
        self.assertIn("--exclude", cmd)
        self.assertEqual(cmd[cmd.index("--exclude") + 1], "infrastructure/server/test-pac.html")
        self.assertEqual(cmd[cmd.index("--chunk-type") + 1], "hash")


class BenchExportTests(unittest.TestCase):
    def _make_suite_run(self, suite: str, totals: list[float], *, status: str = "done", errors=None,
                        summary_count: int = 3, memory_total: int | None = None) -> dict:
        iterations = []
        summaries = []
        for total in totals:
            sync = total * 0.75
            async_t = total * 0.25
            iterations.append({
                suite: {
                    "total": total,
                    "tests": {
                        "StepA": {"total": total, "tests": {"Sync": sync, "Async": async_t}},
                    },
                }
            })
            summaries.append({
                f"{suite}/StepA": {
                    "elements": {"div": summary_count},
                    "classes": {"item": summary_count},
                    "text": summary_count * 5,
                }
            })
        run = {
            "status": status,
            "errors": errors or [],
            "iterations": iterations,
            "summaries": summaries,
        }
        if memory_total is not None:
            run["memory_by_process"] = {
                "browser": memory_total // 3,
                "renderer": memory_total - memory_total // 3,
                "total": memory_total,
            }
        return run

    def test_stats_and_machine_normalization(self):
        self.assertEqual(dashboard.calc_median([10.0, 20.0, 30.0]), 20.0)
        self.assertEqual(dashboard.calc_median([10.0, 20.0, 30.0, 40.0]), 25.0)
        self.assertEqual(dashboard.calc_p95([float(i) for i in range(1, 21)]), 19.0)
        self.assertAlmostEqual(dashboard.calc_geomean([4.0, 9.0]), 6.0, places=6)

        mid = dashboard.normalize_machine_id({
            "os": "Linux-7.2.7-x86_64",
            "cpu": "AMD Custom CPU 1772",
            "gpu": "AMD Radeon Graphics (RADV NAVI33) (DiscreteGpu, Vulkan)",
        })
        self.assertEqual(mid, "linux-amd-custom-cpu-1772-amd-radeon-graphics")

    def test_full_20_suite_export_scores_memory_and_subtests(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = {
                "date": "2026-11-29",
                "machopo": "1234567890ab",
                "profile": "perf",
                "chrome": "152.0.7977.82",
                "os": "Linux-7.2.7-x86_64",
                "cpu": "AMD Custom CPU 1772",
                "cores": 12,
                "gpu": "AMD Radeon Graphics (RADV NAVI33) (DiscreteGpu, Vulkan)",
                "renderers": "processes of their own",
            }
            m_suites = {}
            c_suites = {}
            for i in range(20):
                name = f"Suite-{i:02d}"
                # machopo: median 100.0 ms, first 120.0, min 90.0, p95 120.0
                m_suites[name] = self._make_suite_run(
                    name,
                    [120.0, 90.0, 100.0, 100.0, 105.0, 95.0, 100.0, 100.0, 100.0, 110.0],
                    memory_total=(200 + i) * 2**20,
                )
                # Chrome: median 50.0 ms -> ratio 2.0, score_chrome = 20.0, score_machopo = 10.0
                c_suites[name] = self._make_suite_run(
                    name,
                    [55.0, 48.0, 50.0, 50.0, 50.0, 50.0, 50.0, 50.0, 50.0, 52.0],
                )

            m_path = root / "machopo-runs.json"
            c_path = root / "chrome-runs.json"
            m_path.write_text(json.dumps({"environment": env, "iterations": 10, "suites": m_suites}), encoding="utf-8")
            c_path.write_text(json.dumps({"environment": env, "iterations": 10, "suites": c_suites}), encoding="utf-8")

            out = root / "staging"
            latest = dashboard.export_speedometer(
                m_path,
                c_path,
                out,
                machine_id="steam-machine",
                machine_label="Steam Machine (SteamOS)",
                timestamp="2026-11-29T20:00:00Z",
            )
            entry = latest["by_machine"]["steam-machine"]
            self.assertEqual(entry["valid_suites"], 20)
            self.assertEqual(entry["total_suites"], 20)
            self.assertEqual(entry["score_machopo"], 10.0)
            self.assertEqual(entry["score_chrome"], 20.0)
            self.assertEqual(entry["ratio_geomean"], 2.0)
            self.assertEqual(entry["peak_memory_mib"], 219.0)
            self.assertFalse(entry["chrome_baseline_drift"])
            self.assertEqual(entry["regressions"], [])

            s0 = entry["suites"]["Suite-00"]
            self.assertEqual(s0["machopo_median_ms"], 100.0)
            self.assertEqual(s0["machopo_min_ms"], 90.0)
            self.assertEqual(s0["machopo_first_ms"], 120.0)
            self.assertEqual(s0["machopo_p95_ms"], 120.0)
            self.assertEqual(s0["ratio"], 2.0)
            self.assertEqual(s0["tests"][0]["name"], "StepA")
            self.assertEqual(s0["tests"][0]["machopo_sync_ms"], 75.0)
            self.assertEqual(s0["tests"][0]["machopo_async_ms"], 25.0)
            self.assertEqual(s0["tests"][0]["chrome_sync_ms"], 37.5)
            self.assertEqual(s0["tests"][0]["ratio"], 2.0)

            # History keeps per-suite summary without sub-test arrays.
            history = json.loads((out / "data" / "benchmarks" / "history.json").read_text(encoding="utf-8"))
            self.assertEqual(len(history["runs"]), 1)
            self.assertNotIn("tests", history["runs"][0]["suites"]["Suite-00"])
            md = (out / "data" / "benchmarks" / "latest.md").read_text(encoding="utf-8")
            self.assertIn("2.00x", md)
            self.assertIn("219.0 MiB", md)

    def test_invalid_suite_nulls_total_score_and_preserves_geomean(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = {"machopo": "aaa11111", "profile": "perf", "chrome": "152.0", "os": "Linux", "cpu": "CPU", "gpu": "GPU"}
            m_suites = {f"S{i}": self._make_suite_run(f"S{i}", [100.0, 100.0]) for i in range(20)}
            c_suites = {f"S{i}": self._make_suite_run(f"S{i}", [50.0, 50.0]) for i in range(20)}
            # Break S00 DOM summary mismatch against Chrome.
            m_suites["S0"] = self._make_suite_run("S0", [100.0, 100.0], summary_count=99)

            m_path = root / "m.json"
            c_path = root / "c.json"
            m_path.write_text(json.dumps({"environment": env, "iterations": 2, "suites": m_suites}), encoding="utf-8")
            c_path.write_text(json.dumps({"environment": env, "iterations": 2, "suites": c_suites}), encoding="utf-8")

            latest = dashboard.export_speedometer(m_path, c_path, root / "out", machine_id="m1")
            entry = latest["by_machine"]["m1"]
            self.assertEqual(entry["valid_suites"], 19)
            self.assertEqual(entry["total_suites"], 20)
            self.assertIsNone(entry["score_machopo"])
            self.assertIsNone(entry["score_chrome"])
            self.assertEqual(entry["ratio_geomean"], 2.0)
            self.assertFalse(entry["suites"]["S0"]["valid"])
            self.assertIn("error", entry["suites"]["S0"])

    def test_machine_isolation_chrome_drift_and_suite_regressions(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out = root / "staging"
            hist = out / "data" / "benchmarks" / "history.json"
            lat = out / "data" / "benchmarks" / "latest.json"

            def export_run(machine_id, ts, rev, chrome_ver, m_vals, c_vals, *, invalid_suite=None):
                env = {
                    "machopo": rev,
                    "profile": "perf",
                    "chrome": chrome_ver,
                    "os": "Linux",
                    "cpu": "CPU",
                    "gpu": "GPU",
                }
                m_suites = {
                    f"S{i}": self._make_suite_run(
                        f"S{i}", [m_vals[i]], status="timeout" if f"S{i}" == invalid_suite else "done"
                    )
                    for i in range(20)
                }
                c_suites = {f"S{i}": self._make_suite_run(f"S{i}", [c_vals[i]]) for i in range(20)}
                m_path = root / f"m-{ts}.json"
                c_path = root / f"c-{ts}.json"
                m_path.write_text(json.dumps({"environment": env, "iterations": 1, "suites": m_suites}), encoding="utf-8")
                c_path.write_text(json.dumps({"environment": env, "iterations": 1, "suites": c_suites}), encoding="utf-8")
                return dashboard.export_speedometer(
                    m_path,
                    c_path,
                    out,
                    history_path=hist if hist.exists() else None,
                    latest_path=lat if lat.exists() else None,
                    machine_id=machine_id,
                    timestamp=ts,
                )

            # Baseline on steam-machine: machopo=100, chrome=50 across all 20 suites.
            export_run("steam-machine", "2026-11-29T10:00:00Z", "rev11111", "152.0", [100.0] * 20, [50.0] * 20)

            # Different machine with wildly different numbers -> isolated, no alerts.
            other = export_run("other-box", "2026-11-29T11:00:00Z", "rev11111", "152.0", [200.0] * 20, [80.0] * 20)
            self.assertFalse(other["by_machine"]["other-box"]["chrome_baseline_drift"])
            self.assertEqual(other["by_machine"]["other-box"]["regressions"], [])
            self.assertIn("steam-machine", other["by_machine"])

            # Second run on steam-machine, same Chrome version, all 20 valid:
            # Chrome drifts +10% slower (55ms -> score_chrome drops ~9.1% > 5%, testing score_chrome branch),
            # S0 machopo worsens +10% (110ms), S1 worsens +3% (103ms, <=5% no alert).
            m2 = [100.0] * 20
            m2[0] = 110.0
            m2[1] = 103.0
            c2 = [55.0] * 20
            run2 = export_run("steam-machine", "2026-11-30T10:00:00Z", "rev22222", "152.0", m2, c2)
            e2 = run2["by_machine"]["steam-machine"]
            self.assertIsNotNone(e2["score_chrome"])
            self.assertTrue(e2["chrome_baseline_drift"])
            self.assertEqual([r["suite"] for r in e2["regressions"]], ["S0"])

            # Third run on steam-machine, same Chrome version, with S2 invalid (score_chrome is None):
            # tests geomean fallback drift branch (Chrome 55 -> 62ms, +12.7% > 5%) and invalid regression.
            run3 = export_run("steam-machine", "2026-12-01T10:00:00Z", "rev33333", "152.0", [100.0] * 20, [62.0] * 20, invalid_suite="S2")
            e3 = run3["by_machine"]["steam-machine"]
            self.assertIsNone(e3["score_chrome"])
            self.assertTrue(e3["chrome_baseline_drift"])
            self.assertEqual([r["suite"] for r in e3["regressions"]], ["S2"])

            # Fourth run on steam-machine with a NEW Chrome version (153.0) and big Chrome shift:
            # different Chrome version must NOT flag chrome_baseline_drift.
            run4 = export_run("steam-machine", "2026-12-02T10:00:00Z", "rev44444", "153.0", [100.0] * 20, [40.0] * 20)
            e4 = run4["by_machine"]["steam-machine"]
            self.assertFalse(e4["chrome_baseline_drift"])


class ServeAndSubtestShardTests(unittest.TestCase):
    def test_shard_records_splits_on_subtest_limit_even_below_file_limit(self):
        records = [
            {"id": "/heavy/sub1/a.html", "subtests_total": 60},
            {"id": "/heavy/sub2/b.html", "subtests_total": 41},
            {"id": "/exact/sub1/c.html", "subtests_total": 60},
            {"id": "/exact/sub2/d.html", "subtests_total": 40},
        ]
        shards, dir_shards = dashboard.shard_records(records, limit=100, subtest_limit=100)
        # heavy has 101 > 100 subtests -> splits into 2nd-level shards.
        self.assertIn("heavy/sub1", shards)
        self.assertIn("heavy/sub2", shards)
        self.assertNotIn("heavy", shards)
        self.assertEqual(dir_shards["heavy"], ["heavy/sub1", "heavy/sub2"])
        # exact has 100 <= 100 subtests -> remains a single shard.
        self.assertIn("exact", shards)
        self.assertNotIn("exact/sub1", shards)
        self.assertEqual(dir_shards["exact"], ["exact"])

    def test_serve_routes_redirects_mime_types_and_traversal_blocking(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            site = root / "site"
            data = root / "data"
            (site / "wpt").mkdir(parents=True)
            (site / "assets").mkdir(parents=True)
            (data / "wpt").mkdir(parents=True)
            (root / "secret.txt").write_text("top-secret", encoding="utf-8")
            (site / "index.html").write_text("<h1>home</h1>", encoding="utf-8")
            (site / "wpt" / "index.html").write_text("<h1>wpt</h1>", encoding="utf-8")
            (site / "assets" / "app.js").write_text("console.log('ok');", encoding="utf-8")
            (data / "wpt" / "latest.json").write_text('{"ok":true}', encoding="utf-8")

            # Direct resolver checks including traversal attempts.
            # On POSIX, a literal backslash filename proves the explicit `\\` guard rejects it.
            (site / "a\\b.txt").write_text("backslash", encoding="utf-8")
            self.assertEqual(dashboard.resolve_serve_target("/../secret.txt", site, data), ("not_found", None))
            self.assertEqual(dashboard.resolve_serve_target("/data/../secret.txt", site, data), ("not_found", None))
            self.assertEqual(dashboard.resolve_serve_target("/%2e%2e/secret.txt", site, data), ("not_found", None))
            self.assertEqual(dashboard.resolve_serve_target("/a\\b.txt", site, data), ("not_found", None))
            self.assertEqual(dashboard.resolve_serve_target("/wpt?scope=enrolled", site, data), ("redirect", "/wpt/?scope=enrolled"))
            self.assertEqual(dashboard.resolve_serve_target("/wpt/", site, data), ("file", (site / "wpt" / "index.html").resolve()))

            server = dashboard.create_serve_server(site, data, host="127.0.0.1", port=0, quiet=True)
            port = server.server_address[1]
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                def get(path: str, method: str = "GET"):
                    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                    try:
                        conn.request(method, path)
                        resp = conn.getresponse()
                        body = resp.read()
                        return resp.status, dict(resp.getheaders()), body
                    finally:
                        conn.close()

                status, hdrs, body = get("/")
                self.assertEqual(status, 200)
                self.assertIn("text/html", hdrs.get("Content-Type", ""))
                self.assertEqual(hdrs.get("Cache-Control"), "no-store")
                self.assertEqual(body, b"<h1>home</h1>")

                status, hdrs, body = get("/wpt?scope=enrolled")
                self.assertEqual(status, 302)
                self.assertEqual(hdrs.get("Location"), "/wpt/?scope=enrolled")

                status, hdrs, body = get("/wpt/?scope=enrolled")
                self.assertEqual(status, 200)
                self.assertEqual(body, b"<h1>wpt</h1>")

                status, hdrs, body = get("/assets/app.js")
                self.assertEqual(status, 200)
                self.assertIn("text/javascript", hdrs.get("Content-Type", ""))

                status, hdrs, body = get("/data/wpt/latest.json")
                self.assertEqual(status, 200)
                self.assertIn("application/json", hdrs.get("Content-Type", ""))
                self.assertEqual(json.loads(body), {"ok": True})

                status, hdrs, body = get("/data/wpt/latest.json", method="HEAD")
                self.assertEqual(status, 200)
                self.assertEqual(body, b"")

                status, _, _ = get("/data/../secret.txt")
                self.assertEqual(status, 404)
                status, _, _ = get("/missing.json")
                self.assertEqual(status, 404)
            finally:
                server.shutdown()
                server.server_close()
                thread.join(timeout=5)


if __name__ == "__main__":
    unittest.main()

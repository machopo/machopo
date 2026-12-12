#!/usr/bin/env python3
"""Full WPT coverage sweeps and Speedometer metrics aggregation:

    python3 scripts/metrics.py wpt-full [TEST ...] [--profile NAME] [--chunks N] [--resume]
    python3 scripts/metrics.py wpt-aggregate REPORT [REPORT ...] --manifest FILE [--out DIR]
    python3 scripts/metrics.py bench-export [--machine ID] [--out DIR]
    python3 scripts/metrics.py serve [--site-repo DIR] [--site DIR] [--data DIR] [--host HOST] [--port PORT]
    python3 scripts/metrics.py publish [--staging DIR] [--site-repo DIR] [--dry-run] [--no-push]

`wpt-full` runs the entire upstream WPT checkout (`testharness`, `reftest`,
`crashtest`) without `.ini` expectations, with unexpected-result restarts and
reftest screenshots disabled, split into resumable chunks by test hash. Once all
chunks finish, it aggregates them into static site JSON and Markdown outputs
under `target/metrics/staging/` (`All WPT` and `Enrolled` views, directory tree,
sharded per-file/subtest details, and regression / enroll candidate detection).

`bench-export` consumes `python3 scripts/bench.py speedometer`'s
`machopo-runs.json` and `chrome-runs.json` and exports hardware-isolated
Speedometer 3.1 history, suite/sub-test medians, regression alerts, and Chrome
baseline drift checks under `target/metrics/staging/data/benchmarks/`.

Standard library only. Exits non-zero on failure.
"""

from __future__ import annotations

import argparse
import datetime
import gzip
import http.server
import importlib.util
import json
import math
import mimetypes
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.parse
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
WPT = ROOT.parent / "third_party" / "wpt"
WPTRUNNER = ROOT / "target" / "wptrunner"
METRICS_TARGET = ROOT / "target" / "metrics"
DEFAULT_STAGING = METRICS_TARGET / "staging"
DEFAULT_CHUNKS_DIR = METRICS_TARGET / "wpt-full" / "chunks"
DEFAULT_SUBSET_DIR = METRICS_TARGET / "wpt-full" / "subset"
DEFAULT_INCLUDE_FILE = ROOT / "tests" / "wpt" / "include.txt"
DEFAULT_METADATA_DIR = ROOT / "tests" / "wpt" / "metadata"
DEFAULT_EXCLUDE_FILE = ROOT / "tests" / "wpt" / "full-exclude.txt"
DEFAULT_MANIFEST = WPTRUNNER / "MANIFEST.json"
DEFAULT_PREV_STATUS = DEFAULT_STAGING / "wpt-prev-status.json.gz"
DEFAULT_SPEEDOMETER_DIR = ROOT / "target" / "bench" / "speedometer"
DEFAULT_MACHOPO_RUNS = DEFAULT_SPEEDOMETER_DIR / "machopo-runs.json"
DEFAULT_CHROME_RUNS = DEFAULT_SPEEDOMETER_DIR / "chrome-runs.json"
DEFAULT_SITE_REPO = Path(os.environ["MACHOPO_SITE_REPO"]) if os.environ.get("MACHOPO_SITE_REPO") else (ROOT.parent / "machopo.org")
DEFAULT_SERVE_DATA_DIR = DEFAULT_STAGING / "data"

SCHEMA_VERSION = 1
SPEEDOMETER_DEFAULT_SUITES = 20
DEFAULT_DRIFT_THRESHOLD = 0.05
DEFAULT_REGRESSION_THRESHOLD = 0.05
FULL_TEST_TYPES = ("testharness", "reftest", "crashtest")
OUTCOMES = ("pass", "fail", "error", "timeout", "crash", "skip")
STATUS_CODE = {
    "pass": 0,
    "fail": 1,
    "error": 2,
    "timeout": 3,
    "crash": 4,
    "skip": 5,
    "notrun": 6,
}
CODE_TO_STATUS = {code: name for name, code in STATUS_CODE.items()}

MAX_MESSAGE_LEN = 300
SHARD_FILE_LIMIT = 1000
SHARD_SUBTEST_LIMIT = 20000
SUMMARY_DIFF_LIMIT = 50
ENROLL_MIN_FILES = 5
ENROLL_FILE_PASS_RATE = 0.70
ENROLL_SUBTEST_PASS_RATE = 0.80
DEFAULT_CHUNKS = 8

EXE = ".exe" if sys.platform == "win32" else ""

_TEST_PY = None
_CI_PY = None
_SPEEDOMETER_PY = None


def load_test_py():
    """Loads `scripts/test.py` without colliding with stdlib's `test`."""
    global _TEST_PY
    if _TEST_PY is None:
        spec = importlib.util.spec_from_file_location("machopo_test_py", ROOT / "scripts" / "test.py")
        assert spec and spec.loader
        mod = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = mod
        spec.loader.exec_module(mod)
        _TEST_PY = mod
    return _TEST_PY


def load_ci_py():
    """Loads `scripts/ci.py` to sync `../third_party` before runs."""
    global _CI_PY
    if _CI_PY is None:
        spec = importlib.util.spec_from_file_location("machopo_ci_py", ROOT / "scripts" / "ci.py")
        assert spec and spec.loader
        mod = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = mod
        spec.loader.exec_module(mod)
        _CI_PY = mod
    return _CI_PY


def load_speedometer_py():
    """Loads `scripts/bench/speedometer/speedometer.py` for run validity checks."""
    global _SPEEDOMETER_PY
    if _SPEEDOMETER_PY is None:
        bench_dir = str(ROOT / "scripts" / "bench")
        speedo_dir = str(ROOT / "scripts" / "bench" / "speedometer")
        for p in (speedo_dir, bench_dir):
            if p not in sys.path:
                sys.path.insert(0, p)
        spec = importlib.util.spec_from_file_location(
            "machopo_speedometer_py", ROOT / "scripts" / "bench" / "speedometer" / "speedometer.py"
        )
        assert spec and spec.loader
        mod = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = mod
        spec.loader.exec_module(mod)
        _SPEEDOMETER_PY = mod
    return _SPEEDOMETER_PY


def git_rev(repo: Path) -> str:
    out = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"], capture_output=True, text=True)
    return out.stdout.strip() if out.returncode == 0 else "unknown"


def detect_machine_id() -> str:
    system = platform.system().lower() or "unknown"
    arch = platform.machine().lower() or "unknown"
    host = re.sub(r"[^a-z0-9-]+", "-", platform.node().lower()).strip("-") or "host"
    return f"{system}-{arch}-{host}"


def empty_counts() -> dict[str, int]:
    return {name: 0 for name in OUTCOMES} | {"total": 0}


def add_count(counts: dict[str, int], outcome: str, amount: int = 1) -> None:
    counts[outcome] += amount
    counts["total"] += amount


def merge_counts(dst: dict[str, int], src: dict[str, int]) -> None:
    for name in OUTCOMES:
        dst[name] += src[name]
    dst["total"] += src["total"]


def empty_bucket() -> dict[str, dict[str, int]]:
    return {"files": empty_counts(), "subtests": empty_counts()}


def merge_bucket(dst: dict[str, dict[str, int]], src: dict[str, dict[str, int]]) -> None:
    merge_counts(dst["files"], src["files"])
    merge_counts(dst["subtests"], src["subtests"])


def truncate_message(message: str | None, limit: int = MAX_MESSAGE_LEN) -> str | None:
    """Normalizes line endings and truncates assertion text to `limit` chars."""
    if not message:
        return None
    text = message.replace("\r\n", "\n").replace("\r", "\n").rstrip()
    if not text:
        return None
    if len(text) <= limit:
        return text
    if limit <= 3:
        return text[:limit]
    return text[: limit - 3] + "..."


def load_exclude_list(path: Path) -> list[str]:
    """Reads `full-exclude.txt`: every non-comment entry must carry an inline
    `# <reason>` comment explaining why the test is excluded."""
    if not path.exists():
        return []
    excludes: list[str] = []
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if "#" not in stripped:
            raise ValueError(f"{path}:{lineno}: exclude entry {stripped!r} must include a `# reason` comment")
        prefix, reason = stripped.split("#", 1)
        prefix = prefix.strip().lstrip("/")
        if not prefix:
            continue
        if not reason.strip():
            raise ValueError(f"{path}:{lineno}: exclude entry {prefix!r} has an empty `#` reason")
        excludes.append(prefix)
    return excludes


def test_id_to_source_file(test_id: str) -> str:
    """Maps a WPT test ID (URL path, optionally with query) to its source file
    relative to the WPT checkout, matching wptrunner's generated test rules."""
    path = test_id.split("?", 1)[0].lstrip("/")
    if ".any." in path:
        return path[: path.index(".any.")] + ".any.js"
    for kind in ("window", "worker"):
        if path.endswith(f".{kind}.html"):
            return path.removesuffix(".html") + ".js"
    return path


def normalize_prefix(prefix: str) -> str:
    return prefix.strip().lstrip("/")


def matches_prefix(source_file: str, test_id: str, prefix: str) -> bool:
    clean = normalize_prefix(prefix)
    if not clean:
        return True
    url_path = test_id.split("?", 1)[0].lstrip("/")
    bare = clean.rstrip("/")
    if clean.endswith("/"):
        return source_file.startswith(clean) or url_path.startswith(clean)
    return (
        source_file == bare
        or url_path == bare
        or source_file.startswith(bare + "/")
        or url_path.startswith(bare + "/")
    )


def load_manifest_tests(
    manifest_path: Path,
    test_types: tuple[str, ...] = FULL_TEST_TYPES,
    scope_prefixes: list[str] | None = None,
) -> dict[str, tuple[str, str]]:
    """Extracts runnable `{test_id: (test_type, source_file)}` entries from a
    WPT `MANIFEST.json` v9 file using only the standard library."""
    data = json.loads(manifest_path.read_text(encoding="utf-8"))
    url_base = data.get("url_base", "/")
    if not url_base.startswith("/"):
        url_base = "/" + url_base
    if not url_base.endswith("/"):
        url_base = url_base + "/"
    items = data.get("items", {})
    tests: dict[str, tuple[str, str]] = {}

    def walk(node: dict[str, Any], parts: list[str], test_type: str) -> None:
        for name, value in node.items():
            next_parts = [*parts, name]
            if isinstance(value, dict):
                walk(value, next_parts, test_type)
            elif isinstance(value, list) and len(value) >= 2:
                source_file = "/".join(next_parts)
                for entry in value[1:]:
                    if not isinstance(entry, list) or not entry:
                        continue
                    rel_url = entry[0] if entry[0] else source_file
                    test_id = url_base + rel_url.lstrip("/")
                    if scope_prefixes and not any(
                        matches_prefix(source_file, test_id, prefix) for prefix in scope_prefixes
                    ):
                        continue
                    tests[test_id] = (test_type, source_file)

    for test_type in test_types:
        subtree = items.get(test_type)
        if isinstance(subtree, dict):
            walk(subtree, [], test_type)
    return tests


class IncludeMatcher:
    """Matches tests against `tests/wpt/include.txt` in O(path depth) time."""

    def __init__(self, lines: list[str]) -> None:
        self.exact: set[str] = set()
        self.dirs: set[str] = set()
        for raw in lines:
            entry = raw.split("#", 1)[0].strip().lstrip("/")
            if not entry:
                continue
            bare = entry.rstrip("/")
            if not bare:
                continue
            if entry.endswith("/"):
                self.dirs.add(bare)
            else:
                self.exact.add(bare)

    @classmethod
    def from_file(cls, path: Path) -> IncludeMatcher:
        if not path.exists():
            return cls([])
        return cls(path.read_text(encoding="utf-8").splitlines())

    def _matches_path(self, path: str) -> bool:
        if path in self.exact or path in self.dirs:
            return True
        idx = path.find("/")
        while idx != -1:
            prefix = path[:idx]
            if prefix in self.dirs or prefix in self.exact:
                return True
            idx = path.find("/", idx + 1)
        return False

    def matches(self, source_file: str, test_id: str) -> bool:
        url_path = test_id.split("?", 1)[0].lstrip("/")
        return self._matches_path(source_file) or (url_path != source_file and self._matches_path(url_path))


def _eval_os_condition(cond: str, target_os: str) -> bool | None:
    """Evaluates simple `os == "..."` / `os != "..."` conditions in `.ini` files."""
    m = re.fullmatch(r'if\s+os\s*(==|!=)\s*["\']([a-zA-Z0-9_-]+)["\']', cond.strip())
    if not m:
        return None
    op, value = m.group(1), m.group(2).lower()
    return (target_os == value) if op == "==" else (target_os != value)


def _parse_status_value(raw: str) -> set[str]:
    text = raw.strip()
    if text.startswith("[") and text.endswith("]"):
        return {part.strip().upper() for part in text[1:-1].split(",") if part.strip()}
    return {text.upper()} if text else set()


def parse_ini_sections(text: str, target_os: str = "linux") -> dict[str, dict[str, Any]]:
    """Lightweight parser of a wptrunner `.ini` file returning per-section
    expectations for `target_os` (`disabled`, `harness_expected`,
    `has_failing_subtest`)."""
    sections: dict[str, dict[str, Any]] = {}
    current_section: dict[str, Any] | None = None
    in_subtest = False
    pending_key: str | None = None  # "expected" or "disabled"
    pending_indent = 0
    pending_matched = False

    def apply_value(key: str, val: str, is_subtest: bool) -> None:
        assert current_section is not None
        if key == "disabled":
            if not is_subtest and val.lower() != "false":
                current_section["disabled"] = True
        elif key == "expected":
            statuses = _parse_status_value(val)
            if not is_subtest:
                current_section["harness_expected"].update(statuses)
            else:
                if any(s not in ("PASS", "OK") for s in statuses):
                    current_section["has_failing_subtest"] = True

    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        indent = len(line) - len(line.lstrip())
        if indent == 0 and stripped.startswith("[") and stripped.endswith("]"):
            name = stripped[1:-1]
            current_section = {
                "disabled": False,
                "harness_expected": set(),
                "has_failing_subtest": False,
            }
            sections[name] = current_section
            in_subtest = False
            pending_key = None
            continue
        if current_section is None:
            continue

        if pending_key is not None and indent > pending_indent:
            if stripped.startswith("if ") and ":" in stripped:
                cond, val = stripped.split(":", 1)
                matched = _eval_os_condition(cond, target_os)
                if matched is True and not pending_matched:
                    apply_value(pending_key, val.strip(), in_subtest)
                    pending_matched = True
            elif not pending_matched:
                val = stripped.split(":", 1)[1].strip() if ":" in stripped else stripped
                apply_value(pending_key, val, in_subtest)
                pending_matched = True
            continue
        pending_key = None

        if indent == 2 and stripped.startswith("[") and stripped.endswith("]"):
            in_subtest = True
            continue
        if indent == 2:
            in_subtest = False

        if stripped.startswith("disabled:"):
            val = stripped.split(":", 1)[1].strip()
            if val:
                apply_value("disabled", val, in_subtest)
            else:
                pending_key = "disabled"
                pending_indent = indent
                pending_matched = False
        elif stripped.startswith("expected:"):
            val = stripped.split(":", 1)[1].strip()
            if val:
                apply_value("expected", val, in_subtest)
            else:
                pending_key = "expected"
                pending_indent = indent
                pending_matched = False

    return sections


class MetadataIndex:
    """Looks up static expectations in `tests/wpt/metadata/`."""

    def __init__(self, metadata_dir: Path, target_os: str = "linux") -> None:
        self.metadata_dir = metadata_dir
        self.target_os = target_os
        self.disabled_dirs: set[str] = set()
        self._cache: dict[str, dict[str, dict[str, Any]] | None] = {}
        if metadata_dir.exists():
            for ini in sorted(metadata_dir.rglob("__dir__.ini")):
                rel_dir = ini.parent.relative_to(metadata_dir).as_posix()
                text = ini.read_text(encoding="utf-8")
                if self._dir_ini_disabled(text):
                    self.disabled_dirs.add("" if rel_dir == "." else rel_dir)

    def _dir_ini_disabled(self, text: str) -> bool:
        pending = False
        matched = False
        for line in text.splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            indent = len(line) - len(line.lstrip())
            if pending and indent > 0:
                if stripped.startswith("if ") and ":" in stripped:
                    cond, val = stripped.split(":", 1)
                    if _eval_os_condition(cond, self.target_os) is True and not matched:
                        matched = True
                        return val.strip().lower() != "false"
                elif not matched:
                    val = stripped.split(":", 1)[1].strip() if ":" in stripped else stripped
                    matched = True
                    return val.lower() != "false"
                continue
            pending = False
            if stripped.startswith("disabled:"):
                val = stripped.split(":", 1)[1].strip()
                if val:
                    return val.lower() != "false"
                pending = True
                matched = False
        return False

    def _is_dir_disabled(self, source_file: str) -> bool:
        if not self.disabled_dirs:
            return False
        if "" in self.disabled_dirs:
            return True
        idx = source_file.find("/")
        while idx != -1:
            if source_file[:idx] in self.disabled_dirs:
                return True
            idx = source_file.find("/", idx + 1)
        return False

    def _sections(self, source_file: str) -> dict[str, dict[str, Any]] | None:
        if source_file not in self._cache:
            ini = self.metadata_dir / f"{source_file}.ini"
            if ini.is_file():
                self._cache[source_file] = parse_ini_sections(
                    ini.read_text(encoding="utf-8"), target_os=self.target_os
                )
            else:
                self._cache[source_file] = None
        return self._cache[source_file]

    def classify_expectation(self, test_id: str, source_file: str, enrolled: bool, outcome: str) -> str:
        if not enrolled:
            return "unenrolled"
        if self._is_dir_disabled(source_file):
            return "disabled"
        sections = self._sections(source_file)
        if not sections:
            return "expected" if outcome == "pass" else "unexpected"

        rel_with_query = test_id.lstrip("/")
        base_with_query = rel_with_query.rsplit("/", 1)[-1]
        base_no_query = base_with_query.split("?", 1)[0]
        section = sections.get(base_with_query) or sections.get(base_no_query)
        if section is None:
            return "expected" if outcome == "pass" else "unexpected"
        if section["disabled"]:
            return "disabled"

        harness_exp: set[str] = section["harness_expected"]
        expects_non_pass = section["has_failing_subtest"] or any(s not in ("PASS", "OK") for s in harness_exp)
        if not expects_non_pass:
            return "expected" if outcome == "pass" else "unexpected"
        if outcome == "pass":
            if not section["has_failing_subtest"] and any(s in ("PASS", "OK") for s in harness_exp):
                return "expected"
            return "unexpected"
        if outcome == "crash":
            return "expected" if "CRASH" in harness_exp else "unexpected"
        return "expected"


def classify_subtest(raw_status: str) -> tuple[str, int]:
    """Maps a wptrunner subtest status to `(count_bucket, status_code)`."""
    status = (raw_status or "").upper()
    if status == "PASS":
        return "pass", STATUS_CODE["pass"]
    if status in ("FAIL", "PRECONDITION_FAILED"):
        return "fail", STATUS_CODE["fail"]
    if status == "ERROR":
        return "error", STATUS_CODE["error"]
    if status == "TIMEOUT":
        return "timeout", STATUS_CODE["timeout"]
    if status == "CRASH":
        return "crash", STATUS_CODE["crash"]
    if status == "SKIP":
        return "skip", STATUS_CODE["skip"]
    if status == "NOTRUN":
        return "fail", STATUS_CODE["notrun"]
    return "fail", STATUS_CODE["fail"]


def classify_test(
    raw_status: str,
    subtests: list[dict[str, Any]],
) -> tuple[str, int, dict[str, int], list[list[Any]]]:
    """Classifies one test into `(file_outcome, status_code, subtest_counts, compact_subtests)`.

    Tests with no subtests (`reftest`, `crashtest`, or testharness files that
    errored/timed out/crashed before reporting subtests) contribute 1 synthetic
    unit to `subtest_counts` under their file outcome so whole-file failures
    never disappear from subtest pass rates.
    """
    status = (raw_status or "").upper()
    sub_counts = empty_counts()
    compact_subtests: list[list[Any]] = []
    all_subtests_pass = True

    for st in subtests:
        bucket, code = classify_subtest(st.get("status", ""))
        add_count(sub_counts, bucket, 1)
        if code != STATUS_CODE["pass"]:
            all_subtests_pass = False
        msg = truncate_message(st.get("message"))
        name = st.get("name", "")
        compact_subtests.append([name, code, msg] if msg is not None else [name, code])

    if status == "CRASH":
        outcome = "crash"
    elif status == "TIMEOUT":
        outcome = "timeout"
    elif status == "ERROR":
        outcome = "error"
    elif status in ("SKIP", ""):
        outcome = "skip"
    elif status in ("PASS", "OK"):
        outcome = "pass" if all_subtests_pass else "fail"
    else:
        outcome = "fail"

    if not subtests:
        add_count(sub_counts, outcome, 1)

    return outcome, STATUS_CODE[outcome], sub_counts, compact_subtests


def load_prev_status(path: Path | None) -> dict[str, list[int]]:
    if path is None or not path.is_file():
        return {}
    with gzip.open(path, "rt", encoding="utf-8") as f:
        data = json.load(f)
    return data if isinstance(data, dict) else {}


def save_prev_status(path: Path, status_map: dict[str, list[int]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    raw = json.dumps(status_map, separators=(",", ":"), sort_keys=True).encode("utf-8")
    with open(path, "wb") as fh:
        with gzip.GzipFile(filename="", mode="wb", fileobj=fh, mtime=0) as gz:
            gz.write(raw)


def shard_records(
    records: list[dict[str, Any]],
    limit: int = SHARD_FILE_LIMIT,
    subtest_limit: int = SHARD_SUBTEST_LIMIT,
) -> tuple[dict[str, list[dict[str, Any]]], dict[str, list[str]]]:
    """Splits file records into shards under `data/wpt/dirs/<shard>.json`.

    Top-level directories with more than `limit` test entries or more than
    `subtest_limit` total subtests are split by their second-level subdirectory
    (`<top>/<sub2>`) so every shard stays compact for browser loading.
    Returns `(shards_by_id, dir_to_shards)`.
    """
    by_top: dict[str, list[dict[str, Any]]] = {}
    for rec in records:
        parts = rec["id"].lstrip("/").split("/")
        top = parts[0] if len(parts) > 1 else "_root"
        by_top.setdefault(top, []).append(rec)

    shards: dict[str, list[dict[str, Any]]] = {}
    dir_shard_sets: dict[str, set[str]] = {}

    for top, items in sorted(by_top.items()):
        subtest_count = sum(int(r.get("subtests_total", 0)) for r in items)
        within_subtests = subtest_limit <= 0 or subtest_count <= subtest_limit
        if len(items) <= limit and within_subtests:
            shard_id = top
            shards[shard_id] = sorted(items, key=lambda r: r["id"])
            for rec in items:
                parts = rec["id"].lstrip("/").split("/")
                for depth in range(1, len(parts)):
                    d = "/".join(parts[:depth])
                    dir_shard_sets.setdefault(d, set()).add(shard_id)
                if len(parts) == 1:
                    dir_shard_sets.setdefault("", set()).add(shard_id)
        else:
            by_sub: dict[str, list[dict[str, Any]]] = {}
            for rec in items:
                parts = rec["id"].lstrip("/").split("/")
                sub = parts[1] if len(parts) > 2 else "_root"
                by_sub.setdefault(sub, []).append(rec)
            for sub, sub_items in sorted(by_sub.items()):
                shard_id = f"{top}/{sub}"
                shards[shard_id] = sorted(sub_items, key=lambda r: r["id"])
                for rec in sub_items:
                    parts = rec["id"].lstrip("/").split("/")
                    for depth in range(1, len(parts)):
                        d = "/".join(parts[:depth])
                        dir_shard_sets.setdefault(d, set()).add(shard_id)

    dir_shards = {d: sorted(s) for d, s in sorted(dir_shard_sets.items())}
    return shards, dir_shards


def compute_diff(
    records: list[dict[str, Any]],
    prev: dict[str, list[int]],
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Detects per-file regressions and improvements against the previous run."""
    if not prev:
        return [], []
    regressions: list[dict[str, Any]] = []
    improvements: list[dict[str, Any]] = []
    pass_code = STATUS_CODE["pass"]
    skip_code = STATUS_CODE["skip"]
    fail_codes = {STATUS_CODE["fail"], STATUS_CODE["error"], STATUS_CODE["timeout"], STATUS_CODE["crash"]}

    for rec in records:
        test_id = rec["id"]
        prev_entry = prev.get(test_id)
        if prev_entry is None or len(prev_entry) < 3:
            continue
        prev_code, prev_pass, prev_total = prev_entry[0], prev_entry[1], prev_entry[2]
        cur_code = rec["status"]
        cur_pass = rec["subtests_pass"]
        cur_total = rec["subtests_total"]

        is_regression = (prev_code == pass_code and cur_code in fail_codes) or (
            cur_code != skip_code and cur_pass < prev_pass
        )
        is_improvement = (prev_code != pass_code and cur_code == pass_code) or (
            cur_code != skip_code and cur_pass > prev_pass
        )
        if is_regression:
            regressions.append({
                "id": test_id,
                "enrolled": rec["enrolled"],
                "prev_status": CODE_TO_STATUS.get(prev_code, "fail"),
                "status": CODE_TO_STATUS.get(cur_code, "fail"),
                "prev_subtests_pass": prev_pass,
                "prev_subtests_total": prev_total,
                "subtests_pass": cur_pass,
                "subtests_total": cur_total,
                "delta": cur_pass - prev_pass,
            })
        elif is_improvement:
            improvements.append({
                "id": test_id,
                "enrolled": rec["enrolled"],
                "prev_status": CODE_TO_STATUS.get(prev_code, "fail"),
                "status": CODE_TO_STATUS.get(cur_code, "pass"),
                "prev_subtests_pass": prev_pass,
                "prev_subtests_total": prev_total,
                "subtests_pass": cur_pass,
                "subtests_total": cur_total,
                "delta": cur_pass - prev_pass,
            })

    regressions.sort(key=lambda r: (r["delta"], r["id"]))
    improvements.sort(key=lambda r: (-r["delta"], r["id"]))
    return regressions, improvements


def find_enroll_candidates(
    directories: dict[str, dict[str, Any]],
    min_files: int = ENROLL_MIN_FILES,
    file_threshold: float = ENROLL_FILE_PASS_RATE,
    subtest_threshold: float = ENROLL_SUBTEST_PASS_RATE,
) -> list[dict[str, Any]]:
    """Finds unenrolled directories with high pass rates and zero crashes.

    When an ancestor directory already qualifies, its descendants are omitted
    so the recommendation list stays concise and actionable.
    """
    qualifying: dict[str, dict[str, Any]] = {}
    for path, node in sorted(directories.items()):
        if not path:
            continue
        if node["enrolled"]["files"]["total"] > 0:
            continue
        files = node["all"]["files"]
        subtests = node["all"]["subtests"]
        if files["total"] < min_files or files["crash"] > 0:
            continue
        file_rate = files["pass"] / files["total"] if files["total"] else 0.0
        subtest_rate = subtests["pass"] / subtests["total"] if subtests["total"] else 0.0
        if file_rate >= file_threshold or subtest_rate >= subtest_threshold:
            qualifying[path] = {
                "dir": path,
                "files_pass": files["pass"],
                "files_total": files["total"],
                "file_pass_rate": round(file_rate, 4),
                "subtests_pass": subtests["pass"],
                "subtests_total": subtests["total"],
                "subtest_pass_rate": round(subtest_rate, 4),
            }

    candidates = []
    for path, info in qualifying.items():
        parts = path.split("/")
        if any("/".join(parts[:i]) in qualifying for i in range(1, len(parts))):
            continue
        candidates.append(info)

    candidates.sort(key=lambda c: (-c["file_pass_rate"], -c["subtest_pass_rate"], -c["files_total"], c["dir"]))
    return candidates


def format_pct(passed: int, total: int) -> str:
    if total == 0:
        return "0.0%"
    return f"{(100.0 * passed / total):.1f}%"


def render_latest_markdown(latest: dict[str, Any]) -> str:
    run = latest["run"]
    all_files = run["all"]["files"]
    all_sub = run["all"]["subtests"]
    enr_files = run["enrolled"]["files"]
    enr_sub = run["enrolled"]["subtests"]
    diff_summary = latest["diff"]

    lines = [
        "# WPT Coverage Summary",
        "",
        f"- Run ID: `{run['id']}`",
        f"- Timestamp: `{run['timestamp']}`",
        f"- machopo commit: `{run['machopo_rev']}`",
        f"- WPT commit: `{run['wpt_rev']}`",
        f"- Machine: `{run['machine']}` (`{run['profile']}` profile, `{run['duration_s']}s`)",
        "",
        "## Overview",
        "",
        "| Scope | Subtests passing | Test files passing | Fail | Error | Timeout | Crash | Skip |",
        "| --- | --- | --- | --- | --- | --- | --- | --- |",
        (
            f"| All WPT | {all_sub['pass']}/{all_sub['total']} ({format_pct(all_sub['pass'], all_sub['total'])}) "
            f"| {all_files['pass']}/{all_files['total']} ({format_pct(all_files['pass'], all_files['total'])}) "
            f"| {all_files['fail']} | {all_files['error']} | {all_files['timeout']} "
            f"| {all_files['crash']} | {all_files['skip']} |"
        ),
        (
            f"| Enrolled (`include.txt`) | {enr_sub['pass']}/{enr_sub['total']} ({format_pct(enr_sub['pass'], enr_sub['total'])}) "
            f"| {enr_files['pass']}/{enr_files['total']} ({format_pct(enr_files['pass'], enr_files['total'])}) "
            f"| {enr_files['fail']} | {enr_files['error']} | {enr_files['timeout']} "
            f"| {enr_files['crash']} | {enr_files['skip']} |"
        ),
        "",
        "## Changes",
        "",
        f"- Regressions: {diff_summary['total_regressions']}",
        f"- Newly passing / improvements: {diff_summary['total_improvements']}",
        f"- Enroll candidates: {diff_summary['total_enroll_candidates']}",
    ]

    if diff_summary["regressions"]:
        lines += ["", "### Regressions (top 20)", ""]
        for item in diff_summary["regressions"][:20]:
            lines.append(
                f"- `{item['id']}`: {item['prev_status']} -> {item['status']} "
                f"(subtests {item['prev_subtests_pass']} -> {item['subtests_pass']})"
            )

    if diff_summary["enroll_candidates"]:
        lines += ["", "### Enroll candidates (top 20)", ""]
        for item in diff_summary["enroll_candidates"][:20]:
            lines.append(
                f"- `{item['dir']}/`: files {item['files_pass']}/{item['files_total']} "
                f"({item['file_pass_rate'] * 100:.1f}%), subtests {item['subtests_pass']}/{item['subtests_total']} "
                f"({item['subtest_pass_rate'] * 100:.1f}%)"
            )

    lines += [
        "",
        "## Top-level directories",
        "",
        "| Directory | All files | All subtests | Enrolled files | Crash |",
        "| --- | --- | --- | --- | --- |",
    ]
    for entry in latest["top_dirs"]:
        af = entry["all"]["files"]
        asub = entry["all"]["subtests"]
        ef = entry["enrolled"]["files"]
        lines.append(
            f"| `{entry['dir']}` | {af['pass']}/{af['total']} ({format_pct(af['pass'], af['total'])}) "
            f"| {asub['pass']}/{asub['total']} ({format_pct(asub['pass'], asub['total'])}) "
            f"| {ef['pass']}/{ef['total']} | {af['crash']} |"
        )
    return "\n".join(lines) + "\n"


def write_json(path: Path, obj: Any, *, compact: bool = False) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if compact:
        text = json.dumps(obj, ensure_ascii=False, separators=(",", ":")) + "\n"
    else:
        text = json.dumps(obj, ensure_ascii=False, indent=2) + "\n"
    path.write_text(text, encoding="utf-8", newline="\n")


def aggregate_wpt(
    report_paths: list[Path],
    manifest_path: Path,
    include_file: Path,
    metadata_dir: Path,
    out_dir: Path,
    *,
    prev_status_path: Path | None = None,
    history_path: Path | None = None,
    machopo_rev: str = "unknown",
    wpt_rev: str = "unknown",
    machine: str = "unknown",
    profile: str = "release",
    timestamp: str | None = None,
    duration_s: int | None = None,
    scope_prefixes: list[str] | None = None,
    target_os: str = "linux",
    shard_limit: int = SHARD_FILE_LIMIT,
    shard_subtest_limit: int = SHARD_SUBTEST_LIMIT,
) -> dict[str, Any]:
    """Aggregates one or more `wptreport.json` files against `MANIFEST.json`,
    `include.txt`, and `metadata/` into static site outputs under `out_dir`."""
    manifest_tests = load_manifest_tests(manifest_path, scope_prefixes=scope_prefixes)
    include_matcher = IncludeMatcher.from_file(include_file)
    metadata_index = MetadataIndex(metadata_dir, target_os=target_os)
    prev_status = load_prev_status(prev_status_path)

    # Merge all wptreport.json results.
    raw_results: dict[str, dict[str, Any]] = {}
    min_start: float | None = None
    max_end: float | None = None
    sum_chunk_duration_s = 0.0
    for report_path in report_paths:
        report = json.loads(report_path.read_text(encoding="utf-8"))
        t_start = report.get("time_start")
        t_end = report.get("time_end")
        if isinstance(t_start, (int, float)) and isinstance(t_end, (int, float)):
            min_start = t_start if min_start is None else min(min_start, t_start)
            max_end = t_end if max_end is None else max(max_end, t_end)
            if t_end >= t_start:
                sum_chunk_duration_s += (t_end - t_start) / 1000.0
        for item in report.get("results", []):
            test_id = item.get("test")
            if not test_id:
                continue
            if not test_id.startswith("/"):
                test_id = "/" + test_id
            raw_results[test_id] = item

    if duration_s is None:
        if sum_chunk_duration_s > 0:
            duration_s = round(sum_chunk_duration_s)
        elif min_start is not None and max_end is not None and max_end >= min_start:
            duration_s = round((max_end - min_start) / 1000.0)
        else:
            duration_s = 0

    now = datetime.datetime.now(datetime.timezone.utc)
    ts = timestamp or now.strftime("%Y-%m-%dT%H:%M:%SZ")
    compact_ts = re.sub(r"[-:]", "", ts)
    run_id = f"{compact_ts}-{machopo_rev[:8]}"

    # Combine manifest universe with any extra reported tests.
    all_test_ids = sorted(manifest_tests.keys() | raw_results.keys())

    overall_all = empty_bucket()
    overall_enrolled = empty_bucket()
    directories: dict[str, dict[str, Any]] = {}
    records: list[dict[str, Any]] = []
    next_prev_status: dict[str, list[int]] = {}

    def ensure_dir(path: str) -> dict[str, Any]:
        node = directories.get(path)
        if node is None:
            node = {
                "all": empty_bucket(),
                "enrolled": empty_bucket(),
                "children": set(),
            }
            directories[path] = node
        return node

    for test_id in all_test_ids:
        manifest_entry = manifest_tests.get(test_id)
        if manifest_entry is not None:
            test_type, source_file = manifest_entry
        else:
            source_file = test_id_to_source_file(test_id)
            test_type = "testharness"

        item = raw_results.get(test_id)
        if item is not None:
            raw_status = item.get("status", "")
            subtests_raw = item.get("subtests") or []
            duration_ms = int(item.get("duration") or 0)
            harness_msg = truncate_message(item.get("message"))
        else:
            raw_status = "SKIP"
            subtests_raw = []
            duration_ms = 0
            harness_msg = None

        outcome, status_code, sub_counts, compact_subtests = classify_test(raw_status, subtests_raw)
        enrolled = include_matcher.matches(source_file, test_id)
        expected = metadata_index.classify_expectation(test_id, source_file, enrolled, outcome)

        rec: dict[str, Any] = {
            "id": test_id,
            "type": test_type,
            "status": status_code,
            "duration_ms": duration_ms,
            "enrolled": enrolled,
            "expected": expected,
            "subtests_pass": sub_counts["pass"],
            "subtests_total": sub_counts["total"],
            "subtests": compact_subtests,
        }
        if harness_msg is not None:
            rec["message"] = harness_msg
        records.append(rec)
        next_prev_status[test_id] = [status_code, sub_counts["pass"], sub_counts["total"]]

        add_count(overall_all["files"], outcome, 1)
        merge_counts(overall_all["subtests"], sub_counts)
        if enrolled:
            add_count(overall_enrolled["files"], outcome, 1)
            merge_counts(overall_enrolled["subtests"], sub_counts)

        parts = test_id.lstrip("/").split("/")
        if len(parts) == 1:
            root_node = ensure_dir("")
            add_count(root_node["all"]["files"], outcome, 1)
            merge_counts(root_node["all"]["subtests"], sub_counts)
            if enrolled:
                add_count(root_node["enrolled"]["files"], outcome, 1)
                merge_counts(root_node["enrolled"]["subtests"], sub_counts)
        else:
            for depth in range(1, len(parts)):
                d = "/".join(parts[:depth])
                node = ensure_dir(d)
                add_count(node["all"]["files"], outcome, 1)
                merge_counts(node["all"]["subtests"], sub_counts)
                if enrolled:
                    add_count(node["enrolled"]["files"], outcome, 1)
                    merge_counts(node["enrolled"]["subtests"], sub_counts)
                if depth > 1:
                    parent = "/".join(parts[: depth - 1])
                    ensure_dir(parent)["children"].add(d)

    shards, dir_shards = shard_records(records, limit=shard_limit, subtest_limit=shard_subtest_limit)
    regressions, improvements = compute_diff(records, prev_status)
    enroll_candidates = find_enroll_candidates(directories)

    # Finalize serializable directory tree.
    tree_dirs: dict[str, dict[str, Any]] = {}
    for path, node in sorted(directories.items()):
        tree_dirs[path] = {
            "all": node["all"],
            "enrolled": node["enrolled"],
            "children": sorted(node["children"]),
            "shards": dir_shards.get(path, []),
        }

    top_dirs = [
        {
            "dir": path,
            "all": node["all"],
            "enrolled": node["enrolled"],
            "shards": node["shards"],
        }
        for path, node in sorted(tree_dirs.items())
        if path and "/" not in path
    ]

    run_entry: dict[str, Any] = {
        "id": run_id,
        "timestamp": ts,
        "machopo_rev": machopo_rev,
        "wpt_rev": wpt_rev,
        "machine": machine,
        "profile": profile,
        "duration_s": duration_s,
        "all": overall_all,
        "enrolled": overall_enrolled,
    }

    # Merge into history.json (append or replace existing run_id).
    history_runs: list[dict[str, Any]] = []
    if history_path is not None and history_path.is_file():
        existing = json.loads(history_path.read_text(encoding="utf-8"))
        history_runs = [r for r in existing.get("runs", []) if r.get("id") != run_id]
    delta: dict[str, int] | None = None
    if history_runs:
        prev_run = history_runs[-1]
        delta = {
            "all_subtests_pass": overall_all["subtests"]["pass"] - prev_run["all"]["subtests"]["pass"],
            "all_files_pass": overall_all["files"]["pass"] - prev_run["all"]["files"]["pass"],
            "enrolled_subtests_pass": overall_enrolled["subtests"]["pass"] - prev_run["enrolled"]["subtests"]["pass"],
            "enrolled_files_pass": overall_enrolled["files"]["pass"] - prev_run["enrolled"]["files"]["pass"],
        }
        run_entry["delta"] = delta
    history_runs.append(run_entry)
    history_obj = {"schema_version": SCHEMA_VERSION, "runs": history_runs}

    diff_obj = {
        "schema_version": SCHEMA_VERSION,
        "run_id": run_id,
        "regressions": regressions,
        "improvements": improvements,
        "enroll_candidates": enroll_candidates,
    }

    latest_obj = {
        "schema_version": SCHEMA_VERSION,
        "run": run_entry,
        "delta": delta,
        "top_dirs": top_dirs,
        "diff": {
            "total_regressions": len(regressions),
            "total_improvements": len(improvements),
            "total_enroll_candidates": len(enroll_candidates),
            "regressions": regressions[:SUMMARY_DIFF_LIMIT],
            "improvements": improvements[:SUMMARY_DIFF_LIMIT],
            "enroll_candidates": enroll_candidates[:SUMMARY_DIFF_LIMIT],
        },
    }

    tree_obj = {
        "schema_version": SCHEMA_VERSION,
        "run_id": run_id,
        "timestamp": ts,
        "machopo_rev": machopo_rev,
        "wpt_rev": wpt_rev,
        "directories": tree_dirs,
    }

    wpt_data_dir = out_dir / "data" / "wpt"
    dirs_out = wpt_data_dir / "dirs"
    if dirs_out.exists():
        shutil.rmtree(dirs_out)
    dirs_out.mkdir(parents=True, exist_ok=True)

    write_json(wpt_data_dir / "history.json", history_obj)
    write_json(wpt_data_dir / "latest.json", latest_obj)
    (wpt_data_dir / "latest.md").write_text(render_latest_markdown(latest_obj), encoding="utf-8", newline="\n")
    write_json(wpt_data_dir / "tree.json", tree_obj, compact=True)
    write_json(wpt_data_dir / "diff.json", diff_obj, compact=True)

    for shard_id, files in shards.items():
        shard_path = dirs_out / f"{shard_id}.json"
        write_json(
            shard_path,
            {
                "schema_version": SCHEMA_VERSION,
                "run_id": run_id,
                "shard": shard_id,
                "files": files,
            },
            compact=True,
        )

    save_prev_status(out_dir / "wpt-prev-status.json.gz", next_prev_status)
    return latest_obj


def chunk_is_complete(
    report_path: Path,
    meta_path: Path,
    *,
    machopo_rev: str,
    wpt_rev: str,
    profile: str,
) -> bool:
    """Whether a previously run chunk finished cleanly for the same commits and profile."""
    if not report_path.is_file() or not meta_path.is_file():
        return False
    try:
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        if (
            not meta.get("suite_end")
            or meta.get("machopo_rev") != machopo_rev
            or meta.get("wpt_rev") != wpt_rev
            or meta.get("profile") != profile
        ):
            return False
        report = json.loads(report_path.read_text(encoding="utf-8"))
        return "time_end" in report and isinstance(report.get("results"), list)
    except (OSError, json.JSONDecodeError):
        return False


def run_ended(raw_log: Path) -> bool:
    """Whether wptrunner's raw log has the run's end (`suite_end`)."""
    if not raw_log.is_file():
        return False
    with open(raw_log, encoding="utf-8") as log:
        for line in log:
            if not line.strip():
                continue
            try:
                entry = json.loads(line)
            except json.JSONDecodeError:
                continue
            if isinstance(entry, dict) and entry.get("action") == "suite_end":
                return True
    return False


def wpt_full_runner_cmd(
    *,
    python: Path,
    wpt: Path,
    chunk_out: Path,
    empty_metadata: Path,
    manifest: Path,
    machopo_bin: Path,
    driver_bin: Path,
    timeout_multiplier: float,
    processes_args: list[str],
    excludes: list[str],
    chunk_idx: int,
    total_chunks: int,
    tests: list[str],
) -> list[str]:
    """Builds the `wptrunner_machopo.run` argv for a single `wpt-full` chunk."""
    cmd = [
        str(python),
        "-m",
        "wptrunner_machopo.run",
        "--wpt", str(wpt),
        "--out", str(chunk_out),
        "--metadata", str(empty_metadata),
        "--manifest", str(manifest),
        "--machopo", str(machopo_bin),
        "--machopodriver", str(driver_bin),
        "--no-restart-on-unexpected",
        "--no-fail-on-unexpected",
        "--reftest-screenshot", "none",
        "--quiet",
        "--timeout-multiplier", str(timeout_multiplier),
        *processes_args,
    ]
    for prefix in excludes:
        cmd += ["--exclude", prefix]
    if total_chunks > 1:
        cmd += ["--this-chunk", str(chunk_idx), "--total-chunks", str(total_chunks), "--chunk-type", "hash"]
    if tests:
        cmd += tests
    cmd += ["--test-types", *FULL_TEST_TYPES]
    return cmd


def cmd_wpt_full(args: argparse.Namespace) -> int:
    """Runs full (or scoped) WPT coverage sweeps in resumable chunks and
    aggregates the results into `target/metrics/staging/`."""
    test_py = load_test_py()
    ci_py = load_ci_py()

    if not args.no_sync:
        if ci_py.cmd_third_party(argparse.Namespace()) != 0:
            return 1

    try:
        excludes = load_exclude_list(args.exclude_file)
    except ValueError as error:
        print(error)
        return 1

    if args.chunk and args.tests:
        print("--chunk cannot be combined with explicit TEST paths")
        return 1

    build = test_py.Build(args.profile, not args.no_build, args.single_process)
    binaries = build.binaries()
    if build.build:
        cargo = ["cargo", "build", "--profile", build.profile]
        cargo += ["-p", "shell", "--bin", "machopo", "-p", "driver", "--bin", "machopodriver"]
        if subprocess.run(cargo, cwd=ROOT).returncode != 0:
            return 1
    else:
        missing = [name for name in ("machopo", "machopodriver") if not (binaries / f"{name}{EXE}").is_file()]
        if missing:
            print(f"--no-build, but {binaries} has no {' or '.join(missing)}")
            return 1

    python = test_py.wptrunner_python()
    if python is None:
        return 1

    machopo_bin = binaries / f"machopo{EXE}"
    driver_bin = binaries / f"machopodriver{EXE}"
    processes_args = (
        ["--processes", str(args.processes)] if args.processes else test_py.processes_for_gpu(machopo_bin)
    )

    machopo_rev = git_rev(ROOT)
    wpt_rev = git_rev(WPT)

    is_subset = bool(args.tests)
    if args.chunk:
        total_chunks = args.chunk[1]
        chunk_indices = [args.chunk[0]]
        work_dir = args.work_dir or DEFAULT_CHUNKS_DIR
    elif is_subset:
        total_chunks = args.chunks if args.chunks is not None else 1
        chunk_indices = list(range(1, total_chunks + 1))
        work_dir = args.work_dir or DEFAULT_SUBSET_DIR
    else:
        total_chunks = args.chunks if args.chunks is not None else DEFAULT_CHUNKS
        chunk_indices = list(range(1, total_chunks + 1))
        work_dir = args.work_dir or DEFAULT_CHUNKS_DIR

    if total_chunks < 1:
        print("--chunks must be at least 1")
        return 1

    work_dir.mkdir(parents=True, exist_ok=True)
    empty_metadata = work_dir / "empty-metadata"
    if empty_metadata.exists():
        shutil.rmtree(empty_metadata)
    empty_metadata.mkdir(parents=True)

    # Clear stale chunk artifacts on a fresh multi-chunk run.
    if not args.resume and not args.chunk:
        for old in work_dir.glob("*-of-*.json"):
            old.unlink()

    env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
    env.setdefault("RUST_LOG", "warn")
    if build.single_process:
        env[test_py.SINGLE_PROCESS_ENV] = "1"

    report_paths: list[Path] = []
    total_duration = 0.0
    for idx in chunk_indices:
        chunk_tag = f"{idx}-of-{total_chunks}"
        saved_report = work_dir / f"{chunk_tag}.json"
        saved_meta = work_dir / f"{chunk_tag}.meta.json"
        if args.resume and chunk_is_complete(
            saved_report,
            saved_meta,
            machopo_rev=machopo_rev,
            wpt_rev=wpt_rev,
            profile=args.profile,
        ):
            meta = json.loads(saved_meta.read_text(encoding="utf-8"))
            total_duration += float(meta.get("duration_s", 0.0))
            print(f"chunk {idx}/{total_chunks}: resuming (already complete at {saved_report})")
            report_paths.append(saved_report)
            continue

        chunk_out = work_dir / f"run-{chunk_tag}"
        if chunk_out.exists():
            shutil.rmtree(chunk_out)
        chunk_out.mkdir(parents=True)

        cmd = wpt_full_runner_cmd(
            python=python,
            wpt=WPT,
            chunk_out=chunk_out,
            empty_metadata=empty_metadata,
            manifest=DEFAULT_MANIFEST,
            machopo_bin=machopo_bin,
            driver_bin=driver_bin,
            timeout_multiplier=args.timeout_multiplier,
            processes_args=processes_args,
            excludes=excludes,
            chunk_idx=idx,
            total_chunks=total_chunks,
            tests=[test_py.wptrunner_include(t, test_py.WPT_ROOT) for t in args.tests] if args.tests else [],
        )

        print(f"chunk {idx}/{total_chunks}: running ({args.profile} profile)...", flush=True)
        start = time.monotonic()
        rc = subprocess.run(cmd, cwd=WPTRUNNER, env=env).returncode
        elapsed = time.monotonic() - start

        if not test_py.checkout_untouched():
            return 1

        raw_log = chunk_out / "raw.log"
        chunk_report = chunk_out / "wptreport.json"
        ended = run_ended(raw_log)
        if rc != 0 or not ended or not chunk_report.is_file():
            print(
                f"chunk {idx}/{total_chunks}: failed (rc={rc}, suite_end={ended}, "
                f"report_exists={chunk_report.is_file()}); rerun with --resume to continue"
            )
            return 1

        shutil.copyfile(chunk_report, saved_report)
        write_json(
            saved_meta,
            {
                "chunk": idx,
                "total_chunks": total_chunks,
                "machopo_rev": machopo_rev,
                "wpt_rev": wpt_rev,
                "profile": args.profile,
                "suite_end": True,
                "duration_s": round(elapsed, 2),
            },
        )
        total_duration += elapsed
        report_paths.append(saved_report)
        print(f"chunk {idx}/{total_chunks}: done in {elapsed:.1f}s -> {saved_report}", flush=True)

    if args.chunk or args.skip_aggregate:
        return 0

    out_dir = args.out if args.out is not None else (METRICS_TARGET / "staging-subset" if is_subset else DEFAULT_STAGING)
    if args.prev is not None:
        prev_path = args.prev
    elif not is_subset and DEFAULT_PREV_STATUS.is_file():
        prev_path = DEFAULT_PREV_STATUS
    else:
        prev_path = None
    scope_prefixes = [normalize_prefix(t) for t in args.tests] if is_subset else None
    latest = aggregate_wpt(
        report_paths=report_paths,
        manifest_path=DEFAULT_MANIFEST,
        include_file=DEFAULT_INCLUDE_FILE,
        metadata_dir=DEFAULT_METADATA_DIR,
        out_dir=out_dir,
        prev_status_path=prev_path,
        history_path=args.history,
        machopo_rev=machopo_rev,
        wpt_rev=wpt_rev,
        machine=args.machine or detect_machine_id(),
        profile=args.profile,
        duration_s=round(total_duration),
        scope_prefixes=scope_prefixes,
    )
    print_summary(latest, out_dir)
    return 0


def cmd_wpt_aggregate(args: argparse.Namespace) -> int:
    """Aggregates existing `wptreport.json` files without running wptrunner."""
    reports = [Path(p) for p in args.reports]
    for path in reports:
        if not path.is_file():
            print(f"report not found: {path}")
            return 1
    if not args.manifest.is_file():
        print(f"manifest not found: {args.manifest}")
        return 1

    latest = aggregate_wpt(
        report_paths=reports,
        manifest_path=args.manifest,
        include_file=args.include_file,
        metadata_dir=args.metadata_dir,
        out_dir=args.out,
        prev_status_path=args.prev,
        history_path=args.history,
        machopo_rev=args.machopo_rev or git_rev(ROOT),
        wpt_rev=args.wpt_rev or git_rev(WPT),
        machine=args.machine or detect_machine_id(),
        profile=args.profile,
        scope_prefixes=args.scope_prefix or None,
    )
    print_summary(latest, args.out)
    return 0


def print_summary(latest: dict[str, Any], out_dir: Path) -> None:
    run = latest["run"]
    af = run["all"]["files"]
    asub = run["all"]["subtests"]
    ef = run["enrolled"]["files"]
    esub = run["enrolled"]["subtests"]
    diff = latest["diff"]
    print(
        f"\nWPT aggregate ({run['id']}):\n"
        f"  All WPT:  subtests {asub['pass']}/{asub['total']} ({format_pct(asub['pass'], asub['total'])}), "
        f"files {af['pass']}/{af['total']} ({format_pct(af['pass'], af['total'])}) "
        f"[fail={af['fail']} error={af['error']} timeout={af['timeout']} crash={af['crash']} skip={af['skip']}]\n"
        f"  Enrolled: subtests {esub['pass']}/{esub['total']} ({format_pct(esub['pass'], esub['total'])}), "
        f"files {ef['pass']}/{ef['total']} ({format_pct(ef['pass'], ef['total'])})\n"
        f"  Changes:  regressions={diff['total_regressions']} improvements={diff['total_improvements']} "
        f"enroll_candidates={diff['total_enroll_candidates']}\n"
        f"  Output:   {out_dir}"
    )


# --- Speedometer 3.1 benchmark export ---------------------------------------


def calc_median(values: list[float]) -> float:
    ordered = sorted(values)
    mid = len(ordered) // 2
    return ordered[mid] if len(ordered) % 2 else (ordered[mid - 1] + ordered[mid]) / 2.0


def calc_p95(values: list[float]) -> float:
    """Nearest-rank 95th percentile."""
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, math.ceil(0.95 * len(ordered)) - 1))
    return ordered[idx]


def calc_geomean(values: list[float]) -> float:
    return math.exp(sum(math.log(v) for v in values) / len(values))


def _slugify(text: str, max_len: int = 32) -> str:
    cleaned = re.sub(r"\([^)]*\)", " ", text)
    slug = re.sub(r"[^a-z0-9]+", "-", cleaned.lower()).strip("-")
    return slug[:max_len].strip("-") or "unknown"


def normalize_machine_id(env: dict[str, Any]) -> str:
    """Normalizes `os + cpu + gpu` from Speedometer's environment dict into a
    stable hardware group identifier when `--machine` is not explicitly given."""
    raw_os = str(env.get("os", "")).lower()
    if "linux" in raw_os:
        os_slug = "linux"
    elif "darwin" in raw_os or "macos" in raw_os or "mac" in raw_os:
        os_slug = "macos"
    elif "win" in raw_os:
        os_slug = "windows"
    else:
        os_slug = _slugify(raw_os, 16)
    cpu_slug = _slugify(str(env.get("cpu", "")), 24)
    gpu_slug = _slugify(str(env.get("gpu", "")), 24)
    return f"{os_slug}-{cpu_slug}-{gpu_slug}"


def machine_metadata(env: dict[str, Any], label: str | None = None) -> dict[str, str]:
    os_name = str(env.get("os", "unknown"))
    cpu = str(env.get("cpu", "unknown"))
    gpu = str(env.get("gpu", "unknown"))
    short_os = (
        "Linux" if "linux" in os_name.lower()
        else "macOS" if ("darwin" in os_name.lower() or "macos" in os_name.lower())
        else "Windows" if "win" in os_name.lower()
        else os_name
    )
    return {
        "label": label or f"{cpu} ({short_os})",
        "os": short_os,
        "cpu": cpu,
        "gpu": gpu,
    }


def _extract_suite_totals(run: dict[str, Any], suite: str) -> list[float] | None:
    iterations = run.get("iterations")
    if not isinstance(iterations, list) or not iterations:
        return None
    totals: list[float] = []
    for it in iterations:
        entry = it.get(suite) if isinstance(it, dict) else None
        if not isinstance(entry, dict) or not isinstance(entry.get("total"), (int, float)):
            return None
        val = float(entry["total"])
        if val <= 0:
            return None
        totals.append(val)
    return totals


def _extract_subtests(
    m_run: dict[str, Any],
    c_run: dict[str, Any] | None,
    suite: str,
) -> list[dict[str, Any]]:
    first_tests = m_run["iterations"][0].get(suite, {}).get("tests", {})
    if not isinstance(first_tests, dict):
        return []
    rows: list[dict[str, Any]] = []
    for test_name in first_tests:
        m_sync = [
            float(it[suite]["tests"][test_name]["tests"]["Sync"])
            for it in m_run["iterations"]
            if test_name in it.get(suite, {}).get("tests", {})
        ]
        m_async = [
            float(it[suite]["tests"][test_name]["tests"]["Async"])
            for it in m_run["iterations"]
            if test_name in it.get(suite, {}).get("tests", {})
        ]
        if not m_sync or not m_async:
            continue
        m_sync_med = calc_median(m_sync)
        m_async_med = calc_median(m_async)
        entry: dict[str, Any] = {
            "name": test_name,
            "machopo_sync_ms": round(m_sync_med, 3),
            "machopo_async_ms": round(m_async_med, 3),
        }
        if c_run is not None:
            c_sync = [
                float(it[suite]["tests"][test_name]["tests"]["Sync"])
                for it in c_run["iterations"]
                if test_name in it.get(suite, {}).get("tests", {})
            ]
            c_async = [
                float(it[suite]["tests"][test_name]["tests"]["Async"])
                for it in c_run["iterations"]
                if test_name in it.get(suite, {}).get("tests", {})
            ]
            if c_sync and c_async:
                c_sync_med = calc_median(c_sync)
                c_async_med = calc_median(c_async)
                entry["chrome_sync_ms"] = round(c_sync_med, 3)
                entry["chrome_async_ms"] = round(c_async_med, 3)
                c_tot = c_sync_med + c_async_med
                entry["ratio"] = round((m_sync_med + m_async_med) / c_tot, 4) if c_tot > 0 else None
        rows.append(entry)
    return rows


def baseline_short_name(chrome_name: str | None) -> str:
    """Short display label for the comparison browser (`Chromium` or `Chrome`)."""
    name = (chrome_name or "").strip()
    if "chromium" in name.lower():
        return "Chromium"
    return "Chrome"


def detect_chrome_drift(
    cur_run: dict[str, Any],
    prev_run: dict[str, Any] | None,
    threshold: float = DEFAULT_DRIFT_THRESHOLD,
) -> tuple[bool, float | None]:
    """Detects whether the comparison browser's baseline drifted beyond
    `threshold` between two runs on the same machine, browser, PGO mode, and version."""
    if prev_run is None:
        return False, None
    cur_name = cur_run.get("chrome_name") or "Chrome for Testing"
    prev_name = prev_run.get("chrome_name") or "Chrome for Testing"
    if cur_name != prev_name:
        return False, None
    cur_pgo = bool(cur_run.get("chrome_pgo")) if "chrome_pgo" in cur_run else True
    prev_pgo = bool(prev_run.get("chrome_pgo")) if "chrome_pgo" in prev_run else True
    if cur_pgo != prev_pgo:
        return False, None
    cur_ver = cur_run.get("chrome_version")
    if not cur_ver or cur_ver != prev_run.get("chrome_version"):
        return False, None

    cur_score = cur_run.get("score_chrome")
    prev_score = prev_run.get("score_chrome")
    if isinstance(cur_score, (int, float)) and isinstance(prev_score, (int, float)) and prev_score > 0:
        pct = (cur_score - prev_score) / prev_score
        return abs(pct) > threshold, round(pct * 100.0, 2)

    cur_suites = cur_run.get("suites", {})
    prev_suites = prev_run.get("suites", {})
    cur_vals: list[float] = []
    prev_vals: list[float] = []
    for name, c_suite in cur_suites.items():
        p_suite = prev_suites.get(name)
        if not (c_suite.get("valid") and p_suite and p_suite.get("valid")):
            continue
        cm = c_suite.get("chrome_median_ms")
        pm = p_suite.get("chrome_median_ms")
        if isinstance(cm, (int, float)) and isinstance(pm, (int, float)) and cm > 0 and pm > 0:
            cur_vals.append(float(cm))
            prev_vals.append(float(pm))
    if not cur_vals:
        return False, None
    cur_gm = calc_geomean(cur_vals)
    prev_gm = calc_geomean(prev_vals)
    pct = (cur_gm - prev_gm) / prev_gm
    return abs(pct) > threshold, round(pct * 100.0, 2)


def detect_bench_regressions(
    cur_suites: dict[str, dict[str, Any]],
    prev_suites: dict[str, dict[str, Any]] | None,
    threshold: float = DEFAULT_REGRESSION_THRESHOLD,
    *,
    compare_ratio: bool = True,
) -> list[dict[str, Any]]:
    """Detects per-suite regressions (> `threshold` slowdown in machopo median
    or machopo/baseline ratio, or a previously valid suite turning invalid).
    When `compare_ratio` is False (e.g. baseline browser or version changed),
    only machopo median and validity regressions are checked."""
    if not prev_suites:
        return []
    regressions: list[dict[str, Any]] = []
    for name, prev_s in sorted(prev_suites.items()):
        if not prev_s.get("valid"):
            continue
        cur_s = cur_suites.get(name)
        if cur_s is None:
            continue
        if not cur_s.get("valid"):
            regressions.append({
                "suite": name,
                "reason": "became invalid",
                "error": cur_s.get("error", ""),
                "prev_machopo_median_ms": prev_s.get("machopo_median_ms"),
                "machopo_median_ms": None,
                "machopo_change_pct": None,
                "prev_ratio": prev_s.get("ratio"),
                "ratio": None,
                "ratio_change_pct": None,
            })
            continue
        prev_m = prev_s.get("machopo_median_ms")
        cur_m = cur_s.get("machopo_median_ms")
        prev_r = prev_s.get("ratio")
        cur_r = cur_s.get("ratio")
        m_pct = ((cur_m - prev_m) / prev_m) if (prev_m and cur_m is not None) else None
        r_pct = ((cur_r - prev_r) / prev_r) if (prev_r and cur_r is not None) else None
        m_regressed = m_pct is not None and m_pct > threshold
        r_regressed = compare_ratio and r_pct is not None and r_pct > threshold
        if m_regressed or r_regressed:
            reasons = []
            if m_regressed:
                reasons.append(f"machopo median {m_pct * 100:+.1f}%")
            if r_regressed:
                reasons.append(f"ratio {r_pct * 100:+.1f}%")
            regressions.append({
                "suite": name,
                "reason": ", ".join(reasons),
                "prev_machopo_median_ms": prev_m,
                "machopo_median_ms": cur_m,
                "machopo_change_pct": round(m_pct * 100.0, 2) if m_pct is not None else None,
                "prev_ratio": prev_r,
                "ratio": cur_r,
                "ratio_change_pct": round(r_pct * 100.0, 2) if r_pct is not None else None,
            })
    regressions.sort(
        key=lambda r: (
            0 if r["machopo_change_pct"] is None else 1,
            -(r["machopo_change_pct"] or 0.0),
            r["suite"],
        )
    )
    return regressions


def render_benchmarks_markdown(latest_entry: dict[str, Any], machine_info: dict[str, str]) -> str:
    score_m = latest_entry["score_machopo"]
    score_c = latest_entry["score_chrome"]
    ratio_gm = latest_entry["ratio_geomean"]
    mem = latest_entry["peak_memory_mib"]
    chrome_name = latest_entry.get("chrome_name") or "Chrome for Testing"
    chrome_short = baseline_short_name(chrome_name)
    chrome_pgo = bool(latest_entry.get("chrome_pgo")) if "chrome_pgo" in latest_entry else True
    pgo_tag = "PGO" if chrome_pgo else "no PGO"
    lines = [
        "# Speedometer 3.1 Benchmark Summary",
        "",
        f"- Run ID: `{latest_entry['id']}`",
        f"- Timestamp: `{latest_entry['timestamp']}`",
        f"- Machine: `{latest_entry['machine_id']}` — {machine_info['label']} ({machine_info['cpu']}, {machine_info['gpu']})",
        f"- machopo: `{latest_entry['machopo_rev']}` (`{latest_entry['profile']}` profile, ThinLTO, no PGO), "
        f"{chrome_name}: `{latest_entry['chrome_version']}` ({pgo_tag})",
        f"- Iterations: {latest_entry['iterations']}, Valid suites: {latest_entry['valid_suites']}/{latest_entry['total_suites']}",
        f"- Speedometer 3.1 score: machopo `{score_m if score_m is not None else 'N/A'}` vs {chrome_short} `{score_c if score_c is not None else 'N/A'}`",
        f"- Geometric mean (`machopo / {chrome_short}`): `{f'{ratio_gm:.2f}x' if ratio_gm is not None else 'N/A'}`",
    ]
    if mem is not None:
        lines.append(f"- Peak memory (max suite): `{mem:.1f} MiB`")

    if latest_entry.get("chrome_baseline_drift"):
        drift = latest_entry.get("chrome_drift_pct")
        lines += [
            "",
            f"> WARNING: {chrome_short} baseline drifted by {drift:+.2f}% on the same machine and {chrome_short} version."
            if drift is not None
            else f"> WARNING: {chrome_short} baseline drifted on the same machine and {chrome_short} version.",
        ]

    regressions = latest_entry.get("regressions", [])
    if regressions:
        lines += ["", f"## Regressions ({len(regressions)})", ""]
        for reg in regressions:
            lines.append(f"- `{reg['suite']}`: {reg['reason']}")

    lines += [
        "",
        "## Suites",
        "",
        f"| Suite | machopo median (ms) | p95 (ms) | min (ms) | first (ms) | {chrome_short} median (ms) | Ratio |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for name, s in latest_entry["suites"].items():
        if not s.get("valid"):
            err = str(s.get("error", "invalid")).replace("|", "\\|")
            lines.append(f"| `{name}` | invalid: {err} | | | | | |")
            continue
        cm = f"{s['chrome_median_ms']:.2f}" if s.get("chrome_median_ms") is not None else "N/A"
        ratio = f"{s['ratio']:.2f}x" if s.get("ratio") is not None else "N/A"
        lines.append(
            f"| `{name}` | {s['machopo_median_ms']:.2f} | {s['machopo_p95_ms']:.2f} "
            f"| {s['machopo_min_ms']:.2f} | {s['machopo_first_ms']:.2f} | {cm} | {ratio} |"
        )
    return "\n".join(lines) + "\n"


def export_speedometer(
    machopo_runs_path: Path,
    chrome_runs_path: Path | None,
    out_dir: Path,
    *,
    history_path: Path | None = None,
    latest_path: Path | None = None,
    machine_id: str | None = None,
    machine_label: str | None = None,
    timestamp: str | None = None,
    drift_threshold: float = DEFAULT_DRIFT_THRESHOLD,
    regression_threshold: float = DEFAULT_REGRESSION_THRESHOLD,
    default_suite_count: int = SPEEDOMETER_DEFAULT_SUITES,
) -> dict[str, Any]:
    """Exports Speedometer 3.1 runs (`machopo-runs.json` + optional
    `chrome-runs.json`) into `data/benchmarks/{history.json,latest.json,latest.md}`."""
    speedometer = load_speedometer_py()
    machopo_data = json.loads(machopo_runs_path.read_text(encoding="utf-8"))
    chrome_data = (
        json.loads(chrome_runs_path.read_text(encoding="utf-8"))
        if chrome_runs_path is not None and chrome_runs_path.is_file()
        else None
    )

    env = dict(machopo_data.get("environment") or {})
    if chrome_data and chrome_data.get("environment"):
        chrome_env = chrome_data["environment"]
        for k, v in chrome_env.items():
            if k in ("chrome", "chrome_name", "chrome_pgo", "chrome_binary"):
                env[k] = v
            else:
                env.setdefault(k, v)

    resolved_machine = machine_id or normalize_machine_id(env)
    mach_info = machine_metadata(env, label=machine_label)
    machopo_rev = str(env.get("machopo") or git_rev(ROOT))
    profile = str(env.get("profile") or "perf")
    chrome_version = str(env.get("chrome") or "")
    chrome_name = str(env.get("chrome_name") or "Chrome for Testing")
    chrome_pgo = bool(env.get("chrome_pgo")) if "chrome_pgo" in env else True
    iterations = int(machopo_data.get("iterations") or 0)

    now = datetime.datetime.now(datetime.timezone.utc)
    ts = timestamp or now.strftime("%Y-%m-%dT%H:%M:%SZ")
    compact_ts = re.sub(r"[-:]", "", ts)
    run_id = f"{compact_ts}-{machopo_rev[:8]}"

    m_suites: dict[str, dict[str, Any]] = machopo_data.get("suites") or {}
    c_suites: dict[str, dict[str, Any]] | None = chrome_data.get("suites") if chrome_data else None
    suite_names = list(m_suites.keys())

    history_suites: dict[str, dict[str, Any]] = {}
    detailed_suites: dict[str, dict[str, Any]] = {}
    valid_m_medians: list[float] = []
    valid_c_medians: list[float] = []
    valid_ratios: list[float] = []
    peak_bytes: list[int] = []

    for name in suite_names:
        m_run = m_suites[name]
        c_run = c_suites.get(name) if c_suites is not None else None
        problem: str | None = None
        if c_suites is not None:
            if c_run is None:
                problem = "no Chrome reference run"
            else:
                c_probs = speedometer.run_problems(c_run, c_run)
                if c_probs:
                    problem = f"Chrome: {c_probs[0]}"
                else:
                    m_probs = speedometer.run_problems(m_run, c_run)
                    if m_probs:
                        problem = f"machopo: {m_probs[0]}"
        else:
            m_probs = speedometer.run_problems(m_run, None)
            if m_probs:
                problem = f"machopo: {m_probs[0]}"

        m_totals = None if problem else _extract_suite_totals(m_run, name)
        c_totals = None if (problem or c_run is None) else _extract_suite_totals(c_run, name)
        if not problem and m_totals is None:
            problem = "machopo: missing iteration totals"
        if not problem and c_run is not None and c_totals is None:
            problem = "Chrome: missing iteration totals"

        if problem is not None:
            invalid_entry = {"valid": False, "error": problem}
            history_suites[name] = invalid_entry
            detailed_suites[name] = dict(invalid_entry)
            continue

        assert m_totals is not None
        m_med = calc_median(m_totals)
        m_p95 = calc_p95(m_totals)
        m_min = min(m_totals)
        m_first = m_totals[0]
        valid_m_medians.append(m_med)

        suite_summary: dict[str, Any] = {
            "valid": True,
            "machopo_median_ms": round(m_med, 3),
            "machopo_p95_ms": round(m_p95, 3),
            "machopo_min_ms": round(m_min, 3),
            "machopo_first_ms": round(m_first, 3),
            "chrome_median_ms": None,
            "chrome_p95_ms": None,
            "chrome_min_ms": None,
            "chrome_first_ms": None,
            "ratio": None,
        }
        if c_totals is not None:
            c_med = calc_median(c_totals)
            c_p95 = calc_p95(c_totals)
            c_min = min(c_totals)
            c_first = c_totals[0]
            ratio = m_med / c_med
            valid_c_medians.append(c_med)
            valid_ratios.append(ratio)
            suite_summary["chrome_median_ms"] = round(c_med, 3)
            suite_summary["chrome_p95_ms"] = round(c_p95, 3)
            suite_summary["chrome_min_ms"] = round(c_min, 3)
            suite_summary["chrome_first_ms"] = round(c_first, 3)
            suite_summary["ratio"] = round(ratio, 4)

        mem_proc = m_run.get("memory_by_process")
        suite_detail = dict(suite_summary)
        if isinstance(mem_proc, dict) and isinstance(mem_proc.get("total"), int):
            peak_bytes.append(mem_proc["total"])
            suite_summary["peak_memory_mib"] = round(mem_proc["total"] / 2**20, 1)
            suite_detail["peak_memory_mib"] = suite_summary["peak_memory_mib"]
            suite_detail["memory_by_process_mib"] = {
                k: (round(v / 2**20, 1) if isinstance(v, int) else None)
                for k, v in mem_proc.items()
                if k in ("browser", "renderer", "total")
            }

        suite_detail["tests"] = _extract_subtests(m_run, c_run, name)
        history_suites[name] = suite_summary
        detailed_suites[name] = suite_detail

    total_suites = len(suite_names)
    valid_suites = len(valid_m_medians)
    all_default_valid = total_suites >= default_suite_count and valid_suites == total_suites
    score_machopo = round(1000.0 / calc_geomean(valid_m_medians), 2) if all_default_valid else None
    score_chrome = (
        round(1000.0 / calc_geomean(valid_c_medians), 2)
        if (all_default_valid and len(valid_c_medians) == total_suites)
        else None
    )
    ratio_geomean = round(calc_geomean(valid_ratios), 4) if valid_ratios else None
    peak_memory_mib = round(max(peak_bytes) / 2**20, 1) if peak_bytes else None

    # Load existing history and locate the latest prior run on the SAME machine.
    machines: dict[str, dict[str, str]] = {}
    history_runs: list[dict[str, Any]] = []
    if history_path is not None and history_path.is_file():
        existing = json.loads(history_path.read_text(encoding="utf-8"))
        machines.update(existing.get("machines") or {})
        history_runs = [r for r in existing.get("runs", []) if r.get("id") != run_id]
    machines[resolved_machine] = mach_info

    prev_same_machine = next(
        (r for r in reversed(history_runs) if r.get("machine_id") == resolved_machine),
        None,
    )

    run_entry: dict[str, Any] = {
        "id": run_id,
        "timestamp": ts,
        "machine_id": resolved_machine,
        "machopo_rev": machopo_rev,
        "profile": profile,
        "chrome_name": chrome_name,
        "chrome_version": chrome_version,
        "chrome_pgo": chrome_pgo,
        "iterations": iterations,
        "valid_suites": valid_suites,
        "total_suites": total_suites,
        "score_machopo": score_machopo,
        "score_chrome": score_chrome,
        "ratio_geomean": ratio_geomean,
        "chrome_baseline_drift": False,
        "peak_memory_mib": peak_memory_mib,
        "suites": history_suites,
    }

    drifted, drift_pct = detect_chrome_drift(run_entry, prev_same_machine, threshold=drift_threshold)
    run_entry["chrome_baseline_drift"] = drifted
    same_baseline = (
        prev_same_machine is not None
        and (prev_same_machine.get("chrome_name") or "Chrome for Testing") == chrome_name
        and (bool(prev_same_machine.get("chrome_pgo")) if "chrome_pgo" in prev_same_machine else True) == chrome_pgo
        and bool(chrome_version)
        and prev_same_machine.get("chrome_version") == chrome_version
    )
    regressions = detect_bench_regressions(
        history_suites,
        prev_same_machine.get("suites") if prev_same_machine else None,
        threshold=regression_threshold,
        compare_ratio=same_baseline,
    )

    history_runs.append(run_entry)
    history_obj = {
        "schema_version": SCHEMA_VERSION,
        "machines": machines,
        "runs": history_runs,
    }

    by_machine: dict[str, dict[str, Any]] = {}
    if latest_path is not None and latest_path.is_file():
        existing_latest = json.loads(latest_path.read_text(encoding="utf-8"))
        by_machine.update(existing_latest.get("by_machine") or {})

    latest_machine_entry = {
        **run_entry,
        "chrome_drift_pct": drift_pct,
        "regressions": regressions,
        "environment": env,
        "suites": detailed_suites,
    }
    by_machine[resolved_machine] = latest_machine_entry

    latest_obj = {
        "schema_version": SCHEMA_VERSION,
        "default_machine": resolved_machine,
        "machines": machines,
        "by_machine": by_machine,
    }

    bench_dir = out_dir / "data" / "benchmarks"
    bench_dir.mkdir(parents=True, exist_ok=True)
    write_json(bench_dir / "history.json", history_obj)
    write_json(bench_dir / "latest.json", latest_obj)
    (bench_dir / "latest.md").write_text(
        render_benchmarks_markdown(latest_machine_entry, mach_info),
        encoding="utf-8",
        newline="\n",
    )
    return latest_obj


def print_bench_summary(latest: dict[str, Any], out_dir: Path) -> None:
    machine_id = latest["default_machine"]
    entry = latest["by_machine"][machine_id]
    score_m = entry["score_machopo"]
    score_c = entry["score_chrome"]
    ratio = entry["ratio_geomean"]
    base_short = baseline_short_name(entry.get("chrome_name")).lower()
    print(
        f"\nSpeedometer export ({entry['id']} on {machine_id}):\n"
        f"  Valid suites: {entry['valid_suites']}/{entry['total_suites']} ({entry['iterations']} iterations)\n"
        f"  Score:        machopo={score_m if score_m is not None else 'N/A'} "
        f"{base_short}={score_c if score_c is not None else 'N/A'} "
        f"ratio_geomean={f'{ratio:.3f}x' if ratio is not None else 'N/A'}\n"
        f"  Alerts:       baseline_drift={entry['chrome_baseline_drift']} regressions={len(entry['regressions'])}\n"
        f"  Output:       {out_dir / 'data' / 'benchmarks'}"
    )


def cmd_bench_export(args: argparse.Namespace) -> int:
    """Exports Speedometer 3.1 results into site metrics JSON and Markdown files."""
    if not args.machopo_runs.is_file():
        print(f"machopo runs not found: {args.machopo_runs} (run `python3 scripts/bench.py speedometer` first)")
        return 1
    chrome_path = args.chrome_runs if (args.chrome_runs and args.chrome_runs.is_file()) else None
    latest = export_speedometer(
        machopo_runs_path=args.machopo_runs,
        chrome_runs_path=chrome_path,
        out_dir=args.out,
        history_path=args.history,
        latest_path=args.latest,
        machine_id=args.machine,
        machine_label=args.machine_label,
        drift_threshold=args.drift_threshold,
        regression_threshold=args.regression_threshold,
    )
    print_bench_summary(latest, args.out)
    return 0


_CONTENT_TYPES = {
    ".html": "text/html; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".mjs": "text/javascript; charset=utf-8",
    ".json": "application/json; charset=utf-8",
    ".md": "text/markdown; charset=utf-8",
    ".svg": "image/svg+xml",
    ".png": "image/png",
    ".ico": "image/x-icon",
    ".txt": "text/plain; charset=utf-8",
    ".gz": "application/gzip",
}


def content_type_for(path: Path) -> str:
    ext = path.suffix.lower()
    if ext in _CONTENT_TYPES:
        return _CONTENT_TYPES[ext]
    guessed, _ = mimetypes.guess_type(str(path))
    return guessed or "application/octet-stream"


def resolve_serve_target(
    raw_target: str,
    site_dir: Path,
    data_dir: Path,
) -> tuple[str, Path | str | None]:
    """Resolves a request URL target against merged `site/` and `/data/` roots.

    Returns `("file", Path)`, `("redirect", location)`, or `("not_found", None)`.
    Rejects path traversal outside either root and redirects clean directory
    paths without trailing slash (`/wpt` -> `/wpt/`) to match GitHub Pages.
    """
    split = urllib.parse.urlsplit(raw_target)
    decoded = urllib.parse.unquote(split.path)
    if "\x00" in decoded or "\\" in decoded:
        return ("not_found", None)

    site_root = site_dir.resolve()
    data_root = data_dir.resolve()

    if decoded == "/data" or decoded.startswith("/data/"):
        rel = decoded[len("/data"):].lstrip("/")
        if not rel or rel.endswith("/"):
            return ("not_found", None)
        candidate = (data_root / rel).resolve()
        if not candidate.is_relative_to(data_root) or not candidate.is_file():
            return ("not_found", None)
        return ("file", candidate)

    rel = decoded.lstrip("/")
    if not rel:
        candidate = (site_root / "index.html").resolve()
        if candidate.is_relative_to(site_root) and candidate.is_file():
            return ("file", candidate)
        return ("not_found", None)

    candidate = (site_root / rel).resolve()
    if not candidate.is_relative_to(site_root):
        return ("not_found", None)

    if candidate.is_dir():
        index_file = (candidate / "index.html").resolve()
        if not index_file.is_relative_to(site_root) or not index_file.is_file():
            return ("not_found", None)
        if not decoded.endswith("/"):
            location = decoded + "/"
            if split.query:
                location += "?" + split.query
            return ("redirect", location)
        return ("file", index_file)

    if candidate.is_file():
        return ("file", candidate)
    return ("not_found", None)


def create_serve_server(
    site_dir: Path,
    data_dir: Path,
    host: str = "127.0.0.1",
    port: int = 8080,
    *,
    quiet: bool = False,
) -> http.server.ThreadingHTTPServer:
    """Creates a local static preview server overlaying `data_dir` at `/data/`."""
    site_root = site_dir.resolve()
    data_root = data_dir.resolve()

    class MetricsPreviewHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            if not quiet:
                super().log_message(format, *args)

        def _handle(self, send_body: bool) -> None:
            kind, target = resolve_serve_target(self.path, site_root, data_root)
            if kind == "redirect" and isinstance(target, str):
                self.send_response(302)
                self.send_header("Location", target)
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                return
            if kind != "file" or not isinstance(target, Path):
                body = b"404 Not Found\n"
                self.send_response(404)
                self.send_header("Content-Type", "text/plain; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                if send_body:
                    self.wfile.write(body)
                return

            try:
                data = target.read_bytes()
            except OSError:
                self.send_error(500, "Failed to read file")
                return
            self.send_response(200)
            self.send_header("Content-Type", content_type_for(target))
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            if send_body:
                self.wfile.write(data)

        def do_GET(self) -> None:
            self._handle(send_body=True)

        def do_HEAD(self) -> None:
            self._handle(send_body=False)

    return http.server.ThreadingHTTPServer((host, port), MetricsPreviewHandler)


def cmd_serve(args: argparse.Namespace) -> int:
    """Serves `site/` and staging `data/` locally for preview."""
    site_dir = args.site if args.site is not None else (args.site_repo / "site")
    data_dir = args.data
    if not site_dir.is_dir():
        print(f"site directory not found: {site_dir}")
        print("Pass --site-repo DIR or --site DIR pointing to the machopo.org site checkout.")
        return 1
    server = create_serve_server(site_dir, data_dir, host=args.host, port=args.port)
    actual_host, actual_port = server.server_address[:2]
    base_url = f"http://{actual_host}:{actual_port}"
    print(f"Serving {site_dir}")
    print(f"Data:   {data_dir} -> /data/")
    print(f"Open:   {base_url}/")
    print(f"        {base_url}/wpt/")
    print(f"        {base_url}/benchmarks/")
    print("Press Ctrl+C to stop.", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


def parse_github_repo(remote_url: str) -> str | None:
    """Extracts `owner/repo` from a GitHub SSH or HTTPS remote URL."""
    url = remote_url.strip()
    patterns = (
        r"^git@github\.com:([^/\s]+/[^/\s]+?)(?:\.git)?/?$",
        r"^ssh://git@github\.com/([^/\s]+/[^/\s]+?)(?:\.git)?/?$",
        r"^https?://github\.com/([^/\s]+/[^/\s]+?)(?:\.git)?/?$",
    )
    for pat in patterns:
        m = re.match(pat, url)
        if m:
            return m.group(1)
    return None


def merge_wpt_history(
    existing: dict[str, Any] | None,
    staging_history: dict[str, Any] | None,
    staging_latest: dict[str, Any] | None,
) -> dict[str, Any]:
    """Merges WPT history runs deduplicated by `run.id`, ordered chronologically."""
    by_id: dict[str, dict[str, Any]] = {}
    if existing:
        for run in existing.get("runs") or []:
            if isinstance(run, dict) and run.get("id"):
                by_id[str(run["id"])] = run
    incoming: list[dict[str, Any]] = []
    if staging_history and isinstance(staging_history.get("runs"), list):
        incoming.extend(r for r in staging_history["runs"] if isinstance(r, dict) and r.get("id"))
    if staging_latest and isinstance(staging_latest.get("run"), dict) and staging_latest["run"].get("id"):
        incoming.append(staging_latest["run"])
    for run in incoming:
        by_id[str(run["id"])] = run
    runs = sorted(by_id.values(), key=lambda r: (str(r.get("timestamp", "")), str(r.get("id", ""))))
    return {"schema_version": SCHEMA_VERSION, "runs": runs}


def merge_bench_history(
    existing: dict[str, Any] | None,
    staging_history: dict[str, Any] | None,
) -> dict[str, Any]:
    """Merges Speedometer history runs deduplicated by `run.id` and machine metadata."""
    machines: dict[str, dict[str, str]] = {}
    by_id: dict[str, dict[str, Any]] = {}
    for src in (existing, staging_history):
        if not src:
            continue
        for mid, info in (src.get("machines") or {}).items():
            machines[mid] = info
        for run in src.get("runs") or []:
            if isinstance(run, dict) and run.get("id"):
                by_id[str(run["id"])] = run
    runs = sorted(by_id.values(), key=lambda r: (str(r.get("timestamp", "")), str(r.get("id", ""))))
    return {
        "schema_version": SCHEMA_VERSION,
        "machines": dict(sorted(machines.items())),
        "runs": runs,
    }


def merge_bench_latest(
    existing: dict[str, Any] | None,
    staging_latest: dict[str, Any],
) -> dict[str, Any]:
    """Merges Speedometer `latest.json` across machines without clobbering other hardware."""
    machines: dict[str, dict[str, str]] = {}
    by_machine: dict[str, dict[str, Any]] = {}
    if existing:
        machines.update(existing.get("machines") or {})
        by_machine.update(existing.get("by_machine") or {})
    machines.update(staging_latest.get("machines") or {})
    by_machine.update(staging_latest.get("by_machine") or {})
    default_machine = staging_latest.get("default_machine") or (existing.get("default_machine") if existing else None)
    return {
        "schema_version": SCHEMA_VERSION,
        "default_machine": default_machine,
        "machines": dict(sorted(machines.items())),
        "by_machine": dict(sorted(by_machine.items())),
    }


def build_wpt_details_tarball(staging_dir: Path, tarball_path: Path) -> int:
    """Packs heavy WPT artifacts (`tree.json`, `diff.json`, `dirs/**`) relative
    to `data/wpt/` into a deterministic gzipped tarball for the `latest` Release.
    Returns the number of archived files (0 if none exist)."""
    wpt_dir = staging_dir / "data" / "wpt"
    files: list[tuple[Path, str]] = []
    for name in ("tree.json", "diff.json"):
        candidate = wpt_dir / name
        if candidate.is_file():
            files.append((candidate, name))
    dirs_root = wpt_dir / "dirs"
    if dirs_root.is_dir():
        for shard in sorted(dirs_root.rglob("*.json")):
            if shard.is_file():
                arcname = "dirs/" + shard.relative_to(dirs_root).as_posix()
                files.append((shard, arcname))
    if not files:
        return 0
    tarball_path.parent.mkdir(parents=True, exist_ok=True)
    with open(tarball_path, "wb") as raw_fh:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw_fh, mtime=0) as gz:
            with tarfile.open(fileobj=gz, mode="w") as tar:
                for src, arcname in files:
                    info = tar.gettarinfo(str(src), arcname=arcname)
                    info.mtime = 0
                    info.uid = 0
                    info.gid = 0
                    info.uname = ""
                    info.gname = ""
                    with open(src, "rb") as fh:
                        tar.addfile(info, fh)
    return len(files)


def _run_git(repo: Path, args: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True)
    if check and proc.returncode != 0:
        detail = (proc.stderr or proc.stdout).strip()
        raise RuntimeError(f"git {' '.join(args)} failed (rc={proc.returncode}): {detail}")
    return proc


def upload_release_assets(
    gh_bin: str,
    gh_repo: str,
    tag: str,
    assets: list[Path],
) -> str:
    """Uploads `assets` to rolling release `tag` on `gh_repo` (`--clobber`),
    creating a prerelease first if the tag does not yet exist. Returns `"created"`
    or `"uploaded"`."""
    if not assets:
        raise ValueError("assets must not be empty")
    asset_args = [str(p) for p in assets]
    view = subprocess.run(
        [gh_bin, "release", "view", tag, "--repo", gh_repo],
        capture_output=True,
        text=True,
    )
    if view.returncode == 0:
        cmd = [gh_bin, "release", "upload", tag, *asset_args, "--repo", gh_repo, "--clobber"]
        action = "uploaded"
    else:
        cmd = [
            gh_bin,
            "release",
            "create",
            tag,
            *asset_args,
            "--repo",
            gh_repo,
            "--prerelease",
            "--title",
            "Latest metrics snapshot",
            "--notes",
            "Rolling snapshot of full WPT tree, sharded file/subtest details, and previous-run index.",
        ]
        action = "created"
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0:
        detail = (res.stderr or res.stdout).strip()
        raise RuntimeError(f"{' '.join(cmd[:4])} failed (rc={res.returncode}): {detail}")
    return action


def _read_optional_json(path: Path) -> dict[str, Any] | None:
    if not path.is_file():
        return None
    return json.loads(path.read_text(encoding="utf-8"))


def publish_metrics(
    *,
    staging_dir: Path,
    site_repo: Path,
    branch: str = "main",
    remote: str = "origin",
    release_tag: str = "latest",
    gh_repo: str | None = None,
    gh_bin: str = "gh",
    no_push: bool = False,
    skip_release: bool = False,
    dry_run: bool = False,
) -> dict[str, Any]:
    """Publishes lightweight metrics JSON/Markdown from `staging_dir` into
    `site_repo/data/` (git `main`) and rolls heavy WPT detail artifacts into
    the `latest` GitHub Release."""
    staging_wpt = staging_dir / "data" / "wpt"
    staging_bench = staging_dir / "data" / "benchmarks"
    has_wpt = (staging_wpt / "latest.json").is_file()
    has_bench = (staging_bench / "latest.json").is_file()
    if not has_wpt and not has_bench:
        raise ValueError(
            f"no staged metrics found under {staging_dir} "
            "(expected data/wpt/latest.json or data/benchmarks/latest.json)"
        )

    if not (site_repo / ".git").exists():
        raise ValueError(f"site repo is not a git checkout: {site_repo}")

    current_branch = _run_git(site_repo, ["rev-parse", "--abbrev-ref", "HEAD"]).stdout.strip()
    if current_branch != branch:
        raise RuntimeError(f"site repo {site_repo} is on branch {current_branch!r}, expected {branch!r}")

    dirty = _run_git(site_repo, ["status", "--porcelain"]).stdout.strip()
    if dirty:
        raise RuntimeError(f"site repo {site_repo} has uncommitted changes; commit or stash them before publishing")

    remote_url = ""
    remote_proc = _run_git(site_repo, ["remote", "get-url", remote], check=False)
    if remote_proc.returncode == 0:
        remote_url = remote_proc.stdout.strip()

    resolved_gh_repo = gh_repo or (parse_github_repo(remote_url) if remote_url else None)

    has_wpt_details = has_wpt and (
        (staging_wpt / "tree.json").is_file()
        or (staging_wpt / "diff.json").is_file()
        or ((staging_wpt / "dirs").is_dir() and any((staging_wpt / "dirs").rglob("*.json")))
    )
    will_upload_release = has_wpt_details and not skip_release and not no_push

    if will_upload_release and not resolved_gh_repo:
        raise RuntimeError(
            f"cannot infer GitHub repo from remote {remote!r} ({remote_url!r}); pass --gh-repo OWNER/REPO or --skip-release"
        )

    summary: dict[str, Any] = {
        "wpt_published": has_wpt,
        "bench_published": has_bench,
        "committed": False,
        "pushed": False,
        "release_action": None,
        "tarball_files": 0,
        "gh_repo": resolved_gh_repo,
        "dry_run": dry_run,
    }

    if dry_run:
        return summary

    remote_has_branch = False
    if not no_push and remote_url:
        ls_remote = _run_git(site_repo, ["ls-remote", "--heads", remote, branch], check=False)
        if ls_remote.returncode == 0 and ls_remote.stdout.strip():
            remote_has_branch = True
            _run_git(site_repo, ["pull", "--rebase", remote, branch])

    commit_parts: list[str] = []

    if has_wpt:
        dst_wpt = site_repo / "data" / "wpt"
        dst_wpt.mkdir(parents=True, exist_ok=True)
        wpt_latest = json.loads((staging_wpt / "latest.json").read_text(encoding="utf-8"))
        wpt_hist_staging = _read_optional_json(staging_wpt / "history.json")
        wpt_hist_existing = _read_optional_json(dst_wpt / "history.json")
        merged_wpt_hist = merge_wpt_history(wpt_hist_existing, wpt_hist_staging, wpt_latest)
        write_json(dst_wpt / "history.json", merged_wpt_hist)
        shutil.copyfile(staging_wpt / "latest.json", dst_wpt / "latest.json")
        if (staging_wpt / "latest.md").is_file():
            shutil.copyfile(staging_wpt / "latest.md", dst_wpt / "latest.md")
        rev = str((wpt_latest.get("run") or {}).get("machopo_rev", "unknown"))[:8]
        commit_parts.append(f"WPT {rev}")

    if has_bench:
        dst_bench = site_repo / "data" / "benchmarks"
        dst_bench.mkdir(parents=True, exist_ok=True)
        bench_latest = json.loads((staging_bench / "latest.json").read_text(encoding="utf-8"))
        bench_hist_staging = _read_optional_json(staging_bench / "history.json")
        bench_hist_existing = _read_optional_json(dst_bench / "history.json")
        bench_latest_existing = _read_optional_json(dst_bench / "latest.json")
        write_json(dst_bench / "history.json", merge_bench_history(bench_hist_existing, bench_hist_staging))
        write_json(dst_bench / "latest.json", merge_bench_latest(bench_latest_existing, bench_latest))
        if (staging_bench / "latest.md").is_file():
            shutil.copyfile(staging_bench / "latest.md", dst_bench / "latest.md")
        default_m = bench_latest.get("default_machine")
        entry = (bench_latest.get("by_machine") or {}).get(default_m or "", {})
        rev = str(entry.get("machopo_rev", "unknown"))[:8]
        commit_parts.append(f"Speedometer {rev}")

    # Stage only `data/` so hand-edited files under `site/` are never touched.
    _run_git(site_repo, ["add", "--", "data"])
    diff_cached = _run_git(site_repo, ["diff", "--cached", "--quiet"], check=False)
    if diff_cached.returncode != 0:
        msg = f"Update metrics data ({', '.join(commit_parts)})"
        _run_git(site_repo, ["commit", "-m", msg])
        summary["committed"] = True

    def do_upload_release() -> None:
        assert resolved_gh_repo is not None
        with tempfile.TemporaryDirectory() as tmp:
            tarball = Path(tmp) / "wpt-details-latest.tar.gz"
            count = build_wpt_details_tarball(staging_dir, tarball)
            summary["tarball_files"] = count
            assets = [tarball]
            prev_status = staging_dir / "wpt-prev-status.json.gz"
            if prev_status.is_file():
                assets.append(prev_status)
            summary["release_action"] = upload_release_assets(gh_bin, resolved_gh_repo, release_tag, assets)

    # Upload Release assets BEFORE pushing `main` whenever the remote already
    # has commits, so GitHub Actions `deploy.yml` triggered by the push always
    # fetches the matching WPT tarball instead of racing with the upload. On a
    # brand-new empty remote repo, push `main` first so the Release tag has a
    # target commit.
    if will_upload_release and remote_has_branch:
        do_upload_release()

    if not no_push:
        if not remote_url:
            raise RuntimeError(f"site repo {site_repo} has no remote {remote!r}; pass --no-push for local-only commits")
        _run_git(site_repo, ["push", "-u", remote, branch])
        summary["pushed"] = True

    if will_upload_release and not remote_has_branch:
        do_upload_release()

    return summary


def cmd_publish(args: argparse.Namespace) -> int:
    """Publishes staged metrics into the `machopo.org` checkout and rolling Release."""
    try:
        res = publish_metrics(
            staging_dir=args.staging,
            site_repo=args.site_repo,
            branch=args.branch,
            remote=args.remote,
            release_tag=args.release_tag,
            gh_repo=args.gh_repo,
            gh_bin=args.gh_bin,
            no_push=args.no_push,
            skip_release=args.skip_release,
            dry_run=args.dry_run,
        )
    except (ValueError, RuntimeError, OSError) as err:
        print(f"publish failed: {err}")
        return 1

    mode = "dry-run" if res["dry_run"] else "done"
    print(
        f"Publish ({mode}): wpt={res['wpt_published']} benchmarks={res['bench_published']} "
        f"committed={res['committed']} pushed={res['pushed']} "
        f"release={res['release_action'] or 'skipped'} "
        f"(tarball_files={res['tarball_files']}, gh_repo={res['gh_repo'] or 'none'})"
    )
    return 0


def chunk_arg(value: str) -> tuple[int, int]:
    try:
        this, total = (int(part) for part in value.split("/"))
    except ValueError:
        raise argparse.ArgumentTypeError(f"{value!r} is not I/N") from None
    if not 1 <= this <= total:
        raise argparse.ArgumentTypeError(f"{value!r}: I must be between 1 and N")
    return this, total


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    full = sub.add_parser("wpt-full", help="run full WPT coverage sweep in resumable chunks and aggregate")
    full.add_argument("tests", nargs="*", help="optional WPT paths to run a scoped sweep instead of full WPT")
    full.add_argument("--profile", default="release", help="cargo profile (default: release)")
    full.add_argument("--no-build", action="store_true", help="use already-built binaries without running cargo")
    full.add_argument("--single-process", action="store_true", help="run renderers inside the browser process")
    full.add_argument("--no-sync", action="store_true", help="skip syncing ../third_party before running")
    full.add_argument("--chunks", type=int, default=None, help=f"number of sequential chunks (default: {DEFAULT_CHUNKS} full, 1 subset)")
    full.add_argument("--chunk", type=chunk_arg, help="run only chunk I/N and skip aggregation")
    full.add_argument("--resume", action="store_true", help="skip chunks already completed for the current commits")
    full.add_argument("--processes", type=int, help="wptrunner worker processes (default: GPU-based)")
    full.add_argument("--timeout-multiplier", type=float, default=1.0, help="wptrunner timeout multiplier (default: 1.0)")
    full.add_argument("--exclude-file", type=Path, default=DEFAULT_EXCLUDE_FILE, help="exclude list with # reasons")
    full.add_argument("--work-dir", type=Path, default=None, help="directory for chunk reports and metadata")
    full.add_argument("--out", type=Path, default=None, help="staging directory for metrics outputs")
    full.add_argument("--prev", type=Path, default=None, help="previous wpt-prev-status.json.gz for diffing")
    full.add_argument("--history", type=Path, default=None, help="existing history.json to append to")
    full.add_argument("--machine", help="machine identifier recorded in metadata")
    full.add_argument("--skip-aggregate", action="store_true", help="stop after chunk runs without aggregating")
    full.set_defaults(func=cmd_wpt_full)

    agg = sub.add_parser("wpt-aggregate", help="aggregate existing wptreport.json files into site metrics data")
    agg.add_argument("reports", nargs="+", help="one or more wptreport.json files")
    agg.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST, help="path to WPT MANIFEST.json")
    agg.add_argument("--include-file", type=Path, default=DEFAULT_INCLUDE_FILE, help="path to tests/wpt/include.txt")
    agg.add_argument("--metadata-dir", type=Path, default=DEFAULT_METADATA_DIR, help="path to tests/wpt/metadata")
    agg.add_argument("--out", type=Path, default=DEFAULT_STAGING, help="output directory for metrics data")
    agg.add_argument("--prev", type=Path, default=None, help="previous wpt-prev-status.json.gz for diffing")
    agg.add_argument("--history", type=Path, default=None, help="existing history.json to append to")
    agg.add_argument("--machopo-rev", help="machopo commit hash (default: git HEAD)")
    agg.add_argument("--wpt-rev", help="WPT commit hash (default: ../third_party/wpt HEAD)")
    agg.add_argument("--machine", help="machine identifier")
    agg.add_argument("--profile", default="release", help="build profile label (default: release)")
    agg.add_argument("--scope-prefix", action="append", default=[], help="restrict manifest denominator to prefix")
    agg.set_defaults(func=cmd_wpt_aggregate)

    bench = sub.add_parser("bench-export", help="export Speedometer 3.1 runs into metrics JSON and Markdown")
    bench.add_argument("--machopo-runs", type=Path, default=DEFAULT_MACHOPO_RUNS, help="path to machopo-runs.json")
    bench.add_argument("--chrome-runs", type=Path, default=DEFAULT_CHROME_RUNS, help="path to chrome-runs.json")
    bench.add_argument("--out", type=Path, default=DEFAULT_STAGING, help="output staging directory")
    bench.add_argument("--history", type=Path, default=None, help="existing benchmarks history.json to append to")
    bench.add_argument("--latest", type=Path, default=None, help="existing benchmarks latest.json to merge machines into")
    bench.add_argument("--machine", help="explicit machine_id (default: normalized from os + cpu + gpu)")
    bench.add_argument("--machine-label", help="display label for the machine")
    bench.add_argument("--drift-threshold", type=float, default=DEFAULT_DRIFT_THRESHOLD, help="Chrome drift alert threshold (default: 0.05)")
    bench.add_argument("--regression-threshold", type=float, default=DEFAULT_REGRESSION_THRESHOLD, help="suite regression alert threshold (default: 0.05)")
    bench.set_defaults(func=cmd_bench_export)

    serve = sub.add_parser("serve", help="preview the static site with local staging data")
    serve.add_argument("--site-repo", type=Path, default=DEFAULT_SITE_REPO, help=f"path to machopo.org checkout (default: {DEFAULT_SITE_REPO})")
    serve.add_argument("--site", type=Path, default=None, help="override static site directory (default: <site-repo>/site)")
    serve.add_argument("--data", type=Path, default=DEFAULT_SERVE_DATA_DIR, help=f"data directory mounted at /data/ (default: {DEFAULT_SERVE_DATA_DIR})")
    serve.add_argument("--host", default="127.0.0.1", help="bind address (default: 127.0.0.1)")
    serve.add_argument("--port", type=int, default=8080, help="bind port (default: 8080)")
    serve.set_defaults(func=cmd_serve)

    pub = sub.add_parser("publish", help="publish lightweight data to machopo.org main and WPT details to its latest Release")
    pub.add_argument("--staging", type=Path, default=DEFAULT_STAGING, help=f"staging directory (default: {DEFAULT_STAGING})")
    pub.add_argument("--site-repo", type=Path, default=DEFAULT_SITE_REPO, help=f"path to machopo.org checkout (default: {DEFAULT_SITE_REPO})")
    pub.add_argument("--branch", default="main", help="target git branch in site repo (default: main)")
    pub.add_argument("--remote", default="origin", help="git remote name in site repo (default: origin)")
    pub.add_argument("--release-tag", default="latest", help="rolling GitHub Release tag (default: latest)")
    pub.add_argument("--gh-repo", default=None, help="GitHub OWNER/REPO for gh release upload (default: parsed from remote URL)")
    pub.add_argument("--gh-bin", default="gh", help="path to gh CLI binary (default: gh)")
    pub.add_argument("--no-push", action="store_true", help="merge and commit locally without git pull/push or gh release upload")
    pub.add_argument("--skip-release", action="store_true", help="push git data/ without uploading Release assets")
    pub.add_argument("--dry-run", action="store_true", help="validate repo and staging inputs without making changes")
    pub.set_defaults(func=cmd_publish)

    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())

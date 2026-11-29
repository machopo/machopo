#!/usr/bin/env python3
"""Full WPT coverage sweeps and dashboard data aggregation:

    python3 scripts/dashboard.py wpt-full [TEST ...] [--profile NAME] [--chunks N] [--resume]
    python3 scripts/dashboard.py wpt-aggregate REPORT [REPORT ...] --manifest FILE [--out DIR]

`wpt-full` runs the entire upstream WPT checkout (`testharness`, `reftest`,
`crashtest`) without `.ini` expectations, with unexpected-result restarts and
reftest screenshots disabled, split into resumable chunks by test hash. Once all
chunks finish, it aggregates them into the static dashboard's JSON and Markdown
outputs under `target/dashboard/staging/` (`All WPT` and `Enrolled` views,
directory tree, sharded per-file/subtest details, and regression / enroll
candidate detection).

Standard library only. Exits non-zero on failure.
"""

from __future__ import annotations

import argparse
import datetime
import gzip
import importlib.util
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
WPT = ROOT.parent / "third_party" / "wpt"
WPTRUNNER = ROOT / "target" / "wptrunner"
DASHBOARD_TARGET = ROOT / "target" / "dashboard"
DEFAULT_STAGING = DASHBOARD_TARGET / "staging"
DEFAULT_CHUNKS_DIR = DASHBOARD_TARGET / "wpt-full" / "chunks"
DEFAULT_SUBSET_DIR = DASHBOARD_TARGET / "wpt-full" / "subset"
DEFAULT_INCLUDE_FILE = ROOT / "tests" / "wpt" / "include.txt"
DEFAULT_METADATA_DIR = ROOT / "tests" / "wpt" / "metadata"
DEFAULT_EXCLUDE_FILE = ROOT / "tests" / "wpt" / "full-exclude.txt"
DEFAULT_MANIFEST = WPTRUNNER / "MANIFEST.json"
DEFAULT_PREV_STATUS = DEFAULT_STAGING / "wpt-prev-status.json.gz"

SCHEMA_VERSION = 1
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
SUMMARY_DIFF_LIMIT = 50
ENROLL_MIN_FILES = 5
ENROLL_FILE_PASS_RATE = 0.70
ENROLL_SUBTEST_PASS_RATE = 0.80
DEFAULT_CHUNKS = 8

EXE = ".exe" if sys.platform == "win32" else ""

_TEST_PY = None
_CI_PY = None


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
) -> tuple[dict[str, list[dict[str, Any]]], dict[str, list[str]]]:
    """Splits file records into shards under `data/wpt/dirs/<shard>.json`.

    Top-level directories with more than `limit` test entries are split by
    their second-level subdirectory (`<top>/<sub2>`) so every shard stays small.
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
        if len(items) <= limit:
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
) -> dict[str, Any]:
    """Aggregates one or more `wptreport.json` files against `MANIFEST.json`,
    `include.txt`, and `metadata/` into static dashboard outputs under `out_dir`."""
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

    shards, dir_shards = shard_records(records, limit=shard_limit)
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


def cmd_wpt_full(args: argparse.Namespace) -> int:
    """Runs full (or scoped) WPT coverage sweeps in resumable chunks and
    aggregates the results into `target/dashboard/staging/`."""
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

        cmd = [
            str(python),
            "-m",
            "wptrunner_machopo.run",
            "--wpt", str(WPT),
            "--out", str(chunk_out),
            "--metadata", str(empty_metadata),
            "--manifest", str(DEFAULT_MANIFEST),
            "--machopo", str(machopo_bin),
            "--machopodriver", str(driver_bin),
            "--no-restart-on-unexpected",
            "--no-fail-on-unexpected",
            "--reftest-screenshot", "none",
            "--timeout-multiplier", str(args.timeout_multiplier),
            *processes_args,
        ]
        for prefix in excludes:
            cmd += ["--exclude", prefix]
        if total_chunks > 1:
            cmd += ["--this-chunk", str(idx), "--total-chunks", str(total_chunks), "--chunk-type", "hash"]
        if args.tests:
            cmd += [test_py.wptrunner_include(t, test_py.WPT_ROOT) for t in args.tests]
        cmd += ["--test-types", *FULL_TEST_TYPES]

        print(f"chunk {idx}/{total_chunks}: running ({args.profile} profile)...", flush=True)
        start = time.monotonic()
        rc = subprocess.run(cmd, cwd=WPTRUNNER, env=env).returncode
        elapsed = time.monotonic() - start

        if not test_py.checkout_untouched():
            return 1

        raw_log = chunk_out / "raw.log"
        chunk_report = chunk_out / "wptreport.json"
        ended = raw_log.is_file() and test_py.run_ended(raw_log)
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

    out_dir = args.out if args.out is not None else (DASHBOARD_TARGET / "staging-subset" if is_subset else DEFAULT_STAGING)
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
    full.add_argument("--out", type=Path, default=None, help="staging directory for dashboard outputs")
    full.add_argument("--prev", type=Path, default=None, help="previous wpt-prev-status.json.gz for diffing")
    full.add_argument("--history", type=Path, default=None, help="existing history.json to append to")
    full.add_argument("--machine", help="machine identifier recorded in metadata")
    full.add_argument("--skip-aggregate", action="store_true", help="stop after chunk runs without aggregating")
    full.set_defaults(func=cmd_wpt_full)

    agg = sub.add_parser("wpt-aggregate", help="aggregate existing wptreport.json files into dashboard data")
    agg.add_argument("reports", nargs="+", help="one or more wptreport.json files")
    agg.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST, help="path to WPT MANIFEST.json")
    agg.add_argument("--include-file", type=Path, default=DEFAULT_INCLUDE_FILE, help="path to tests/wpt/include.txt")
    agg.add_argument("--metadata-dir", type=Path, default=DEFAULT_METADATA_DIR, help="path to tests/wpt/metadata")
    agg.add_argument("--out", type=Path, default=DEFAULT_STAGING, help="output directory for dashboard data")
    agg.add_argument("--prev", type=Path, default=None, help="previous wpt-prev-status.json.gz for diffing")
    agg.add_argument("--history", type=Path, default=None, help="existing history.json to append to")
    agg.add_argument("--machopo-rev", help="machopo commit hash (default: git HEAD)")
    agg.add_argument("--wpt-rev", help="WPT commit hash (default: ../third_party/wpt HEAD)")
    agg.add_argument("--machine", help="machine identifier")
    agg.add_argument("--profile", default="release", help="build profile label (default: release)")
    agg.add_argument("--scope-prefix", action="append", default=[], help="restrict manifest denominator to prefix")
    agg.set_defaults(func=cmd_wpt_aggregate)

    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())

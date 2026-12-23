#!/usr/bin/env python3
"""`bench.py video`: whether a video plays on whatever its page does, and
what it costs.

A player that stands in for a decoder's (it writes pictures of one color as
fast as they are taken, ten ahead) shows five seconds of a video, 1080p at
60 pictures a second or 4K at 30, through a renderer's compositor and Viz
with this computer's GPU, for a display of 60 refreshes a second: `shell`'s
ignored test `videos::bench_video`, of the `perf` profile, all in one
process, once for each case. The page is still or scrolls; nothing
stops, or its main thread or its compositor thread does for three seconds.

The report (`target/bench/video/video.md`, and `video.json`) has the
pictures nobody saw, those a refresh or more late, and the CPU time of the
process for each second of the video, less that of the same page with a
small video paused. Each is the median of `--runs` runs; the pictures' most
is there too.

Standard library only.
"""

from __future__ import annotations

import ctypes
import json
import os
import statistics
import subprocess
import sys
from datetime import date
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "calls"))
from calls import test_binary  # noqa: E402
from common import ROOT  # noqa: E402

RESULTS = ROOT / "target" / "bench" / "video"

VIDEOS = ("1080p60", "4k30")
PAGES = ("still", "scrolls")
STOPS = ("nothing", "main", "compositor")
CASES = [f"{video}-{page}-{stops}" for video in VIDEOS for page in PAGES for stops in STOPS]

# How long each video is (`MEASURED` in the test).
SECONDS = 5

LINE = "bench_video: "


def without_video(case: str) -> str:
    """The case that is `case` but for its video."""
    return "-".join(["none", *case.split("-")[1:]])


def cpu_seconds(process: subprocess.Popen) -> float:
    """Waits for `process` to end: the CPU time it took."""
    if sys.platform != "win32":
        _, status, usage = os.wait4(process.pid, 0)
        process.returncode = os.waitstatus_to_exitcode(status)
        return usage.ru_utime + usage.ru_stime
    process.wait()
    times = [ctypes.c_uint64() for _ in range(4)]
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.GetProcessTimes.argtypes = [ctypes.c_void_p, *[ctypes.POINTER(ctypes.c_uint64)] * 4]
    if not kernel32.GetProcessTimes(int(process._handle), *map(ctypes.byref, times)):
        raise ctypes.WinError(ctypes.get_last_error())
    _, _, kernel, user = times
    return (kernel.value + user.value) / 1e7


def parse(output: str) -> dict | None:
    """What the test says of its video, if it had one: its pictures, the
    numbers of those never seen, and how many were late."""
    for line in output.splitlines():
        # The harness writes the test's name before its first line.
        _, found, counts = line.partition(LINE)
        if found:
            return json.loads(counts)
    return None


def run_once(binary: Path, case: str) -> dict:
    log = RESULTS / f"{case}.log"
    with log.open("w", encoding="utf-8", newline="\n") as out:
        process = subprocess.Popen(
            [str(binary), "--ignored", "--exact", "videos::bench_video", "--nocapture"],
            cwd=ROOT, env={**os.environ, "MACHOPO_BENCH_VIDEO": case}, stdout=out, stderr=out)
        cpu = cpu_seconds(process)
    output = log.read_text(encoding="utf-8", errors="replace")
    counts = parse(output)
    if process.returncode != 0 or "1 passed" not in output or (counts is None) != case.startswith("none"):
        raise SystemExit(f"{case} failed:\n{output[-3000:]}")
    return {"cpu": cpu, **(counts or {})}


def summary(runs: dict[str, list[dict]]) -> dict[str, dict[str, float]]:
    """Each video's case: its pictures, the median and the most of those
    never seen and those late, and the CPU time per second of it, as a
    part of one CPU, past its page's."""
    cpu = {case: statistics.median(run["cpu"] for run in got) for case, got in runs.items()}
    results = {}
    for case, got in runs.items():
        if case.startswith("none"):
            continue
        unseen = [len(run["unseen"]) for run in got]
        late = [run["late"] for run in got]
        results[case] = {
            "pictures": got[0]["pictures"],
            "unseen": statistics.median(unseen), "unseen_most": max(unseen),
            "late": statistics.median(late), "late_most": max(late),
            "cpu": (cpu[case] - cpu[without_video(case)]) / SECONDS,
        }
    return results


def report(results: dict[str, dict[str, float]], runs: int, profile: str) -> str:
    lines = [
        f"# A video on a page ({date.today().isoformat()})",
        "",
        f"machopo's `{profile}` profile, {SECONDS} seconds of each video, a display of 60 refreshes a second; the "
        f"median of {runs} runs (the most of any in brackets). CPU: of one CPU, past the same page's with a video paused.",
        "",
        "| Video | Page | Stops for 3 s | Pictures | Never seen | Late | CPU |",
        "| --- | --- | --- | ---: | ---: | ---: | ---: |",
    ]
    for case, got in results.items():
        video, page, stops = case.split("-")
        lines.append(f"| {video} | {page} | {stops} | {got['pictures']} | {got['unseen']:g} ({got['unseen_most']}) | "
                     f"{got['late']:g} ({got['late_most']}) | {got['cpu']:.1%} |")
    return "\n".join(lines) + "\n"


def cmd_video(args) -> int:
    cases = args.cases.split(",") if args.cases else CASES
    for case in cases:
        if case not in CASES:
            print(f"no case {case}; the cases: {', '.join(CASES)}")
            return 2
    RESULTS.mkdir(parents=True, exist_ok=True)
    binary = test_binary("shell", args.profile)
    every = list(dict.fromkeys([*map(without_video, cases), *cases]))
    runs: dict[str, list[dict]] = {case: [] for case in every}
    # In turn, each case once a round: what drifts drifts alike for all.
    for n in range(args.runs):
        for case in every:
            runs[case].append(run_once(binary, case))
            print(f"{n + 1}/{args.runs} {case}: {runs[case][-1]}", flush=True)
    results = summary(runs)
    (RESULTS / "video.json").write_text(json.dumps({"runs": runs, "results": results}, indent=2),
                                        encoding="utf-8", newline="\n")
    text = report(results, args.runs, args.profile)
    (RESULTS / "video.md").write_text(text, encoding="utf-8", newline="\n")
    print(text)
    return 0

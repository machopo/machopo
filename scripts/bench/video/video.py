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
The pictures of a video named `gpu` (`1080p60gpu`) come as a decoder on the
GPU gives them: the player sends packets to one on Viz's side, which leaves
the pictures in textures there, four ahead, and nothing is copied. Each is
the same gray whatever is in the packet, so what it takes to decode isn't
measured. They come to be shown the same way, so nothing stops for them.

The report (`target/bench/video/video.md`, and `video.json`) has the
pictures nobody saw, those a refresh or more late, and the CPU time of the
process for each second of the video, less that of the same page with a
small video paused. Each is the median of `--runs` runs; the pictures' most
is there too.

With `--files`, those files in a `<video>` instead, muted, from their start to
their end, in machopo as it is run otherwise (`--window`: in a real window, on
the screen as it is): what is decoded, whose time its sound tells. Its trace
says when Viz drew another picture. The report (`files.md`, `files.json`) has
the pictures nobody saw, how often one stood longer than its time and the
longest of those, and the CPU time of all machopo's processes (not on macOS).
With `--on-cpu` no GPU decodes them.

Standard library only.
"""

from __future__ import annotations

import ctypes
import html
import json
import os
import statistics
import subprocess
import sys
import time
from datetime import date
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "calls"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "raster"))
import common  # noqa: E402
from raster import trace_now  # noqa: E402
from calls import test_binary  # noqa: E402
from common import ROOT  # noqa: E402

RESULTS = ROOT / "target" / "bench" / "video"

VIDEOS = ("1080p60", "4k30")
PAGES = ("still", "scrolls")
STOPS = ("nothing", "main", "compositor")
CASES = [f"{video}-{page}-{stops}" for video in VIDEOS for page in PAGES for stops in STOPS]
CASES += [f"{video}gpu-{page}-nothing" for video in VIDEOS for page in PAGES]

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


# A page that is one video.
PAGE = """<!DOCTYPE html>
<title>A video</title>
<style>body { margin: 0; background: black } video { display: block; width: 100vw; height: 100vh }</style>
<video src="%s" muted preload="auto"></video>
"""


def shown_at(trace: Path) -> list[int]:
    """When another picture was seen, ns: each time Viz told the renderer whose
    `trace` it is so, which it does as it has drawn it."""
    return sorted(at for _, at, _, _, name, *_ in common.perfetto_track_packets(trace)
                  if name == "Receive VideoFramesShown")


def of_file(times: list[int], start: int, rate: float) -> dict:
    """What was seen, `times` (`shown_at`), of a file of `rate` pictures a
    second that was played from `start` on, its first picture seen before:
    how many were, how many nobody saw between the second and the last of
    them, and after how many seconds one stood for how long, ms, that stood
    half as long again as it should."""
    times = [at for at in times if at >= start]
    if not times:
        raise SystemExit("nothing was seen, as its trace has it")
    stood = [(round((one - times[0]) / 1e9, 2), round((next_ - one) / 1e6, 1))
             for one, next_ in zip(times, times[1:]) if next_ - one > 1.5e9 / rate]
    unseen = round((times[-1] - times[0]) * rate / 1e9) + 1 - len(times)
    return {"seen": len(times) + 1, "unseen": max(0, unseen), "stood": stood}


def play_file(binary: Path, file: Path, rate: float, window: bool, on_cpu: bool) -> dict:
    """`file` played once by a machopo of its own."""
    page, trace = RESULTS / "file.html", RESULTS / "file.pftrace"
    page.write_text(PAGE % html.escape(file.as_uri()), encoding="utf-8", newline="\n")
    for old in [trace, *common.child_traces(trace)]:
        old.unlink(missing_ok=True)
    arguments = [str(binary), "--remote-debugging-pipe", *([] if window else ["--headless"]),
                 *(["--disable-accelerated-video-decode"] if on_cpu else [])]
    with (RESULTS / "file.log").open("w", encoding="utf-8", newline="\n") as log:
        process, to_browser, from_browser = common.start_with_pipe(
            arguments, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
            env={**os.environ, "MACHOPO_TRACE": str(trace)})
        machopo = common.CdpPipe(process, to_browser, from_browser)
        machopo.name = "machopo"
        try:
            session = machopo.navigate(page.as_uri())
            machopo.call("Machopo.waitForLoad", {}, timeout=60)

            def video(expression: str):
                return machopo.evaluate(f"(video => {expression})(document.querySelector('video'))", session)

            def until(expression: str, seconds: float) -> None:
                deadline = time.monotonic() + seconds
                while not video(expression):
                    if video("video.error") or time.monotonic() > deadline:
                        raise SystemExit(f"{file} isn't played: {RESULTS / 'file.log'}")
                    time.sleep(0.2)

            until("video.readyState == HTMLMediaElement.HAVE_ENOUGH_DATA", 30)
            # The window has come up by then, and its first picture.
            time.sleep(2)
            seconds = video("video.duration")
            before, start = common.process_tree_cpu(process.pid), trace_now()
            video("void video.play()")
            until("video.ended", seconds + 30)
            after = common.process_tree_cpu(process.pid)
        finally:
            machopo.close()
    traces = [shown_at(child) for child in common.child_traces(trace)]
    cpu = None if before is None or after is None else (after - before) / seconds
    return {**of_file(max(traces, key=len, default=[]), start, rate), "cpu": cpu}


def files_report(runs: dict[str, list[dict]], window: bool, on_cpu: bool) -> str:
    lines = [
        f"# Files in a `<video>` ({date.today().isoformat()})",
        "",
        f"machopo {'in a real window' if window else 'headless'}, decoding on "
        f"{'the CPU' if on_cpu else 'the GPU what it can'}; the median of the runs, and the most of any in "
        "brackets. Stood: how often a picture was seen half as long again as it should, and the longest. CPU: of one "
        "CPU, all of machopo's processes.",
        "",
        "| File | Runs | Seen | Never seen | Stood | Longest | CPU |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for file, got in runs.items():
        unseen, stood = [run["unseen"] for run in got], [len(run["stood"]) for run in got]
        longest = max((ms for run in got for _, ms in run["stood"]), default=None)
        cpu = [run["cpu"] for run in got if run["cpu"] is not None]
        lines.append(f"| {file} | {len(got)} | {statistics.median(run['seen'] for run in got):g} | {statistics.median(unseen):g} ({max(unseen)}) | "
                     f"{statistics.median(stood):g} ({max(stood)}) | {f'{longest:g} ms' if longest else '—'} | "
                     f"{f'{statistics.median(cpu):.0%}' if cpu else '—'} |")
    return "\n".join(lines) + "\n"


def play_files(args) -> int:
    files = [Path(file).resolve() for file in args.files]
    for file in files:
        if not file.is_file():
            print(f"no file {file}")
            return 2
    binary = common.machopo_binary(args.profile)
    runs: dict[str, list[dict]] = {file.name: [] for file in files}
    for n in range(args.runs):
        for file in files:
            runs[file.name].append(play_file(binary, file, args.rate, args.window, args.on_cpu))
            print(f"{n + 1}/{args.runs} {file.name}: {runs[file.name][-1]}", flush=True)
    (RESULTS / "files.json").write_text(json.dumps(runs, indent=2), encoding="utf-8", newline="\n")
    text = files_report(runs, args.window, args.on_cpu)
    (RESULTS / "files.md").write_text(text, encoding="utf-8", newline="\n")
    print(text)
    return 0


def cmd_video(args) -> int:
    cases = args.cases.split(",") if args.cases else CASES
    for case in cases:
        if case not in CASES:
            print(f"no case {case}; the cases: {', '.join(CASES)}")
            return 2
    RESULTS.mkdir(parents=True, exist_ok=True)
    if args.files:
        return play_files(args)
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

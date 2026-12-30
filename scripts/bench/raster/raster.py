#!/usr/bin/env python3
"""`bench.py raster`: how long machopo rasters its tiles while a page scrolls and
while its window is resized.

machopo runs a few pages (`PAGES`) one after the other: `machopo --remote-debugging-pipe`
(`--headless`, or a real window with `--window`), with `MACHOPO_TRACE` and the
compositor's debug log. On each page, once it has loaded, the tool scrolls
it (`SCROLL_STEPS` wheel events down) and then resizes the window (from
`WINDOW` down to `SMALLEST` and back, `RESIZE_STEPS` sizes each way). For
each phase it reads from the trace the compositor thread's
`TileManager::PrepareTiles` (the raster: machopo rasters a tile before the
frame that draws it, so a slow raster makes a long frame, not a missing
tile) and the `raster::playback` calls in it (on the raster threads,
`CompositorTileWorker1` and on, or the compositor thread itself), and the
renderer's main frames; and from the log, how many of the tiles rastered turned out to be
one color, and how many weren't rastered (nothing draws in them). The results go to `target/bench/raster/raster.md` (and
`raster.json`), the traces and logs next to them.

A second table says where a raster's time goes (`PARTS`: building the
scene, rendering its pixels, reading them for one color, and putting them on
the GPU, the write and the submit apart), and how many of the tiles rastered
a renderer that fills on the GPU could have drawn, with what kept the
others from it (the log's counts).

The raster on the compositor thread doesn't depend on which of Viz's
renderers draws the frames, so headless (no window shows up) measures it
the same, at the device scale factor `--scale` gives (default 2, a
high-DPI screen's: the raster's cost goes with the pixels; a real window
takes its screen's); frame intervals aren't reported: the wheel's events are answered
once the renderer has handled each, so frames come as fast as the events,
not as fast as machopo could draw them.

A third table is the browser's side of the same frames, and how long a
frame takes to the screen: what the browser's IO thread spends on each of
a renderer process's messages (`ChannelHost::OnMessage`; there is none
with the renderer in the browser's process), what Viz spends putting
tiles on the GPU and drawing, and, from the log, each frame's time from
the compositor's `frame submitted` to Viz's `frame arrived` and `frame
drawn` of the same token. On Linux a fourth table says what the
tiles took both processes together, whichever drew them
(`--gpu-raster`), and how much CPU time the threads that draw took, and
all of the renderer's and the GPU process's. The renderer is a process of
its own (machopo's default), whose trace is a file of its own beside the
browser's; with `--single-process` it is threads of the browser's;
`--binary` measures another build of machopo (an older commit's), and
`--name` keeps each run's results in a folder of its own.

Besides those pages, real sites (`SITES`), each from what it answered when
it was recorded (`replay.py`): `--record` records them, live, going
through the same phases; without it, those that have a recording are
measured from it, with no network. Every page runs `--runs` times, all of
them once and then again, and each number is the runs' median.

Standard library only (with `speedometer.py`'s pipe, server and trace
reader, and what `replay.py` needs).
"""

from __future__ import annotations

import base64
import json
import os
import re
import statistics
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable
from datetime import date, datetime
from pathlib import Path

# `replay.py`, and `speedometer.py`'s pipe, server and trace reading, from
# its folder beside this one.
sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parents[1] / "speedometer")]
import replay  # noqa: E402
import speedometer  # noqa: E402

RESULTS = speedometer.ROOT / "target" / "bench" / "raster"

# The pages: a long document with images, a short one with a stylesheet,
# and a modern site (Speedometer's NewsSite, served by `speedometer.Server`).
PAGES = {
    "gutenberg": ("file", "tests/sites/gutenberg-28885/pg28885-images.html"),
    "sqlite": ("file", "tests/sites/sqlite/about.html"),
    "newssite-next": ("speedometer", "/resources/newssite/news-next/dist/index.html"),
}

# Real sites, measured from a recording: text, tables and code; many
# pictures and advertisements; large pictures; gradients and moving canvases.
SITES = {
    "wikipedia": "https://en.wikipedia.org/wiki/Web_browser",
    "github": "https://github.com/rust-lang/rust",
    "mdn": "https://developer.mozilla.org/en-US/docs/Web/CSS/filter",
    "hackernews": "https://news.ycombinator.com/",
    "cnn": "https://www.cnn.com/",
    "apple": "https://www.apple.com/",
    "stripe": "https://stripe.com/",
    "youtube": "https://www.youtube.com/@YouTube/videos",
}

WINDOW = (1280, 800)
SMALLEST = (680, 500)
SCROLL_STEPS = 120
SCROLL_DELTA = 100
RESIZE_STEPS = 41
# Between two events: about a frame.
PAUSE = 0.016


def trace_now() -> int:
    """Now, in ns on the trace's clock (Perfetto's): CLOCK_UPTIME_RAW on
    macOS, CLOCK_BOOTTIME on Linux; elsewhere the monotonic clock
    (Windows': QueryPerformanceCounter, as Perfetto's there)."""
    if sys.platform == "darwin":
        return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)
    if sys.platform.startswith("linux"):
        return time.clock_gettime_ns(time.CLOCK_BOOTTIME)
    return time.monotonic_ns()


PREPARED = re.compile(r"^(?P<time>\d{4}-\d\d-\d\dT[\d:.]+Z)\s.*prepared tiles (?P<counts>.*)$")
COUNT = re.compile(r"(\w+)=(\d+)")
# What the log counts of the tiles a `PrepareTiles` rastered.
COUNTS = ("rastered", "solid", "skipped", "gpu", "patterns", "on_gpu")
# The parts of a tile's raster, each a span on the thread that rasters it:
# the playback (the scene built, then rendered), its pixels read for one
# color, and put on the GPU (Viz's write and submit, in the upload).
PARTS = ("raster::playback", "raster::scene", "raster::render", "TileManager::ScanTile", "TileManager::UploadTile",
         "SharedImage::Write", "SharedImage::CreateTexture", "SharedImage::WriteTexture", "SharedImage::BindGroups",
         "SharedImage::Submit")
ANSI = re.compile(r"\x1b\[[0-9;]*m")
# A frame on its way to the screen, in the log: submitted by the
# renderer's compositor (on its thread), then arrived at Viz and drawn,
# from the frame sink the browser bound that renderer to.
FRAME = re.compile(r"^(?P<time>\d{4}-\d\d-\d\dT[\d:.]+Z)\s+\w+\s+(?P<thread>\S+)\s.*"
                   r"frame (?P<what>submitted|arrived|drawn)(?P<fields>.*)$")
# The browser's own frame sink's client: its UI's frames, not a tab's.
BROWSER_CLIENT = 0
# The browser's threads and the GPU process's, as the trace has them on
# Linux and macOS (names cut to 15 bytes; `thread_slices` cuts Windows's
# whole names to them). Viz's GPU thread, which puts the tiles on the GPU
# and draws, is the browser's or the GPU process's; the GPU process's IO
# thread is named as a renderer's, whose threads have none of its spans.
GPU_MAIN_THREAD = "CrGpuMain"
IO_THREAD = "Chrome_IOThread"
GPU_IO_THREAD = "Chrome_ChildIOT"
# What the browser's side, or the GPU process's, does for a renderer's
# frames, each a span: with Viz in a GPU process, the renderer's frames
# reach it on the GPU process's IO thread, not the browser's.
BROWSER_PARTS = {
    IO_THREAD: ("ChannelHost::OnMessage",),
    GPU_IO_THREAD: ("FrameSinkChannel::OnMessage",),
    GPU_MAIN_THREAD: ("SharedImage::Write", "SharedImage::WriteTexture", "SharedImage::StageTexture",
                      "SharedImage::StageBuffer", "SharedImage::StageCopy", "SharedImage::StageUnmap",
                      "SharedImage::StageEncode", "SharedImage::CreateTexture", "SharedImage::BindGroups",
                      "SharedImage::Submit", "GpuRaster::Images", "GpuRaster::Draw", "CrGpuMain::DrawFrame"),
}


def page_url(kind: str, where: str, server: speedometer.Server) -> str:
    return (speedometer.ROOT / where).as_uri() if kind == "file" else server.url(where)


# The traces child processes wrote beside the browser's, as every tool
# reads them.
child_traces = speedometer.child_traces


def recording_of(site: str) -> Path:
    return replay.RECORDINGS / f"{site}.zip"


# Whose CPU time is told: the compositor thread, which rasters, and Viz's GPU
# thread; and all of a renderer's threads, and of the GPU process's.
COMPOSITOR_THREAD = "Compositor"
CPU_OF = (COMPOSITOR_THREAD, GPU_MAIN_THREAD, "renderer", "gpu")


# What `CrGpuMain` does for tiles: puts those drawn on a CPU on the GPU, and
# the images of the others, which it draws.
TILES_ON_GPU_MAIN = ("SharedImage::Write", "SharedImage::Submit", "GpuRaster::Images", "GpuRaster::Draw")


def process_clock(pid: int) -> int:
    """The CPU time of all of a process's threads, in ns, of those that have
    ended too (the clock `clock_getcpuclockid` gives on Linux)."""
    return time.clock_gettime_ns((~pid << 3) | 2)


def cpu_time(browser: int, proc: Path = Path("/proc"), clock: Callable[[int], int] = process_clock,
             ) -> dict[tuple[str, int], int]:
    """The CPU time so far, in ns, of `CPU_OF` in each process that `browser`
    started, by its pid: nothing where there is no `/proc`."""
    spent = {}
    for process in proc.glob("[0-9]*"):
        try:
            pid = int(process.name)
            arguments = (process / "cmdline").read_bytes().split(b"\0")
            parent = int((process / "stat").read_text().rpartition(")")[2].split()[1])
            kind = next((kind for kind in ("renderer", "gpu") if f"--type={kind}".encode() in arguments), None)
            if parent != browser or kind is None:
                continue
            spent[kind, pid] = clock(pid)
            draws = {"renderer": COMPOSITOR_THREAD, "gpu": GPU_MAIN_THREAD}[kind]
            for thread in (process / "task").iterdir():
                if (thread / "comm").read_text().strip() == draws:
                    spent[draws, pid] = int((thread / "schedstat").read_text().split()[0])
        except (OSError, ValueError, IndexError):
            # It ended meanwhile.
            continue
    return spent


def cpu_between(before: dict[tuple[str, int], int], after: dict[tuple[str, int], int]) -> dict[str, int]:
    """What `CPU_OF` spent between two `cpu_time`s: all a process spent that
    started since, nothing of one that has ended."""
    return {of: sum(ns - before.get((what, pid), 0) for (what, pid), ns in after.items() if what == of)
            for of in CPU_OF}


def run_page(binary: Path, url: str, folder: Path, name: str, window: bool, scale: float,
             raster_threads: int | None = None, single_process: bool = False, gpu_process: bool = True,
             pages: replay.PageServer | None = None, picture: Path | None = None,
             gpu_raster: str | None = None) -> dict:
    """`url` in machopo (with `--num-raster-threads raster_threads`, if given;
    the renderer threads of the browser's process if `single_process`, as
    Viz then; else Viz a GPU process of its own if `gpu_process`, threads
    of the browser's if not; its tiles drawn as `gpu_raster` says, if
    given), scrolled then resized: each phase's span, on the trace's clock
    and the wall clock (the log's), and what CPU time it took, and where its
    trace and log are. Every host is `pages`, if given; `picture` gets the page
    as it was before the phases."""
    trace = folder / f"{name}.pftrace"
    log_path = folder / f"{name}.log"
    for old in [trace, *child_traces(trace)]:
        old.unlink(missing_ok=True)
    env = {**os.environ, "MACHOPO_TRACE": str(trace), "RUST_LOG": "info,compositor=debug,viz=debug"}
    arguments = [str(binary), "--remote-debugging-pipe", *([] if window else ["--headless", "--scale", str(scale)]),
                 *(["--num-raster-threads", str(raster_threads)] if raster_threads else []),
                 *(["--single-process"] if single_process else
                   ["--gpu-process" if gpu_process else "--in-process-gpu"]),
                 *(["--gpu-raster", gpu_raster] if gpu_raster else []),
                 *(pages.switches() if pages else [])]
    phases = {}
    with open(log_path, "w", encoding="utf-8") as log:
        process, to_browser, from_browser = speedometer.start_with_pipe(
            arguments, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
        machopo = speedometer.CdpPipe(process, to_browser, from_browser)
        machopo.name = "machopo"
        try:
            bounds = {"width": WINDOW[0], "height": WINDOW[1]}
            machopo.call("Browser.setWindowBounds", {"windowId": 1, "bounds": bounds})
            session = machopo.navigate(url)
            machopo.call("Machopo.waitForLoad", {}, timeout=60)
            time.sleep(2)
            if picture:
                shot = machopo.call("Page.captureScreenshot", {"format": "png"}, session)
                picture.write_bytes(base64.b64decode(shot["data"]))

            def phase(label: str, steps) -> None:
                start, spent = (trace_now(), time.time()), cpu_time(process.pid)
                for step in steps:
                    step()
                    time.sleep(PAUSE)
                time.sleep(0.5)
                phases[label] = {"trace": (start[0], trace_now()), "wall": (start[1], time.time()),
                                 "cpu": cpu_between(spent, cpu_time(process.pid))}

            wheel = {"type": "mouseWheel", "x": WINDOW[0] // 2, "y": WINDOW[1] // 2, "deltaX": 0,
                     "deltaY": SCROLL_DELTA}
            phase("scroll", [lambda: machopo.call("Input.dispatchMouseEvent", wheel, session)] * SCROLL_STEPS)
            time.sleep(1)
            phase("resize", [lambda size=size: machopo.call("Browser.setWindowBounds", {
                "windowId": 1, "bounds": {"width": size[0], "height": size[1]}}) for size in resize_sizes()])
        finally:
            machopo.close()
    return {"trace": trace, "log": log_path, "phases": phases}


def resize_sizes() -> list[tuple[int, int]]:
    """The window's sizes, `WINDOW` to `SMALLEST` in `RESIZE_STEPS`, and
    back."""
    down = [(round(WINDOW[0] + (SMALLEST[0] - WINDOW[0]) * i / (RESIZE_STEPS - 1)),
             round(WINDOW[1] + (SMALLEST[1] - WINDOW[1]) * i / (RESIZE_STEPS - 1))) for i in range(RESIZE_STEPS)]
    return down + down[::-1]


def spans(slices: list[tuple[int, str | None]], names: set[str]) -> list[tuple[str, int, int]]:
    """The slices named `names` among a thread's begins and ends
    (`perfetto_slices`'), each `(name, start, end)`."""
    found, stack = [], []
    for time_, name in slices:
        if name is not None:
            stack.append((name, time_))
        elif stack:
            begun, start = stack.pop()
            if begun in names:
                found.append((begun, start, time_))
    return found


def summary(found: list[tuple[str, int, int]], name: str, window: tuple[int, int]) -> dict:
    """How many of `name` began in `window`, their total and longest (ms)."""
    lengths = [(end - start) / 1e6 for begun, start, end in found if begun == name and window[0] <= start <= window[1]]
    return {"count": len(lengths), "total_ms": round(sum(lengths), 1), "max_ms": round(max(lengths, default=0), 1)}


def tiles_in_log(text: str, window: tuple[float, float]) -> dict:
    """The tiles the compositor's debug log says it rastered in `window`
    (wall clock, seconds), how many of them were one color, and how many
    it didn't raster (nothing draws in them)."""
    counts = dict.fromkeys(COUNTS, 0)
    for line in ANSI.sub("", text).splitlines():
        found = PREPARED.match(line)
        if not found:
            continue
        at = log_time(found["time"])
        if window[0] <= at <= window[1]:
            for name, count in COUNT.findall(found["counts"]):
                if name in counts:
                    counts[name] += int(count)
    return counts


# The raster threads' names, `CompositorTileWorker1` and on, as the trace
# has them: cut to 15 bytes, the platforms' limit for a thread's name.
RASTER_THREAD = "CompositorTileW"


def raster_spans(trace: Path) -> dict[int, list[tuple[str, int, int]]]:
    """The `raster::playback` calls of each thread that rasters (the raster
    threads and the compositor thread), by its track: the raster threads
    share a name."""
    threads, events = speedometer.perfetto_track_events(trace)
    by_track: dict[int, list[tuple[int, str | None]]] = {}
    for track, time, _, kind, name, _ in sorted(events, key=lambda event: (event[0] or 0, event[1], event[2])):
        thread = threads.get(track, "")
        if kind in (1, 2) and (thread.startswith(RASTER_THREAD) or thread == "Compositor"):
            by_track.setdefault(track, []).append((time, name if kind == 1 else None))
    return {track: spans(found, set(PARTS)) for track, found in by_track.items()}


def log_time(text: str) -> float:
    return datetime.fromisoformat(text.replace("Z", "+00:00")).timestamp()


def frames_in_log(text: str) -> dict[str, list[tuple[float, int]]]:
    """The tab's frames the log tells of, each `(wall clock, token)`:
    submitted (the renderer's compositor's; the browser's UI's own are on
    another thread), and arrived at Viz and drawn (the sink that isn't the
    browser's own)."""
    found = {"submitted": [], "arrived": [], "drawn": []}
    for line in ANSI.sub("", text).splitlines():
        frame = FRAME.match(line)
        if not frame:
            continue
        fields = dict(COUNT.findall(frame["fields"]))
        if "frame_token" not in fields:
            continue
        if frame["what"] == "submitted":
            if frame["thread"] != "Compositor":
                continue
        elif int(fields.get("client_id", BROWSER_CLIENT)) == BROWSER_CLIENT:
            continue
        found[frame["what"]].append((log_time(frame["time"]), int(fields["frame_token"])))
    return found


def percentile(sorted_values: list[float], share: float) -> float:
    if not sorted_values:
        return 0.0
    return sorted_values[min(len(sorted_values) - 1, int(share * len(sorted_values)))]


def frame_latency(frames: dict[str, list[tuple[float, int]]], window: tuple[float, float]) -> dict:
    """Of the frames submitted in `window`: how long each took to arrive
    at Viz, and to be in what Viz drew (the first draw of that frame or a
    later one of its client's: a frame replaced before a draw was never on
    the screen itself). In ms."""
    arrived = {token: at for at, token in reversed(frames["arrived"])}
    drawn = frames["drawn"]
    to_viz, to_screen, at_draw = [], [], 0
    for at, token in frames["submitted"]:
        if not window[0] <= at <= window[1]:
            continue
        if token in arrived:
            to_viz.append((arrived[token] - at) * 1e3)
        while at_draw < len(drawn) and (drawn[at_draw][1] < token or drawn[at_draw][0] < at):
            at_draw += 1
        if at_draw < len(drawn):
            to_screen.append((drawn[at_draw][0] - at) * 1e3)
    to_viz.sort()
    to_screen.sort()

    def stats(values: list[float]) -> dict:
        return {"count": len(values), "median_ms": round(percentile(values, 0.5), 2),
                "p95_ms": round(percentile(values, 0.95), 2), "max_ms": round(max(values, default=0), 2)}

    return {"to_viz": stats(to_viz), "to_screen": stats(to_screen)}


def thread_slices(traces: list[Path]) -> dict[str, list[tuple[int, str | None]]]:
    """`perfetto_slices` of every process's trace together: a thread's
    name is one process's (the renderer's threads are in its own trace
    when it is a process of its own), cut to 15 bytes (`thread_name`)."""
    together: dict[str, list[tuple[int, str | None]]] = {}
    for trace in traces:
        for thread, slices in speedometer.perfetto_slices(trace).items():
            together.setdefault(thread_name(thread), []).extend(slices)
    return together


def thread_name(name: str) -> str:
    """A thread's `name` as the trace has it on Linux and macOS, cut to 15
    bytes: Windows keeps the whole of it (`VizCompositorThread`)."""
    return name.encode("utf-8")[:15].decode("utf-8", errors="ignore")


def analyze(run: dict) -> dict:
    """Each phase of a page's run: the compositor thread's `PrepareTiles`,
    the `raster::playback` calls (theirs and the raster threads') and how
    many threads made them, the renderer's main frames, the tiles the
    log counts, what the browser's side spent, and how long the frames
    took to the screen."""
    traces = [run["trace"], *child_traces(run["trace"])]
    slices = thread_slices(traces)
    compositor = spans(slices.get("Compositor", []), {"TileManager::PrepareTiles", "raster::playback"})
    rasters = {(trace, track): found for trace in traces for track, found in raster_spans(trace).items()}
    playbacks = [found for thread in rasters.values() for found in thread]
    main = spans(slices.get(speedometer.MAIN_THREAD, []), {"ProxyMain::BeginMainFrame"})
    browser = {thread: spans(slices.get(thread, []), set(names)) for thread, names in BROWSER_PARTS.items()}
    log = run["log"].read_text(encoding="utf-8", errors="replace")
    frames = frames_in_log(log)
    results = {}
    for name, phase in run["phases"].items():
        results[name] = {
            "browser": {part: summary(browser[thread], part, phase["trace"])
                        for thread, names in BROWSER_PARTS.items() for part in names},
            "frames": frame_latency(frames, phase["wall"]),
            "prepare_tiles": summary(compositor, "TileManager::PrepareTiles", phase["trace"]),
            "raster": summary(playbacks, "raster::playback", phase["trace"]),
            "parts": {part: summary(playbacks, part, phase["trace"]) for part in PARTS},
            "raster_threads": sum(1 for thread in rasters.values()
                                  if summary(thread, "raster::playback", phase["trace"])["count"]),
            "main_frames": summary(main, "ProxyMain::BeginMainFrame", phase["trace"]),
            "tiles": tiles_in_log(log, phase["wall"]),
            "cpu_ms": {of: round(ns / 1e6, 2) for of, ns in phase["cpu"].items()},
        }
    return results


def median_of(runs: list):
    """The runs' results as one: each number's median."""
    if isinstance(runs[0], dict):
        return {key: median_of([run[key] for run in runs]) for key in runs[0]}
    middle = round(statistics.median(runs), 2)
    # Between two counts, the median of an even number of runs is a float.
    return int(middle) if middle == int(middle) and all(isinstance(run, int) for run in runs) else middle


def together(runs: list[dict]) -> dict:
    """A page's runs as one (`median_of`), each phase with every run's
    raster beside it: how far apart the runs were."""
    results = median_of(runs)
    for phase in results:
        results[phase]["raster_runs_ms"] = [run[phase]["prepare_tiles"]["total_ms"] for run in runs]
    return results


def record(binary: Path, site: str, certificates: replay.Certificates, folder: Path, window: bool,
           scale: float) -> None:
    """Records `site` while machopo goes through the phases on it, then
    shows it once more from the recording alone. Says what the second time
    asked for that wasn't recorded, and where both times' pictures are, to
    see that they are the same."""
    recording = replay.Recording(SITES[site])
    for label, live in (("live", replay.ask_site), ("recorded", None)):
        pages = replay.PageServer(recording, certificates, live)
        try:
            run_page(binary, SITES[site], folder, f"{site}-{label}", window, scale, pages=pages,
                     picture=folder / f"{site}-{label}.png")
            if live:
                pages.wait_until_quiet()
        finally:
            pages.close()
        if live:
            recording.save(recording_of(site))
    size = recording_of(site).stat().st_size / (1 << 20)
    print(f"    {len(recording.exchanges)} answers, {size:.1f} MiB; {asked_text(pages)}")
    print(f"    pictures: {folder / site}-live.png, {folder / site}-recorded.png")


def asked_text(pages: replay.PageServer) -> str:
    """What a replayed page asked for."""
    missing = sorted(set(pages.missing))
    shown = "; ".join(request[:120] for request in missing[:5])
    more = f"; and {len(missing) - 5} more" if len(missing) > 5 else ""
    return (f"asked {pages.same + pages.close_to + len(pages.missing)}: {pages.same} as recorded, {pages.close_to} "
            f"answered with the closest URL's, {len(pages.missing)} not recorded"
            + (f" ({shown}{more})" if missing else ""))


def write_report(results: dict[str, dict], env: dict, window: bool, scale: float,
                 raster_threads: int | None = None, single_process: bool = False, folder: Path | None = None,
                 binary: Path | None = None, gpu_process: bool = True, runs: int = 1,
                 replayed: dict[str, str] | None = None, gpu_raster: str | None = None) -> Path:
    """`raster.md`: for each page and phase, the content updates
    (`PrepareTiles`), the raster's total and each update's mean and
    longest, the main frames', the tiles rastered, what each took and how
    many were one color, and those not rastered. `replayed` is what to say
    of each page that came from a recording."""
    # Not in the f-string: before Python 3.12 its expressions can't hold a
    # backslash.
    renderer = "the renderer in the browser's process" if single_process else "a renderer process for the tab"
    viz = "Viz in a GPU process" if gpu_process and not single_process else "Viz in the browser's process"
    lines = [
        "# machopo's tile raster while scrolling and resizing",
        "",
        f"{date.today().isoformat()}, "
        f"{f'machopo at `{binary}`' if binary else f'machopo {speedometer.git_head()} (the `perf` profile)'}, "
        f"{renderer}, {viz}, "
        f"{'a real window' if window else f'headless, device scale factor {scale:g}'}, "
        f"{f'{raster_threads} raster threads' if raster_threads else 'the default raster threads'}"
        f"{f', --gpu-raster={gpu_raster}' if gpu_raster else ''}; "
        f"{env['os']}, {env['cpu']}, power: {env['power']}. "
        f"Scroll: {SCROLL_STEPS} wheel events of {SCROLL_DELTA} px; resize: {WINDOW[0]} × {WINDOW[1]} to "
        f"{SMALLEST[0]} × {SMALLEST[1]} and back, {RESIZE_STEPS} sizes each way. Times in ms; a content update is "
        "one `TileManager::PrepareTiles` on the compositor thread. "
        f"{f'Each number is the median of {runs} runs' if runs > 1 else 'One run'}; in parentheses, the least and "
        "the most any run took. How many updates and tiles a phase has goes with how fast they are: compare two "
        "builds by what a tile takes.",
        "",
        "| Page | Phase | Updates | Raster (`PrepareTiles`) | Mean, longest | Main frames | Tiles rastered "
        "| A tile, µs | One color | Not rastered |",
        "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for page, phases in results.items():
        for phase, r in phases.items():
            prepare, main, tiles = r["prepare_tiles"], r["main_frames"], r["tiles"]
            mean = prepare["total_ms"] / prepare["count"] if prepare["count"] else 0
            share = f"{tiles['solid']} ({100 * tiles['solid'] / tiles['rastered']:.0f}%)" if tiles["rastered"] else "0"
            each = f"{1000 * prepare['total_ms'] / tiles['rastered']:.0f}" if tiles["rastered"] else ""
            every = r.get("raster_runs_ms", [])
            spread = f" ({min(every)}–{max(every)})" if len(every) > 1 else ""
            lines.append(f"| {page} | {phase} | {prepare['count']} | {prepare['total_ms']}{spread} | {mean:.1f}, "
                         f"{prepare['max_ms']} | {main['total_ms']} | {tiles['rastered']} | {each} | {share} | "
                         f"{tiles['skipped']} |")
    lines += [
        "",
        "Where the raster's time goes (ms, and of `PrepareTiles`), and the tiles a renderer that fills on the GPU "
        "could have drawn, and those with a pattern that only the CPU draws (of those rastered):",
        "",
        "| Page | Phase | Scene | Render | Read for one color | Upload (write, submit) | GPU could | Patterns |",
        "| --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for page, phases in results.items():
        for phase, r in phases.items():
            total, parts, tiles = r["prepare_tiles"]["total_ms"], r.get("parts", {}), r["tiles"]

            def part(name: str) -> str:
                ms = parts.get(name, {}).get("total_ms", 0)
                return f"{ms} ({100 * ms / total:.0f}%)" if total else f"{ms}"

            def share(name: str) -> str:
                count = tiles.get(name, 0)
                return f"{count} ({100 * count / tiles['rastered']:.0f}%)" if tiles["rastered"] else "0"

            write = parts.get("SharedImage::Write", {}).get("total_ms", 0)
            submit = parts.get("SharedImage::Submit", {}).get("total_ms", 0)
            lines.append(f"| {page} | {phase} | {part('raster::scene')} | {part('raster::render')} | "
                         f"{part('TileManager::ScanTile')} | {part('TileManager::UploadTile')} ({write}, {submit}) | "
                         f"{share('gpu')} | {share('patterns')} |")
    lines += [
        "",
        "The browser's side and the GPU process's (ms: count, total, longest), and each frame's time from the "
        "compositor's submit to Viz having it and to Viz having drawn it (ms: median, 95th percentile, longest):",
        "",
        "| Page | Phase | Browser's IO thread, a message | GPU process's IO thread, a message | Viz: tiles to the GPU "
        "| of it staged from shared memory | Viz: draws | Frames | To Viz | To the screen |",
        "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for page, phases in results.items():
        for phase, r in phases.items():
            browser, frames = r.get("browser", {}), r.get("frames", {})

            def spent(name: str) -> str:
                found = browser.get(name, {})
                return f"{found.get('count', 0)}, {found.get('total_ms', 0)}, {found.get('max_ms', 0)}"

            def took(name: str) -> str:
                found = frames.get(name, {})
                return f"{found.get('median_ms', 0)}, {found.get('p95_ms', 0)}, {found.get('max_ms', 0)}"

            lines.append(f"| {page} | {phase} | {spent('ChannelHost::OnMessage')} | "
                         f"{spent('FrameSinkChannel::OnMessage')} | {spent('SharedImage::Write')} | "
                         f"{spent('SharedImage::StageTexture')} | {spent('CrGpuMain::DrawFrame')} | "
                         f"{frames.get('to_screen', {}).get('count', 0)} | {took('to_viz')} | {took('to_screen')} |")
    if any(any(r.get("cpu_ms", {}).values()) for phases in results.values() for r in phases.values()):
        lines += [
            "",
            "What drawing the tiles took both processes (`PrepareTiles`, and of the GPU process's `CrGpuMain` the "
            "uploads, the images it draws with, `GpuRaster::Images`, and what it draws, `GpuRaster::Draw`), ms and a "
            "tile's µs, and how many of the tiles the GPU process drew; and the CPU time in the phase (ms) of the "
            "threads that draw, and of all of the renderer's and "
            "the GPU process's:",
            "",
            "| Page | Phase | Tiles, ms | A tile, µs | `GpuRaster::Draw`, ms | On the GPU | `Compositor` | `CrGpuMain` "
            "| Renderer | GPU process |",
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
        for page, phases in results.items():
            for phase, r in phases.items():
                spent, tiles, browser = r["cpu_ms"], r["tiles"], r.get("browser", {})
                on_gpu_main = [browser.get(part, {}).get("total_ms", 0) for part in TILES_ON_GPU_MAIN]
                drawing = r["prepare_tiles"]["total_ms"] + sum(on_gpu_main)
                each = f"{1000 * drawing / tiles['rastered']:.0f}" if tiles["rastered"] else ""
                lines.append(f"| {page} | {phase} | {drawing:.1f} | {each} | "
                             f"{on_gpu_main[-1]} | {tiles['on_gpu']} | "
                             f"{' | '.join(str(spent[of]) for of in CPU_OF)} |")
    if replayed:
        lines += ["", "From recordings:", "", *(f"- {page}: {said}" for page, said in replayed.items())]
    folder = folder or RESULTS
    report = folder / "raster.md"
    report.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    (folder / "raster.json").write_text(json.dumps(results, indent=1) + "\n", encoding="utf-8", newline="\n")
    return report


def cmd_raster(args) -> int:
    recording = getattr(args, "record", False)
    known = [*SITES] if recording else [*PAGES, *SITES]
    names = args.pages.split(",") if args.pages else known
    for name in names:
        if name not in known:
            print(f"no {'site' if recording else 'page'} {name}; there are: {', '.join(known)}")
            return 2
    if not recording:
        unrecorded = [name for name in names if name in SITES and not recording_of(name).exists()]
        if unrecorded:
            print(f"no recording of {', '.join(unrecorded)}: `bench.py raster --record` makes them")
            if args.pages:
                return 2
            names = [name for name in names if name not in unrecorded]
    env = speedometer.environment(speedometer.MACHOPO_PROFILE)
    if env["power"] == "battery":
        print("warning: on battery power, the times may not be comparable")
    folder = RESULTS / args.name if args.name else RESULTS
    folder.mkdir(parents=True, exist_ok=True)
    binary = Path(args.binary) if args.binary else speedometer.machopo_binary(speedometer.MACHOPO_PROFILE)
    gpu_process, gpu_raster = not getattr(args, "in_process_gpu", False), getattr(args, "gpu_raster", None)
    runs = getattr(args, "runs", 1)
    server = speedometer.Server()
    found: dict[str, list[dict]] = {name: [] for name in names}
    replayed = {}
    try:
        with tempfile.TemporaryDirectory() as made:
            certificates = replay.Certificates(Path(made)) if any(name in SITES for name in names) else None
            if recording:
                for name in names:
                    print(f"  {name}")
                    record(binary, name, certificates, folder, args.window, args.scale)
                return 0
            recordings = {name: replay.Recording.load(recording_of(name)) for name in names if name in SITES}
            for run in range(1, runs + 1):
                for name in names:
                    print(f"  {name}, run {run} of {runs}", flush=True)
                    recorded = recordings.get(name)
                    pages = replay.PageServer(recorded, certificates) if recorded else None
                    url = recorded.page if recorded else page_url(*PAGES[name], server)
                    try:
                        found[name].append(analyze(run_page(
                            binary, url, folder, f"{name}-{run}", args.window, args.scale, args.raster_threads,
                            args.single_process, gpu_process, pages, gpu_raster=gpu_raster)))
                    finally:
                        if pages:
                            pages.close()
                    if pages:
                        replayed[name] = f"{recorded.page}, recorded {recorded.made}; the last run {asked_text(pages)}"
    finally:
        server.close()
    results = {name: together(each) for name, each in found.items()}
    report = write_report(results, env, args.window, args.scale, args.raster_threads, args.single_process, folder,
                          Path(args.binary) if args.binary else None, gpu_process, runs, replayed, gpu_raster)
    print(report.read_text(encoding="utf-8"))
    return 0

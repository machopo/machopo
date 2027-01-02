#!/usr/bin/env python3
"""`bench.py canvas`: what 2D canvases cost, drawn by a CPU and by the GPU,
and in Chrome.

A page (`page.html`) has one canvas as large as the window and draws on it
anew each frame, one kind of thing (`KINDS`) a run: nearly nothing; lines and
labels, as a chart; 1,500 small circles; 800 small pictures; 30 large
gradients; 500 circles that overlap, by `lighter`, `multiply` and `darken`;
and another canvas as large, a video (`--video FILE`) and what WebGL drew,
each once over all of it and 20 times smaller. In `texture` the page's canvas
is WebGL's, which draws the chart, a texture made of a 2D canvas. In `worker`
and `bitmap` a worker draws the chart, on the page's canvas or on one of its
own whose `ImageBitmap` the page shows. Each browser (`BROWSERS`) runs it
headless, one after the other, `--runs` times over: machopo with its canvases
(and the pages around them) drawn by its renderer's CPU and by its GPU process, and Chrome for Testing,
with the GPU. After `SETTLE` seconds the tool looks for `--seconds` at the
frames the page drew, the CPU time of all of the browser's processes, and how busy they kept the GPU and what memory of it they have
(Linux, where the driver tells: `drm-engine-*` in `/proc/PID/fdinfo`).

The report (`target/bench/canvas/canvas.md`, and `canvas.json`) has each
number a frame, the runs' median, for each of `--scales`, the device scale
factor: 2 is a high-DPI laptop's screen (2560×1452), 3 a 4K one. A run fails
if the canvas isn't drawn by what it is to be (machopo's log, Chrome's
`SystemInfo`), as its numbers would be the other's, or if what the GPU process
has is read back for it to draw.

It needs a machine that does nothing else, and its power plugged in.

Standard library only.
"""

from __future__ import annotations

import json
import os
import re
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.parse
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import common  # noqa: E402

RESULTS = common.ROOT / "target" / "bench" / "canvas"
PAGE = Path(__file__).resolve().parent / "page.html"
KINDS = ("blank", "chart", "shapes", "sprites", "fills", "lighter", "multiply", "darken", "canvas", "webgl", "texture",
         "worker", "bitmap", "video")

# machopo's window, CSS px, and the page in it, which Chrome's is made as large as: what its
# window has around a page isn't the same everywhere.
WINDOW = (1280, 800)
PAGE_SIZE = (1280, 726)
# Before a page is measured, s: its shaders are compiled by then, and its canvas is the GPU's.
SETTLE = 2.5

# What machopo says each time the GPU process was given some canvases to draw.
ON_GPU = re.compile(r"canvases_on_gpu=[1-9]")
# And each time it read what the GPU process has of these.
READ = re.compile(r"(?:canvases|videos|webgl)_read=")
LOG = ",".join(["error", "compositor::gpu_raster=debug",
                *(f"renderer::{name}=debug" for name in ("canvas_readback", "video_decoder", "webgl"))])
SWITCHES = {
    "machopo, CPU": ["--gpu-raster=off"],
    "machopo, GPU": ["--gpu-raster=gpu"],
}
CHROME = "Chrome"
BROWSERS = (*SWITCHES, CHROME)
# Chrome leaves the GPU alone on many Linux machines unless told not to.
CHROME_SWITCHES = ["--headless=new", "--no-first-run", "--no-default-browser-check", "--disable-extensions",
                   "--enable-gpu", "--ignore-gpu-blocklist",
                   *(["--use-angle=vulkan", "--enable-features=Vulkan"] if sys.platform.startswith("linux") else [])]


def descendants(root: int, proc: Path) -> list[int]:
    """`root`, and every process under it."""
    found = [root]
    for children in (proc / str(root) / "task").glob("*/children"):
        try:
            found += [each for child in children.read_text().split() for each in descendants(int(child), proc)]
        except OSError:
            # It ended meanwhile.
            continue
    return found


def gpu_use(root: int, proc: Path = Path("/proc")) -> tuple[float, int] | None:
    """How long the GPU worked for `root` and the processes under it so far, s,
    and the memory they have there, bytes; `None` where no driver tells."""
    clients: dict[tuple[str | None, str], tuple[int, int]] = {}
    for pid in descendants(root, proc):
        for info in (proc / str(pid) / "fdinfo").glob("*"):
            try:
                text = info.read_text()
            except OSError:
                continue
            fields = dict(line.split(":", 1) for line in text.splitlines() if ":" in line)
            client = fields.get("drm-client-id")
            if client is None:
                continue

            def total(pattern: str) -> int:
                units = {"KiB": 1 << 10, "MiB": 1 << 20}
                each = [value.split() for name, value in fields.items() if re.fullmatch(pattern, name)]
                return sum(int(value[0]) * units.get(value[-1], 1) for value in each)

            # One that is open more than once says the same each time.
            clients[fields.get("drm-pdev"), client] = (
                total(r"drm-engine-(?!capacity).*"), total(r"drm-resident-(vram|gtt|system).*"))
    if not clients:
        return None
    return sum(busy for busy, _ in clients.values()) / 1e9, sum(memory for _, memory in clients.values())


def make_page_as_large(chrome: common.CdpPipe) -> None:
    """Resizes `chrome`'s window till its page is of `PAGE_SIZE`."""
    session = chrome.navigate("about:blank")
    window = chrome.call("Browser.getWindowForTarget", session=session)
    deadline = time.monotonic() + 10
    while (size := chrome.evaluate("[innerWidth, innerHeight]", session)) != list(PAGE_SIZE):
        if time.monotonic() > deadline:
            raise SystemExit(f"Chrome's page is {size}, not {PAGE_SIZE}")
        bounds = chrome.call("Browser.getWindowBounds", {"windowId": window["windowId"]})["bounds"]
        larger = {name: bounds[name] + wanted - has
                  for name, wanted, has in zip(("width", "height"), PAGE_SIZE, size)}
        chrome.call("Browser.setWindowBounds", {"windowId": window["windowId"], "bounds": larger})
        # The page hears of it later.
        time.sleep(0.2)


def measure(browser: str, binary: Path, kind: str, scale: float, seconds: float, video: Path | None = None) -> dict:
    """`kind` in a new `browser`: its frames a second, and what one took."""
    env = {**os.environ, "RUST_LOG": LOG, "NO_COLOR": "1"}
    drawn = f"{kind} {video.resolve().as_uri()}" if kind == "video" else kind
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as made, \
            tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        if browser == CHROME:
            arguments = [*CHROME_SWITCHES, f"--user-data-dir={made}", f"--force-device-scale-factor={scale:g}",
                         f"--window-size={WINDOW[0]},{WINDOW[1]}"]
        else:
            arguments = ["--headless", "--gpu-process", "--scale", f"{scale:g}", *SWITCHES[browser]]
        process, to_browser, from_browser = common.start_with_pipe(
            [str(binary), "--remote-debugging-pipe", *arguments],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
        pipe = common.CdpPipe(process, to_browser, from_browser)
        pipe.name = browser
        try:
            if browser == CHROME:
                make_page_as_large(pipe)
            else:
                bounds = {"width": WINDOW[0], "height": WINDOW[1]}
                pipe.call("Browser.setWindowBounds", {"windowId": 1, "bounds": bounds})
            session = pipe.navigate(f"{PAGE.as_uri()}#{urllib.parse.quote(drawn)}")
            time.sleep(SETTLE)

            def now() -> tuple:
                return (time.monotonic(), pipe.evaluate("frames", session), common.process_tree_cpu(process.pid),
                        gpu_use(process.pid))

            # The CPU draws till the GPU process has its shaders, and reads what it draws with.
            start = log.seek(0, os.SEEK_END)
            before = now()
            time.sleep(seconds)
            after = now()
            size = pipe.evaluate("`${canvas.width}×${canvas.height}`", session)
            if browser == CHROME:
                status = pipe.call("SystemInfo.getInfo")["gpu"]["featureStatus"]["2d_canvas"]
                on_gpu, should_be = status.startswith("enabled"), True
            else:
                log.seek(start)
                logged = log.read()
                on_gpu, should_be = ON_GPU.search(logged) is not None, browser == "machopo, GPU"
                if should_be and READ.search(logged):
                    raise SystemExit(f"{browser}: what the GPU process has was read for {kind}")
        finally:
            pipe.close()
    if on_gpu != should_be:
        raise SystemExit(f"{browser}: the {'GPU' if on_gpu else 'CPU'} drew the canvas of {kind}")
    return {"size": size, **per_frame(before, after)}


def per_frame(before: tuple, after: tuple) -> dict:
    """What a frame took, ms, between two looks at the time, s, the frames, the
    CPU time and the GPU's: `None` for what isn't told."""
    (start, first, cpu, gpu), (end, last, cpu_after, gpu_after) = before, after
    frames = last - first
    if frames <= 0:
        raise SystemExit("the page drew nothing")
    return {
        "fps": frames / (end - start),
        "cpu": None if cpu is None or cpu_after is None else (cpu_after - cpu) * 1000 / frames,
        "gpu": None if gpu is None or gpu_after is None else (gpu_after[0] - gpu[0]) * 1000 / frames,
        "memory": gpu_after and gpu_after[1] / (1 << 20),
    }


def together(runs: list[dict]) -> dict:
    """The median of each number."""
    def median(name: str) -> float | None:
        values = [run[name] for run in runs if run[name] is not None]
        return statistics.median(values) if values else None

    return {"size": runs[0]["size"], **{name: median(name) for name in ("fps", "cpu", "gpu", "memory")}}


def report(results: dict[str, dict[str, dict]], env: dict, runs: int, seconds: float) -> str:
    """`results`, by what was drawn and at what scale, then by browser."""
    browsers = list(next(iter(results.values())))

    def each(row: dict[str, dict], name: str, digits: int) -> str:
        return " / ".join("—" if row[browser][name] is None else f"{row[browser][name]:.{digits}f}"
                          for browser in browsers)

    lines = [
        f"# 2D canvases ({env['date']})",
        "",
        f"machopo {env['machopo']} ({env['profile']}), Chrome {env['chrome']}; {env['os']}, {env['cpu']}, "
        f"power: {env['power']}. The median of {runs} runs of {seconds:g} s. In each cell: {' / '.join(browsers)}.",
        "",
        "| Canvas | Size | CPU a frame, ms | GPU a frame, ms | GPU's memory, MiB | Frames a second |",
        "| --- | --- | ---: | ---: | ---: | ---: |",
    ]
    for name, row in results.items():
        lines.append(f"| {name.split(' ')[0]} | {row[browsers[0]]['size']} | {each(row, 'cpu', 1)} | "
                     f"{each(row, 'gpu', 1)} | {each(row, 'memory', 0)} | {each(row, 'fps', 0)} |")
    return "\n".join(lines) + "\n"


def cmd_canvas(args) -> int:
    kinds = args.kinds.split(",") if args.kinds else [kind for kind in KINDS if kind != "video" or args.video]
    browsers = [browser for browser in BROWSERS if browser != CHROME or not args.no_chrome]
    for kind in kinds:
        if kind not in KINDS:
            print(f"no {kind}; there are: {', '.join(KINDS)}")
            return 2
    if "video" in kinds and not args.video:
        print("video: which? (--video FILE)")
        return 2
    video = args.video and Path(args.video)
    env = common.environment(args.profile)
    if env["power"] == "battery":
        print("warning: on battery power, the times may not be comparable")
    machopo = Path(args.binary) if args.binary else common.machopo_binary(args.profile)
    if args.binary:
        env["machopo"], env["profile"] = str(machopo), "as built"
    binaries = {browser: common.chrome_binary() if browser == CHROME else machopo for browser in browsers}
    scales = [float(scale) for scale in args.scales.split(",")]
    cases = [(kind, scale) for scale in scales for kind in kinds]
    found = {f"{kind} {scale:g}": {browser: [] for browser in browsers} for kind, scale in cases}
    # In turn, each once a round: what drifts drifts alike for all.
    for run in range(1, args.runs + 1):
        for kind, scale in cases:
            for browser in browsers:
                got = measure(browser, binaries[browser], kind, scale, args.seconds, video)
                row = found[f"{kind} {scale:g}"]
                row[browser].append(got)
                if got["size"] != row[browsers[0]][0]["size"]:
                    raise SystemExit(f"{browser}'s canvas is {got['size']}, not {row[browsers[0]][0]['size']}")
                print(f"{run}/{args.runs} {kind} {scale:g} {browser}: {got}", flush=True)
    results = {case: {browser: together(runs) for browser, runs in row.items()} for case, row in found.items()}
    RESULTS.mkdir(parents=True, exist_ok=True)
    (RESULTS / "canvas.json").write_text(json.dumps({"env": env, "runs": found}, indent=2, ensure_ascii=False),
                                         encoding="utf-8", newline="\n")
    text = report(results, env, args.runs, args.seconds)
    (RESULTS / "canvas.md").write_text(text, encoding="utf-8", newline="\n")
    print(text)
    return 0

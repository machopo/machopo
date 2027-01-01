#!/usr/bin/env python3
"""The benchmarks: machopo measured, against Chrome for Testing where there is
one to compare with. Each benchmark's scripts are in `scripts/bench/<name>/`,
its results in `target/bench/<name>/`.

    python scripts/bench.py speedometer [--inventory]  # Speedometer 3.1 in Chrome and machopo; what its suites need that machopo lacks
    python scripts/bench.py raster [--window | --record]  # machopo's tile raster while pages scroll and its window is resized; record the real sites among them
    python scripts/bench.py canvas [--kinds chart,...]  # 2D canvases, drawn by machopo's CPU and by its GPU process, against Chrome: what a frame takes
    python scripts/bench.py video [--cases 1080p60-still-main,...]  # a video on a page that scrolls or stops: the pictures nobody sees, and its CPU time
    python scripts/bench.py blink-perf [dom/ ...] [--against REV | --gc]  # Blink's perf tests in Chrome and machopo (or two machopos; or their GC, from traces): the list, or part of it
    python scripts/bench.py calls [--cases firstChild,...]  # what one DOM call costs from JS, in instructions
    python scripts/bench.py census blink-perf [--dirs bindings,dom] | speedometer  # what each binding call makes: scopes, roots, operations, counted
    python scripts/bench.py gc [--heaps gc,gc-parallel,v8]  # the GC microbenchmarks on the gc crate's heap and V8's: pauses, GC time, memory
    python scripts/bench.py ipc [--cases fetch-body,...] [--against REV]  # what crosses machopo's process boundary, how fast: against Chrome (or another machopo)
    python scripts/bench.py memory [youtube | URL] [--against REV | --watch]  # what each of machopo's processes uses memory for: on a page, before it and after

Standard library only. Every command exits non-zero on failure.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

BENCH = Path(__file__).resolve().parent / "bench"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    speedometer = sub.add_parser(
        "speedometer",
        help="Speedometer 3.1 in Chrome for Testing and machopo: each suite measured in a new browser, which runs "
        "are valid (results in target/bench/speedometer/); --inventory: what the suites need that machopo lacks",
    )
    speedometer.add_argument(
        "--inventory",
        action="store_true",
        help="record what each suite uses in Chrome, probe machopo for it, run each default suite in machopo; "
        "results in target/bench/speedometer/",
    )
    speedometer.add_argument("--suites", help="only these suites (comma-separated names); default: the default ones")
    speedometer.add_argument(
        "--browser", choices=["chrome", "machopo"], help="measure in this browser only (machopo's runs are checked against "
        "Chrome's last ones, if any)"
    )
    speedometer.add_argument(
        "--iterations", type=int, default=10, help="iterations of each suite, in a row, in one page (default 10)"
    )
    speedometer.add_argument(
        "--trace",
        action="store_true",
        help="record each suite once in each browser with a trace (target/bench/speedometer/trace/, for "
        "https://ui.perfetto.dev), its times not compared",
    )
    speedometer.add_argument(
        "--profile",
        action="store_true",
        help="run each suite once in each browser with DevTools' Profiler sampling its script every ms (machopo through "
        "its automation pipe), from the navigation to the report: the profiles (target/bench/speedometer/profile/) and "
        "each browser's time by the page's JS functions, profile.md",
    )
    speedometer.add_argument(
        "--sample",
        action="store_true",
        help="sample each suite once in machopo with Linux's perf or samply (macOS; Windows, with the Windows Performance "
        "Toolkit's xperf, as Administrator: UAC asks once), only in the windows the runner times "
        "(target/bench/speedometer/sample/, the functions most samples are in: sample.md); with --browser chrome, "
        "a Chromium with symbols instead (Linux); with both's samples and times, the samples by category: "
        "categories.md",
    )
    speedometer.add_argument(
        "--chrome-binary",
        metavar="PATH",
        help="use this Chrome/Chromium binary instead of Chrome for Testing when measuring or sampling "
        "(with --sample --browser chrome, defaults to Fedora's /usr/lib64/chromium-browser/chromium-browser)",
    )
    speedometer.add_argument(
        "--against",
        metavar="REV",
        help="machopo at this commit (checked out in ../machopo-against, built into target/against; it must pin "
        "../third_party alike) and the working tree's, in turn: their times and peak memory, or with --sample their "
        "samples; target/bench/speedometer/compare.md",
    )
    speedometer.add_argument(
        "--runs", type=int, default=3, help="with --against: how many times each version runs (default 3)"
    )
    speedometer.add_argument(
        "--reuse-chrome",
        action="store_true",
        help="use Chrome's last results: its recording with --inventory (target/bench/speedometer/chrome.json), "
        "else its runs, to check machopo's against (chrome-runs.json)",
    )
    speedometer.add_argument("--single-process", action="store_true",
                        help="each tab's renderer threads of machopo's own process (machopo's --single-process), not "
                        "the process of its own it is by default; with --against, for a version that takes it")
    speedometer.add_argument("--in-process-gpu", action="store_true",
                        help="Viz threads of machopo's own process (machopo's --in-process-gpu), not the GPU process "
                        "of its own the tools run it with (--gpu-process)")
    speedometer.set_defaults(func=cmd_speedometer)

    raster = sub.add_parser(
        "raster",
        help="machopo's tile raster while a few pages scroll and its window is resized: the compositor thread's "
        "PrepareTiles, the tiles and how many are one color (target/bench/raster/raster.md)",
    )
    raster.add_argument("--window", action="store_true", help="a real window (it stays on top); default: headless")
    raster.add_argument("--pages", help="only these pages (comma-separated): gutenberg, sqlite, newssite-next, and "
                        "the recorded sites wikipedia, github, mdn, hackernews, cnn, apple, stripe, youtube")
    raster.add_argument("--record", action="store_true",
                        help="record the sites, live, for later runs to replay with no network "
                        "(../third_party/recorded_pages/), instead of measuring; with --pages, only those")
    raster.add_argument("--runs", type=int, default=3, help="how many times each page runs (default 3)")
    raster.add_argument("--scale", type=float, default=2.0,
                        help="headless: the device scale factor (default 2, a high-DPI screen's)")
    raster.add_argument("--raster-threads", type=int,
                        help="machopo's --num-raster-threads (default: machopo's, 1)")
    raster.add_argument("--single-process", action="store_true",
                        help="the tab's renderer in machopo's own process (machopo's --single-process), not the "
                        "process of its own it is by default")
    raster.add_argument("--in-process-gpu", action="store_true",
                        help="Viz threads of machopo's own process (machopo's --in-process-gpu), not the GPU process "
                        "of its own the tools run it with (--gpu-process)")
    raster.add_argument("--gpu-raster", choices=["off", "gpu", "any"],
                        help="what draws the tiles (machopo's --gpu-raster; default: machopo's)")
    raster.add_argument("--binary", help="measure this machopo (another commit's build), not this tree's")
    raster.add_argument("--name", help="keep the results in target/bench/raster/NAME/, to compare runs")
    raster.set_defaults(func=cmd_raster)

    canvas = sub.add_parser(
        "canvas",
        help="2D canvases as large as the window, drawn anew each frame by machopo's CPU and by its GPU process, and "
        "in Chrome for Testing: the CPU's and the GPU's time a frame (target/bench/canvas/canvas.md)",
    )
    canvas.add_argument("--kinds", help="only these (comma-separated): blank, chart, shapes, sprites, fills, lighter, "
                        "multiply, darken; with another canvas, what WebGL drew or a video: canvas, webgl, video; "
                        "as a texture of WebGL's: texture; and drawn by a worker, on the page's or as an ImageBitmap: "
                        "worker, bitmap")
    canvas.add_argument("--video", help="the file that video is drawn with, which Chrome plays too; not drawn without")
    canvas.add_argument("--scales", default="2,3", help="the device scale factors (default 2,3: a high-DPI laptop's "
                        "screen and a 4K one)")
    canvas.add_argument("--runs", type=int, default=3, help="runs of each, the median taken (default 3)")
    canvas.add_argument("--seconds", type=float, default=5, help="how long each is looked at, s (default 5)")
    canvas.add_argument("--no-chrome", action="store_true", help="only machopo")
    canvas.add_argument("--binary", help="measure this machopo (another commit's build), not this tree's")
    canvas.add_argument("--profile", default="perf", help="the cargo profile (default perf: machopo's, measured)")
    canvas.set_defaults(func=cmd_canvas)

    video = sub.add_parser(
        "video",
        help="whether a video plays on while its page scrolls, or its main or compositor thread stops, and its CPU "
        "time, with a player that stands in for a decoder's (target/bench/video/video.md); or with --files, whether "
        "all pictures of those are seen in a <video> (target/bench/video/files.md)",
    )
    video.add_argument("--files", nargs="+", metavar="FILE", help="play these instead, each from its start to its end")
    video.add_argument("--rate", type=float, default=60, help="how many pictures a second --files have (default 60)")
    video.add_argument("--window", action="store_true", help="play --files in a real window, not headless")
    video.add_argument("--on-cpu", action="store_true", help="have no GPU decode --files")
    video.add_argument("--cases", help="only these (comma-separated): VIDEO-PAGE-STOPS, a video of 1080p60 or 4k30, a "
                       "page still or scrolls, what stops nothing, main or compositor (1080p60-scrolls-main); a video "
                       "of 1080p60gpu or 4k30gpu, whose pictures are on the GPU already, while nothing stops")
    video.add_argument("--runs", type=int, default=3, help="runs of each, the median taken (default 3)")
    video.add_argument("--profile", default="perf", help="the cargo profile (default perf: machopo's, measured)")
    video.set_defaults(func=cmd_video)

    blink_perf = sub.add_parser(
        "blink-perf",
        help="Blink's perf tests (../third_party/blink_perf) in machopo and Chrome for Testing, each page in a new "
        "browser of each: each page's median, how many times slower machopo is, by folder "
        "(target/bench/blink_perf/report.md)",
    )
    blink_perf.add_argument("areas", nargs="*", metavar="PATH",
                            help="only the listed pages under these paths (dom/, layout/flexbox-row-nowrap.html); "
                            "default: every page of scripts/bench/blink_perf/pages.txt")
    blink_perf.add_argument("--dirs", help="every page in these folders, listed or not (comma-separated: dom,css)")
    blink_perf.add_argument("--pages", help="these pages, listed or not (comma-separated paths: "
                            "dom/modify-element-classname.html)")
    # The slowest page measured takes some 75 s (machopo); most take under 20.
    blink_perf.add_argument("--timeout", type=float, default=90,
                            help="how long a page may take in each browser, s (default 90)")
    blink_perf.add_argument(
        "--against",
        metavar="REV",
        help="machopo at this commit (checked out in ../machopo-against, built into target/against; it must pin "
        "../third_party alike) and the working tree's, in turn, no Chrome: target/bench/blink_perf/compare.md",
    )
    blink_perf.add_argument(
        "--gc", action="store_true",
        help="each page --runs times in each browser with a trace, and the GC in the span the runner times: "
        "on the renderer's main thread, V8's and the DOM heap's, the other threads', the pauses: "
        "target/bench/blink_perf/gc.md (the traces in gc/)",
    )
    blink_perf.add_argument(
        "--runs", type=int, default=3,
        help="with --against: how many times each version runs the pages; with --gc, each page in each browser "
        "(default 3)"
    )
    blink_perf.add_argument("--single-process", action="store_true",
                        help="each tab's renderer threads of machopo's own process (machopo's --single-process), not "
                        "the process of its own it is by default; with --against, for a version that takes it")
    blink_perf.add_argument("--in-process-gpu", action="store_true",
                        help="Viz threads of machopo's own process (machopo's --in-process-gpu), not the GPU process "
                        "of its own the tools run it with (--gpu-process)")
    blink_perf.set_defaults(func=cmd_blink_perf)

    calls = sub.add_parser(
        "calls",
        help="what one call of a few DOM members costs from JS: instructions and cycles "
        "per call, counted by perf stat over a loop (target/bench/calls/calls.md); Linux",
    )
    calls.add_argument("--engines", help="only these (comma-separated): js")
    calls.add_argument("--cases", help="only these members (comma-separated): firstChild, nodeType, "
                       "getAttribute, setAttribute, appendChild, createElement; the cold paths: 'classList (first)', "
                       "'nextSibling (first)', 'list[i] (first)', 'list[0]', '0 in list'")
    calls.add_argument("--n", type=int, default=1_000_000, help="calls in each loop (default 1000000)")
    calls.add_argument("--runs", type=int, default=3, help="runs of each loop, the median taken (default 3)")
    calls.add_argument("--profile", default="perf", help="the cargo profile (default perf: machopo's, measured)")
    calls.add_argument("--baseline", metavar="FILE", help="a calls.json of an earlier run (copied aside before "
                       "this one overwrites it): the report ends with each member's counts before and now")
    calls.set_defaults(func=cmd_calls)

    census = sub.add_parser(
        "census",
        help="what each binding call makes on its way, by callback: the scopes of V8's it opens, the DOM "
        "heap's roots it registers, the operations it runs; counted in machopo built with the census feature "
        "(target/census), one run of each page (target/bench/census/<workload>/census.md)",
    )
    census.add_argument("workload", choices=["blink-perf", "speedometer"],
                        help="Blink's perf tests (the listed pages, or --dirs), or Speedometer's suites, one "
                        "iteration each")
    census.add_argument("--dirs", help="blink-perf: every page in these folders (comma-separated: bindings,dom)")
    census.add_argument("--suites", help="speedometer: only these suites (comma-separated names)")
    census.add_argument("--timeout", type=float, default=300, help="blink-perf: how long a page may take, s "
                        "(default 300)")
    census.add_argument("--top", type=int, default=25, help="how many callbacks each ranking lists (default 25)")
    census.set_defaults(func=cmd_census)

    gc = sub.add_parser(
        "gc",
        help="the GC microbenchmarks (gc_bench) on the gc crate's heap, DOM-like workloads on a tree and "
        "allocation patterns, and the patterns on V8's heap too: the GC's time on the main thread and the "
        "others, its pauses, the heap's peak, the marking's and V8's scavenges' speed (target/bench/gc/gc.md)",
    )
    gc.add_argument("--heaps", help="only these (comma-separated): v8, v8-single (V8 with "
                    "--single-threaded-gc), gc, gc-parallel (the gc crate's, marking on one thread and on "
                    "workers)")
    gc.add_argument("--workloads", help="only these (comma-separated): build, churn, replace, list (a DOM's, "
                    "on a tree), ids (the gc crate's id table), chain-high, chain-low, tree-high, tree-low, "
                    "graph-high, graph-low (the patterns)")
    gc.add_argument("--runs", type=int, default=3, help="runs of each workload on each heap, the median taken (default 3)")
    gc.add_argument("--scale", type=float, default=1.0, help="each workload's size, times its own (default 1)")
    gc.add_argument("--baseline", metavar="FILE", help="a gc.json of an earlier run: its rows of the heaps "
                    "this run leaves out go in the report next to this run's, marked (baseline)")
    gc.set_defaults(func=cmd_gc)

    ipc = sub.add_parser(
        "ipc",
        help="how fast what crosses machopo's process boundary crosses it, in machopo and Chrome for Testing: "
        "a large fetch() body, a script (not streamed), a small message's round trip to a frame of another site, "
        "a cookie written and read back, a large postMessage, uploads, a blob's URL fetched, canvases drawn every "
        "frame (target/bench/ipc/ipc.md)",
    )
    ipc.add_argument("--cases", help="only these (comma-separated): fetch-body, script, small-scripts, medium-scripts, "
                     "frame-round-trip, cookie-round-trip, cookie-round-trip-while-loading, post-message, "
                     "upload-body, small-uploads, object-url-fetch, canvases-shown-small, canvas-one-to-one")
    ipc.add_argument("--runs", type=int, default=3, help="how many times each browser runs each case, taking turns "
                     "(default 3)")
    ipc.add_argument("--timeout", type=float, default=120, help="how long a case may take, s (default 120)")
    ipc.add_argument(
        "--against",
        metavar="REV",
        help="machopo at this commit (checked out in ../machopo-against, built into target/against; it must pin "
        "../third_party alike) and the working tree's, instead of Chrome: target/bench/ipc/compare.md",
    )
    ipc.add_argument("--single-process", action="store_true",
                     help="each tab's renderer threads of machopo's own process (machopo's --single-process), not "
                     "the process of its own it is by default; with --against, for a version that takes it")
    ipc.add_argument("--in-process-gpu", action="store_true",
                        help="Viz threads of machopo's own process (machopo's --in-process-gpu), not the GPU process "
                        "of its own the tools run it with (--gpu-process)")
    ipc.set_defaults(func=cmd_ipc)

    memory = sub.add_parser(
        "memory",
        help="what each of machopo's processes uses memory for, as they say it: on a blank page, on another, and on "
        "a blank one after it (target/bench/memory/memory.md)",
    )
    memory.add_argument("page", nargs="?", help="a page recorded for raster (default youtube), or a URL")
    memory.add_argument("--seconds", type=float, default=20, help="how long the page stays (default 20)")
    memory.add_argument("--no-parts", action="store_true",
                        help="don't keep what Rust's memory is for, which takes some time and memory itself")
    memory.add_argument("--watch", action="store_true",
                        help="open a window to use by hand, and say what there is each second until it is closed "
                        "(target/bench/memory/watch.md)")
    memory.add_argument(
        "--against",
        metavar="REV",
        help="machopo at this commit (checked out in ../machopo-against, built into target/against; it must pin "
        "../third_party alike) and the working tree's: target/bench/memory/compare.md",
    )
    memory.add_argument("--runs", type=int, default=3, help="with --against, how many times each goes, taking turns "
                        "(default 3)")
    memory.add_argument("--binary", metavar="PATH", help="this machopo, not one built for the run")
    memory.add_argument("--single-process", action="store_true",
                        help="the renderers and Viz threads of machopo's own process (machopo's --single-process)")
    memory.set_defaults(func=cmd_memory)

    args = parser.parse_args()
    return args.func(args)


def cmd_speedometer(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "speedometer"))
    import speedometer

    return speedometer.cmd_speedometer(args)


def cmd_blink_perf(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "blink_perf"))
    import blink_perf

    return blink_perf.cmd_blink_perf(args)


def cmd_calls(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "calls"))
    import calls

    return calls.cmd_calls(args)


def cmd_census(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "census"))
    import census

    return census.cmd_census(args)


def cmd_gc(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "gc"))
    import gc_bench

    return gc_bench.cmd_gc(args)


def cmd_ipc(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "ipc"))
    import ipc

    return ipc.cmd_ipc(args)


def cmd_memory(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "memory"))
    import memory

    return memory.cmd_memory(args)


def cmd_raster(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "raster"))
    import raster

    return raster.cmd_raster(args)


def cmd_canvas(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "canvas"))
    import canvas

    return canvas.cmd_canvas(args)


def cmd_video(args: argparse.Namespace) -> int:
    sys.path.insert(0, str(BENCH / "video"))
    import video

    return video.cmd_video(args)


if __name__ == "__main__":
    sys.exit(main())

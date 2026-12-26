#!/usr/bin/env python3
"""The machopo that is built for people to download (`nightly-release.yml`
builds it every day):

    python3 scripts/dist.py smoke BINARY    # whether BINARY runs at all

`smoke` starts it as its users have it, with its sandboxes and its GPU
process, but with no window (`--headless`), and opens a page of JS and one
whose script is WebAssembly. It says what the pages hold and what was drawn,
rather than that there was a screenshot: one of a page whose renderer crashed
is a fine screenshot, of "This page crashed".

Standard library only. Exits non-zero on failure.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import queue
import struct
import subprocess
import sys
import tempfile
import time
import typing
import urllib.parse
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts" / "bench"))

import common  # noqa: E402  (scripts/bench/common.py)

# What each step waits at most, seconds: far longer than any takes, on a
# runner with neither a GPU nor much of a CPU too.
LIMIT = 60

# The page of JS: nothing but its color.
COLOR = (0, 160, 64)
JS_PAGE = "data:text/html," + urllib.parse.quote(
    "<!DOCTYPE html><style>html{background:#%02x%02x%02x}</style>" % COLOR)
# A loop that V8 compiles as it runs, and a WebAssembly module that adds:
# both need memory that can be written and run, which a signature without
# the right entitlements takes away on macOS.
TIMES = 5_000_000
ADDS = bytes([0, 97, 115, 109, 1, 0, 0, 0, 1, 7, 1, 96, 2, 127, 127, 1, 127, 3, 2, 1, 0, 7, 7, 1, 3, 97, 100, 100,
              0, 0, 10, 9, 1, 7, 0, 32, 0, 32, 1, 106, 11])
SCRIPT = f"""(() => {{
  const sum = (n) => {{ let s = 0; for (let i = 0; i < n; i++) s = (s + i * 7) % 1000003; return s; }};
  let last = 0;
  for (let i = 0; i < 10; i++) last = sum({TIMES});
  const module = new WebAssembly.Module(new Uint8Array({list(ADDS)}));
  return [last, new WebAssembly.Instance(module).exports.add(2, 3)];
}})()"""
ANSWER = [7 * TIMES * (TIMES - 1) // 2 % 1000003, 5]

# The page whose script is WebAssembly, and the text the script adds to it.
WASM_PAGE = ROOT / "tests" / "scenarios" / "pages" / "wasm-hello.html"
WASM_TEXT = "hello from wasm"


def first_row(png: bytes) -> list[tuple[int, ...]]:
    """The pixels of the first row of `png` (8 bits a channel, RGB or RGBA,
    not interlaced: what machopo's screenshots are), without their alpha."""
    if png[:8] != b"\x89PNG\r\n\x1a\n":
        raise RuntimeError("the screenshot isn't a PNG")
    at, header, data = 8, b"", b""
    while at + 8 <= len(png):
        length, kind = struct.unpack(">I4s", png[at:at + 8])
        body = png[at + 8:at + 8 + length]
        if kind == b"IHDR":
            header = body
        elif kind == b"IDAT":
            data += body
        at += length + 12
    width, _, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", header)
    if depth != 8 or color not in (2, 6) or interlace:
        raise RuntimeError(f"the screenshot is a PNG of another kind (depth {depth}, color type {color})")
    channels = 3 if color == 2 else 4
    row = zlib.decompressobj().decompress(data, 1 + width * channels)
    filtered, values = row[0], bytearray(row[1:])
    # Above the first row there is nothing, so what a filter adds is what is
    # to the left (Sub, Paeth), half of it (Average), or nothing (None, Up).
    for i in range(channels, len(values)):
        left = values[i - channels]
        values[i] = (values[i] + {1: left, 3: left // 2, 4: left}.get(filtered, 0)) & 0xFF
    return [tuple(values[i:i + 3]) for i in range(0, len(values), channels)]


def no_crash(pipe) -> None:
    """Fails if a renderer has crashed since this was last asked
    (`Target.targetCrashed`), or the browser has ended."""
    while True:
        try:
            event = pipe.events.get_nowait()
        except queue.Empty:
            return
        if event is None:
            raise RuntimeError("machopo has ended")
        if event.get("method") == "Target.targetCrashed":
            how = event.get("params", {})
            raise RuntimeError(f"a renderer crashed ({how.get('status')}, {how.get('errorCode')})")


def until(pipe, what: str, holds: typing.Callable[[], typing.Any], limit: float = LIMIT) -> None:
    """Asks `holds` until it does; fails when a renderer crashes meanwhile,
    or after `limit` seconds."""
    deadline = time.monotonic() + limit
    while True:
        no_crash(pipe)
        if holds():
            return
        if time.monotonic() > deadline:
            raise RuntimeError(f"{what}: not in {limit} seconds")
        time.sleep(0.05)


def gpu_process(pipe) -> int | None:
    """The GPU process's id; `None` where Viz is machopo's own threads."""
    processes = pipe.call("SystemInfo.getProcessInfo")["processInfo"]
    return next((process["id"] for process in processes if process["type"] == "GPU"), None)


def smoke(pipe, limit: float = LIMIT) -> list[str]:
    """What the machopo behind `pipe` did right, a line each; `RuntimeError`
    at the first thing it doesn't."""
    done = [f"runs: {pipe.call('Browser.getVersion')['product']}"]
    pipe.call("Target.setDiscoverTargets", {"discover": True})

    session = pipe.navigate(JS_PAGE)
    until(pipe, "the page of JS loads",
          lambda: pipe.evaluate("location.protocol + document.readyState", session) == "data:complete", limit)
    answer = pipe.evaluate(SCRIPT, session)
    if answer != ANSWER:
        raise RuntimeError(f"JS and WebAssembly answer {answer}, not {ANSWER}")
    done.append("runs JS and WebAssembly, compiled")

    def drawn() -> bool:
        shot = pipe.call("Page.captureScreenshot", {}, session, timeout=limit)["data"]
        return set(first_row(base64.b64decode(shot))) == {COLOR}

    until(pipe, "the page of JS is drawn", drawn, limit)
    gpu = gpu_process(pipe)
    done.append(f"draws, in {'a GPU process' if gpu is not None else 'its own process (no GPU process)'}")

    session = pipe.navigate(WASM_PAGE.as_uri())
    until(pipe, "the script that is WebAssembly adds its text",
          lambda: WASM_TEXT in json.dumps(pipe.call("DOM.getDocument", {"depth": -1}, session)), limit)
    done.append("runs a script that is WebAssembly")

    now = gpu_process(pipe)
    if now != gpu:
        raise RuntimeError(f"the GPU process was {gpu} and is {now}: it ended meanwhile")
    no_crash(pipe)
    return done


def cmd_smoke(args: argparse.Namespace) -> int:
    binary = args.binary.resolve()
    if not binary.is_file():
        print(f"no machopo at {binary}")
        return 2
    started = time.monotonic()
    with tempfile.TemporaryFile() as log:
        process, to_browser, from_browser = common.start_with_pipe(
            [str(binary), "--remote-debugging-pipe", "--headless"],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log, env={**os.environ, "NO_COLOR": "1"})
        pipe = common.CdpPipe(process, to_browser, from_browser)
        pipe.name = "machopo"
        failure = None
        try:
            for line in smoke(pipe):
                print(f"  {line}")
        except RuntimeError as error:
            failure = str(error)
        pipe.close()
        if failure is None and process.returncode != 0:
            failure = f"machopo ended with {process.returncode}"
        if failure is None:
            print(f"{binary.name} runs ({time.monotonic() - started:.0f} s)")
            return 0
        print(f"FAILED: {failure}\n\nmachopo's log:")
        log.seek(0)
        print(log.read().decode(errors="replace")[-20_000:])
        return 1


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    smoke_parser = sub.add_parser("smoke", help="whether a machopo runs: JS, a WebAssembly script, drawing")
    smoke_parser.add_argument("binary", type=Path)
    smoke_parser.set_defaults(run=cmd_smoke)
    args = parser.parse_args()
    return args.run(args)


if __name__ == "__main__":
    # The log it prints is any language's: a Windows console's code page has
    # no letters for some of it.
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.exit(main())

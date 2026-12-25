#!/usr/bin/env python3
"""`bench.py ipc`: how fast what crosses machopo's process boundary crosses
it, against Chrome for Testing.

Fifteen cases (`CASES`), each a page of its own:

- `fetch-body`: a large `fetch()` body (`FETCH_BYTES`) from the network to
  the page, `arrayBuffer()` read whole: MiB/s.
- `script`: a subresource that isn't streamed, a `<script>` of
  `SCRIPT_BYTES` (a comment, so compiling it costs next to nothing), from
  its element added to its `load` event: MiB/s.
- `small-scripts`: many small subresources at once, `SMALL_SCRIPTS`
  `<script>`s of `SMALL_SCRIPT_BYTES` added together, until each has
  loaded: µs a script (what each load's messages cost).
- `medium-scripts`: `MEDIUM_SCRIPTS` `<script>`s of
  `MEDIUM_SCRIPT_BYTES` added together, until each has loaded: MiB/s
  (what each byte's copies cost, below a data pipe's capacity).
- `frame-round-trip`: a small message to a frame of another site and its
  answer (`postMessage`, each frame's renderer a process of its own: in
  machopo through the browser both ways), `ROUND_TRIPS` in a row: µs
  each.
- `cookie-round-trip`: a wait for the browser, a cookie written and read
  back (the write a message not waited for, the read waited for: in
  Chrome its network service's answer, the cookies having changed since
  it last asked), `WAITS` in a row: µs each.
- `cookie-round-trip-while-loading`: `cookie-round-trip` while a frame of
  another site loads a `<script>` of `LOADING_SCRIPT_BYTES` again and
  again, each as the last has loaded (`LOADER`): µs each (how much a
  large download of another renderer's slows a small wait through the
  browser, the two sharing its threads).
- `post-message`: a large `postMessage` (an `ArrayBuffer` of
  `MESSAGE_BYTES`, copied, not transferred) to a frame of another site,
  and its small answer: MiB/s.
- `upload-body`: a large `fetch()` upload (a `Uint8Array` of
  `UPLOAD_BYTES`) to the server, which answers how many bytes it got:
  MiB/s.
- `small-uploads`: `SMALL_UPLOADS` uploads of `SMALL_UPLOAD_BYTES`, one
  after another: µs an upload (what each upload's crossing costs past
  its bytes').
- `object-url-fetch`: a blob of `OBJECT_URL_BYTES` made in the page, given
  a URL (`URL.createObjectURL()`) and fetched whole at once, then revoked:
  MiB/s (its bytes to the browser and back).
- `websocket-receive`: `WS_RECEIVE_COUNT` large binary WebSocket messages
  (`WS_RECEIVE_BYTES` each) received as `ArrayBuffer`s from a local server:
  MiB/s.
- `websocket-small-messages`: `WS_SMALL_COUNT` small binary WebSocket
  messages (`WS_SMALL_BYTES` each) received as `ArrayBuffer`s in a burst:
  µs a message.
- `canvases-shown-small`, `canvas-one-to-one`: canvases (`CANVASES`: how
  many, their bitmaps' size and the size they are shown at) each filled
  with a gradient of a random hue every frame, `FRAMES` frames an
  iteration: ms a frame, and the CPU time of all the browser's processes
  a frame (what crosses to the GPU, and what drawing it costs, past the
  page's own). The first shows large bitmaps small (only what is shown
  need cross), the second one bitmap as large as the window, 1:1 (both
  browsers keep up with the display: the CPU time is what differs). A
  gradient, not one color: a tile of one color crosses as its color, not
  its pixels.

The frame of another site is the same server's at `localhost`, the page's
at `127.0.0.1`: in machopo each site's renderer is a process of its own,
as in Chrome with its site isolation.

Each case runs in a new browser (`machopo --remote-debugging-pipe
--headless`, the perf profile; Chrome for Testing headless): the page
runs it `WARMUP` times untimed, then `ITERATIONS` times, each timed with
`performance.now()`, and posts the values. A case in `MARKED` posts once
more, before the first timed iteration: the browser's processes' CPU time
then and at its report (`common.process_tree_cpu`; not on macOS) gives its
CPU time a frame. Each browser runs every case
`--runs` times, taking turns. The results go to `target/bench/ipc/ipc.md`
(and `ipc.json`): each case's values in all of a browser's runs, their
median (95% interval), and machopo's time over Chrome's.

With `--against REV`, machopo at `REV` and the working tree's instead of
Chrome (`compare.md`): REV must pin `../third_party` alike, and is built
in `../machopo-against` into `target/against`. With `--single-process`,
machopo's renderers are threads of its own process: no process boundary
to cross, the cases' floor.

The numbers are this machine's: compare them only with a run on the same
machine.

Standard library only (with `common.py`'s pipe, server and statistics).
"""

from __future__ import annotations

import base64
import hashlib
import json
import socket
import sys
import threading
from datetime import date
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import common  # noqa: E402
from common import ROOT  # noqa: E402

RESULTS = ROOT / "target" / "bench" / "ipc"

MIB = 1024 * 1024

# The sizes and counts of the cases: large enough that an iteration takes
# 10 ms or more (both browsers' `performance.now()` is 0.1 ms coarse)
# and its time is the crossing's, not the page's own bookkeeping; small
# enough that a run takes seconds (and well below the 128 MiB a message
# on machopo's channels may carry).
FETCH_BYTES = 32 * MIB
SCRIPT_BYTES = 8 * MIB
SMALL_SCRIPTS = 200
SMALL_SCRIPT_BYTES = 2 * 1024
MEDIUM_SCRIPTS = 48
MEDIUM_SCRIPT_BYTES = 256 * 1024
MESSAGE_BYTES = 32 * MIB
LOADING_SCRIPT_BYTES = 32 * MIB
UPLOAD_BYTES = 64 * MIB
SMALL_UPLOADS = 50
SMALL_UPLOAD_BYTES = 256 * 1024
OBJECT_URL_BYTES = 64 * MIB
# The canvas cases': how many canvases, their bitmap's width and height,
# and the CSS width and height they are shown at. The window is
# `common.WINDOW`, 1200x900.
CANVASES = {
    "canvases-shown-small": (8, 2048, 2048, 32, 32),
    "canvas-one-to-one": (1, 1200, 900, 1200, 900),
}
# Frames an iteration of the canvas cases: 0.5 s at 60 Hz.
FRAMES = 30
ROUND_TRIPS = 500
WAITS = 1000
WS_RECEIVE_COUNT = 100
WS_RECEIVE_BYTES = 1 * MIB
WS_SMALL_COUNT = 1000
WS_SMALL_BYTES = 64
WARMUP = 2
ITERATIONS = 10

# Each case's unit, and whether more of it is better (a rate) or less (a
# time).
UNITS = {"MiB/s": "more", "µs": "less", "ms": "less", "CPU ms": "less"}

CASES = {
    "fetch-body": "MiB/s",
    "script": "MiB/s",
    "small-scripts": "µs",
    "medium-scripts": "MiB/s",
    "frame-round-trip": "µs",
    "cookie-round-trip": "µs",
    "cookie-round-trip-while-loading": "µs",
    "post-message": "MiB/s",
    "upload-body": "MiB/s",
    "small-uploads": "µs",
    "object-url-fetch": "MiB/s",
    "websocket-receive": "MiB/s",
    "websocket-small-messages": "µs",
    "canvases-shown-small": "ms",
    "canvas-one-to-one": "ms",
}

# The cases whose page marks where its timing starts, for the browser's
# CPU time from there to its report.
MARKED = set(CANVASES)

# Where the pages upload to: the server reads what comes, keeps none of
# it, and answers how many bytes it got.
SINK_PATH = "/sink"

# Where the page posts what it measured (the server takes a post to any
# path).
RESULTS_PATH = "/__machopo__/results"

# What every case's page runs: its `setup()`, then `iteration(i)` `WARMUP`
# times untimed and `ITERATIONS` times timed, then its `finish()` if it has
# one (a check of what went on beside the iterations, untimed), each
# iteration's `value(ms)` posted; or the error that stopped it.
HARNESS = """
const MIB = 1024 * 1024;
async function main() {
  await setup();
  const values = [];
  for (let i = 0; i < %(warmup)d + %(iterations)d; i++) {%(mark)s
    const start = performance.now();
    await iteration(i);
    const ms = performance.now() - start;
    if (i >= %(warmup)d) values.push(value(ms));
  }
  if (typeof finish === "function") await finish();
  return values;
}
function report(result) {
  return fetch("%(results)s", { method: "POST", body: JSON.stringify(result) });
}
main().then(values => report({ values }), e => report({ error: String((e && e.stack) || e) }));
"""

# A marked case's harness, before its first timed iteration: the browser
# reads its CPU time as this arrives.
MARK = """
    if (i === %(warmup)d) await report({ mark: true });"""

# What the canvas cases share: `COUNT` canvases of `W` x `H`, shown at
# `CW` x `CH`, side by side; each filled with a gradient of a random hue
# in each of `FRAMES` animation frames an iteration. Each frame must come
# after the one before (none skipped over, none run twice). What was drawn
# is read back once, untimed: Chrome takes a canvas read back again and
# again for one to draw on the CPU.
CANVAS = """
const FRAMES = %(frames)d;
const [COUNT, W, H, CW, CH] = %(canvases)s;
const contexts = [];
async function setup() {
  document.documentElement.style.overflow = "hidden";
  document.body.style.margin = "0";
  for (let k = 0; k < COUNT; k++) {
    const canvas = document.createElement("canvas");
    canvas.width = W;
    canvas.height = H;
    canvas.style.cssText = `display: block; float: left; width: ${CW}px; height: ${CH}px`;
    document.body.append(canvas);
    contexts.push(canvas.getContext("2d"));
  }
}
const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
let last = -Infinity;
async function iteration() {
  for (let f = 0; f < FRAMES; f++) {
    const time = await frame();
    if (!(time > last)) throw new Error(`a frame at ${time}, after one at ${last}`);
    last = time;
    for (const context of contexts) {
      const gradient = context.createLinearGradient(0, 0, W, H);
      gradient.addColorStop(0, `hsl(${60 + Math.random() * 240}, 50%%, 50%%)`);
      gradient.addColorStop(1, `hsl(${60 + Math.random() * 240}, 50%%, 30%%)`);
      context.fillStyle = gradient;
      context.fillRect(0, 0, W, H);
    }
  }
}
function finish() {
  const [r, g, b, a] = contexts[COUNT - 1].getImageData(W >> 1, H >> 1, 1, 1).data;
  if (a !== 255 || r + g + b === 0) throw new Error(`the canvas is ${r}, ${g}, ${b}, ${a}`);
}
const value = ms => ms / FRAMES;
"""

# A frame of another site that answers each message: with its size, if it
# is an `ArrayBuffer`; as it is, if not. It says it's ready once it
# listens.
FRAME = """<!DOCTYPE html><meta charset="utf-8"><script>
addEventListener("message", e => {
  parent.postMessage(e.data instanceof ArrayBuffer ? e.data.byteLength : e.data, "*");
});
parent.postMessage("ready", "*");
</script>
"""

# A frame of another site that loads a script of `LOADING_SCRIPT_BYTES`
# again and again, each as the last has loaded, until it is told to stop:
# then it answers how many it loaded, once the last has (none left halfway
# as the browser closes). It says it's ready once the first has loaded,
# the next on its way; a script that doesn't load, it says instead, and
# stops.
LOADER = """<!DOCTYPE html><meta charset="utf-8"><script>
let loaded = 0, stop = false;
function next() {
  const script = document.createElement("script");
  script.onload = () => {
    script.remove();
    loaded++;
    if (loaded === 1) parent.postMessage("ready", "*");
    if (stop) parent.postMessage(loaded, "*");
    else next();
  };
  script.onerror = () => parent.postMessage(`script ${loaded + 1} didn't load`, "*");
  script.src = `/script/%(n)d?loader-${loaded}`;
  document.head.append(script);
}
addEventListener("message", () => { stop = true; });
next();
</script>
"""

# What the cases that message a frame share: the frame (`OTHER`'s
# `/frame`) added and ready, and a message's answer.
WITH_FRAME = """
let frame;
function setup() {
  return new Promise((resolve, reject) => {
    const iframe = document.createElement("iframe");
    addEventListener("message", function ready(e) {
      if (e.data !== "ready") return;
      removeEventListener("message", ready);
      frame = iframe.contentWindow;
      resolve();
    });
    iframe.onerror = () => reject(new Error("the frame didn't load"));
    iframe.src = "%(other)s/frame";
    document.body.append(iframe);
  });
}
function answer(data) {
  return new Promise(resolve => {
    addEventListener("message", e => resolve(e.data), { once: true });
    frame.postMessage(data, "*");
  });
}
"""

# What the cases of many scripts share: `COUNT` scripts of `N` bytes,
# added in one task, each one's `load` waited for; each counts its run.
MANY_SCRIPTS = """
async function setup() {}
function load(src) {
  return new Promise((resolve, reject) => {
    const script = document.createElement("script");
    script.onload = () => {
      script.remove();
      resolve();
    };
    script.onerror = () => reject(new Error(`${src} didn't load`));
    script.src = src;
    document.head.append(script);
  });
}
async function iteration(i) {
  const before = globalThis.ran || 0;
  const loads = [];
  for (let k = 0; k < COUNT; k++) loads.push(load(`/script/${N}?${i}-${k}`));
  await Promise.all(loads);
  const ran = (globalThis.ran || 0) - before;
  if (ran !== COUNT) throw new Error(`${ran} of the ${COUNT} scripts ran`);
}
"""

# What the cases of cookies share: a cookie written and read back, `WAITS`
# times.
COOKIES = """
const WAITS = %(waits)d;
async function iteration(i) {
  for (let k = 0; k < WAITS; k++) {
    const cookie = `ipc=${i}-${k}`;
    document.cookie = cookie;
    if (document.cookie !== cookie) throw new Error(`read ${document.cookie}, not ${cookie}`);
  }
}
const value = ms => ms * 1000 / WAITS;
"""

# What the WebSocket receive cases share: one persistent binary WebSocket
# opened in `setup()`, triggered with `"go"` on each iteration to receive
# `COUNT` `ArrayBuffer` messages of `N` bytes each, closed cleanly in
# `finish()`.
WITH_WS = """
let ws, onMessage;
function setup() {
  return new Promise((resolve, reject) => {
    ws = new WebSocket(`%(ws)s/ws/${COUNT}/${N}`);
    ws.binaryType = "arraybuffer";
    ws.onopen = () => resolve();
    ws.onerror = () => reject(new Error("the WebSocket didn't open"));
    ws.onmessage = e => { if (onMessage) onMessage(e); };
  });
}
function iteration() {
  return new Promise((resolve, reject) => {
    let got = 0;
    ws.onerror = () => reject(new Error("the WebSocket failed"));
    ws.onclose = () => reject(new Error(`the WebSocket closed after ${got} of ${COUNT} messages`));
    onMessage = e => {
      if (!(e.data instanceof ArrayBuffer) || e.data.byteLength !== N) {
        onMessage = null;
        reject(new Error(`message ${got + 1}: ${e.data instanceof ArrayBuffer ? e.data.byteLength : typeof e.data} bytes, not ${N}`));
        return;
      }
      if (++got === COUNT) {
        onMessage = null;
        resolve();
      }
    };
    ws.send("go");
  });
}
function finish() {
  return new Promise(resolve => {
    if (!ws || ws.readyState === WebSocket.CLOSED) return resolve();
    ws.onerror = null;
    ws.onclose = () => resolve();
    ws.close();
  });
}
"""

SCRIPTS = {
    "fetch-body": """
const N = %(fetch_bytes)d;
async function setup() {}
async function iteration(i) {
  const buffer = await (await fetch(`/bytes/${N}?${i}`)).arrayBuffer();
  if (buffer.byteLength !== N) throw new Error(`${buffer.byteLength} bytes, not ${N}`);
}
const value = ms => N / MIB / (ms / 1000);
""",
    "script": """
const N = %(script_bytes)d;
async function setup() {}
function iteration(i) {
  return new Promise((resolve, reject) => {
    const script = document.createElement("script");
    script.onload = () => {
      script.remove();
      if (globalThis.ran !== i + 1) reject(new Error(`the script ran ${globalThis.ran} times, not ${i + 1}`));
      else resolve();
    };
    script.onerror = () => reject(new Error("the script didn't load"));
    script.src = `/script/${N}?${i}`;
    document.head.append(script);
  });
}
const value = ms => N / MIB / (ms / 1000);
""",
    "small-scripts": """
const COUNT = %(small_scripts)d;
const N = %(small_script_bytes)d;
""" + MANY_SCRIPTS + """
const value = ms => ms * 1000 / COUNT;
""",
    "medium-scripts": """
const COUNT = %(medium_scripts)d;
const N = %(medium_script_bytes)d;
""" + MANY_SCRIPTS + """
const value = ms => COUNT * N / MIB / (ms / 1000);
""",
    "frame-round-trip": WITH_FRAME + """
const ROUND_TRIPS = %(round_trips)d;
async function iteration() {
  for (let k = 0; k < ROUND_TRIPS; k++) {
    const got = await answer(k);
    if (got !== k) throw new Error(`answered ${got}, not ${k}`);
  }
}
const value = ms => ms * 1000 / ROUND_TRIPS;
""",
    "cookie-round-trip": """
async function setup() {}
""" + COOKIES,
    "cookie-round-trip-while-loading": """
let frame;
function setup() {
  return new Promise((resolve, reject) => {
    const iframe = document.createElement("iframe");
    addEventListener("message", e => {
      if (e.data !== "ready") return reject(new Error(`the frame: ${e.data}`));
      frame = iframe.contentWindow;
      resolve();
    }, { once: true });
    iframe.src = "%(other)s/loader";
    document.body.append(iframe);
  });
}
async function finish() {
  const loaded = await new Promise(resolve => {
    addEventListener("message", e => resolve(e.data), { once: true });
    frame.postMessage("stop", "*");
  });
  if (typeof loaded !== "number") throw new Error(`the frame: ${loaded}`);
  if (loaded < 2) throw new Error("the frame loaded no script after it was ready");
}
""" + COOKIES,
    "post-message": WITH_FRAME + """
const N = %(message_bytes)d;
const buffer = new ArrayBuffer(N);
new Uint8Array(buffer).fill(97);
async function iteration() {
  const got = await answer(buffer);
  if (got !== N) throw new Error(`the frame got ${got} bytes, not ${N}`);
}
const value = ms => N / MIB / (ms / 1000);
""",
    "upload-body": """
const N = %(upload_bytes)d;
const body = new Uint8Array(N).fill(97);
async function setup() {}
async function iteration(i) {
  const got = await (await fetch(`%(sink)s?${i}`, { method: "POST", body })).text();
  if (Number(got) !== N) throw new Error(`the server got ${got} bytes, not ${N}`);
}
const value = ms => N / MIB / (ms / 1000);
""",
    "small-uploads": """
const COUNT = %(small_uploads)d;
const N = %(small_upload_bytes)d;
const body = new Uint8Array(N).fill(97);
async function setup() {}
async function iteration(i) {
  for (let k = 0; k < COUNT; k++) {
    const got = await (await fetch(`%(sink)s?${i}-${k}`, { method: "POST", body })).text();
    if (Number(got) !== N) throw new Error(`the server got ${got} bytes, not ${N}`);
  }
}
const value = ms => ms * 1000 / COUNT;
""",
    "object-url-fetch": """
const N = %(object_url_bytes)d;
const bytes = new Uint8Array(N).fill(97);
async function setup() {}
async function iteration() {
  const url = URL.createObjectURL(new Blob([bytes]));
  try {
    const buffer = await (await fetch(url)).arrayBuffer();
    if (buffer.byteLength !== N) throw new Error(`${buffer.byteLength} bytes, not ${N}`);
  } finally {
    URL.revokeObjectURL(url);
  }
}
const value = ms => N / MIB / (ms / 1000);
""",
    "websocket-receive": """
const COUNT = %(ws_receive_count)d;
const N = %(ws_receive_bytes)d;
""" + WITH_WS + """
const value = ms => COUNT * N / MIB / (ms / 1000);
""",
    "websocket-small-messages": """
const COUNT = %(ws_small_count)d;
const N = %(ws_small_bytes)d;
""" + WITH_WS + """
const value = ms => ms * 1000 / COUNT;
""",
    "canvases-shown-small": CANVAS,
    "canvas-one-to-one": CANVAS,
}


def page(case: str, other: str, ws: str) -> str:
    """Case `case`'s page, its frame of another site at `other` (an origin)
    and its WebSocket endpoint at `ws`."""
    sizes = {
        "fetch_bytes": FETCH_BYTES, "script_bytes": SCRIPT_BYTES, "message_bytes": MESSAGE_BYTES,
        "small_scripts": SMALL_SCRIPTS, "small_script_bytes": SMALL_SCRIPT_BYTES,
        "medium_scripts": MEDIUM_SCRIPTS, "medium_script_bytes": MEDIUM_SCRIPT_BYTES,
        "round_trips": ROUND_TRIPS, "waits": WAITS, "other": other, "ws": ws,
        "upload_bytes": UPLOAD_BYTES, "small_uploads": SMALL_UPLOADS, "small_upload_bytes": SMALL_UPLOAD_BYTES,
        "object_url_bytes": OBJECT_URL_BYTES, "sink": SINK_PATH,
        "ws_receive_count": WS_RECEIVE_COUNT, "ws_receive_bytes": WS_RECEIVE_BYTES,
        "ws_small_count": WS_SMALL_COUNT, "ws_small_bytes": WS_SMALL_BYTES,
        "frames": FRAMES, "canvases": json.dumps(list(CANVASES.get(case, ()))),
    }
    mark = MARK % {"warmup": WARMUP} if case in MARKED else ""
    harness = HARNESS % {"warmup": WARMUP, "iterations": ITERATIONS, "results": RESULTS_PATH, "mark": mark}
    return ('<!DOCTYPE html><meta charset="utf-8"><title>' + case + "</title><body><script>"
            + SCRIPTS[case] % sizes + harness + "</script>\n")


WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def websocket_header(size: int) -> bytes:
    """Unmasked server binary frame header for `size` bytes (RFC 6455)."""
    if size < 126:
        return bytes([0x82, size])
    if size < 1 << 16:
        return bytes([0x82, 126]) + size.to_bytes(2, "big")
    return bytes([0x82, 127]) + size.to_bytes(8, "big")


def _read_exact(conn: socket.socket, buf: bytearray, n: int) -> bytes | None:
    """Reads exactly `n` bytes from `buf` and `conn`, or `None` on EOF."""
    while len(buf) < n:
        chunk = conn.recv(4096)
        if not chunk:
            return None
        buf.extend(chunk)
    out = bytes(buf[:n])
    del buf[:n]
    return out


def _read_ws_frame(conn: socket.socket, buf: bytearray) -> tuple[int, bytes] | None:
    """Reads one RFC 6455 frame from the client, returning `(opcode, payload)`."""
    head = _read_exact(conn, buf, 2)
    if head is None:
        return None
    opcode = head[0] & 0x0F
    masked = (head[1] & 0x80) != 0
    length = head[1] & 0x7F
    if length == 126:
        ext = _read_exact(conn, buf, 2)
        if ext is None:
            return None
        length = int.from_bytes(ext, "big")
    elif length == 127:
        ext = _read_exact(conn, buf, 8)
        if ext is None:
            return None
        length = int.from_bytes(ext, "big")
    mask = _read_exact(conn, buf, 4) if masked else None
    if masked and mask is None:
        return None
    payload = _read_exact(conn, buf, length)
    if payload is None:
        return None
    if mask is not None and payload:
        payload = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
    return opcode, payload


def script_body(size: int) -> bytes:
    """A script of `size` bytes that counts its runs in `ran`: a comment
    fills the rest."""
    head = b"globalThis.ran = (globalThis.ran || 0) + 1;/*"
    tail = b"*/\n"
    if size < len(head) + len(tail):
        raise ValueError(f"a script of {size} bytes is too short")
    return head + b"a" * (size - len(head) - len(tail)) + tail


class Server(common.Server):
    """The cases' pages (`/case/<name>`), the frames (`/frame`,
    `/loader`), the bodies they load: `/bytes/<n>` (`n` bytes) and
    `/script/<n>` (`script_body`), where they upload to (`SINK_PATH`),
    and a loopback WebSocket server (`/ws/<count>/<size>`), each payload
    made once."""

    def __init__(self) -> None:
        super().__init__(RESULTS)
        self.bodies: dict[str, bytes] = {}
        self.ws_frames: dict[int, bytes] = {}
        self.ws_lock = threading.Lock()
        self.ws_listener = socket.create_server(("127.0.0.1", 0), backlog=64)
        self.ws_port = self.ws_listener.getsockname()[1]
        threading.Thread(target=self._serve_ws, daemon=True).start()

    def close(self) -> None:
        self.ws_listener.close()
        super().close()

    def sinks(self, path: str) -> bool:
        return path == SINK_PATH

    def other(self) -> str:
        """The frame's origin: the server's, another site's."""
        return f"http://localhost:{self.port}"

    def ws_origin(self) -> str:
        """The WebSocket server's origin."""
        return f"ws://127.0.0.1:{self.ws_port}"

    def ws_frame(self, size: int) -> bytes:
        """One unmasked server binary frame of `size` bytes, cached once."""
        with self.ws_lock:
            frame = self.ws_frames.get(size)
            if frame is None:
                frame = websocket_header(size) + b"a" * size
                self.ws_frames[size] = frame
            return frame

    def _serve_ws(self) -> None:
        while True:
            try:
                conn, _ = self.ws_listener.accept()
            except OSError:
                break
            threading.Thread(target=self._handle_ws, args=(conn,), daemon=True).start()

    def _handle_ws(self, conn: socket.socket) -> None:
        try:
            conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            buf = bytearray()
            while b"\r\n\r\n" not in buf and len(buf) < 64 * 1024:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                buf.extend(chunk)
            end = buf.find(b"\r\n\r\n")
            if end < 0:
                return
            head = bytes(buf[:end]).decode("latin-1")
            del buf[:end + 4]
            lines = head.split("\r\n")
            request = lines[0].split(" ")
            if len(request) < 2:
                return
            path = request[1].split("?", 1)[0]
            parts = path.strip("/").split("/")
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
            key = headers.get("sec-websocket-key")
            if not key or len(parts) != 3 or parts[0] != "ws" or not (parts[1].isdigit() and parts[2].isdigit()):
                conn.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                return
            count, size = int(parts[1]), int(parts[2])
            accept = base64.b64encode(hashlib.sha1((key + WEBSOCKET_GUID).encode()).digest()).decode()
            conn.sendall(
                f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                f"Sec-WebSocket-Accept: {accept}\r\n\r\n".encode("ascii")
            )
            frame = self.ws_frame(size)
            burst = frame * count if count * len(frame) <= MIB else None
            while True:
                got = _read_ws_frame(conn, buf)
                if got is None:
                    break
                opcode, payload = got
                if opcode == 0x8:
                    conn.sendall(b"\x88\x02\x03\xe8")
                    break
                if opcode == 0x9:
                    conn.sendall(bytes([0x8A, len(payload)]) + payload)
                    continue
                if opcode in (0x1, 0x2):
                    if burst is not None:
                        conn.sendall(burst)
                    else:
                        for _ in range(count):
                            conn.sendall(frame)
        except OSError:
            pass
        finally:
            conn.close()

    def get(self, path: str) -> tuple[bytes | None, str]:
        parts = path.strip("/").split("/")
        if len(parts) == 2 and parts[0] == "case" and parts[1] in CASES:
            return page(parts[1], self.other(), self.ws_origin()).encode(), "text/html; charset=utf-8"
        if parts == ["frame"]:
            return FRAME.encode(), "text/html; charset=utf-8"
        if parts == ["loader"]:
            return (LOADER % {"n": LOADING_SCRIPT_BYTES}).encode(), "text/html; charset=utf-8"
        if len(parts) == 2 and parts[0] in ("bytes", "script") and parts[1].isdigit():
            if path not in self.bodies:
                size = int(parts[1])
                self.bodies[path] = b"a" * size if parts[0] == "bytes" else script_body(size)
            kind = "application/octet-stream" if parts[0] == "bytes" else "text/javascript"
            return self.bodies[path], kind
        return None, ""


def result(got: dict, frames: int | None = None) -> dict:
    """What a run gave: the page's `values`, or why there are none
    (`error`). With the CPU time its browser's processes took between the
    page's mark and its report (`got`'s `cpu`, read where it can be), and
    the `frames` its timed iterations drew, the CPU time a frame, ms, as
    `cpu`."""
    if "error" in got:
        return {"error": got["error"]}
    try:
        posted = json.loads(got["body"])
    except ValueError:
        return {"error": f"not JSON: {got['body'][:200]!r}"}
    if "error" in posted:
        return {"error": str(posted["error"])}
    values = posted.get("values")
    if not isinstance(values, list) or len(values) != ITERATIONS or not all(
            isinstance(v, (int, float)) and v > 0 for v in values):
        return {"error": f"not {ITERATIONS} values: {values!r}"}
    before, after = got.get("cpu") or (None, None)
    if frames and before is not None and after is not None:
        return {"values": values, "cpu": (after - before) * 1000 / frames}
    return {"values": values}


def run_case(case: str, browser: str, binary: Path | None, server: Server, timeout: float, log) -> dict:
    """Case `case` once, in a new `browser` (`machopo`, `binary`, or `Chrome`)."""
    url = server.url(f"/case/{case}")
    marked = case in MARKED
    frames = ITERATIONS * FRAMES if marked else None
    if browser == "Chrome":
        return result(common.run_in_chrome(server, url, timeout, marked=marked), frames)
    return result(common.run_in_machopo(server, binary, url, timeout, log, marked=marked), frames)


def run_cases(cases: list[str], sides: dict[str, Path | None], runs: int, timeout: float) -> dict[str, dict]:
    """Every case in every side (`sides`: a browser's name, and machopo's
    binary for it), `runs` times, taking turns: by case and side, what each
    run gave, in the order they ran."""
    server = Server()
    by_case: dict[str, dict] = {case: {side: [] for side in sides} for case in cases}
    RESULTS.mkdir(parents=True, exist_ok=True)
    try:
        with open(RESULTS / "machopo.log", "w", encoding="utf-8") as log:
            for run in range(1, runs + 1):
                for side, binary in sides.items():
                    print(f"{side}, run {run} of {runs}:", flush=True)
                    for case in cases:
                        browser = "Chrome" if side == "Chrome" else "machopo"
                        got = run_case(case, browser, binary, server, timeout, log)
                        by_case[case][side].append(got)
                        cpu = f", {got['cpu']:.1f} CPU ms" if "cpu" in got else ""
                        print(f"  {case}: " + (got["error"].splitlines()[0] if "error" in got else
                                               f"{common.median(got['values']):.1f} {CASES[case]}{cpu}"), flush=True)
    finally:
        server.close()
    return by_case


def problem(runs: dict[str, list[dict]]) -> str | None:
    """Why a case has nothing to compare: a side's run that failed, or a
    side not run."""
    for side, got in runs.items():
        if not got:
            return f"{side}: not run"
        for each in got:
            if "error" in each:
                return f"{side}: {each['error'].splitlines()[0]}"
    return None


def time_ratio(unit: str, this: float, that: float) -> float:
    """`this`'s time over `that`'s, of two values in `unit`: for a rate, the
    inverse of the values' ratio."""
    return that / this if UNITS[unit] == "more" else this / that


def number(value: float) -> str:
    return f"{value:.1f}" if value >= 10 else f"{value:.2f}"


def interval_text(values: list[float]) -> str:
    interval = common.median_interval(values)
    around = f" ({number(interval[0])}–{number(interval[1])})" if interval else ""
    return f"{number(common.median(values))}{around}"


def table(by_case: dict[str, dict], sides: tuple[str, str], over: tuple[str, str]) -> tuple[list[str], list[str]]:
    """The rows of each case: its unit, each side's values in all its runs
    (median and 95% interval), and one side's time over the other's
    (`over`); the same of its CPU time a frame, a row of its own, when every
    run of both sides read it; and the cases with nothing to compare, with
    why."""
    lines = [f"| Case | Unit | {sides[0]} | {sides[1]} | {over[0]}'s time ÷ {over[1]}'s |",
             "| --- | --- | --- | --- | --- |"]
    invalid = []
    for case, runs in by_case.items():
        why = problem(runs)
        if why:
            invalid.append(f"- `{case}`: {why}")
            continue
        unit = CASES[case]
        values = {side: [v for got in runs[side] for v in got["values"]] for side in sides}
        medians = [common.median(values[side]) for side in over]
        lines.append(f"| `{case}` | {unit} | {interval_text(values[sides[0]])} | {interval_text(values[sides[1]])} "
                     f"| {time_ratio(unit, *medians):.2f} |")
        if all("cpu" in got for side in sides for got in runs[side]):
            cpu = {side: [got["cpu"] for got in runs[side]] for side in sides}
            medians = [common.median(cpu[side]) for side in over]
            lines.append(f"| `{case}` | CPU ms | {interval_text(cpu[sides[0]])} | {interval_text(cpu[sides[1]])} "
                         f"| {time_ratio('CPU ms', *medians):.2f} |")
    return lines, invalid


def write_report(by_case: dict[str, dict], env: dict, runs: int) -> Path:
    """`ipc.md`: each case in machopo and Chrome."""
    lines = [
        "# What crosses machopo's process boundary, against Chrome",
        "",
        f"{env['date']}: machopo {env['machopo']} ({env['profile']}), Chrome for Testing {env['chrome']}; "
        f"{env['os']}, {env['cpu']} (the browsers on CPUs: {env.get('cpus', 'all')}), power: {env['power']}; "
        f"machopo's renderers: {env['renderers']}; its Viz: {env['viz']}. {runs} runs each, taking turns, each case in a new browser: "
        f"{WARMUP} iterations untimed, then {ITERATIONS} timed. Each case's values in all of a browser's runs: "
        "their median (95% interval). Compare only with a run on the same machine.",
        "",
    ]
    rows, invalid = table(by_case, ("machopo", "Chrome"), ("machopo", "Chrome"))
    lines += rows
    if invalid:
        lines += ["", "## Not compared", "", *invalid]
    RESULTS.mkdir(parents=True, exist_ok=True)
    report = RESULTS / "ipc.md"
    report.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    return report


def write_compare_report(rev: str, by_case: dict[str, dict], env: dict, runs: int) -> Path:
    """`compare.md`: each case in machopo at `rev` and the working tree's."""
    lines = [
        "# machopo against another version, across its process boundary",
        "",
        f"{env['date']}: {common.versions_text(rev)}; {env['os']}, {env['cpu']} (the browsers on CPUs: "
        f"{env.get('cpus', 'all')}), power: {env['power']}. {runs} runs each, taking turns, each case in a new "
        f"machopo: {WARMUP} iterations untimed, then {ITERATIONS} timed. Each case's values in all of a version's "
        "runs: their median (95% interval).",
        "",
    ]
    rows, invalid = table(by_case, ("against", "current"), ("current", "against"))
    lines += rows
    if invalid:
        lines += ["", "## Not compared", "", *invalid]
    RESULTS.mkdir(parents=True, exist_ok=True)
    report = RESULTS / "compare.md"
    report.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    return report


def cmd_ipc(args) -> int:
    common.SINGLE_PROCESS = getattr(args, "single_process", False)
    common.GPU_PROCESS = not getattr(args, "in_process_gpu", False)
    cases = [c for c in (args.cases or "").split(",") if c] or list(CASES)
    unknown = [c for c in cases if c not in CASES]
    if unknown:
        print(f"no case {', '.join(unknown)}: the cases are {', '.join(CASES)}")
        return 2
    env = dict(common.environment(common.MACHOPO_PROFILE), date=date.today().isoformat())
    if env["power"] == "battery":
        print("warning: on battery power, the numbers may not be comparable")
    if args.against:
        problems = common.against_problems(args.against)
        if problems:
            print("\n".join(problems))
            return 1
        binaries = common.against_binaries(args.against)
        print(f"machopo at {args.against} and the working tree's: {len(cases)} cases, {args.runs} runs each")
        by_case = run_cases(cases, {"against": binaries["against"], "current": binaries["current"]}, args.runs,
                            args.timeout)
        report = write_compare_report(args.against, by_case, env, args.runs)
        name = "compare.json"
    else:
        common.chrome_binary()
        sides = {"machopo": common.machopo_binary(common.MACHOPO_PROFILE), "Chrome": None}
        print(f"machopo and Chrome: {len(cases)} cases, {args.runs} runs each")
        by_case = run_cases(cases, sides, args.runs, args.timeout)
        report = write_report(by_case, env, args.runs)
        name = "ipc.json"
    (RESULTS / name).write_text(json.dumps({"environment": env, "cases": by_case}, indent=1) + "\n",
                                encoding="utf-8", newline="\n")
    print(f"the report: {report}")
    return 1 if any(problem(runs) for runs in by_case.values()) else 0

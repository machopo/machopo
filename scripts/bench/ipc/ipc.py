#!/usr/bin/env python3
"""`bench.py ipc`: how fast what crosses machopo's process boundary crosses
it, against Chrome for Testing.

Eleven cases (`CASES`), each a page of its own:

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

The frame of another site is the same server's at `localhost`, the page's
at `127.0.0.1`: in machopo each site's renderer is a process of its own,
as in Chrome with its site isolation.

Each case runs in a new browser (`machopo --remote-debugging-pipe
--headless`, the perf profile; Chrome for Testing headless): the page
runs it `WARMUP` times untimed, then `ITERATIONS` times, each timed with
`performance.now()`, and posts the values. Each browser runs every case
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

import json
import sys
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
ROUND_TRIPS = 500
WAITS = 1000
WARMUP = 2
ITERATIONS = 10

# Each case's unit, and whether more of it is better (a rate) or less (a
# time).
UNITS = {"MiB/s": "more", "µs": "less"}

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
}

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
  for (let i = 0; i < %(warmup)d + %(iterations)d; i++) {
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
}


def page(case: str, other: str) -> str:
    """Case `case`'s page, its frame of another site at `other` (an origin)."""
    sizes = {
        "fetch_bytes": FETCH_BYTES, "script_bytes": SCRIPT_BYTES, "message_bytes": MESSAGE_BYTES,
        "small_scripts": SMALL_SCRIPTS, "small_script_bytes": SMALL_SCRIPT_BYTES,
        "medium_scripts": MEDIUM_SCRIPTS, "medium_script_bytes": MEDIUM_SCRIPT_BYTES,
        "round_trips": ROUND_TRIPS, "waits": WAITS, "other": other,
        "upload_bytes": UPLOAD_BYTES, "small_uploads": SMALL_UPLOADS, "small_upload_bytes": SMALL_UPLOAD_BYTES,
        "object_url_bytes": OBJECT_URL_BYTES, "sink": SINK_PATH,
    }
    harness = HARNESS % {"warmup": WARMUP, "iterations": ITERATIONS, "results": RESULTS_PATH}
    return ('<!DOCTYPE html><meta charset="utf-8"><title>' + case + "</title><body><script>"
            + SCRIPTS[case] % sizes + harness + "</script>\n")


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
    `/script/<n>` (`script_body`), each made once; and where they upload
    to (`SINK_PATH`)."""

    def __init__(self) -> None:
        super().__init__(RESULTS)
        self.bodies: dict[str, bytes] = {}

    def sinks(self, path: str) -> bool:
        return path == SINK_PATH

    def other(self) -> str:
        """The frame's origin: the server's, another site's."""
        return f"http://localhost:{self.port}"

    def get(self, path: str) -> tuple[bytes | None, str]:
        parts = path.strip("/").split("/")
        if len(parts) == 2 and parts[0] == "case" and parts[1] in CASES:
            return page(parts[1], self.other()).encode(), "text/html; charset=utf-8"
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


def result(got: dict) -> dict:
    """What a run gave: the page's `values`, or why there are none
    (`error`)."""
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
    return {"values": values}


def run_case(case: str, browser: str, binary: Path | None, server: Server, timeout: float, log) -> dict:
    """Case `case` once, in a new `browser` (`machopo`, `binary`, or `Chrome`)."""
    url = server.url(f"/case/{case}")
    if browser == "Chrome":
        return result(common.run_in_chrome(server, url, timeout))
    return result(common.run_in_machopo(server, binary, url, timeout, log))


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
                        print(f"  {case}: " + (got["error"].splitlines()[0] if "error" in got else
                                               f"{common.median(got['values']):.1f} {CASES[case]}"), flush=True)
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
    (`over`); and the cases with nothing to compare, with why."""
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
    return lines, invalid


def write_report(by_case: dict[str, dict], env: dict, runs: int) -> Path:
    """`ipc.md`: each case in machopo and Chrome."""
    lines = [
        "# What crosses machopo's process boundary, against Chrome",
        "",
        f"{env['date']}: machopo {env['machopo']} ({env['profile']}), Chrome for Testing {env['chrome']}; "
        f"{env['os']}, {env['cpu']} (the browsers on CPUs: {env.get('cpus', 'all')}), power: {env['power']}; "
        f"machopo's renderers: {env['renderers']}. {runs} runs each, taking turns, each case in a new browser: "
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

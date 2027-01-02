#!/usr/bin/env python3
"""`bench.py memory`: what each of machopo's processes uses memory for, as
they say it themselves (`Machopo.getMemory`, which `about:memory` shows too).

machopo goes from a blank page to another and back to a blank one, headless
and with a profile of its own, and is asked once a second. The report
(`target/bench/memory/memory.md`) has what there was at the end of each of the
three: the system's count of each process, where its memory came from, what
Rust's, the GPU's and shared memory were for, and what nobody can say of. `memory.json` has every second.
The renderers are added up: what a page leaves in one that stays, and what goes
with one that ends, is in the third column.

The page is one recorded for `bench.py raster` (`--record` there; youtube,
unless another is named), the same each time, or any other by its URL, as the
site has it now.

What Rust's memory is for is kept with each allocation, which takes some time
and memory of its own: `--no-parts` leaves it out. With `--against`, both
versions go the same way, in turn, and the report (`compare.md`) has the
middle one of each one's runs.

`--watch` opens a window to use by hand instead, and says each second what
there is, until it is closed: the report then has its last second, and the
one that had the most. It is an ordinary window, asked through
`--remote-debugging-port`: one driven through the pipe takes no input from a
person.

Standard library only (and what `replay.py` needs, for a recorded page).
"""

from __future__ import annotations

import contextlib
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import date
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import common  # noqa: E402
import replay  # noqa: E402
from common import ROOT  # noqa: E402

RESULTS = ROOT / "target" / "bench" / "memory"

# What has the processes keep account of what Rust's memory is for (the
# `allocator` crate's).
PARTS = "MACHOPO_MEMORY_PARTS"

KINDS = {"browser": "Browser", "GPU": "GPU process", "renderer": "Renderers"}

# How long the first blank page stays, and the last, which the page before
# has to be let go of in.
BLANK_SECONDS = 3
AFTER_SECONDS = 10


def megabytes(size: float | None) -> str:
    """To a tenth of one; nothing, of either sign, is 0.0."""
    return "–" if size is None else f"{round(size / 2**20, 1) + 0:.1f}"


def added(one: int | None, other: int | None) -> int | None:
    """Both, where either is known."""
    return other if one is None else one if other is None else one + other


def by_kind(processes: list[dict]) -> dict:
    """`processes` (`Machopo.getMemory`'s), those of a kind added up:
    `{kind: {count, total, unaccounted, unanswered, sources: {name: {inUse,
    held, inTotal, within: {name: bytes}}}}}`, `within` being what the source's
    is for: Rust's parts, or the GPU's and shared memory's kinds. A process that said nothing in
    time is in the count and the total alone."""
    kinds: dict = {}
    for process in processes:
        kind = kinds.setdefault(process["type"], {"count": 0, "total": None, "unaccounted": None, "unanswered": 0,
                                                  "sources": {}})
        kind["count"] += 1
        kind["total"] = added(kind["total"], process.get("total"))
        kind["unaccounted"] = added(kind["unaccounted"], process.get("unaccounted"))
        kind["unanswered"] += process.get("unanswered", 1)
        for source in process.get("sources", []):
            sum = kind["sources"].setdefault(source["name"], {"inUse": None, "held": None,
                                                              "inTotal": source["inTotal"], "within": {}})
            for what in ("inUse", "held"):
                sum[what] = added(sum[what], source.get(what))
            within = process.get("parts", []) if source["name"] == "Rust" else source.get("kinds", [])
            for part in within:
                sum["within"][part["name"]] = sum["within"].get(part["name"], 0) + part["inUse"]
    return kinds


def whole(kinds: dict) -> int:
    """All the processes of `kinds` (`by_kind`) together."""
    return sum(kind["total"] or 0 for kind in kinds.values())


def rows(kinds: list[dict]) -> list[tuple[str, list]]:
    """The report's lines, each with its value in each of `kinds` (one for each
    of its columns): a kind's total, then what it is made of. What is next
    to nothing everywhere isn't there."""
    lines: list[tuple[str, list]] = [("**All**", [whole(each) for each in kinds])]

    def line(name: str, values: list, under: list = ()) -> None:
        # One with a line under it has its own, if it says nothing itself.
        if any(megabytes(value) not in ("–", "0.0") for value in (*values, *under)):
            lines.append((name, values))

    for key, title in KINDS.items():
        columns = [each.get(key, {"sources": {}}) for each in kinds]
        line(f"**{title}**", [column.get("total") for column in columns])
        for source in dict.fromkeys(name for column in columns for name in column["sources"]):
            of = [column["sources"].get(source, {}) for column in columns]
            apart = "" if any(each.get("inTotal") for each in of) else " (not in the total)"
            in_use = [each.get("inUse") for each in of]
            within = [each.get("within", {}) for each in of]
            under = [*in_use, *(size for each in within for size in each.values())]
            line(f"{source}{apart}", [each.get("held") for each in of], under)
            line("– in use", in_use)
            most = {name: max(each.get(name, 0) for each in within) for each in within for name in each}
            for name in sorted(most, key=lambda name: (-most[name], name)):
                line(f"– {name}", [each.get(name) for each in within])
        line("Unaccounted", [column.get("unaccounted") for column in columns])
    return lines


def table(heads: list[str], lines: list[tuple[str, list]]) -> list[str]:
    text = [f"| MB | {' | '.join(heads)} |", f"|---|{'---:|' * len(heads)}"]
    return text + [f"| {name} | {' | '.join(map(megabytes, values))} |" for name, values in lines]


def middle(samples: list[dict]) -> dict:
    """The one of `samples` (`{processes, ..}`) whose processes have the middle
    of their totals: a run there was, whose lines add up."""
    ordered = sorted(samples, key=lambda sample: whole(by_kind(sample["processes"])))
    return ordered[(len(ordered) - 1) // 2]


def last_of(samples: list[dict], step: str) -> dict:
    return [sample for sample in samples if sample["step"] == step][-1]


def answers(samples: list[dict]) -> list[str]:
    """How long the processes took to say what they have, and what to know of
    numbers that are short of something."""
    took = [sample["took"] for sample in samples]
    lines = [f"Asked {len(took)} times, they answered in {statistics.median(took):.0f} ms, the slowest in "
             f"{max(took):.0f} ms."]
    busy = sum(any(process.get("unanswered", 1) for process in sample["processes"]) for sample in samples)
    if busy:
        lines.append(f"Busy threads that said nothing in time were missing from {busy} of {len(samples)} seconds.")
    return lines


def head(title: str, env: dict, page: str, parts: bool) -> list[str]:
    return [f"# {title}", "", f"{env['date']}, {env['cpu']}, {env['os']}, machopo {env['machopo']}; {page}.", "",
            "Each number is what is held of the system's memory, in MB, as the processes say it; *in use* is what of "
            "it was asked for and not given back." + (
                " What is under Rust belongs to whoever asked for it: what the HTTP cache keeps is in Network, which "
                "got it." if parts else " What Rust's is for wasn't kept (`--no-parts`)."), ""]


def report(samples: list[dict], env: dict, page: str, parts: bool) -> str:
    steps = ("blank", "page", "after")
    columns = [by_kind(last_of(samples, step)["processes"]) for step in steps]
    peak = max(whole(by_kind(sample["processes"])) for sample in samples)
    lines = head("What machopo uses memory for", env, page, parts)
    lines += [f"The most there was at once: {megabytes(peak)} MB.", *answers(samples), ""]
    lines += table(["blank page", "the page", "blank page after"], rows(columns))
    return "\n".join(lines) + "\n"


def compare_report(runs: dict[str, list[list[dict]]], env: dict, page: str, parts: bool, versions: str) -> str:
    """`runs`: each version's, each its samples."""
    lines = head("What two versions of machopo use memory for", env, page, parts) + [versions, ""]
    for step, title in (("page", "The page"), ("after", "The blank page after it"), ("blank", "The blank page before")):
        ends = {name: [last_of(samples, step) for samples in each] for name, each in runs.items()}
        columns = [by_kind(middle(ends[name])["processes"]) for name in ("against", "current")]
        totals = [[whole(by_kind(end["processes"])) for end in ends[name]] for name in ("against", "current")]
        before, after = map(statistics.median, totals)
        ranges = " and ".join(f"{megabytes(min(each))}–{megabytes(max(each))}" for each in totals)
        lines += [f"## {title}", "", f"{common.change(before, after)} ({megabytes(before)} to {megabytes(after)} MB, the "
                  f"middle of {len(totals[0])} runs each: {ranges}).", ""]
        lines += table(["against", "current"], rows(columns)) + [""]
    return "\n".join(lines)


def watch_report(samples: list[dict], env: dict, parts: bool) -> str:
    most = max(samples, key=lambda sample: whole(by_kind(sample["processes"])))
    lines = head("What machopo used memory for while it was used", env, f"{len(samples)} seconds", parts)
    lines += [*answers(samples), ""]
    heads = [f"the last ({samples[-1]['at']:.0f} s)", f"the most ({most['at']:.0f} s)"]
    lines += table(heads, rows([by_kind(samples[-1]["processes"]), by_kind(most["processes"])]))
    return "\n".join(lines) + "\n"


def now_text(sample: dict) -> str:
    kinds = by_kind(sample["processes"])
    each = ", ".join(f"{title} {megabytes(kinds[key]['total'])}" for key, title in KINDS.items() if key in kinds)
    return f"  {sample['at']:5.0f} s  {megabytes(whole(kinds))} MB: {each}"


@contextlib.contextmanager
def started(binary: Path, parts: bool, switches: list[str], log, window: bool = False):
    """`binary` running headless, or in a window a person can use, with a
    profile and a key of its own: the person's cookies and credentials are
    neither read nor written."""
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
        command = [str(binary), "--use-mock-keychain", "--user-data-dir", profile, *common.machopo_switches(binary),
                   *switches]
        options = {"stdin": subprocess.DEVNULL, "stdout": log, "stderr": log,
                   "env": {**os.environ, PARTS: "1" if parts else "0"}}
        if window:
            process = subprocess.Popen([*command, "--remote-debugging-port=0"], **options)
            try:
                pipe = common.CdpSocket(process, common.devtools_url(Path(log.name), process))
            except BaseException:
                common.end(process)
                raise
        else:
            pipe = common.CdpPipe(*common.start_with_pipe([*command, "--remote-debugging-pipe", "--headless"],
                                                          **options))
        pipe.name = "machopo"
        try:
            yield pipe
        finally:
            pipe.close()


def ask(pipe: common.CdpPipe, started_at: float, step: str) -> dict:
    """What there is now: `{at (s), took (ms), step, processes}`."""
    # Not `monotonic`, which on Windows moves 16 ms at a time.
    asked = time.perf_counter()
    try:
        processes = pipe.call("Machopo.getMemory")["processes"]
    except RuntimeError as e:
        if "wasn't found" in str(e):
            raise SystemExit("this version of machopo can't say what it uses memory for")
        raise
    took = time.perf_counter() - asked
    return {"at": time.monotonic() - started_at, "took": took * 1000, "step": step, "processes": processes}


def run(binary: Path, url: str, pages: replay.PageServer | None, seconds: float, parts: bool, log) -> list[dict]:
    """Blank, `url` for `seconds`, blank again: each second's answer."""
    samples = []
    with started(binary, parts, pages.switches() if pages else [], log) as pipe:
        start = time.monotonic()
        for step, address, stay in (("blank", "about:blank", BLANK_SECONDS), ("page", url, seconds),
                                    ("after", "about:blank", AFTER_SECONDS)):
            pipe.navigate(address)
            end = time.monotonic() + stay
            while True:
                time.sleep(min(1, max(0, end - time.monotonic())))
                samples.append(ask(pipe, start, step))
                if time.monotonic() >= end:
                    break
    return samples


def watch(binary: Path, url: str | None, parts: bool, log) -> list[dict]:
    samples = []
    with started(binary, parts, [url] if url else [], log, window=True) as pipe:
        start = time.monotonic()
        # Until its window is closed, and with it the connection.
        with contextlib.suppress(RuntimeError, KeyboardInterrupt):
            while True:
                samples.append(ask(pipe, start, "watch"))
                print(now_text(samples[-1]), flush=True)
                time.sleep(1)
    return samples


def recorded() -> list[str]:
    return sorted(path.stem for path in replay.RECORDINGS.glob("*.zip"))


def cmd_memory(args) -> int:
    common.SINGLE_PROCESS = args.single_process
    parts = not args.no_parts
    is_url = ":" in (args.page or "")
    page = args.page or (None if args.watch else "youtube")
    if page and not is_url and (args.watch or page not in recorded()):
        print("--watch takes a URL" if args.watch else
              f"no page {page} was recorded: {', '.join(recorded()) or 'none was'} (bench.py raster --record), or a URL")
        return 2
    if args.watch and args.against:
        print("--watch is of one version")
        return 2
    env = dict(common.environment(common.MACHOPO_PROFILE), date=date.today().isoformat())
    RESULTS.mkdir(parents=True, exist_ok=True)
    if args.against:
        problems = common.against_problems(args.against)
        if problems:
            print("\n".join(problems))
            return 1
        binaries = common.against_binaries(args.against)
    else:
        binaries = {"current": Path(args.binary) if args.binary else common.machopo_binary(common.MACHOPO_PROFILE)}
    found: dict[str, list[list[dict]]] = {name: [] for name in binaries}
    with open(RESULTS / "machopo.log", "w", encoding="utf-8") as log, tempfile.TemporaryDirectory() as made:
        if args.watch:
            samples = watch(binaries["current"], page, parts, log)
            if not samples:
                print(f"machopo ended before it said anything: {RESULTS / 'machopo.log'}")
                return 1
            found["current"].append(samples)
            text, name = watch_report(samples, env, parts), "watch"
        else:
            pages, url, said = None, page, page
            if not is_url:
                recording = replay.Recording.load(replay.RECORDINGS / f"{page}.zip")
                pages = replay.PageServer(recording, replay.Certificates(Path(made)))
                url, said = recording.page, f"{recording.page}, recorded {recording.made}"
            try:
                for number in range(1, args.runs + 1 if args.against else 2):
                    # Turned around each time: what the machine does
                    # meanwhile is for both.
                    for version in list(binaries)[:: 1 if number % 2 else -1]:
                        print(f"  {version}, run {number}", flush=True)
                        found[version].append(run(binaries[version], url, pages, args.seconds, parts, log))
            finally:
                if pages:
                    pages.close()
            if args.against:
                text = compare_report(found, env, said, parts, common.versions_text(args.against))
                name = "compare"
            else:
                text, name = report(found["current"][0], env, said, parts), "memory"
    (RESULTS / f"{name}.md").write_text(text, encoding="utf-8", newline="\n")
    (RESULTS / f"{name}.json").write_text(json.dumps({"environment": env, "runs": found}, indent=1) + "\n",
                                          encoding="utf-8", newline="\n")
    print(text)
    print(f"the report: {RESULTS / f'{name}.md'}")
    return 0

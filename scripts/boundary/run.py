"""Runs one boundary scenario in a browser and watches it: machopo (the
scenarios' expectations are its), or Chrome for Testing (the version
`bench.py` pins), whose results are a reference for whether a scenario is
fair, not an expectation.

The browser is started for the scenario alone, headless, through its
DevTools pipe, with a profile of its own, under the system's limit on its
memory (`processes.limit_wrapper`, `processes.Job`). Its tab loads the
scenario's page from the suite's server; once a second the harness reads
the browser's memory and open files, and ends the browser if it is past
the watchdog's limit. The run ends a moment after the page says it is
done, at the scenario's timeout, or a moment after the tab's renderer goes
(its page can't say it is done then). Then the page is asked to run a
script (does it answer); machopo is asked what it kept for each renderer
against its budgets, and, its tabs closed but a blank one, whether the
renderers that ended gave it all back. Then the browser is closed.

"The browser" is the process that isn't a renderer's: machopo's one
process (its network and Viz are threads of it; with `MACHOPO_GPU_PROCESS`
set, `test.py`'s `--gpu-process` or `--in-process-gpu`, machopo is started
with that switch, and a GPU process of its own isn't counted), and all of
Chrome's processes but its renderers (its network service and GPU process
are processes of their own), summed. Which processes are renderers the
browser says (`SystemInfo.getProcessInfo`), asked again at each sample
but waited for only briefly: a browser too busy to answer keeps the list
it last gave, and its memory is still read.
"""

import collections
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import processes
import suite
from server import Server

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
import common  # noqa: E402

MIB = 1 << 20
# How long a sample waits for the browser to say which processes are
# renderers.
PROCESSES_SECONDS = 1.0
# What the system holds the browser and its renderers to together, past the
# watchdog's limit on the browser: the watchdog, sampling, is to see it
# first; this is for a browser that grows faster than a sample a second.
HARD_LIMIT_MIB = 10 * 1024
# How long a run goes on after the page is done: for a renderer ended by
# what came last, and what the browser was still doing.
SETTLE_SECONDS = 2.0
SAMPLE_SECONDS = 1.0
# How long renderers whose tabs closed have to end and give back what the
# browser kept for them: a load cancelled, a blob let go.
GIVEN_BACK_SECONDS = 5.0


# Every `*.test` host is the server too: a page that needs more hosts than
# `127.0.0.1` and `localhost` (more connections than a host's six at once)
# names them.
HOST_RESOLVER_RULES = "MAP *.test 127.0.0.1"

# Where machopo's Viz runs, as `test.py` says (`MACHOPO_GPU_PROCESS`): a
# process of its own (`test.py`'s default), threads of the browser's, or,
# unset, machopo's default.
GPU_PROCESS_SWITCHES = {"1": ["--gpu-process"], "0": ["--in-process-gpu"]}


class Browser:
    """A browser started for one scenario: `kind` is `machopo` or `chrome`."""

    def __init__(self, kind: str, binary: Path | None, profile: Path, log) -> None:
        self.kind = kind
        self.job = None
        if kind == "machopo":
            command = [*processes.limit_wrapper(HARD_LIMIT_MIB), str(binary), "--remote-debugging-pipe",
                       "--headless", "--user-data-dir", str(profile), "--use-mock-keychain",
                       "--host-resolver-rules", HOST_RESOLVER_RULES, "--disable-accelerated-video-decode",
                       "--gpu-raster=off", *GPU_PROCESS_SWITCHES.get(os.environ.get("MACHOPO_GPU_PROCESS", ""), [])]
        else:
            command = [*processes.limit_wrapper(HARD_LIMIT_MIB), str(common.chrome_binary()),
                       "--remote-debugging-pipe", "--headless=new", "--no-first-run", "--no-default-browser-check",
                       f"--host-resolver-rules={HOST_RESOLVER_RULES}", f"--user-data-dir={profile}", "about:blank"]
        process, to_browser, from_browser = common.start_with_pipe(
            command, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        if sys.platform == "win32":
            self.job = processes.Job(HARD_LIMIT_MIB)
            self.job.add(process.pid)
        self.pipe = common.CdpPipe(process, to_browser, from_browser)
        self.pipe.name = kind

    @property
    def pid(self) -> int:
        return self.pipe.process.pid

    def processes(self, known: tuple[list[int], list[int]]) -> tuple[list[int], list[int]]:
        """The processes that are "the browser", and the renderers': as the
        browser says, or `known` if it doesn't in time."""
        try:
            infos = self.pipe.call("SystemInfo.getProcessInfo", timeout=PROCESSES_SECONDS).get("processInfo", [])
        except RuntimeError:
            return known
        renderers = [info["id"] for info in infos if info.get("type") == "renderer"]
        if self.kind == "machopo":
            return [self.pid], renderers
        return [info["id"] for info in infos if info.get("type") != "renderer"] or [self.pid], renderers

    @staticmethod
    def memory(pids: list[int]) -> int | None:
        """The memory of `pids` together; `None` if none can be read."""
        found = [value for value in map(processes.memory, pids) if value is not None]
        return sum(found) if found else None

    @staticmethod
    def open_files(pids: list[int]) -> int | None:
        """The files `pids` have open together; `None` if none can be read."""
        found = [value for value in map(processes.open_handles, pids) if value is not None]
        return sum(found) if found else None

    def ended(self) -> bool:
        return self.pipe.process.poll() is not None

    def kill(self) -> None:
        common.end(self.pipe.process, grace=0)

    def close(self) -> None:
        if not self.ended():
            self.pipe.close(grace=5)
        if self.job:
            self.job.close()


def attach_to_tab(pipe: common.CdpPipe) -> tuple[str, str]:
    """The browser's first tab, once it has one, and a session on it."""
    deadline = time.monotonic() + 10
    while True:
        pages = [info for info in pipe.call("Target.getTargets")["targetInfos"] if info.get("type") == "page"]
        if pages:
            target = pages[0]["targetId"]
            return target, pipe.call("Target.attachToTarget", {"targetId": target, "flatten": True})["sessionId"]
        if time.monotonic() > deadline:
            raise RuntimeError(f"{pipe.name} has no tab")
        time.sleep(0.05)


def folded_notes(items: list[str]) -> list[str]:
    """Counts repeated notes in order of first appearance, so a flood scenario
    hitting a per-process thread cap prints one summary line instead of thousands."""
    counts = collections.Counter(items)
    return [f"{text} ({count} times)" if count > 1 else text for text, count in counts.items()]


def check_budgets(pipe: common.CdpPipe, tags: set[str], notes: list[str]) -> None:
    """What machopo kept for each renderer against its budgets: the most of
    each noted, past its limit tagged; then, the tabs closed but a new
    blank one, what those renderers didn't give back once they ended."""
    reading = pipe.call("Machopo.getRendererBudgets", timeout=5)
    tags |= suite.budgets_over(reading)
    notes.extend(suite.budget_notes(reading))
    renderers = {renderer["rendererId"] for renderer in reading.get("renderers", [])}
    blank = pipe.call("Target.createTarget", {"url": "about:blank"}, timeout=5)["targetId"]
    for info in pipe.call("Target.getTargets", timeout=5)["targetInfos"]:
        if info.get("type") == "page" and info["targetId"] != blank:
            pipe.call("Target.closeTarget", {"targetId": info["targetId"]}, timeout=5)
    deadline = time.monotonic() + GIVEN_BACK_SECONDS
    while True:
        held, all_ended = suite.budgets_held(pipe.call("Machopo.getRendererBudgets", timeout=5), renderers)
        if (all_ended and not held) or time.monotonic() > deadline:
            break
        time.sleep(0.1)
    tags |= held
    if held:
        notes.append(f"{', '.join(sorted(held))}: not given back {GIVEN_BACK_SECONDS:.0f} s after the tabs closed")
    if not all_ended:
        notes.append(f"a renderer hadn't ended {GIVEN_BACK_SECONDS:.0f} s after the tabs closed")


def run(scenario: suite.Scenario, kind: str, binary: Path | None, server: Server, folder: Path) -> suite.Outcome:
    """Runs `scenario` in a new browser of `kind`; its log goes in `folder`."""
    server.reset()
    tags: set[str] = set()
    notes: list[str] = []
    targets: dict[str, str] = {}
    # When the tab's renderer went: its page can't say it is done.
    gone: list[float] = []
    began = time.monotonic()
    profile = Path(tempfile.mkdtemp(prefix="boundary-profile-"))
    with open(folder / f"{scenario.name}.{kind}.log", "wb") as log:
        browser = Browser(kind, binary, profile, log)
        try:
            pipe = browser.pipe

            def take_events() -> None:
                while not pipe.events.empty():
                    message = pipe.events.get_nowait()
                    if message is None:
                        pipe.events.put(None)
                        return
                    params = message.get("params", {})
                    if message.get("method") == "Target.targetCreated":
                        info = params.get("targetInfo", {})
                        targets[info.get("targetId")] = info.get("type", "page")
                    elif message.get("method") == "Target.targetCrashed":
                        if params.get("targetId") == tab:
                            gone.append(time.monotonic())
                        kind_of = targets.get(params.get("targetId"), "page")
                        tag = suite.renderer_gone_tag("iframe" if kind_of == "iframe" else "page", params)
                        tags.add(tag)
                        notes.append(f"{tag} (errorCode {params.get('errorCode')}) "
                                     f"at {time.monotonic() - began:.1f} s")

            pipe.call("Target.setDiscoverTargets", {"discover": True})
            tab, session = attach_to_tab(pipe)
            # Draw the initial empty tab once before taking the baseline: Viz
            # initializes the process-wide GPU device (and platform driver, e.g.
            # DX12 on Windows) lazily on the first frame, which is one-time
            # startup cost rather than growth caused by the scenario.
            pipe.call("Page.captureScreenshot", {}, session, timeout=15)
            pids, renderers = browser.processes(([browser.pid], []))
            start = browser.memory(pids) or 0
            start_files = browser.open_files(pids)
            peak_before = processes.peak_memory(browser.pid) if kind == "machopo" else None
            pipe.call("Page.navigate", {"url": server.url(scenario.url_path())}, session)
            samples: list[int] = []
            renderer_samples: list[int] = []
            fds: list[int] = []
            next_sample = time.monotonic()
            done_at = None
            opened = 0
            while True:
                take_events()
                now = time.monotonic()
                if browser.ended():
                    tags.add("browser-ended")
                    notes.append(f"the browser ended at {now - began:.1f} s")
                    break
                if now >= next_sample:
                    next_sample = now + SAMPLE_SECONDS
                    pids, renderers = browser.processes((pids, renderers))
                    renderer_samples.extend(filter(None, map(processes.memory, renderers)))
                    value = browser.memory(pids)
                    if value is not None:
                        samples.append(value)
                        if value > suite.WATCHDOG_MIB * MIB:
                            tags.add("watchdog")
                            notes.append(f"the browser had {value // MIB} MiB at {now - began:.1f} s: ended")
                            browser.kill()
                            break
                    handles = browser.open_files(pids)
                    if handles is not None:
                        fds.append(handles)
                reports = server.snapshot()
                for url in reports.tabs[opened:]:
                    opened += 1
                    try:
                        pipe.call("Target.createTarget", {"url": url}, timeout=5)
                    except RuntimeError as error:
                        notes.append(f"the tab the page asked for wasn't opened: {error}")
                if reports.done and done_at is None:
                    done_at = now
                if done_at is not None and now - done_at >= SETTLE_SECONDS:
                    break
                if gone and done_at is None and now - gone[0] >= SETTLE_SECONDS:
                    tags.add("not-done")
                    break
                if now - began > scenario.timeout:
                    tags.add("not-done")
                    break
                time.sleep(0.1)
            growth = None
            if not browser.ended():
                peak_after = processes.peak_memory(browser.pid) if kind == "machopo" else None
                growth = suite.memory_growth(start, peak_before, peak_after, samples) / MIB
                if growth > scenario.memory_limit_mib:
                    tags.add("browser-memory")
                if start_files is not None and max(fds, default=start_files) - start_files > scenario.files_limit:
                    tags.add("browser-files")
                if not any(tag.startswith("renderer-gone:page:") for tag in tags):
                    try:
                        pipe.call("Runtime.evaluate", {"expression": "1", "returnByValue": True}, session, timeout=5)
                    except RuntimeError as error:
                        tags.add("unresponsive")
                        notes.append(f"the page didn't answer: {error}")
                take_events()
                if kind == "machopo" and not browser.ended():
                    try:
                        check_budgets(pipe, tags, notes)
                    except RuntimeError as error:
                        notes.append(f"the budgets weren't read: {error}")
            reports = server.snapshot()
            for name, (state, detail) in reports.checks.items():
                if state != "pass":
                    tags.add(f"page:{name}")
                    notes.append(f"{name}: {detail or state}")
            if reports.step is not None:
                step, of, action = reports.step
                notes.append(f"the page's list got to step {step} of {of} ({action})")
            notes.extend(folded_notes(reports.events))
            notes.extend(f"the page threw: {text}" + (f" ({count} times)" if count > 1 else "")
                         for text, count in reports.errors.items())
            renderer_mib = max(renderer_samples) / MIB if renderer_samples else None
            return suite.Outcome(frozenset(tags), growth, renderer_mib, max(fds, default=None),
                                 time.monotonic() - began, notes)
        finally:
            browser.close()
            shutil.rmtree(profile, ignore_errors=True)

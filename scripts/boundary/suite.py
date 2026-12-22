"""The boundary suite's scenarios, what they are expected to end with, and
how a run's results compare with that: the part of `test.py boundary` that
doesn't run anything (`run.py` runs a scenario), so its tests need no
browser.

A scenario is a TOML file in `tests/boundary/` (the format is in its
README). A run of one ends with a set of tags, each a way it failed:

- `renderer-gone:<target>:<status>[:<reason>]`: a renderer went, as
  `Target.targetCrashed` told it (`<target>` is `page` or `iframe`,
  `<status>` Chrome's termination status, `<reason>` machopo's
  `badMessageReason`, or `QueueFull` for its `queueFull`);
- `browser-memory`: the browser grew more than the scenario's limit;
- `browser-files`: the browser had more files open than before the page
  loaded, by more than the scenario's limit;
- `browser-ended`: the browser ended before the scenario did;
- `watchdog`: the harness ended the browser for the memory it had;
- `page:<check>`: a check the page made failed, or never settled;
- `not-done`: the page didn't say it was done in time;
- `unresponsive`: the page didn't answer a script at the end;
- `budget:<item>:over`: what the browser kept for a renderer was past its
  budget for `<item>` (machopo's `Machopo.getRendererBudgets`) at its most;
- `budget:<item>:held`: a renderer that ended once its tabs closed hadn't
  given all of `<item>` back a moment after.

No tag is a pass. A run is as expected when its tags are those its
expectation lists (one of the lists, for an intermittent one): a scenario
that fails some other way, or passes where it was expected to fail, is
unexpected, and `test.py boundary` fails.
"""

import re
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCENARIOS = ROOT / "tests" / "boundary"
LIMITATIONS = ROOT / "docs" / "limitations.md"

# The memory the browser may grow by in a scenario unless it says otherwise,
# and the browser's memory at which the harness ends it.
MEMORY_LIMIT_MIB = 128
# How many more files (sockets, pipes; on Windows, handles of any kind) the
# browser may have open than before the page loaded, unless the scenario
# says otherwise: a page's few connections and its renderer's channels are
# far fewer, a connection for each of thousands of requests far more.
FILES_LIMIT = 256
WATCHDOG_MIB = 6 * 1024

# The platforms an expectation can be conditioned on, as `sys.platform`
# names them.
PLATFORMS = {"linux": "linux", "mac": "darwin", "win": "win32"}

TAG = re.compile(
    r"renderer-gone:(page|iframe):[a-z ]+(:\w+)?|browser-memory|browser-files|browser-ended|watchdog"
    r"|page:.+|not-done|unresponsive|budget:\w+:(over|held)"
)

SCENARIO_KEYS = {"page", "seed", "timeout", "memory_limit_mib", "files_limit", "expected"}
EXPECTED_KEYS = {"result", "limitation", "intermittent", *PLATFORMS}


class ScenarioError(ValueError):
    """A scenario's file that isn't right: its name, and what's wrong."""


@dataclass(frozen=True)
class Expectation:
    """What a scenario is expected to end with on one platform: one set of
    tags, or (an intermittent one) any of several."""

    results: tuple[frozenset[str], ...] = (frozenset(),)
    limitation: str | None = None
    intermittent: str | None = None

    def allows(self, tags: frozenset[str]) -> bool:
        return tags in self.results


@dataclass(frozen=True)
class Scenario:
    name: str
    page: str
    timeout: float
    memory_limit_mib: int
    files_limit: int
    expected: Expectation
    path: Path = field(compare=False)
    # What the page's list of actions is made from, for a page that makes
    # one (`?seed=` in its URL).
    seed: int | None = None

    def url_path(self) -> str:
        """The path of its page on the suite's server."""
        query = "" if self.seed is None else f"?seed={self.seed}"
        return f"/pages/{self.page}{query}"


def platform_name(platform: str = sys.platform) -> str:
    """`linux`, `mac` or `win`: the name an expectation's condition uses."""
    for name, prefix in PLATFORMS.items():
        if platform.startswith(prefix):
            return name
    return platform


def limitation_sections(text: str) -> set[str]:
    """The sections of `docs/limitations.md` (its `##` headings), which an
    expected failure names."""
    return {heading.strip() for heading in re.findall(r"^##\s+(.+?)\s*$", text, re.M)}


def parse_expectation(name: str, table: dict, platform: str, sections: set[str]) -> Expectation:
    """The expectation in `table` (a scenario's `[expected]`) for
    `platform`: its own keys, with those of the platform's table (`[expected.win]`)
    in their place where it has them."""
    unknown = set(table) - EXPECTED_KEYS
    if unknown:
        raise ScenarioError(f"{name}: [expected] has unknown keys {sorted(unknown)}")
    for other in PLATFORMS:
        if other in table and not isinstance(table[other], dict):
            raise ScenarioError(f"{name}: [expected.{other}] is to be a table")
        for key in sorted(set(table.get(other, {})) - (EXPECTED_KEYS - set(PLATFORMS))):
            raise ScenarioError(f"{name}: [expected.{other}] has unknown key {key!r}")
    chosen = {key: value for key, value in table.items() if key not in PLATFORMS}
    platform_table = table.get(platform, {})
    # A platform table replacing `result` does not inherit the default's
    # `intermittent` explanation (it may be deterministic on this platform,
    # or intermittent for a platform-specific reason of its own).
    if "result" in platform_table and "intermittent" not in platform_table:
        chosen.pop("intermittent", None)
    chosen.update(platform_table)
    result = chosen.get("result", [])
    if not isinstance(result, list):
        raise ScenarioError(f"{name}: an expected result is a list of tags, or a list of such lists")
    nested = bool(result) and all(isinstance(item, list) for item in result)
    if not nested and not all(isinstance(item, str) for item in result):
        raise ScenarioError(f"{name}: an expected result is a list of tags, or a list of such lists")
    results = tuple(frozenset(tags) for tags in result) if nested else (frozenset(result),)
    for tags in results:
        for tag in tags:
            if not TAG.fullmatch(tag):
                raise ScenarioError(f"{name}: {tag!r} is no tag a run ends with")
    intermittent = chosen.get("intermittent")
    if len(results) > 1 and not intermittent:
        raise ScenarioError(f"{name}: more than one result is expected, but no `intermittent` says why")
    if len(results) == 1 and intermittent:
        raise ScenarioError(f"{name}: `intermittent` with a single expected result")
    limitation = chosen.get("limitation")
    if any(results) and not limitation:
        raise ScenarioError(f"{name}: an expected failure names the section of docs/limitations.md it is in")
    if limitation and limitation not in sections:
        raise ScenarioError(f"{name}: docs/limitations.md has no section {limitation!r}")
    return Expectation(results, limitation, intermittent)


def parse_scenario(path: Path, platform: str, sections: set[str]) -> Scenario:
    name = path.stem
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except tomllib.TOMLDecodeError as error:
        raise ScenarioError(f"{name}: {error}") from None
    unknown = set(data) - SCENARIO_KEYS
    if unknown:
        raise ScenarioError(f"{name}: unknown keys {sorted(unknown)}")
    page = data.get("page")
    if not isinstance(page, str) or not (path.parent / "pages" / page).is_file():
        raise ScenarioError(f"{name}: `page` is to name a file in pages/")
    timeout = data.get("timeout", 60)
    limit = data.get("memory_limit_mib", MEMORY_LIMIT_MIB)
    if not isinstance(timeout, (int, float)) or timeout <= 0:
        raise ScenarioError(f"{name}: `timeout` is a number of seconds")
    if not isinstance(limit, int) or limit <= 0:
        raise ScenarioError(f"{name}: `memory_limit_mib` is a number of MiB")
    files = data.get("files_limit", FILES_LIMIT)
    if not isinstance(files, int) or files <= 0:
        raise ScenarioError(f"{name}: `files_limit` is a number of files")
    seed = data.get("seed")
    if seed is not None and (not isinstance(seed, int) or not 0 <= seed < 1 << 32):
        raise ScenarioError(f"{name}: `seed` is a number below 2^32")
    expected = parse_expectation(name, data.get("expected", {}), platform, sections)
    return Scenario(name, page, float(timeout), limit, files, expected, path, seed)


def scenarios(filters: list[str], folder: Path = SCENARIOS, platform: str | None = None) -> list[Scenario]:
    """The scenarios whose names contain one of `filters` (all of them if
    none), each with its expectation on `platform` (this one's by
    default); `ScenarioError` for the first that isn't right."""
    sections = limitation_sections(LIMITATIONS.read_text(encoding="utf-8"))
    found = []
    # By name: the file's, with `.toml`, sorts `a-b` before `a`.
    for path in sorted(folder.glob("*.toml"), key=lambda path: path.stem):
        if filters and not any(text in path.stem for text in filters):
            continue
        found.append(parse_scenario(path, platform or platform_name(), sections))
    return found


def renderer_gone_tag(kind: str, params: dict) -> str:
    """The tag of a renderer that went, from the `Target.targetCrashed` of
    its target (`kind`, the target's type): Chrome's `status`, and
    machopo's `badMessageReason` when the browser ended it for what it
    sent, or `QueueFull` when it ended for what waited past a queue's limit
    (`queueFull`). The one place a run reads why a renderer went."""
    tag = f"renderer-gone:{kind}:{params.get('status', 'crashed')}"
    reason = params.get("badMessageReason")
    if reason:
        # `FrameSink(…)`'s detail is the variant's: the reason is its name.
        tag += ":" + re.sub(r"\W.*", "", reason)
    elif params.get("queueFull"):
        tag += ":QueueFull"
    return tag


def budgets_over(reading: dict) -> set[str]:
    """The tags of what the browser kept for a renderer past its budget
    at its most, from an answer of `Machopo.getRendererBudgets`."""
    return {
        f"budget:{budget['name']}:over"
        for renderer in reading.get("renderers", [])
        for budget in renderer.get("budgets", [])
        if budget.get("peak", 0) > budget.get("limit", 0)
    }


def budgets_held(reading: dict, renderers: set[int]) -> tuple[set[str], bool]:
    """The tags of what those of `renderers` (their ids) that ended haven't
    given back, from an answer of `Machopo.getRendererBudgets`; and whether
    all of them have ended (an ended one that gave everything back isn't
    in the answer)."""
    held = set()
    all_ended = True
    for renderer in reading.get("renderers", []):
        if renderer.get("rendererId") not in renderers:
            continue
        if not renderer.get("ended"):
            all_ended = False
            continue
        held |= {f"budget:{budget['name']}:held" for budget in renderer.get("budgets", [])
                 if budget.get("used", 0) > 0}
    return held, all_ended


# The budgets that aren't of bytes.
COUNTED = {"playingSounds"}


def budget_note(budget: dict) -> str:
    peak, limit = budget.get("peak", 0), budget.get("limit", 0)
    if budget["name"] in COUNTED:
        return f"{budget['name']} {peak} of {limit}"
    return f"{budget['name']} {peak / (1 << 20):.1f} of {limit / (1 << 20):.0f} MiB"


def budget_notes(reading: dict) -> list[str]:
    """A line for each renderer: what the browser kept for it at its most,
    of each budget, to be recorded."""
    lines = []
    for renderer in reading.get("renderers", []):
        budgets = ", ".join(budget_note(budget) for budget in renderer.get("budgets", []))
        pid = f" (pid {renderer['pid']})" if "pid" in renderer else ""
        lines.append(f"renderer {renderer.get('rendererId')}{pid} kept at most: {budgets}")
    return lines


def memory_growth(start: int, peak_before: int | None, peak_after: int | None, samples: list[int]) -> int:
    """How much the browser grew (bytes) in a scenario: from its memory at
    the start to its peak. The system's peak is the process's whole life's,
    so it counts only once it is past the one before the scenario; else the
    most the samples (one a second) saw."""
    most = max(samples, default=start)
    if peak_before is not None and peak_after is not None and peak_after > peak_before:
        most = max(most, peak_after)
    return max(0, most - start)


@dataclass
class Outcome:
    """A run of a scenario: its tags, and what was measured."""

    tags: frozenset[str]
    growth_mib: float | None = None
    # The most one renderer had in a sample: recorded, not compared.
    renderer_mib: float | None = None
    peak_fds: int | None = None
    seconds: float = 0
    notes: list[str] = field(default_factory=list)


def verdict(scenario: Scenario, outcome: Outcome) -> str:
    """`expected`, `unexpected pass` or `unexpected failure`."""
    if scenario.expected.allows(outcome.tags):
        return "expected"
    if not outcome.tags:
        return "unexpected pass"
    return "unexpected failure"


def describe(tags: frozenset[str]) -> str:
    return ", ".join(sorted(tags)) if tags else "pass"

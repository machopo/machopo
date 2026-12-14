"""`test.py boundary`: runs the boundary suite's scenarios (`suite.py`), each
in a browser of its own (`run.py`), and compares how each ended with what
it is expected to: a line for each, then what was unexpected.

machopo runs as the `ci` profile builds it (release, with debug assertions
and overflow checks): a scenario can end otherwise in a debug build than in
a release one, and the expectations are this build's. With `--browser
chrome`, Chrome for Testing runs them instead, as a reference: what each
ends with there, not compared with an expectation.

The results go to `target/boundary-results/<browser>.json`, the browsers'
logs next to it. Chrome's lines are followed by machopo's last run's of
the same scenario, from there.

With `--explore N`, the scenarios are N of the random actions
(`pages/random-actions.html`), each with a seed of its own, new, run as
the suite's scenarios of them are (their timeout and limits), each
expected to pass or to fail as one of those is expected to: a failure
they record is no news. A seed that ends otherwise is printed, to be kept
as a scenario of its own (`seed = N`); then how many ended each way. Not
kept in the results: they are no scenario's.
"""

import collections
import dataclasses
import json
import random
import sys
from pathlib import Path

import processes
import run
import suite
from server import Server

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
import common  # noqa: E402

RESULTS = suite.ROOT / "target" / "boundary-results"
PROFILE = "ci"
# The page whose list of actions a seed makes (`--explore`).
EXPLORED_PAGE = "random-actions.html"


def binary(build: bool) -> Path:
    if build:
        return common.machopo_binary(PROFILE)
    path = suite.ROOT / "target" / PROFILE / ("machopo.exe" if sys.platform == "win32" else "machopo")
    if not path.exists():
        raise SystemExit(f"no {path}: build it, or leave out --no-build")
    return path


def measured(growth_mib: float | None, renderer_mib: float | None, peak_fds: int | None, seconds: float) -> str:
    found = []
    if growth_mib is not None:
        found.append(f"grew {growth_mib:.0f} MiB")
    if renderer_mib is not None:
        found.append(f"a renderer {renderer_mib:.0f} MiB")
    if peak_fds is not None:
        found.append(f"{peak_fds} open files")
    found.append(f"{seconds:.0f} s")
    return ", ".join(found)


def line(scenario: suite.Scenario, outcome: suite.Outcome, verdict: str) -> str:
    shown = measured(outcome.growth_mib, outcome.renderer_mib, outcome.peak_fds, outcome.seconds)
    return f"{verdict:<18} {scenario.name}: {suite.describe(outcome.tags)} ({shown})"


def machopo_line(result: dict | None) -> str:
    """machopo's last run of a scenario, under Chrome's."""
    if result is None:
        return "    machopo: not run (python3 scripts/test.py boundary)"
    shown = measured(result.get("growth_mib"), result.get("renderer_mib"), result.get("peak_fds"),
                     result.get("seconds", 0))
    return f"    machopo, last run: {suite.describe(frozenset(result.get('tags', [])))} ({shown})"


def last_results(browser: str) -> dict:
    try:
        return json.loads((RESULTS / f"{browser}.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}



def explored(count: int, scenarios: list[suite.Scenario], seeds=None) -> list[suite.Scenario]:
    """`count` scenarios of the random actions, each with a new seed (from
    `seeds`, the system's randomness by default), each run as the first of
    `scenarios` of that page is, and expected to pass or to end as any of
    them is expected to."""
    kept = [scenario for scenario in scenarios if scenario.page == EXPLORED_PAGE]
    if not kept:
        raise suite.ScenarioError(f"no scenario of {EXPLORED_PAGE} to run new seeds as")
    results = tuple(dict.fromkeys(tags for scenario in kept for tags in (frozenset(), *scenario.expected.results)))
    limitation = next((scenario.expected.limitation for scenario in kept if scenario.expected.limitation), None)
    why = "a new seed may end as any of the kept ones may" if len(results) > 1 else None
    expected = suite.Expectation(results, limitation, why)
    seeds = seeds or (random.SystemRandom().randrange(1 << 32) for _ in range(count))
    return [
        dataclasses.replace(kept[0], name=f"explored-seed-{seed}", seed=seed, expected=expected)
        for seed in list(seeds)[:count]
    ]


def endings(outcomes: list[suite.Outcome]) -> list[str]:
    """How many runs ended each way, most first: `3 pass`."""
    counted = collections.Counter(outcome.tags for outcome in outcomes)
    return [f"{n} {suite.describe(tags)}" for tags, n in sorted(counted.items(), key=lambda item: (-item[1],
                                                                                                    suite.describe(item[0])))]


def main(filters: list[str], browser: str, build: bool, explore: int = 0) -> int:
    try:
        scenarios = suite.scenarios(filters)
        if explore:
            scenarios = explored(explore, scenarios)
    except suite.ScenarioError as error:
        print(f"a scenario isn't right: {error}")
        return 2
    if not scenarios:
        print(f"no scenario matches {filters}")
        return 2
    machopo = binary(build) if browser == "machopo" else None
    if browser == "chrome":
        common.download_chrome()
    RESULTS.mkdir(parents=True, exist_ok=True)
    processes.raise_open_file_limit()
    server = Server(suite.SCENARIOS)
    unexpected = []
    outcomes = []
    # Kept: a run of some scenarios leaves the others' last results.
    results = last_results(browser)
    machopo_results = last_results("machopo") if browser == "chrome" else {}
    try:
        for scenario in scenarios:
            outcome = run.run(scenario, browser, machopo, server, RESULTS)
            outcomes.append(outcome)
            if browser == "machopo":
                verdict = suite.verdict(scenario, outcome)
            else:
                verdict = "chrome passes" if not outcome.tags else "chrome fails"
            print(line(scenario, outcome, verdict), flush=True)
            for note in outcome.notes:
                print(f"    {note}")
            if browser == "chrome":
                print(machopo_line(machopo_results.get(scenario.name)))
            if verdict not in ("expected", "chrome passes"):
                unexpected.append((scenario, outcome, verdict))
            results[scenario.name] = {
                "tags": sorted(outcome.tags),
                "verdict": verdict,
                "growth_mib": outcome.growth_mib,
                "renderer_mib": outcome.renderer_mib,
                "peak_fds": outcome.peak_fds,
                "seconds": outcome.seconds,
                "notes": outcome.notes,
            }
    finally:
        server.close()
        if not explore:
            (RESULTS / f"{browser}.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    print(f"{len(scenarios)} run, {len(unexpected)} unexpected; results and logs in {RESULTS}")
    if explore:
        print("the seeds ended: " + "; ".join(endings(outcomes)))
    if explore and unexpected:
        seeds = ", ".join(str(scenario.seed) for scenario, _, _ in unexpected)
        print(f"seeds that ended otherwise: {seeds}; keep one as a scenario with `seed = N` (tests/boundary/README.md)")
    for scenario, outcome, verdict in unexpected:
        want = " or ".join(suite.describe(tags) for tags in scenario.expected.results)
        if browser == "machopo":
            print(f"  {scenario.name}: {verdict}: {suite.describe(outcome.tags)}, expected {want}")
        else:
            print(f"  {scenario.name}: {suite.describe(outcome.tags)} in Chrome: say in the scenario why it stays")
    return 1 if unexpected else 0

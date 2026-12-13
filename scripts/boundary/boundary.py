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
"""

import json
import sys
from pathlib import Path

import run
import suite
from server import Server

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
import common  # noqa: E402

RESULTS = suite.ROOT / "target" / "boundary-results"
PROFILE = "ci"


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



def main(filters: list[str], browser: str, build: bool) -> int:
    try:
        scenarios = suite.scenarios(filters)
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
    server = Server(suite.SCENARIOS)
    unexpected = []
    # Kept: a run of some scenarios leaves the others' last results.
    results = last_results(browser)
    machopo_results = last_results("machopo") if browser == "chrome" else {}
    try:
        for scenario in scenarios:
            outcome = run.run(scenario, browser, machopo, server, RESULTS)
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
        (RESULTS / f"{browser}.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    print(f"{len(scenarios)} run, {len(unexpected)} unexpected; results and logs in {RESULTS}")
    for scenario, outcome, verdict in unexpected:
        want = " or ".join(suite.describe(tags) for tags in scenario.expected.results)
        if browser == "machopo":
            print(f"  {scenario.name}: {verdict}: {suite.describe(outcome.tags)}, expected {want}")
        else:
            print(f"  {scenario.name}: {suite.describe(outcome.tags)} in Chrome: say in the scenario why it stays")
    return 1 if unexpected else 0

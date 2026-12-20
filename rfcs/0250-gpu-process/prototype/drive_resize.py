"""PROTOTYPE: resizes machopo's window through its pipe, step by step as a
drag would, and times each size from the browser's window to the frame
presented at it (the PROTO_RESIZE lines of the log).

    python3 drive_resize.py <machopo> <mode switch> <page url> <log> [rounds]
"""

import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts" / "bench"))
import common  # noqa: E402

STEPS = 40
START = (800, 600)
END = (1400, 1000)


def sizes():
    out = []
    for i in range(STEPS + 1):
        out.append((START[0] + (END[0] - START[0]) * i // STEPS, START[1] + (END[1] - START[1]) * i // STEPS))
    return out + out[::-1][1:]


def drive(binary: str, switch: str, url: str, log_path: Path, rounds: int) -> None:
    profile = log_path.parent / f"profile-{switch.strip('-')}"
    subprocess.run(["rm", "-rf", str(profile)], check=True)
    with open(log_path, "w") as log:
        command = [binary, "--remote-debugging-pipe", switch, "--use-mock-keychain",
                   "--user-data-dir", str(profile)]
        env = {**os.environ, "RUST_LOG": "info"}
        process, to_browser, from_browser = common.start_with_pipe(
            command, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
        pipe = common.CdpPipe(process, to_browser, from_browser)
        pipe.name = "machopo"
        try:
            deadline = time.monotonic() + 20
            while True:
                pages = [i for i in pipe.call("Target.getTargets")["targetInfos"] if i.get("type") == "page"]
                if pages:
                    break
                if time.monotonic() > deadline:
                    raise RuntimeError("no tab")
                time.sleep(0.05)
            target = pages[0]["targetId"]
            session = pipe.call("Target.attachToTarget", {"targetId": target, "flatten": True})["sessionId"]
            pipe.call("Page.navigate", {"url": url}, session=session)
            window = pipe.call("Browser.getWindowForTarget", {"targetId": target})["windowId"]
            pipe.call("Browser.setWindowBounds", {"windowId": window, "bounds": {"width": START[0], "height": START[1]}})
            time.sleep(2)
            for _ in range(rounds):
                for width, height in sizes():
                    pipe.call("Browser.setWindowBounds",
                              {"windowId": window, "bounds": {"width": width, "height": height}})
                    time.sleep(0.016)
                time.sleep(1)
        finally:
            pipe.close(grace=5)


def analyze(log_path: Path) -> None:
    import re
    steps = []
    for line in log_path.read_text(errors="replace").splitlines():
        m = re.search(r"PROTO_RESIZE (\w+) (\d+) (\d+) (\d+)", line)
        if m:
            steps.append((m.group(1), int(m.group(2)), int(m.group(3)), int(m.group(4))))
    asked = [s for s in steps if s[0] == "asked"]
    to_resized, to_presented, never = [], [], 0
    for _, w, h, t0 in asked:
        r = next((t for k, ww, hh, t in steps if k == "resized" and (ww, hh) == (w, h) and t >= t0), None)
        p = next((t for k, ww, hh, t in steps if k == "presented" and (ww, hh) == (w, h) and t >= t0), None)
        if r is not None:
            to_resized.append((r - t0) / 1e6)
        if p is not None:
            to_presented.append((p - t0) / 1e6)
        else:
            never += 1

    def q(values, p):
        values = sorted(values)
        return values[min(len(values) - 1, int(len(values) * p))] if values else float("nan")

    print(f"{log_path.name}: {len(asked)} sizes asked, {len(to_presented)} presented, {never} never presented")
    for name, values in (("window -> presenter", to_resized), ("window -> frame presented", to_presented)):
        print(f"  {name}: p50 {q(values, 0.5):.2f} ms, p90 {q(values, 0.9):.2f} ms, "
              f"p99 {q(values, 0.99):.2f} ms, max {max(values, default=float('nan')):.2f} ms")


if __name__ == "__main__":
    binary, switch, url, log = sys.argv[1:5]
    rounds = int(sys.argv[5]) if len(sys.argv) > 5 else 2
    drive(binary, switch, url, Path(log), rounds)
    analyze(Path(log))

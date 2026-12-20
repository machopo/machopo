"""PROTOTYPE: runs anim.html in a window for a while and gives the CPU each
machopo process used per second, and the PROTO_PRESENTS lines.

    python3 anim_cpu.py <machopo> <mode switch> <page url> <log> [seconds]
"""

import os
import re
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts" / "bench"))
import common  # noqa: E402


def cpu_seconds(root: int) -> dict[str, float]:
    out = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,time=,command="], capture_output=True, text=True).stdout
    procs = {}
    for line in out.splitlines():
        pid, ppid, cpu, command = line.split(None, 3)
        procs[int(pid)] = (int(ppid), cpu, command)
    tree = {root}
    grew = True
    while grew:
        grew = False
        for pid, (ppid, _, _) in procs.items():
            if ppid in tree and pid not in tree:
                tree.add(pid)
                grew = True
    result = {}
    for pid in tree:
        if pid not in procs:
            continue
        _, cpu, command = procs[pid]
        if "machopo" not in command:
            continue
        m = re.search(r"--type=(\w+)", command)
        kind = m.group(1) if m else "browser"
        parts = [float(x) for x in cpu.split(":")]
        seconds = parts[-1] + 60 * parts[-2] + (3600 * parts[-3] if len(parts) > 2 else 0)
        result[kind] = result.get(kind, 0.0) + seconds
    return result


def main(binary: str, switch: str, url: str, log_path: Path, seconds: float) -> None:
    profile = log_path.parent / f"profile-cpu{switch.strip('-')}"
    subprocess.run(["rm", "-rf", str(profile)], check=True)
    with open(log_path, "w") as log:
        command = [binary, "--remote-debugging-pipe", switch, "--use-mock-keychain", "--user-data-dir", str(profile)]
        process, to_browser, from_browser = common.start_with_pipe(
            command, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env={**os.environ, "RUST_LOG": "info"})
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
            session = pipe.call("Target.attachToTarget", {"targetId": pages[0]["targetId"], "flatten": True})["sessionId"]
            pipe.call("Page.navigate", {"url": url}, session=session)
            time.sleep(4)
            # bash execs machopo, so the pipe's process is machopo itself.
            root = process.pid
            before, t0 = cpu_seconds(root), time.monotonic()
            time.sleep(seconds)
            after, t1 = cpu_seconds(root), time.monotonic()
        finally:
            pipe.close(grace=5)
    wall = t1 - t0
    total = 0.0
    for kind in sorted(after):
        used = (after[kind] - before.get(kind, 0.0)) / wall * 100
        total += used
        print(f"  {kind}: {used:.1f}% of a core")
    print(f"  all: {total:.1f}% of a core over {wall:.1f} s")
    gaps = [line.split("PROTO_PRESENTS ", 1)[1].strip() for line in log_path.read_text(errors="replace").splitlines()
            if "PROTO_PRESENTS" in line]
    print("  presents:", *gaps[2:], sep="\n    ")


if __name__ == "__main__":
    binary, switch, url, log = sys.argv[1:5]
    main(binary, switch, url, Path(log), float(sys.argv[5]) if len(sys.argv) > 5 else 20)

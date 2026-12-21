"""PROTOTYPE: anim_cpu.py on Linux: runs anim.html in a window for a while
and gives the CPU each machopo process used (from /proc, in 10 ms ticks:
`ps` gives whole seconds), and from the PROTO_FRAME lines of wayland.patch
how long a frame takes from Viz to the window's commit.

    python3 anim_cpu_linux.py <machopo> <mode switch> <page url> <log> [seconds]
"""
import os
import re
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts" / "bench"))
import common  # noqa: E402

TICK = os.sysconf("SC_CLK_TCK")


def tree(root):
    kids = {}
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            stat = open(f"/proc/{pid}/stat").read()
        except OSError:
            continue
        ppid = int(stat.rsplit(")", 1)[1].split()[1])
        kids.setdefault(ppid, []).append(int(pid))
    out, todo = [], [root]
    while todo:
        p = todo.pop()
        out.append(p)
        todo += kids.get(p, [])
    return out


def cpu(root):
    result = {}
    for pid in tree(root):
        try:
            stat = open(f"/proc/{pid}/stat").read()
            cmd = open(f"/proc/{pid}/cmdline", "rb").read().replace(b"\0", b" ").decode(errors="replace")
        except OSError:
            continue
        if "machopo" not in cmd:
            continue
        fields = stat.rsplit(")", 1)[1].split()
        used = (int(fields[11]) + int(fields[12])) / TICK
        m = re.search(r"--type=(\w+)", cmd)
        kind = m.group(1) if m else "browser"
        result[kind] = result.get(kind, 0.0) + used
    return result


def main(binary, switch, url, log_path, seconds):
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
            root = process.pid
            before, t0, ns0 = cpu(root), time.monotonic(), time.time_ns()
            time.sleep(seconds)
            after, t1, ns1 = cpu(root), time.monotonic(), time.time_ns()
        finally:
            pipe.close(grace=5)
    wall = t1 - t0
    total = 0.0
    parts = []
    for kind in sorted(after):
        used = (after[kind] - before.get(kind, 0.0)) / wall * 100
        total += used
        parts.append(f"{kind} {used:.1f}%")
    steps = []
    for line in log_path.read_text(errors="replace").splitlines():
        m = re.search(r"PROTO_FRAME (\w+) (\d+)", line)
        if m and ns0 <= int(m.group(2)) <= ns1:
            steps.append((m.group(1), int(m.group(2))))
    lat, drawn = [], None
    for kind, t in steps:
        if kind == "drawn":
            drawn = t
        elif kind == "committed" and drawn is not None:
            lat.append((t - drawn) / 1e6)
            drawn = None
    lat.sort()
    q = lambda p: lat[min(len(lat) - 1, int(len(lat) * p))] if lat else float("nan")
    frames = len(lat) / wall
    print(f"{switch}: {' '.join(parts)}; all {total:.1f}% over {wall:.1f} s; {frames:.1f} frames/s; "
          f"drawn->committed p50 {q(0.5):.3f} p90 {q(0.9):.3f} p99 {q(0.99):.3f} max {lat[-1] if lat else float('nan'):.3f} ms")


if __name__ == "__main__":
    binary, switch, url, log = sys.argv[1:5]
    main(binary, switch, url, Path(log), float(sys.argv[5]) if len(sys.argv) > 5 else 20)

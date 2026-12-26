"""PROTOTYPE (not merged): runs `bench` one way after another and says what the
machine drew. Reads only: the battery, amdgpu's sensor, and the time that each
process kept the GPU busy, by the kernel (`drm-engine-gfx` of `fdinfo`).

    python3 measure.py <bench> <window|full|cover> <video height> <fps> <rounds> <seconds> [way ...]

The ways take turns, in the other order each round. `today` is `composited`
with the buffers' layout as machopo's; `composited` changes it to one that the
screen can read, if the compositor says so. Unplug the charger for the whole
machine's power; on it there is only the GPU's (an APU's: the whole chip's).
Let no notification be on the screen: while one is, GNOME composes all that it
shows (`zero-copy %` tells).
"""
import collections
import glob
import os
import re
import statistics
import subprocess
import sys
import time

WAYS = {"still": ("still", {}), "today": ("composited", {"L3KEEP": "1"}), "composited": ("composited", {}),
        "layer": ("layer", {}), "black": ("black", {})}


def read(path):
    try:
        with open(path) as file:
            return file.read().strip()
    except OSError:
        return ""


def battery():
    """What the battery gives, in W; None on the charger."""
    for b in glob.glob("/sys/class/power_supply/BAT*"):
        if read(f"{b}/status") == "Discharging":
            if power := read(f"{b}/power_now"):
                return int(power) / 1e6
            return int(read(f"{b}/current_now")) * int(read(f"{b}/voltage_now")) / 1e12
    return None


def busy(pid):
    """The time that `pid` has kept the GPU's drawing engine busy, in ms; None if it can't be read."""
    clients = {}
    for info in glob.glob(f"/proc/{pid}/fdinfo/*"):
        text = read(info)
        client, engine = re.search(r"drm-client-id:\s+(\d+)", text), re.search(r"drm-engine-gfx:\s+(\d+)", text)
        if client and engine:
            clients[client[1]] = int(engine[1]) / 1e6
    return sum(clients.values()) if clients else None


def main():
    bench, where, height, fps, rounds, seconds, *ways = sys.argv[1:]
    rounds, seconds, ways = int(rounds), float(seconds), ways or list(WAYS)
    device = next(d for d in glob.glob("/sys/class/drm/card*/device") if glob.glob(f"{d}/hwmon/hwmon*/power1_*"))
    sensor = sorted(glob.glob(f"{device}/hwmon/hwmon*/power1_average") + glob.glob(f"{device}/hwmon/hwmon*/power1_input"))[0]
    shell = subprocess.run(["pgrep", "-o", "-x", "gnome-shell|kwin_wayland"], capture_output=True, text=True).stdout.strip()
    light = (glob.glob("/sys/class/backlight/*/brightness") or [""])[0]
    lights = {read(light)}
    got, how = collections.defaultdict(list), {}
    for n in range(rounds):
        for way in ways if n % 2 == 0 else ways[::-1]:
            mode, env = WAYS[way]
            child = subprocess.Popen([bench, mode, where, height, fps, str(int(seconds + 3))], stdout=subprocess.PIPE,
                                     text=True, env={**os.environ, **env})
            # Its layout changes after a second, and the battery's reading follows slowly.
            time.sleep(4)
            samples = collections.defaultdict(list)
            before = busy(child.pid), busy(shell)
            began = time.time()
            while time.time() < began + seconds:
                samples["whole machine W"].append(battery())
                samples["GPU W"].append(int(read(sensor)) / 1e6)
                samples["GPU busy %"].append(int(read(f"{device}/gpu_busy_percent")))
                # Seldom: each reading wakes what it reads.
                time.sleep(0.5)
            took = (time.time() - began) * 10
            row = {what: statistics.mean(v) for what, v in samples.items() if None not in v}
            for what, a, b in zip(("ours %", "compositor %"), before, (busy(child.pid), busy(shell))):
                if a is not None and b is not None:
                    row[what] = (b - a) / took
            how[way] = child.communicate()[0].strip().split("; ")[-3:]
            if zero := re.search(r"zero-copy (\d+), composed (\d+)", "; ".join(how[way])):
                row["zero-copy %"] = 100 * int(zero[1]) / max(int(zero[1]) + int(zero[2]), 1)
            got[way].append(row)
            lights.add(read(light))
            print(n + 1, way, " ".join(f"{k} {v:.2f}" for k, v in row.items()), flush=True)
    print(f"== {where} {height}p {fps} fps, {rounds} rounds of {seconds:.0f} s: mean (least-most); backlight {sorted(lights)}")
    for way in ways:
        print(f"{way}: {'; '.join(how[way])}")
        for what in got[way][0]:
            values = [row[what] for row in got[way]]
            print(f"    {what:16} {statistics.mean(values):7.2f} ({min(values):.2f}-{max(values):.2f})")


if __name__ == "__main__":
    main()

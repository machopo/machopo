"""PROTOTYPE (not merged): runs `bench` one way after another and says how busy
the GPU was, for the program and for DWM, and what the board drew. Reads only:
Windows' "GPU Engine" counters, and the sensors of AMD's driver (ADL).

    python measure.py <bench.exe> <window|full> <video height> <fps> <rounds> <seconds>

The ways take turns, in the other order each round, so that what else the
machine does falls on all of them. Close what plays video first.
"""
import collections
import ctypes as C
import os
import re
import statistics
import subprocess
import sys
import time
from ctypes import wintypes as W

MODES = ["still", "composited", "chain", "overlay"]
# ADL's numbers of the sensors: the graphics clock, the memory's, the board's power.
GFX_MHZ, MEMORY_MHZ, BOARD_W = 1, 2, 73


class Value(C.Structure):
    _fields_ = [("status", W.DWORD), ("double", C.c_double)]


class Item(C.Structure):
    _fields_ = [("name", W.LPWSTR), ("value", Value)]


class Engines:
    """How busy each process kept the GPU's engines between two `collect`s, in percent."""

    def __init__(self):
        self.pdh = C.WinDLL("pdh")
        self.query, self.counter = C.c_void_p(), C.c_void_p()
        assert self.pdh.PdhOpenQueryW(None, 0, C.byref(self.query)) == 0
        path = r"\GPU Engine(*)\Utilization Percentage"
        assert self.pdh.PdhAddEnglishCounterW(self.query, path, 0, C.byref(self.counter)) == 0

    def collect(self):
        assert self.pdh.PdhCollectQueryData(self.query) == 0

    def read(self):
        size, count, as_double = W.DWORD(0), W.DWORD(0), 0x200
        get = self.pdh.PdhGetFormattedCounterArrayW
        get(self.counter, as_double, C.byref(size), C.byref(count), None)
        buffer = C.create_string_buffer(size.value)
        assert get(self.counter, as_double, C.byref(size), C.byref(count), buffer) == 0
        items = C.cast(buffer, C.POINTER(Item))
        busy = collections.Counter()
        for item in items[: count.value]:
            pid = re.match(r"pid_(\d+)_", item.name)
            if pid and item.value.status in (0, 1):
                busy[int(pid[1])] += item.value.double
        return busy


class Sensor(C.Structure):
    _fields_ = [("supported", C.c_int), ("value", C.c_int)]


class Log(C.Structure):
    _fields_ = [("size", C.c_int), ("sensors", Sensor * 256)]


class Sensors:
    def __init__(self):
        self.adl = C.WinDLL(r"C:\Windows\System32\atiadlxx.dll")
        self.context, self.kept = C.c_void_p(), []

        def allocate(size):
            self.kept.append(C.create_string_buffer(size))
            return C.addressof(self.kept[-1])

        self.allocate = C.WINFUNCTYPE(C.c_void_p, C.c_int)(allocate)
        assert self.adl.ADL2_Main_Control_Create(self.allocate, 1, C.byref(self.context)) == 0
        self.adapter = next(i for i in range(8) if self.log(i))

    def log(self, adapter):
        log = Log()
        log.size = C.sizeof(Log)
        if self.adl.ADL2_New_QueryPMLogData_Get(self.context, adapter, C.byref(log)) != 0:
            return {}
        return {i: s.value for i, s in enumerate(log.sensors) if s.supported}

    def read(self):
        return self.log(self.adapter)


def main():
    bench, where, height, fps, rounds, seconds = sys.argv[1:]
    rounds, seconds = int(rounds), float(seconds)
    find = ["powershell", "-NoProfile", "-c", "(Get-Process dwm).Id"]
    dwm = int(subprocess.run(find, capture_output=True, text=True).stdout)
    sensors, got, how = Sensors(), collections.defaultdict(list), {}
    for n in range(rounds):
        for mode in MODES if n % 2 == 0 else MODES[::-1]:
            command = [bench, mode, where, height, fps, str(int(seconds + 4))]
            child = subprocess.Popen(command, stdout=subprocess.PIPE, text=True, env=dict(os.environ, L3PATH="shared"))
            time.sleep(2.5)
            engines, read = Engines(), []
            engines.collect()
            end = time.time() + seconds
            while time.time() < end:
                read.append(sensors.read())
                time.sleep(0.1)
            engines.collect()
            busy = engines.read()
            how[mode] = child.communicate()[0].strip().split("; ")[-1]
            got[mode].append(
                {
                    "board W": statistics.mean(r[BOARD_W] for r in read),
                    "ours %": busy[child.pid],
                    "DWM %": busy[dwm],
                    "others %": sum(v for pid, v in busy.items() if pid not in (child.pid, dwm)),
                    "gfx MHz": statistics.mean(r[GFX_MHZ] for r in read),
                    "memory MHz": statistics.mean(r[MEMORY_MHZ] for r in read),
                }
            )
    print(f"== {where} {height}p {fps} fps, {rounds} rounds of {seconds:.0f} s: mean (least-most)")
    for mode in MODES:
        print(f"{mode}: {how[mode]}")
        for what in got[mode][0]:
            values = [g[what] for g in got[mode]]
            print(f"    {what:11} {statistics.mean(values):7.2f} ({min(values):.2f}-{max(values):.2f})")


if __name__ == "__main__":
    main()

"""PROTOTYPE (not merged): runs `bench` one way after another and says what the
machine drew. Reads only, and needs no password: the energy counters of the
chip (IOReport's "Energy Model", which `powermetrics` reads too), the whole
machine's power (the SMC's `PSTR`), and the time that each process kept the GPU
busy (the GPU driver's `accumulatedGPUTime`).

    caffeinate -di python3 measure.py [--powermetrics FILE] <bench> <window|full> <video height> <fps> <rounds> <seconds> [way ...]

The ways take turns, in the other order each round. `WindowServer %` says who
composes: while it draws nothing with the GPU, the display hardware does.
Unplug the charger, fix the brightness, close what plays video, touch nothing.

FILE is what this wrote, in another terminal, over the whole run, to compare:

    sudo powermetrics --samplers cpu_power,gpu_power -f plist -i 1000 -n 900 -b 0 -o FILE
"""
import collections
import ctypes as C
import datetime
import os
import plistlib
import re
import statistics
import struct
import subprocess
import sys
import time

WAYS = {
    "still": ("still", {}),
    "composited": ("composited", {}),
    "layer": ("layer", {}),
    "black": ("black", {}),
    "avlayer": ("avlayer", {}),
    "avpage": ("avpage", {}),
    "layer-local": ("layer", {"L3TREE": "local"}),
    "composited-local": ("composited", {"L3TREE": "local"}),
    "layer-709": ("layer", {"L3TAG": "709"}),
}
UTF8 = 0x08000100
P = C.c_void_p


def function(library, name, result, *arguments):
    f = getattr(library, name)
    f.restype, f.argtypes = result, arguments
    return f


class Energy:
    """What the chip's parts have used between two `sample`s, in mW."""

    PARTS = {
        "GPU mW": ["GPU", "GPU SRAM"],
        "CPU mW": ["CPU Energy"],
        "display mW": ["DISP", "DISPEXT"],
        "memory mW": ["DRAM", "DCS", "AMCC"],
    }

    def __init__(self):
        cf = C.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
        io = C.CDLL("/usr/lib/libIOReport.dylib")
        self.string = function(cf, "CFStringCreateWithCString", P, P, C.c_char_p, C.c_uint32)
        self.text = function(cf, "CFStringGetCString", C.c_bool, P, C.c_char_p, C.c_long, C.c_uint32)
        self.count = function(cf, "CFArrayGetCount", C.c_long, P)
        self.at = function(cf, "CFArrayGetValueAtIndex", P, P, C.c_long)
        self.get = function(cf, "CFDictionaryGetValue", P, P, P)
        self.samples = function(io, "IOReportCreateSamples", P, P, P, P)
        self.delta = function(io, "IOReportCreateSamplesDelta", P, P, P, P)
        self.name = function(io, "IOReportChannelGetChannelName", P, P)
        self.unit = function(io, "IOReportChannelGetUnitLabel", P, P)
        self.value = function(io, "IOReportSimpleGetIntegerValue", C.c_int64, P, P)
        find = function(io, "IOReportCopyChannelsInGroup", P, P, P, C.c_uint64, C.c_uint64, C.c_uint64)
        subscribe = function(io, "IOReportCreateSubscription", P, P, P, C.POINTER(P), C.c_uint64, P)
        self.channels = P()
        model = find(self.string(None, b"Energy Model", UTF8), None, 0, 0, 0)
        self.subscription = subscribe(None, model, C.byref(self.channels), 0, None)
        self.key = self.string(None, b"IOReportChannels", UTF8)

    def read(self, string):
        buffer = C.create_string_buffer(128)
        return buffer.value.decode().strip() if self.text(string, buffer, 128, UTF8) else ""

    def sample(self):
        return self.samples(self.subscription, self.channels, None), time.monotonic()

    def between(self, a, b):
        array, used = self.get(self.delta(a[0], b[0], None), self.key), {}
        for i in range(self.count(array)):
            channel = self.at(array, i)
            joules = self.value(channel, None) * {"mJ": 1e-3, "uJ": 1e-6, "nJ": 1e-9}.get(self.read(self.unit(channel)), 0)
            used[self.read(self.name(channel))] = joules
        return {part: 1e3 * sum(used[n] for n in names) / (b[1] - a[1]) for part, names in self.PARTS.items()}


class Version(C.Structure):
    _fields_ = [("numbers", C.c_uint8 * 4), ("release", C.c_uint16)]


class Limits(C.Structure):
    _fields_ = [("version", C.c_uint16), ("length", C.c_uint16), ("cpu", C.c_uint32), ("gpu", C.c_uint32), ("memory", C.c_uint32)]


class KeyInfo(C.Structure):
    _fields_ = [("size", C.c_uint32), ("type", C.c_uint32), ("attributes", C.c_uint8)]


class KeyData(C.Structure):
    _fields_ = [
        ("key", C.c_uint32), ("version", Version), ("limits", Limits), ("info", KeyInfo), ("result", C.c_uint8),
        ("status", C.c_uint8), ("command", C.c_uint8), ("data", C.c_uint32), ("bytes", C.c_uint8 * 32),
    ]


class Smc:
    """The system management controller's sensors, of which `PSTR` is the
    whole machine's power, in W. It has a new one each second."""

    READ, KEY_INFO = 5, 9

    def __init__(self):
        self.io = C.CDLL("/System/Library/Frameworks/IOKit.framework/IOKit")
        self.io.IOServiceMatching.restype = P
        self.io.IOServiceGetMatchingService.argtypes = [C.c_uint32, P]
        service = self.io.IOServiceGetMatchingService(0, self.io.IOServiceMatching(b"AppleSMC"))
        task = C.c_uint32.in_dll(C.CDLL(None), "mach_task_self_").value
        self.connection = C.c_uint32()
        assert self.io.IOServiceOpen(service, task, 0, C.byref(self.connection)) == 0

    def call(self, data):
        out, size = KeyData(), C.c_size_t(C.sizeof(KeyData))
        r = self.io.IOConnectCallStructMethod(
            self.connection, 2, C.byref(data), C.c_size_t(C.sizeof(KeyData)), C.byref(out), C.byref(size))
        assert r == 0 and out.result == 0
        return out

    def power(self):
        data = KeyData(key=struct.unpack(">I", b"PSTR")[0], command=self.KEY_INFO)
        data.info.size, data.command = self.call(data).info.size, self.READ
        return struct.unpack("<f", bytes(self.call(data).bytes[:4]))[0]


def ioreg(name):
    return subprocess.run(["ioreg", "-r", "-c", name, "-l", "-w0"], capture_output=True, text=True).stdout


def busy():
    """The time that each process has kept the GPU busy, in ms."""
    times = collections.Counter()
    used = 0
    for line in ioreg("AGXDeviceUserClient").splitlines():
        if '"AppUsage"' in line:
            used = sum(int(t) for t in re.findall(r'"accumulatedGPUTime"=(\d+)', line)) / 1e6
        elif who := re.search(r'"IOUserClientCreator" = "pid (\d+), (.*)"', line):
            times[who[2] if who[2] == "WindowServer" else int(who[1])] += used
            used = 0
    return times


def light():
    return re.search(r'"brightness"=\{[^}]*"value"=(\d+)', ioreg("AppleARMBacklight"))[1]


def charging():
    return '"ExternalConnected" = Yes' in ioreg("AppleSmartBattery")


def powermetrics(path, spans):
    """The means of `powermetrics`' samples that are wholly in each of `spans`."""
    found = [[] for _ in spans]
    for text in open(path, "rb").read().split(b"\0"):
        try:
            sample = plistlib.loads(text.strip())
        except Exception:  # The last may be half written.
            continue
        # To the second: a sample is as long as one.
        end = sample["timestamp"].replace(tzinfo=datetime.timezone.utc).timestamp()
        for i, (a, b) in enumerate(spans):
            if a + 1.5 <= end <= b - 0.5:
                chip = sample["processor"]
                found[i].append((chip["gpu_power"], chip["cpu_power"]))
    return [[statistics.mean(v) for v in zip(*f)] if f else None for f in found]


def main():
    arguments, metrics = sys.argv[1:], None
    if arguments[0] == "--powermetrics":
        metrics, arguments = arguments[1], arguments[2:]
    bench, where, height, fps, rounds, seconds, *ways = arguments
    rounds, seconds, ways = int(rounds), float(seconds), ways or ["still", "composited", "layer"]
    energy, smc = Energy(), Smc()
    got, spans, lights = collections.defaultdict(list), [], {light()}
    settle = 2
    print(f"on {'the charger' if charging() else 'the battery'}, brightness {light()} of 65536", flush=True)
    for n in range(rounds):
        for way in ways if n % 2 == 0 else ways[::-1]:
            mode, env = WAYS[way]
            # Longer than it is measured: what it used is read while it runs.
            child = subprocess.Popen([bench, mode, where, height, fps, str(settle + seconds + 2)],
                                     stdout=subprocess.PIPE, text=True, env={**os.environ, **env})
            # It says so once the window is as it will be.
            said = child.stdout.readline()
            assert ("; 2560x1440 at" in said) == (where == "window"), said
            time.sleep(settle)
            before, a, began = busy(), energy.sample(), time.time()
            watts = []
            while time.time() < began + seconds:
                watts.append(smc.power())
                time.sleep(0.5)
            b, after = energy.sample(), busy()
            assert child.poll() is None, "it ended before it was measured"
            took = b[1] - a[1]
            row = {"whole machine W": statistics.mean(watts), **energy.between(a, b)}
            row["ours %"] = (after[child.pid] - before[child.pid]) / took / 10
            row["WindowServer %"] = (after["WindowServer"] - before["WindowServer"]) / took / 10
            row["others %"] = sum(after[p] - before[p] for p in after.keys() & before.keys()
                                  if p not in (child.pid, "WindowServer")) / took / 10
            row["pictures/s"] = float(re.search(r"([\d.]+) a second", child.communicate()[0])[1])
            got[way].append(row)
            size = said.split("; ", 1)[1].strip()
            spans.append((way, row, (began, began + took)))
            lights.add(light())
            print(n + 1, way, f"[{began:.0f}-{began + took:.0f}]", " ".join(f"{k} {v:.2f};" for k, v in row.items()), flush=True)
    if metrics:
        time.sleep(2)
        for (_, row, _), means in zip(spans, powermetrics(metrics, [s for *_, s in spans])):
            if means:
                row["powermetrics GPU"], row["powermetrics CPU"] = means
    print(f"== {where} {height}p {fps} fps, {rounds} rounds of {seconds:.0f} s: mean (least-most); brightness {sorted(lights)}; {size}"
          f"{'; on the charger' if charging() else ''}")
    for way in ways:
        print(way)
        for what in got[way][0]:
            values = [row[what] for row in got[way] if what in row]
            print(f"    {what:16} {statistics.mean(values):8.2f} ({min(values):.2f}-{max(values):.2f})")


if __name__ == "__main__":
    main()

"""PROTOTYPE (windows.patch): machopo's window on Windows, its Viz as threads,
in a GPU process with the browser's ticks, or in one with its own; what is
on the screen where the window is, and the log's PROTO_ lines.

    python3 windows.py manifest                  # once a build, for A
    python3 windows.py show                      # a screenshot in each mode
    python3 windows.py measure <rounds> <seconds> <flips> [NAME=value...]
    python3 windows.py resize <rounds> [--lag]
    python3 windows.py layer <rounds> <seconds> [busy processes]
    python3 windows.py edges <rounds>
    python3 windows.py stuck                     # the GPU process suspended
    python3 windows.py restart [NAME=value...]   # the GPU process killed twice
    python3 windows.py lost [NAME=value...]      # about:gpulost twice

The windows open on the screen, above the others; logs, profiles and
screenshots go to target/prototype-windows/. MACHOPO_GPU_ADAPTER=cpu is WARP.
"""

import ctypes
import os
import random
import re
import shutil
import statistics
import struct
import subprocess
import sys
import threading
import time
import zlib
from ctypes import wintypes
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8")
ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts" / "bench"))
import common  # noqa: E402
u, g = ctypes.windll.user32, ctypes.windll.gdi32
ctypes.windll.shcore.SetProcessDpiAwareness(2)
for f in (u.GetDC, g.CreateCompatibleDC, g.CreateCompatibleBitmap, g.SelectObject): f.restype = ctypes.c_void_p
g.CreateCompatibleBitmap.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int]
g.CreateCompatibleDC.argtypes = [ctypes.c_void_p]
g.SelectObject.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
g.BitBlt.argtypes = [ctypes.c_void_p] + [ctypes.c_int]*4 + [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, wintypes.DWORD]
g.GetDIBits.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint]
g.DeleteObject.argtypes = [ctypes.c_void_p]; g.DeleteDC.argtypes = [ctypes.c_void_p]; u.ReleaseDC.argtypes=[ctypes.c_void_p]*2

class Machopo:
    def __init__(self, name, switches, env=None, binary=None, keep_profile=False):
        self.dir = OUT; self.log_path = self.dir / f"{name}.log"
        profile = self.dir / f"profile-{name}"
        shutil.rmtree(profile, ignore_errors=True)
        self.log = open(self.log_path, "w")
        command = [str(binary or ROOT / "target/debug/machopo.exe"), "--remote-debugging-pipe", *switches, "--user-data-dir", str(profile)]
        self.process, a, b = common.start_with_pipe(command, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log,
            env={**os.environ, "RUST_LOG": "info", "NO_COLOR": "1", **(env or {})})
        self.pipe = common.CdpPipe(self.process, a, b); self.pipe.name = "machopo"
        deadline = time.monotonic() + 30
        while True:
            pages = [i for i in self.pipe.call("Target.getTargets")["targetInfos"] if i.get("type") == "page"]
            if pages: break
            if time.monotonic() > deadline: raise RuntimeError("no tab")
            time.sleep(0.05)
        self.target = pages[0]["targetId"]
        self.session = self.pipe.call("Target.attachToTarget", {"targetId": self.target, "flatten": True})["sessionId"]
        self.window = self.pipe.call("Browser.getWindowForTarget", {"targetId": self.target})["windowId"]
    def navigate(self, url): self.pipe.call("Page.navigate", {"url": url}, session=self.session)
    def size(self, w, h): self.pipe.call("Browser.setWindowBounds", {"windowId": self.window, "bounds": {"width": w, "height": h}})
    def hwnd(self):
        found = []
        @ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)
        def each(h, _):
            pid = wintypes.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(pid))
            if pid.value == self.process.pid and u.IsWindowVisible(h): found.append(h)
            return True
        u.EnumWindows(each, 0); return found[0] if found else None
    def client(self):
        r, p = wintypes.RECT(), wintypes.POINT(0, 0); h = self.hwnd()
        u.GetClientRect(h, ctypes.byref(r)); u.ClientToScreen(h, ctypes.byref(p)); return p.x, p.y, r.right, r.bottom
    def close(self):
        try: self.pipe.close(grace=5)
        finally: self.log.close()
    def children(self):
        out = subprocess.run(["powershell", "-NoProfile", "-Command",
            f"Get-CimInstance Win32_Process -Filter 'ParentProcessId={self.process.pid} OR ProcessId={self.process.pid}' | ForEach-Object {{ \"$($_.ProcessId)|$($_.KernelModeTime + $_.UserModeTime)|$($_.PrivatePageCount)|$($_.CommandLine)\" }}"],
            capture_output=True, text=True, errors="replace").stdout
        rows = []
        for line in out.splitlines():
            pid, cpu, mem, cmd = line.split("|", 3)
            kind = "gpu" if "--type=gpu" in cmd else "renderer" if "--type=" in cmd else "browser"
            if "machopo" in cmd: rows.append((int(pid), kind, int(cpu) / 1e7, int(mem)))
        return rows

def grab(x, y, w, h):
    """The screen's pixels there: BGRA rows, top first."""
    screen = u.GetDC(None); dc = g.CreateCompatibleDC(screen); bmp = g.CreateCompatibleBitmap(screen, w, h)
    g.SelectObject(dc, bmp); g.BitBlt(dc, 0, 0, w, h, screen, x, y, 0x00CC0020)
    head = ctypes.create_string_buffer(struct.pack("<IiiHHIIiiII", 40, w, -h, 1, 32, 0, 0, 0, 0, 0, 0))
    data = ctypes.create_string_buffer(w * h * 4); g.GetDIBits(dc, bmp, 0, h, data, head, 0)
    g.DeleteDC(dc); g.DeleteObject(bmp); u.ReleaseDC(None, screen); return data.raw

def png(path, w, h, bgra):
    rows = bytearray()
    for y in range(h):
        r = bgra[y*w*4:(y+1)*w*4]; o = bytearray(w*3); o[0::3] = r[2::4]; o[1::3] = r[1::4]; o[2::3] = r[0::4]; rows += b"\0" + o
    c = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    Path(path).write_bytes(b"\x89PNG\r\n\x1a\n" + c(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + c(b"IDAT", zlib.compress(bytes(rows), 1)) + c(b"IEND", b""))

ANIM = Path(__file__).with_name("anim.html").as_uri()
OUT = ROOT / "target" / "prototype-windows"
ALL_MODES = {
    "thread": (["--in-process-gpu"], {}),
    "B": (["--gpu-process"], {}),
    "A": (["--gpu-process"], {"MACHOPO_PROTO_CHILD": "1"}),
    # The child window larger than any screen, never resized.
    "A-big": (["--gpu-process"], {"MACHOPO_PROTO_CHILD": "1", "MACHOPO_PROTO_CHILD_BIG": "1"}),
    # B with the VSync the GPU process's own.
    "B-own-vsync": (["--gpu-process"], {"MACHOPO_PROTO_GPU_VSYNC": "1"}),
}
MODES = {name: ALL_MODES[name] for name in os.environ.get("MODES", "thread,B,A").split(",")}
g.GetPixel.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int]; g.GetPixel.restype = ctypes.c_uint
S = 40; up = [(800 + 600 * i // S, 600 + 400 * i // S) for i in range(S + 1)]; SIZES = up + up[::-1][1:]


def q(v, p): return sorted(v)[min(len(v) - 1, int(len(v) * p))] if v else float("nan")


k32 = ctypes.windll.kernel32; k32.OpenProcess.restype = ctypes.c_void_p; k32.TerminateProcess.argtypes = [ctypes.c_void_p, ctypes.c_uint]
def gpu_of(m): return next((p for p, k, _, _ in m.children() if k == "gpu"), None)
def kill(pid): k32.TerminateProcess(k32.OpenProcess(1, False, pid), 9)
def watch(m, t, ms):
    x, y, w, h = m.client(); seen = []
    while (now := (time.perf_counter() - t) * 1000) < ms:
        d = grab(x, y + 230, w, 3); seen.append((round(now), d.find(b"\x33\x33\xdd") // 4, d[(w - 30) * 4:(w - 30) * 4 + 3].hex()))
    states = [s for i, s in enumerate(seen) if i == 0 or ((s[1] >= 0), s[2]) != ((seen[i - 1][1] >= 0), seen[i - 1][2])]
    moves = [s[0] for i, s in enumerate(seen) if i == 0 or s[1:] != seen[i - 1][1:]]
    return states, "longest still (ms, from)", max(((b - a, a) for a, b in zip(moves, moves[1:])), default=None)


def flip(m, n, x, y):
    dc = u.GetDC(None); out = []
    for i in range(n):
        time.sleep(0.05 + random.random() * 0.02)
        colour, want = (("#ff0000", 0x0000FF), ("#0000ff", 0xFF0000))[i % 2]
        t = time.perf_counter()
        m.pipe.call("Runtime.evaluate", {"expression": f"document.body.style.background='{colour}'"}, session=m.session)
        while g.GetPixel(dc, x, y) != want:
            if time.perf_counter() - t > 1: break
        out.append((time.perf_counter() - t) * 1000)
    u.ReleaseDC(None, dc); return out


def measure(rounds, seconds, flips, extra):
    total = {k: {"cpu": {}, "busy": [], "idle": [], "log": []} for k in MODES}
    for r in range(rounds):
        for name, (sw, env) in MODES.items():
            m = Machopo(f"measure-{name}-{r}", sw, {**env, **extra})
            try:
                m.navigate(ANIM); m.size(1600, 1000); time.sleep(3)
                before, t0 = {p: (k, c) for p, k, c, _ in m.children()}, time.monotonic()
                time.sleep(seconds)
                after, wall = m.children(), None; wall = time.monotonic() - t0
                use = {}
                for p, k, c, _ in after: use[k] = use.get(k, 0) + (c - before.get(p, (k, 0))[1]) / wall * 100
                for k, v in use.items(): total[name]["cpu"].setdefault(k, []).append(v)
                x, y, w, h = m.client(); px, py = x + w // 2, y + h - 40
                total[name]["busy"] += flip(m, flips, px, py)
                m.navigate("data:text/html,<body>still"); time.sleep(1)
                total[name]["idle"] += flip(m, flips, px, py)
            finally: m.close()
            text = m.log_path.read_text(errors="replace")
            lines = [l.split("PROTO_PRESENTS ")[1] for l in text.splitlines() if "PROTO_PRESENTS" in l]
            ticks = [l.split("PROTO_TICK ")[1] for l in text.splitlines() if "PROTO_TICK" in l]
            total[name]["log"].append((lines[3:6], ticks[2:4]))
    for name, d in total.items():
        print("==", name)
        print("  cpu % of a core:", {k: f"{statistics.mean(v):.1f} ({min(v):.1f}-{max(v):.1f})" for k, v in d["cpu"].items()}, f"all {sum(statistics.mean(v) for v in d['cpu'].values()):.1f}")
        for k in ("busy", "idle"): print(f"  colour asked -> on screen, {k}: n={len(d[k])} p50={q(d[k], .5):.1f} p90={q(d[k], .9):.1f} p99={q(d[k], .99):.1f} ms")
        for lines, ticks in d["log"]: print("  ", *[re.sub(r" errors.*", "", l) for l in lines], *ticks, sep="\n     ")


def lag(m, stop, out):
    h = m.hwnd(); n = 420
    while not stop.is_set():
        r, p = wintypes.RECT(), wintypes.POINT(0, 0); u.GetClientRect(h, ctypes.byref(r)); u.ClientToScreen(h, ctypes.byref(p))
        data = grab(p.x + r.right - n, p.y + r.bottom - n, n, n)
        r2 = wintypes.RECT(); u.GetClientRect(h, ctypes.byref(r2))
        if (r2.right, r2.bottom) != (r.right, r.bottom): out["moved"] += 1; continue
        right = bottom = -1
        for y in range(n - 12, -1, -8):
            at = data.rfind(b"\x33\xaa\x33", y * n * 4, (y + 1) * n * 4)
            if at >= 0: bottom = y; right = (at - y * n * 4) // 4; break
        out["none" if right < 0 else "seen"].append(0 if right < 0 else max(n - 1 - right, 0))


def resize(rounds, looking, step=0.016):
    total = {}
    for r in range(rounds):
        for name, (sw, env) in MODES.items():
            m = Machopo(f"resize-{name}-{r}", sw, env); out = {"seen": [], "none": [], "moved": 0}
            try:
                m.navigate(ANIM); m.size(800, 600); time.sleep(2.5)
                stop = threading.Event(); t = threading.Thread(target=lag, args=(m, stop, out)); 
                if looking: t.start()
                for _ in range(3):
                    for w, h in SIZES: m.size(w, h); time.sleep(step)
                    time.sleep(0.7)
                stop.set(); t.is_alive() and t.join()
            finally: m.close()
            steps = [(a, int(b), int(c), int(d)) for a, b, c, d in re.findall(r"PROTO_RESIZE (\w+) (\d+) (\d+) (\d+)", m.log_path.read_text(errors="replace"))]
            asked = [s for s in steps if s[0] == "asked"][1:]; done = [s for s in steps if s[0] == "presented"]
            lat = []; never = 0
            for i, (_, w, h, t0) in enumerate(asked):
                p = next((d for _, a, b, d in done if (a, b) == (w, h) and d >= t0), None)
                if p is None or p - t0 > 100e6: never += 1
                else: lat.append((p - t0) / 1e6)
            d = total.setdefault(name, {"lat": [], "never": [], "asked": [], "seen": [], "none": 0, "rate": []})
            d["lat"] += lat; d["never"].append(never); d["asked"].append(len(asked)); d["seen"] += out["seen"]; d["none"] += len(out["none"])
            t0, t1 = asked[0][3], asked[-1][3]; d["rate"].append(sum(t0 <= x[3] <= t1 for x in done) / ((t1 - t0) / 1e9))
    for name, d in total.items():
        print(f"{name}: sizes {d['asked']} not presented within 100 ms {d['never']}; window -> frame of its size p50={q(d['lat'], .5):.1f} p90={q(d['lat'], .9):.1f} p99={q(d['lat'], .99):.1f} max={max(d['lat']):.1f} ms; presents/s {[round(x) for x in d['rate']]}")
        if d["seen"]: print(f"   on screen, content behind the window's right edge: n={len(d['seen'])} (no green {d['none']}) p50={q(d['seen'], .5)} p90={q(d['seen'], .9)} max={max(d['seen'])} px")


def manifest():
    """Says in machopo.exe that it knows Windows 8 and later: a child window
    can be WS_EX_LAYERED only then (A's; CreateWindowExW fails without)."""
    text = b"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
<supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
</assembly>"""
    k = ctypes.windll.kernel32; k.BeginUpdateResourceW.restype = ctypes.c_void_p
    k.UpdateResourceW.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, wintypes.WORD, ctypes.c_char_p, wintypes.DWORD]
    k.EndUpdateResourceW.argtypes = [ctypes.c_void_p, wintypes.BOOL]
    h = k.BeginUpdateResourceW(str(ROOT / "target/debug/machopo.exe"), False)
    print("manifest in:", bool(h and k.UpdateResourceW(h, 24, 1, 1033, text, len(text)) and k.EndUpdateResourceW(h, False)))


def layer(rounds, seconds, busy):
    """A second OS layer moved with a marker drawn into each frame: how far
    apart they are on the screen (7 px is a frame)."""
    total = {}
    for r in range(rounds):
        for name, (sw, env) in MODES.items():
            load = [subprocess.Popen([sys.executable, "-c", "while True: pass"]) for _ in range(busy)]
            m = Machopo(f"layer-{name}-{r}", sw, {**env, "MACHOPO_PROTO_LAYER": "1"})
            try:
                m.navigate(ANIM); m.size(1000, 700); time.sleep(3)
                x, y, w, h = m.client(); end = time.monotonic() + seconds; d = total.setdefault(name, {})
                while time.monotonic() < end:
                    at = grab(x, y + 630, 1000, 61); mark = at.find(b"\xff\x00\xff", 0, 4000); line = at.find(b"\xff\xff\x00", 60 * 4000)
                    off = None if mark < 0 or line < 0 else (line - 60 * 4000 - mark) // 4
                    d[off] = d.get(off, 0) + 1
                if r == 0: png(OUT / f"layer-{name}.png", w, h, grab(x, y, w, h))
            finally:
                m.close(); [p.kill() for p in load]
    for name, d in total.items():
        # The marker goes back to 0 after 120 frames: the same offsets, wrapped.
        frames = {}
        for px, c in d.items():
            f = None if px is None else ((px + 420) % 840 - 420) / 7
            frames[f] = frames.get(f, 0) + c
        n = sum(frames.values()); usual = max(frames, key=frames.get)
        print(f"{name}: {n} looks; the layer is {usual:+.0f} frame from the marker in {frames[usual] / n * 100:.1f}%; frames apart:", dict(sorted(frames.items(), key=lambda i: -i[1])[:8]))


def edges(rounds):
    """What colour the window's right edge has while it grows: the page's
    (f4f4f4), the backdrop's, or whatever is there with nothing drawn."""
    for name, (sw, env) in MODES.items():
        m = Machopo(f"edges-{name}", sw, env); seen = {}; stop = threading.Event()
        def look():
            h = m.hwnd()
            while not stop.is_set():
                r, p = wintypes.RECT(), wintypes.POINT(0, 0); u.GetClientRect(h, ctypes.byref(r)); u.ClientToScreen(h, ctypes.byref(p))
                d = grab(p.x + r.right - 4, p.y + 300, 1, 1); r2 = wintypes.RECT(); u.GetClientRect(h, ctypes.byref(r2))
                if (r.right, r.bottom) == (r2.right, r2.bottom): c = d[:3][::-1].hex(); seen[c] = seen.get(c, 0) + 1
        try:
            m.navigate(ANIM); m.size(800, 600); time.sleep(2.5); t = threading.Thread(target=look); t.start()
            for _ in range(rounds):
                for i in range(0, 60): m.size(800 + 12 * i, 600 + 6 * i); time.sleep(0.016)
                m.size(800, 600); time.sleep(0.3)
            stop.set(); t.join(); n = sum(seen.values())
            print(name, n, "looks:", {k: f"{v / n * 100:.1f}%" for k, v in sorted(seen.items(), key=lambda i: -i[1])[:6]})
        finally: stop.set(); m.close()


def stuck(env):
    """The GPU process suspended whole: how long the browser's window takes to
    resize, move and answer, and what ends it."""
    nt = ctypes.windll.ntdll; k32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    nt.NtSuspendProcess.argtypes = nt.NtResumeProcess.argtypes = [ctypes.c_void_p]
    u.SendMessageTimeoutW.argtypes = [wintypes.HWND, ctypes.c_uint, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint, ctypes.c_void_p]
    for name, (sw, more) in MODES.items():
        if name == "thread": continue
        m = Machopo(f"stuck-{name}", sw, {**more, **env}); handle = None
        try:
            m.navigate(ANIM); m.size(1000, 700); time.sleep(3)
            handle = k32.OpenProcess(0x0800, False, gpu_of(m)); hwnd = m.hwnd()
            for state in ("running", "suspended"):
                if state == "suspended": nt.NtSuspendProcess(handle); time.sleep(0.3)
                answers, moves, sizes = [], [], []
                for i in range(20):
                    t = time.perf_counter(); ok = u.SendMessageTimeoutW(hwnd, 0, None, None, 0, 5000, None); answers.append((time.perf_counter() - t) * 1000 if ok else 5000)
                    t = time.perf_counter(); u.SetWindowPos(hwnd, None, 200 + i, 200 + i, 0, 0, 0x0001 | 0x0004 | 0x0010); moves.append((time.perf_counter() - t) * 1000)
                    t = time.perf_counter(); u.SetWindowPos(hwnd, None, 0, 0, 1500 + 8 * i, 1000 + 8 * i, 0x0002 | 0x0004 | 0x0010); sizes.append((time.perf_counter() - t) * 1000)
                print(name, state, "answers a message p50/max ms:", f"{q(answers, .5):.2f}/{max(answers):.1f}", "moves:", f"{q(moves, .5):.2f}/{max(moves):.1f}", "resizes:", f"{q(sizes, .5):.2f}/{max(sizes):.1f}", flush=True)
            t = time.perf_counter(); m.close(); handle = None
            print(name, f"machopo ends with it suspended: {time.perf_counter() - t:.2f} s, exit {m.process.returncode}", flush=True)
        finally:
            if handle: nt.NtResumeProcess(handle); m.close()


def windows_of(pid):
    found = []
    @ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)
    def each(h, _):
        owner = wintypes.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(owner))
        if owner.value == pid: found.append(h)
        return True
    u.EnumWindows(each, 0); return len(found)


def show():
    for name, (sw, env) in MODES.items():
        m = Machopo(f"show-{name}", sw, env)
        try:
            m.navigate(ANIM); m.size(1000, 700); time.sleep(2.5)
            x, y, w, h = m.client(); png(OUT / f"show-{name}.png", w, h, grab(x, y, w, h))
            children = []
            @ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)
            def each(h, _): children.append(h); return True
            u.EnumChildWindows(m.hwnd(), each, 0)
            u.WindowFromPoint.argtypes = [wintypes.POINT]; u.WindowFromPoint.restype = wintypes.HWND
            print(name, "child windows:", len(children), "top-level windows of the GPU process:", windows_of(gpu_of(m) or 0),
                  "a click on the page goes to the browser's window:", u.WindowFromPoint(wintypes.POINT(x + w // 2, y + h // 2)) == m.hwnd())
        finally: m.close()


def interrupt(how, env):
    for name, (sw, more) in MODES.items():
        if how == "restart" and name == "thread": continue
        m = Machopo(f"{how}-{name}", sw, {**more, **env})
        try:
            m.navigate(ANIM); m.size(1000, 700); time.sleep(4)
            for n in (1, 2):
                before = gpu_of(m); t = time.perf_counter()
                if how == "restart": kill(before); t = time.perf_counter()
                else: m.pipe.call("Machopo.navigateFromAddressBar", {"url": "about:gpulost"})
                print(how, name, n, *watch(m, t, 4000), "same GPU process:", gpu_of(m) == before, flush=True)
        finally: m.close()


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    what, args = sys.argv[1], [a for a in sys.argv[2:] if "=" not in a]
    env = dict(a.split("=", 1) for a in sys.argv[2:] if "=" in a)
    if what == "manifest": manifest()
    elif what == "show": show()
    elif what == "measure": measure(int(args[0]), float(args[1]), int(args[2]), env)
    elif what == "layer": layer(int(args[0]), float(args[1]), int(args[2]) if len(args) > 2 else 0)
    elif what == "edges": edges(int(args[0]))
    elif what == "stuck": stuck(env)
    elif what == "resize": resize(int(args[0]), "--lag" in args)
    else: interrupt(what, env)

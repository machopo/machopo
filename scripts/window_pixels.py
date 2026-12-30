"""What machopo's window shows on Windows, read off the window itself: a
scenario's screenshot is the frame Viz drew, read back from the GPU, which
is right even where the window shows nothing of it (its DirectComposition
tree without the surface Viz draws into, say). `test.py scenarios --window`
runs it, once for each way Viz runs (`RUNS`).

`PrintWindow` with `PW_RENDERFULLCONTENT` reads what DWM has of a window,
DirectComposition's content with it, behind other windows too, and needs no
permission (Chromium's `GLTestHelper::ReadBackWindow` reads it so).

Standard library only.
"""

from __future__ import annotations

import ctypes
import json
import os
import re
import struct
import subprocess
import sys
import time
import urllib.parse
from ctypes import wintypes
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RESULTS = ROOT / "target" / "automation-results" / "window-pixels"

# What each step waits at most, seconds: far longer than any takes.
LIMIT = 30

# A square in each corner of the page, CSS px, on a plain ground.
SQUARE = 40
GROUND = (255, 255, 0)
# The corners' colors (left to right, the top ones first), as the page has
# them at first, and as it changes them to and back.
COLORS = (((255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 0, 255)),
          ((0, 255, 255), (128, 0, 0), (0, 128, 0), (0, 0, 128)))
BLACK = (0, 0, 0)
# The ways Viz runs on Windows, each machopo's switches and environment:
# threads of the browser's; a GPU process; machopo's default, a GPU process
# that threads take the place of once it can't run; and that default with
# the window drawn on itself, which only threads do.
RUNS = {
    "threads": (["--in-process-gpu"], {}),
    "gpu-process": (["--gpu-process"], {}),
    "default": ([], {}),
    "default-hwnd": ([], {"WGPU_DX12_PRESENTATION_SYSTEM": "hwnd"}),
}
# The window's where nothing is drawn yet, light (`BrowserTheme`'s
# `window_backdrop_color`): driven through the pipe, it always is.
BACKDROP = (241, 243, 244)


def css(color: tuple[int, int, int]) -> str:
    return "#{:02x}{:02x}{:02x}".format(*color)


def page() -> str:
    """The page, as a URL: `change(i)` gives the corners `COLORS[i]`, all in
    one frame."""
    corners = ("left:0;top:0", "right:0;top:0", "left:0;bottom:0", "right:0;bottom:0")
    squares = "".join(f"<div style='{at};background:{css(color)}'></div>" for at, color in zip(corners, COLORS[0]))
    colors = json.dumps([[css(color) for color in each] for each in COLORS])
    return "data:text/html," + urllib.parse.quote(
        f"<!DOCTYPE html><style>html{{background:{css(GROUND)}}}"
        f"div{{position:fixed;width:{SQUARE}px;height:{SQUARE}px}}</style>{squares}"
        f"<script>function change(to){{{colors}[to].forEach((color, i) => "
        "document.querySelectorAll('div')[i].style.background = color)}</script>")


class Screen:
    """The window `process` opened, as DWM has it."""

    def __init__(self, process: subprocess.Popen) -> None:
        # Its own handles, whose functions' types are set here alone.
        self.user = ctypes.WinDLL("user32")
        self.gdi = ctypes.WinDLL("gdi32")
        user, gdi = self.user, self.gdi
        user.GetDC.argtypes, user.GetDC.restype = [wintypes.HWND], wintypes.HDC
        user.ReleaseDC.argtypes = [wintypes.HWND, wintypes.HDC]
        user.PrintWindow.argtypes = [wintypes.HWND, wintypes.HDC, wintypes.UINT]
        user.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
        user.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
        user.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                      ctypes.c_int, wintypes.UINT]
        user.SetThreadDpiAwarenessContext.argtypes = [ctypes.c_void_p]
        user.SetThreadDpiAwarenessContext.restype = ctypes.c_void_p
        gdi.CreateCompatibleDC.argtypes, gdi.CreateCompatibleDC.restype = [wintypes.HDC], wintypes.HDC
        gdi.CreateCompatibleBitmap.argtypes = [wintypes.HDC, ctypes.c_int, ctypes.c_int]
        gdi.CreateCompatibleBitmap.restype = wintypes.HBITMAP
        gdi.SelectObject.argtypes = [wintypes.HDC, wintypes.HGDIOBJ]
        gdi.SelectObject.restype = wintypes.HGDIOBJ
        gdi.DeleteObject.argtypes = [wintypes.HGDIOBJ]
        gdi.DeleteDC.argtypes = [wintypes.HDC]
        gdi.GetDIBits.argtypes = [wintypes.HDC, wintypes.HBITMAP, wintypes.UINT, wintypes.UINT, ctypes.c_void_p,
                                  ctypes.c_void_p, wintypes.UINT]
        # In physical px (DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).
        user.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4))
        found = []

        @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        def each(window, _):
            owner, area = wintypes.DWORD(), wintypes.RECT()
            user.GetWindowThreadProcessId(wintypes.HWND(window), ctypes.byref(owner))
            user.GetClientRect(wintypes.HWND(window), ctypes.byref(area))
            # winit has another, visible and empty, for its events.
            if owner.value == process.pid and user.IsWindowVisible(wintypes.HWND(window)) and area.right:
                found.append(window)
            return True

        user.EnumWindows(each, 0)
        if len(found) != 1:
            raise RuntimeError(f"machopo has {len(found)} windows")
        self.window = wintypes.HWND(found[0])

    def size(self) -> tuple[int, int]:
        """The client area's, physical px."""
        area = wintypes.RECT()
        self.user.GetClientRect(self.window, ctypes.byref(area))
        return area.right, area.bottom

    def grow(self, by: int) -> None:
        """The window `by` px wider and higher, as dragging its corner
        would have it: machopo isn't asked."""
        area = wintypes.RECT()
        self.user.GetWindowRect(self.window, ctypes.byref(area))
        # SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
        self.user.SetWindowPos(self.window, None, 0, 0, area.right - area.left + by, area.bottom - area.top + by,
                               0x0002 | 0x0004 | 0x0010)

    def read(self) -> Pixels:
        """The window's client area as it is now."""
        width, height = self.size()
        screen = self.user.GetDC(None)
        dc = self.gdi.CreateCompatibleDC(screen)
        bitmap = self.gdi.CreateCompatibleBitmap(screen, width, height)
        before = self.gdi.SelectObject(dc, bitmap)
        # PW_CLIENTONLY | PW_RENDERFULLCONTENT
        printed = self.user.PrintWindow(self.window, dc, 1 | 2)
        self.gdi.SelectObject(dc, before)
        # Top row first, 32 bits a pixel: blue, green, red.
        header = ctypes.create_string_buffer(struct.pack("<IiiHHIIiiII", 40, width, -height, 1, 32, 0, 0, 0, 0, 0, 0))
        data = ctypes.create_string_buffer(max(1, width * height * 4))
        self.gdi.GetDIBits(dc, bitmap, 0, height, data, header, 0)
        self.gdi.DeleteObject(bitmap)
        self.gdi.DeleteDC(dc)
        self.user.ReleaseDC(None, screen)
        if not printed:
            raise RuntimeError("PrintWindow failed")
        return Pixels(width, height, data.raw)


class Pixels:
    def __init__(self, width: int, height: int, data: bytes) -> None:
        self.width, self.height, self.data = width, height, data

    def at(self, x: int, y: int) -> tuple[int, int, int]:
        blue, green, red = self.data[(y * self.width + x) * 4:][:3]
        return red, green, blue

    def run(self, x: int, y: int, down: int) -> int:
        """How many pixels from there on, going `down` (1, or up: -1), are
        its color."""
        color, count = self.at(x, y), 0
        while 0 <= y < self.height and self.at(x, y) == color:
            count, y = count + 1, y + down
        return count

    def wrong(self, corners: tuple, square: int, top: int | None = None) -> str | None:
        """What isn't as the page has it: the bottom corners' squares in the
        window's, `square` px, and the top ones' right under the UI, which
        is `top` px high, if that is known; `None` if all is."""
        if min(self.width, self.height) < 4 * square:
            return f"the window is {self.width}x{self.height}"
        left, right, bottom = 0, self.width - 1, self.height - 1
        for name, x, color in (("left", left, corners[2]), ("right", right, corners[3])):
            if (got := self.at(x, bottom)) != color:
                return f"the bottom {name} pixel is {css(got)}, not {css(color)}"
            if (tall := self.run(x, bottom, -1)) != square:
                return f"the bottom {name} square is {tall} px high, not {square}"
        for name, x, inside in (("left", left + square, left + square - 1),
                                ("right", right - square, right - square + 1)):
            if self.at(x, bottom) != GROUND or self.at(inside, bottom) == GROUND:
                return f"the bottom {name} square isn't {square} px wide"
        ui = self.ui()
        if top is not None and ui != top:
            return f"the page starts {ui} px down, not {top}"
        for name, x, color in (("left", left, corners[0]), ("right", right, corners[1])):
            if (got := self.at(x, ui)) != color or self.run(x, ui, 1) != square:
                return f"the top {name} square isn't {square} px of {css(color)} under the UI: {css(got)}"
        return None

    def ui(self) -> int:
        """How high the UI above the page is: down to the ground between the
        top squares."""
        middle = self.width // 2
        return next((y for y in range(self.height) if self.at(middle, y) == GROUND), self.height)

    def blank(self) -> bool:
        """Whether the window shows nothing where the UI or the page is, or
        will be once it is drawn as large as the window: at least the
        backdrop is there."""
        middle, right, bottom = self.width // 2, self.width - 1, self.height - 1
        return any(self.at(*at) == BLACK for at in ((middle, 2), (middle, self.height // 2), (0, bottom), (right, bottom)))


class GpuProcess:
    """machopo's GPU process, to be stopped, let go on, or ended."""

    def __init__(self, pid: int) -> None:
        self.kernel, self.nt = ctypes.WinDLL("kernel32"), ctypes.WinDLL("ntdll")
        self.kernel.OpenProcess.restype = wintypes.HANDLE
        for call in (self.nt.NtSuspendProcess, self.nt.NtResumeProcess, self.kernel.CloseHandle):
            call.argtypes = [wintypes.HANDLE]
        self.kernel.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
        # PROCESS_SUSPEND_RESUME | PROCESS_TERMINATE
        self.handle = self.kernel.OpenProcess(0x0800 | 0x0001, False, pid)
        if not self.handle:
            raise RuntimeError(f"no GPU process {pid}")

    def __enter__(self) -> GpuProcess:
        return self

    def __exit__(self, *_) -> None:
        self.kernel.CloseHandle(self.handle)

    def suspend(self) -> None:
        self.nt.NtSuspendProcess(self.handle)

    def resume(self) -> None:
        self.nt.NtResumeProcess(self.handle)

    def kill(self) -> None:
        self.kernel.TerminateProcess(self.handle, 9)


class Window:
    """machopo with its window, driven through the pipe."""

    def __init__(self, binary: Path, switches: list[str], env: dict[str, str], log) -> None:
        import common

        process, to_browser, from_browser = common.start_with_pipe(
            [str(binary), "--remote-debugging-pipe", "--disable-accelerated-video-decode", "--gpu-raster=off",
             *switches],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log,
            env={**os.environ, "RUST_LOG": "info", "NO_COLOR": "1", **env})
        self.pipe = common.CdpPipe(process, to_browser, from_browser)
        self.pipe.name = "machopo"

    def open(self) -> None:
        self.session = self.pipe.navigate(page())
        self.screen = Screen(self.pipe.process)
        self.square = round(SQUARE * self.pipe.evaluate("devicePixelRatio", self.session))

    def gpu_process(self) -> int | None:
        """The GPU process's id; `None` where Viz is machopo's threads."""
        processes = self.pipe.call("SystemInfo.getProcessInfo")["processInfo"]
        return next((process["id"] for process in processes if process["type"] == "GPU"), None)

    def change(self, to: int) -> None:
        self.pipe.evaluate(f"change({to})", self.session)

    def resize(self, width: int, height: int) -> None:
        self.pipe.call("Browser.setWindowBounds", {"windowId": 1, "bounds": {"width": width, "height": height}})

    def shows(self, corners: tuple, what: str, top: int | None = None) -> Pixels:
        """Waits till the window shows the page with `corners`."""
        deadline = time.monotonic() + LIMIT
        while True:
            pixels = self.screen.read()
            wrong = pixels.wrong(corners, self.square, top)
            if wrong is None:
                return pixels
            if time.monotonic() > deadline:
                raise RuntimeError(f"{what}: {wrong}")
            time.sleep(0.01)

    def never_blank_till(self, corners: tuple, what: str, top: int) -> int:
        """Waits till the window shows the page with `corners`, which it
        does without a moment of nothing: how many times it was read."""
        deadline = time.monotonic() + LIMIT
        reads = 0
        while True:
            pixels = self.screen.read()
            reads += 1
            if pixels.blank():
                raise RuntimeError(f"{what}: the window went black")
            wrong = pixels.wrong(corners, self.square, top)
            if wrong is None:
                return reads
            if time.monotonic() > deadline:
                raise RuntimeError(f"{what}: {wrong}")


def loads_the_gpus_drivers(pid: int) -> bool:
    """Whether the process has Direct3D 12 loaded, which wgpu's instance
    does, and the GPU's drivers after it."""
    psapi, kernel = ctypes.WinDLL("psapi"), ctypes.WinDLL("kernel32")
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    psapi.EnumProcessModulesEx.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD,
                                           ctypes.POINTER(wintypes.DWORD), wintypes.DWORD]
    psapi.GetModuleBaseNameW.argtypes = [wintypes.HANDLE, wintypes.HMODULE, wintypes.LPWSTR, wintypes.DWORD]
    # PROCESS_QUERY_INFORMATION | PROCESS_VM_READ
    process = kernel.OpenProcess(0x0400 | 0x0010, False, pid)
    modules, needed = (wintypes.HMODULE * 1024)(), wintypes.DWORD()
    # LIST_MODULES_ALL
    if not psapi.EnumProcessModulesEx(process, modules, ctypes.sizeof(modules), ctypes.byref(needed), 3):
        raise RuntimeError("machopo's modules can't be listed")
    name = ctypes.create_unicode_buffer(260)
    names = set()
    for module in modules[: needed.value // ctypes.sizeof(wintypes.HMODULE)]:
        if psapi.GetModuleBaseNameW(process, module, name, len(name)):
            names.add(name.value.lower())
    kernel.CloseHandle(process)
    return "d3d12.dll" in names


def check_backdrop(window: Window, corners: tuple) -> None:
    """Grown while the GPU process can't draw, the window shows its last
    frame where it was, and the backdrop beside it."""
    with GpuProcess(window.gpu_process()) as gpu:
        gpu.suspend()
        try:
            width, height = window.screen.size()
            window.screen.grow(60)
            deadline = time.monotonic() + LIMIT
            while True:
                pixels = window.screen.read()
                shown = [pixels.at(width - 1, height - 1), pixels.at(width + 5, height - 1),
                         pixels.at(pixels.width - 1, pixels.height - 1)]
                if shown == [corners[3], BACKDROP, BACKDROP]:
                    return
                if time.monotonic() > deadline:
                    raise RuntimeError("the window grown while the GPU process is stopped shows "
                                       f"{[css(color) for color in shown]}")
                time.sleep(0.01)
        finally:
            gpu.resume()


def check_drivers(window: Window) -> bool:
    """Whether Viz is in a GPU process: machopo's own process then hasn't
    loaded the GPU's drivers, and has where Viz is its threads."""
    in_gpu_process = window.gpu_process() is not None
    if loads_the_gpus_drivers(window.pipe.process.pid) == in_gpu_process:
        raise RuntimeError("machopo's own process " + (
            "loads the GPU's drivers, which its GPU process draws with" if in_gpu_process
            else "draws without the GPU's drivers"))
    return in_gpu_process


def end_gpu_process(window: Window, to: int, top: int) -> int:
    """The GPU process ended, the last frame stays till the first of what
    draws in its place, which has `COLORS[to]`: how many times the window
    was read till then."""
    with GpuProcess(window.gpu_process()) as gpu:
        gpu.kill()
    window.change(to)
    return window.never_blank_till(COLORS[to], "the GPU process ended", top)


def check(binary: Path, switches: list[str], env: dict[str, str], log) -> list[str]:
    """What the window shows, step by step, with machopo run with
    `switches` and `env`; `RuntimeError` at the first that is wrong."""
    said = []
    window = Window(binary, switches, env, log)
    try:
        window.open()
        window.resize(500, 400)
        top = window.shows(COLORS[0], "the page opened").ui()
        if env:
            # Drawn on the window itself, by threads whatever the default.
            window.resize(900, 700)
            window.shows(COLORS[0], "the window resized", top)
            if check_drivers(window):
                raise RuntimeError("a GPU process draws a window drawn on itself")
            return ["drawn by threads"]
        reads = 0
        for size in ((900, 700), (400, 350), (1000, 600), (450, 700), (800, 800), (500, 400)):
            window.resize(*size)
            reads += window.never_blank_till(COLORS[0], "the window resized to {}x{}".format(*size), top)
        said.append(f"{reads} reads as it was resized")
        # The device lost, as a driver reset would: the last frame stays
        # till the next device's first.
        window.pipe.call("Page.navigate", {"url": "about:gpulost"}, window.session)
        window.change(1)
        reads = window.never_blank_till(COLORS[1], "the GPU device lost", top)
        said.append(f"{reads} over a lost device")
        if check_drivers(window):
            check_backdrop(window, COLORS[1])
            window.shows(COLORS[1], "the GPU process let go on", top)
            said.append(f"{end_gpu_process(window, 0, top)} over a GPU process ended")
            # The third gone (the one that lost its device in its sandbox
            # was ended too) isn't started again: by default Viz is threads
            # of machopo's from then on, which draw into the same tree.
            if not switches:
                said.append(f"{end_gpu_process(window, 1, top)} over the last, threads in its place")
                if check_drivers(window):
                    raise RuntimeError("a GPU process is started again a third time")
                window.resize(800, 600)
                window.never_blank_till(COLORS[1], "the window resized, threads drawing it", top)
    finally:
        window.pipe.close()
    return said


def run(binary: Path, switches: list[str], env: dict[str, str] | None = None) -> bool:
    """Checks what the window of `binary`, run with `switches` and `env`,
    shows; says how it went. Whether it went well."""
    sys.path.insert(0, str(ROOT / "scripts" / "bench"))
    env = env or {}
    name = " ".join(["pixels --window", *(f"{name}={value}" for name, value in env.items()), *switches])
    RESULTS.mkdir(parents=True, exist_ok=True)
    parts = [*(switch.strip("-") for switch in switches), *env.values()]
    log_file = RESULTS / f"{'-'.join(parts) or 'default'}.log"
    start = time.monotonic()
    try:
        with open(log_file, "w", encoding="utf-8") as log:
            said = check(binary, switches, env, log)
        # Else each GPU process has a timer of its own, which draws all the
        # same, at 60 Hz whatever the display's.
        ticked = re.findall(r"Viz's VSync forwarded_vsync=(\w+)", log_file.read_text(encoding="utf-8", errors="replace"))
        gpu_process = not env and not {"--in-process-gpu", "--single-process"}.intersection(switches)
        if set(ticked) - {"true"} or gpu_process != bool(ticked):
            raise RuntimeError(f"the display's ticks forwarded to the GPU processes: {ticked}")
    except (RuntimeError, OSError) as error:
        print(f"FAIL {name} ({time.monotonic() - start:.0f}s)\n{error}\n{log_file}:")
        print(log_file.read_text(encoding="utf-8", errors="replace"))
        return False
    print(f"ok   {name} ({time.monotonic() - start:.0f}s): {', '.join(said)}")
    return True


if __name__ == "__main__":
    sys.exit(0 if run(Path(os.path.abspath(sys.argv[1])), sys.argv[2:]) else 1)

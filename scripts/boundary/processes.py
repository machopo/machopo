"""What the boundary suite reads of a browser's processes, on each platform,
through the system's own calls (`ctypes`, no packages): a process's memory
now and at its peak, how many files and handles it has open, and a limit
on the memory of the browser and its renderers together that the system
holds it to (the harness's watchdog samples only once a second, which a
browser growing by gigabytes a second outruns).

The memory is what each platform counts as the process's own, as
`scripts/bench/common.py`'s `peak_memory` does: Linux's resident set,
macOS's phys footprint, Windows's private bytes.
"""

import ctypes
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

try:
    import resource
except ImportError:  # Windows
    resource = None  # type: ignore[assignment]

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
import common  # noqa: E402

# `proc_pid_rusage`'s `rusage_info_v4`: after its uuid, 64-bit fields,
# `ri_phys_footprint` the 8th (the peak, `common.py`'s, the 29th).
PHYS_FOOTPRINT = 7
# `proc_pidinfo`'s flavor that lists a process's descriptors, and the size
# of each it lists (`struct proc_fdinfo`: two 32-bit fields).
PROC_PIDLISTFDS = 1
PROC_FDINFO_SIZE = 8


def memory(pid: int) -> int | None:
    """The memory the process `pid` has now (bytes); `None` if it can't be
    read (it has ended)."""
    try:
        if sys.platform.startswith("linux"):
            found = re.search(r"^VmRSS:\s+(\d+) kB$", Path(f"/proc/{pid}/status").read_text(), re.M)
            return int(found[1]) * 1024 if found else None
        if sys.platform == "darwin":
            return macos_rusage_field(pid, PHYS_FOOTPRINT)
        if sys.platform == "win32":
            return windows_memory_counter(pid, "PagefileUsage")
    except OSError:
        return None
    return None


def peak_memory(pid: int) -> int | None:
    """The most memory the process has had in its life (bytes)."""
    return common.peak_memory(pid)


def open_handles(pid: int) -> int | None:
    """The files (and sockets, pipes) the process has open; on Windows its
    handles, of every kind."""
    try:
        if sys.platform.startswith("linux"):
            return len(os.listdir(f"/proc/{pid}/fd"))
        if sys.platform == "darwin":
            return macos_open_files(pid)
        if sys.platform == "win32":
            return windows_handle_count(pid)
    except OSError:
        return None
    return None


def raise_open_file_limit(minimum: int = 10240) -> None:
    """Raises the soft `RLIMIT_NOFILE` to at least `minimum` (clamped by the
    hard limit) on POSIX. macOS ships with a soft limit of 256, which leaves
    neither the suite's server nor the browser enough descriptors for
    connection-flood scenarios or the 256 / 1024 `files_limit` checks."""
    if resource is None or not hasattr(resource, "RLIMIT_NOFILE"):
        return
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    if soft >= minimum:
        return
    target = minimum if hard == resource.RLIM_INFINITY else min(hard, minimum)
    if target <= soft:
        return
    try:
        resource.setrlimit(resource.RLIMIT_NOFILE, (target, hard))
    except (OSError, ValueError):
        pass


def macos_rusage_field(pid: int, index: int) -> int | None:
    class RusageInfoV4(ctypes.Structure):
        _fields_ = [("uuid", ctypes.c_uint8 * 16), ("fields", ctypes.c_uint64 * 40)]

    info = RusageInfoV4()
    libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
    libproc.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
    libproc.proc_pid_rusage.restype = ctypes.c_int
    if libproc.proc_pid_rusage(pid, common.RUSAGE_INFO_V4, ctypes.byref(info)) != 0:
        return None
    return info.fields[index]


def macos_open_files(pid: int) -> int | None:
    """From libproc's list of the process's descriptors: asked first for the
    room the list may need (the size of its table, more than are open),
    then for the list, whose length is what it wrote."""
    libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
    libproc.proc_pidinfo.argtypes = [
        ctypes.c_int, ctypes.c_int, ctypes.c_uint64, ctypes.c_void_p, ctypes.c_int,
    ]
    libproc.proc_pidinfo.restype = ctypes.c_int
    room = libproc.proc_pidinfo(pid, PROC_PIDLISTFDS, 0, None, 0)
    if room <= 0:
        return None
    buffer = ctypes.create_string_buffer(room)
    written = libproc.proc_pidinfo(pid, PROC_PIDLISTFDS, 0, buffer, room)
    return written // PROC_FDINFO_SIZE if written > 0 else None


def windows_open_process(pid: int):
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.CloseHandle.restype = wintypes.BOOL
    kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel32.WaitForSingleObject.restype = wintypes.DWORD
    # PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE
    process = kernel32.OpenProcess(0x1000 | 0x0010_0000, False, pid)
    if not process:
        return kernel32, None
    # Windows keeps an exited process's counters readable while any handle to
    # it (such as a parent's Popen) stays open; treat exited processes as gone.
    wait_timeout = 0x0000_0102
    if kernel32.WaitForSingleObject(process, 0) != wait_timeout:
        kernel32.CloseHandle(process)
        return kernel32, None
    return kernel32, process


def windows_memory_counter(pid: int, name: str) -> int | None:
    from ctypes import wintypes

    class ProcessMemoryCounters(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
                    *((field, ctypes.c_size_t) for field in (
                        "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
                        "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage",
                        "PeakPagefileUsage"))]

    kernel32, process = windows_open_process(pid)
    if not process:
        return None
    try:
        kernel32.K32GetProcessMemoryInfo.argtypes = [
            wintypes.HANDLE, ctypes.POINTER(ProcessMemoryCounters), wintypes.DWORD,
        ]
        kernel32.K32GetProcessMemoryInfo.restype = wintypes.BOOL
        counters = ProcessMemoryCounters()
        counters.cb = ctypes.sizeof(counters)
        if not kernel32.K32GetProcessMemoryInfo(process, ctypes.byref(counters), counters.cb):
            return None
        return getattr(counters, name)
    finally:
        kernel32.CloseHandle(process)


def windows_handle_count(pid: int) -> int | None:
    from ctypes import wintypes

    kernel32, process = windows_open_process(pid)
    if not process:
        return None
    try:
        kernel32.GetProcessHandleCount.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
        kernel32.GetProcessHandleCount.restype = wintypes.BOOL
        count = wintypes.DWORD()
        if not kernel32.GetProcessHandleCount(process, ctypes.byref(count)):
            return None
        return count.value
    finally:
        kernel32.CloseHandle(process)


def limit_wrapper(mib: int) -> list[str]:
    """What to run the browser under so that the system holds it and its
    renderers to `mib` MiB together, where that is a wrapper: on Linux, a
    scope of the user's systemd with a memory limit and no swap (the
    process keeps its id: `systemd-run --scope` runs it itself). Nothing
    where the user has no systemd; Windows's is a job (`limit_with_job`);
    macOS has none."""
    if not sys.platform.startswith("linux") or not shutil.which("systemd-run"):
        return []
    scope = ["systemd-run", "--user", "--scope", "-q", "-p", f"MemoryMax={mib}M", "-p", "MemorySwapMax=0"]
    if subprocess.run([*scope, "true"], capture_output=True).returncode != 0:
        return []
    return scope


class Job:
    """On Windows, a job the browser is put in as it starts, whose memory
    (its renderers', which are in jobs of its own within it, included) the
    system holds to a limit: what's past it fails to be committed. Closing
    the job ends what's in it."""

    def __init__(self, mib: int) -> None:
        from ctypes import wintypes

        class IoCounters(ctypes.Structure):
            _fields_ = [(name, ctypes.c_uint64) for name in (
                "ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
                "ReadTransferCount", "WriteTransferCount", "OtherTransferCount")]

        class BasicLimits(ctypes.Structure):
            _fields_ = [("PerProcessUserTimeLimit", ctypes.c_int64), ("PerJobUserTimeLimit", ctypes.c_int64),
                        ("LimitFlags", wintypes.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                        ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", wintypes.DWORD),
                        ("Affinity", ctypes.c_size_t), ("PriorityClass", wintypes.DWORD),
                        ("SchedulingClass", wintypes.DWORD)]

        class ExtendedLimits(ctypes.Structure):
            _fields_ = [("BasicLimitInformation", BasicLimits), ("IoInfo", IoCounters),
                        ("ProcessMemoryLimit", ctypes.c_size_t), ("JobMemoryLimit", ctypes.c_size_t),
                        ("PeakProcessMemoryUsed", ctypes.c_size_t), ("PeakJobMemoryUsed", ctypes.c_size_t)]

        job_memory, kill_on_close = 0x200, 0x2000  # JOB_OBJECT_LIMIT_JOB_MEMORY, ..._KILL_ON_JOB_CLOSE
        extended_limit_information = 9
        self.kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        self.kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
        self.kernel32.CreateJobObjectW.restype = wintypes.HANDLE
        self.kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        self.kernel32.OpenProcess.restype = wintypes.HANDLE
        self.kernel32.SetInformationJobObject.argtypes = [
            wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD,
        ]
        self.kernel32.SetInformationJobObject.restype = wintypes.BOOL
        self.kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
        self.kernel32.AssignProcessToJobObject.restype = wintypes.BOOL
        self.kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
        self.kernel32.CloseHandle.restype = wintypes.BOOL
        self.handle = self.kernel32.CreateJobObjectW(None, None)
        if not self.handle:
            raise OSError(ctypes.get_last_error(), "CreateJobObjectW")
        limits = ExtendedLimits()
        limits.BasicLimitInformation.LimitFlags = job_memory | kill_on_close
        limits.JobMemoryLimit = mib * (1 << 20)
        if not self.kernel32.SetInformationJobObject(self.handle, extended_limit_information,
                                                     ctypes.byref(limits), ctypes.sizeof(limits)):
            raise OSError(ctypes.get_last_error(), "SetInformationJobObject")

    def add(self, pid: int) -> None:
        # PROCESS_SET_QUOTA | PROCESS_TERMINATE, which AssignProcessToJobObject needs.
        process = self.kernel32.OpenProcess(0x0100 | 0x0001, False, pid)
        if not process:
            raise OSError(ctypes.get_last_error(), "OpenProcess")
        try:
            if not self.kernel32.AssignProcessToJobObject(self.handle, process):
                raise OSError(ctypes.get_last_error(), "AssignProcessToJobObject")
        finally:
            self.kernel32.CloseHandle(process)

    def close(self) -> None:
        self.kernel32.CloseHandle(self.handle)

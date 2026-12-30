"""`test.py webgl`: Khronos' tests of WebGL, which every browser is held to.

Each is a page that draws and asks what became of it, and says of each thing
whether it is as the specification has it. machopo (or Chrome, for reference)
loads them one after another, several of it at a time, each with pages of its
own, and starts anew after a page that it didn't get to the end of.

Nothing of them is in the repo: git fetches the commit `COMMIT` once, into
`target/webgl/tests/`. What each page said is in `target/webgl/<browser>/`, and
the pages that machopo isn't to pass yet are in `expected.txt`.
"""

from __future__ import annotations

import json
import os
import queue
import re
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
import common  # noqa: E402

HERE = Path(__file__).resolve().parent
OUT = common.ROOT / "target" / "webgl"
EXPECTED = HERE / "expected.txt"

REPOSITORY = "https://github.com/KhronosGroup/WebGL"
# Of 2026-12-23. To take a newer one, change it, and check that the pages
# which newly fail do so in Chrome as well, or why not.
COMMIT = "2b9666b8a8d14939e0f3133b6b1e74f0e41b8d4b"

# Which of the tests' own versions has the pages for each of WebGL's.
VERSIONS = {1: "1.0.4", 2: "2.0.1"}

# A page that says nothing for so long isn't going to, nor one that a script of
# its own failed in, which is most often the one that was to go on; and none takes
# longer.
SILENT_SECONDS = 30
AFTER_AN_EXCEPTION = 2
PAGE_SECONDS = 300


class Problem(Exception):
    """Why the tests can't be run."""


# --- the tests ----------------------------------------------------------------


def git(folder: Path, *arguments: str) -> None:
    done = subprocess.run(["git", "-C", str(folder), "-c", "core.longpaths=true", "-c", "core.autocrlf=false",
                           *arguments], capture_output=True, text=True, errors="replace")
    if done.returncode != 0:
        raise Problem(f"git {' '.join(arguments)}\n{done.stderr.strip()}")


def fetch_tests(folder: Path, repository: str = REPOSITORY, commit: str = COMMIT) -> Path:
    """The tests, below `folder`: fetched unless they are there. A commit's
    name is a hash of all that is in it, which git checks."""
    tests = folder / commit[:12]
    if not tests.exists():
        print(f"fetching {repository} at {commit[:12]}", flush=True)
        folder.mkdir(parents=True, exist_ok=True)
        # Whole or not at all.
        with tempfile.TemporaryDirectory(dir=folder, prefix="new-", ignore_cleanup_errors=True) as made:
            new = Path(made) / "tests"
            new.mkdir()
            git(new, "init", "--quiet")
            git(new, "fetch", "--quiet", "--depth", "1", repository, commit)
            git(new, "sparse-checkout", "set", "sdk/tests")
            git(new, "checkout", "--quiet", "--detach", "FETCH_HEAD")
            new.rename(tests)
    return tests / "sdk" / "tests"


def version_key(version: str) -> tuple[int, ...]:
    return tuple(int(part) for part in version.split("."))


def pages(tests: Path, version: int) -> list[str]:
    """The pages that the tests' lists have for this version of WebGL, as
    Khronos' own harness (`webgl-test-harness.js`) reads them: a line names a
    page or another list, each from its list's folder, after the versions of
    the tests that it is for, which hold for all that is in a list."""
    wanted = version_key(VERSIONS[version])
    found: list[str] = []

    def read(path: str, least: str, most: str | None) -> None:
        folder = path.rpartition("/")[0]
        for line in (tests / path).read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if len(line) <= 4 or line.startswith(("#", ";", "//")):
                continue
            words = line.split()
            of_least, of_most = least, most
            name = []
            while words:
                word = words.pop(0)
                if word == "--min-version":
                    of_least = words.pop(0)
                elif word == "--max-version":
                    of_most = words.pop(0)
                elif word == "--slow":
                    pass
                elif word.startswith("-"):
                    raise Problem(f"{path} has {word}, which isn't known here")
                else:
                    name.append(word)
            at = "/".join(part for part in (folder, " ".join(name)) if part)
            if at.endswith(".txt"):
                read(at, of_least, of_most)
            elif version_key(of_least) <= wanted and (of_most is None or wanted <= version_key(of_most)):
                found.append(at)

    read("00_test_list.txt", "1.0", None)
    return found


# What `expected.txt` calls the systems, by `sys.platform`.
SYSTEMS = {"linux": "linux", "darwin": "macos", "win32": "windows"}


class Expected:
    """What `text`, `expected.txt`'s, has of this version's pages on `system`, one of `SYSTEMS`."""

    def __init__(self, text: str, version: int, system: str) -> None:
        # Pages, and folders with all that is in them.
        self.fail: set[str] = set()
        # Those that some GPUs' drivers do right.
        self.may_pass: set[str] = set()
        for line in text.splitlines():
            path, *more = line.split("#", 1)[0].split() or [""]
            systems = [word for word in more if word in SYSTEMS.values()]
            versions = [word for word in more if word != "?" and word not in systems]
            if path and (not versions or str(version) in versions) and (not systems or system in systems):
                (self.may_pass if "?" in more else self.fail).add(path)

    def is_as_expected(self, page: str, is_ok: bool) -> bool:
        of = {page} | {page[:at + 1] for at, letter in enumerate(page) if letter == "/"}
        if of & self.may_pass:
            return True
        return is_ok != bool(of & self.fail)


# --- what is served -----------------------------------------------------------


class Server(ThreadingHTTPServer):
    """`page.html` and the tests, on a port of its own."""

    daemon_threads = True
    request_queue_size = 128

    def __init__(self, tests: Path) -> None:
        self.tests = tests.resolve()
        super().__init__(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, request, client_address) -> None:
        # A page that is left closes its connections.
        if not isinstance(sys.exception(), ConnectionError):
            super().handle_error(request, client_address)

    def url(self, page: str, version: int) -> str:
        # As Khronos' harness has it.
        separator = "&" if "?" in page else "?"
        return f"http://127.0.0.1:{self.server_address[1]}/page.html?{page}{separator}webglVersion={version}&quiet=1"

    def get(self, path: str) -> tuple[bytes, str] | None:
        """What is at `path` and its type, if there is anything."""
        if path == "page.html":
            return (HERE / path).read_bytes(), "text/html; charset=utf-8"
        file = (self.tests / path.removeprefix("tests/")).resolve()
        if not path.startswith("tests/") or self.tests not in file.parents or not file.is_file():
            return None
        return file.read_bytes(), TYPES.get(file.suffix.lower()) or common.content_type(file)


TYPES = {".mp4": "video/mp4", ".webm": "video/webm", ".ogv": "video/ogg", ".vert": "text/plain", ".frag": "text/plain"}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server: Server

    def log_message(self, *_: object) -> None:
        pass

    def do_GET(self) -> None:
        found = self.server.get(unquote(self.path.split("?", 1)[0]).lstrip("/"))
        body, content_type = found or (b"", "text/plain")
        self.send_response(200 if found else 404)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


# --- the pages ----------------------------------------------------------------


@dataclass
class Said:
    """What a page said of itself."""

    page: str
    passed: int = 0
    skipped: int = 0
    failed: int = 0
    messages: list[str] = field(default_factory=list)
    # Why it didn't get to its end, if it didn't.
    cut_short: str = ""
    seconds: float = 0

    def is_ok(self) -> bool:
        return not self.failed and not self.cut_short

    def text(self) -> str:
        lines = [f"{'ok' if self.is_ok() else 'FAIL'} {self.page}: {self.passed} passed, {self.failed} failed, "
                 f"{self.skipped} skipped ({self.seconds:.1f} s)"]
        return "\n".join([*lines, *(f"    {message}" for message in [*self.messages, self.cut_short] if message)])


class Browser:
    """One that shows pages one after another, started as it is needed."""

    def __init__(self, server: Server, version: int, binary: Path | None, log) -> None:
        self.server = server
        self.version = version
        self.binary = binary
        self.log = log
        self.pipe: common.CdpPipe | None = None
        self.profile: tempfile.TemporaryDirectory | None = None
        self.session = ""

    def start(self) -> common.CdpPipe:
        if self.binary is not None:
            # Videos are textures too, and are never the GPU's to decode in a
            # test. Nor is the page around the canvas its to draw.
            switches = ("--webgl=any", "--disable-accelerated-video-decode", "--gpu-raster=off")
            return common.MachopoPipe(self.binary, self.log, arguments=switches)
        self.profile = tempfile.TemporaryDirectory(prefix="machopo-webgl-", ignore_cleanup_errors=True)
        # By itself it has no GPU without a window on Linux.
        gpu = ["--ignore-gpu-blocklist", "--use-angle=vulkan", "--enable-features=Vulkan"]
        return common.ChromePipe([
            "--headless=new", f"--user-data-dir={self.profile.name}", "--no-first-run", "--no-default-browser-check",
            # On macOS it asks the user for its keychain otherwise, and waits.
            "--use-mock-keychain",
            f"--window-size={common.WINDOW[0]},{common.WINDOW[1]}", "--disable-accelerated-video-decode",
            *(gpu if sys.platform.startswith("linux") else []), "about:blank"])

    def show(self, page: str) -> Said:
        said = Said(page)
        start = time.monotonic()
        try:
            url = self.server.url(page, self.version)
            if self.pipe is None:
                self.pipe = self.start()
                self.session = self.pipe.navigate("about:blank", front=self.binary is None)
                self.pipe.call("Runtime.enable", {}, self.session)
            self.exceptions()
            self.pipe.call("Page.navigate", {"url": url}, self.session)
            self.hear(said, page)
        except RuntimeError as error:
            said.cut_short = str(error)
        if said.cut_short:
            self.close()
        said.seconds = time.monotonic() - start
        return said

    def hear(self, said: Said, page: str) -> None:
        """Waits until the page is done with, or says nothing any more."""
        assert self.pipe is not None
        start = heard = time.monotonic()
        # The page before may still be there.
        here = f"location.search.startsWith({json.dumps('?' + page)}) && window.webglTestHarness"
        last = None
        exceptions: list[str] = []
        while True:
            now = self.pipe.evaluate(f"{here} ? JSON.stringify(said) : ''", self.session)
            time_now = time.monotonic()
            if now and now != last:
                last, heard = now, time_now
                told = json.loads(now)
                said.passed, said.skipped, said.failed = told["passed"], told["skipped"], told["failed"]
                said.messages = told["messages"]
                if told["finished"]:
                    return
            # Until it is there, they are the last one's.
            exceptions += self.exceptions() if last else []
            if exceptions and time_now > heard + AFTER_AN_EXCEPTION:
                said.cut_short = exceptions[0]
                return
            if time_now > heard + SILENT_SECONDS:
                said.cut_short = f"it said nothing for {SILENT_SECONDS} s"
                return
            if time_now > start + PAGE_SECONDS:
                said.cut_short = f"it wasn't done in {PAGE_SECONDS} s"
                return
            time.sleep(0.01)

    def exceptions(self) -> list[str]:
        """Those that nothing in the page caught since it was asked last."""
        assert self.pipe is not None
        found = []
        while True:
            try:
                event = self.pipe.events.get_nowait()
            except queue.Empty:
                return found
            if event is None:
                raise RuntimeError(f"{self.pipe.name} has ended")
            if event.get("method") == "Runtime.exceptionThrown":
                details = event["params"]["exceptionDetails"]
                thrown = details.get("exception", {}).get("description") or details.get("text", "")
                found.append(f"nothing caught {thrown.splitlines()[0] if thrown else 'an exception'}")

    def close(self) -> None:
        if self.pipe is not None:
            self.pipe.close()
            self.pipe = None
        if self.profile is not None:
            self.profile.cleanup()
            self.profile = None


def run_pages(asked: list[str], results: Path, browsers: list[Browser]) -> list[Said]:
    """What each page said, in order; each is written as it does."""
    waiting: queue.SimpleQueue[str] = queue.SimpleQueue()
    for page in asked:
        waiting.put(page)
    done: dict[str, Said] = {}

    def work(browser: Browser) -> None:
        try:
            while True:
                try:
                    page = waiting.get_nowait()
                except queue.Empty:
                    return
                said = done[page] = browser.show(page)
                file = results / (re.sub(r"[^\w.-]+", "_", page) + ".txt")
                file.write_text(said.text() + "\n", encoding="utf-8", newline="\n")
        finally:
            browser.close()

    threads = [threading.Thread(target=work, args=(browser,)) for browser in browsers]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    missing = [page for page in asked if page not in done]
    if missing:
        raise Problem(f"{len(missing)} pages weren't run: {missing[0]}…")
    return [done[page] for page in asked]


def report(said: list[Said], expected: Expected) -> tuple[list[str], bool]:
    """What there is to say of them, and whether all is as `expected`."""
    lines, folders = [], {}
    is_expected = True
    for one in said:
        folder = "/".join(one.page.split("/")[:2])
        passed, all_of_it = folders.get(folder, (0, 0))
        folders[folder] = (passed + one.is_ok(), all_of_it + 1)
        if not expected.is_as_expected(one.page, one.is_ok()):
            is_expected = False
            why = "passes, and is in expected.txt" if one.is_ok() else one.cut_short or one.messages[0].split("\n")[0]
            lines.append(f"{one.page}: {why[:200]}")
    lines += [f"{folder:36} {passed} of {all_of_it}" for folder, (passed, all_of_it) in folders.items()]
    return lines, is_expected


def main(asked: list[str], version: int, browser: str, profile: str, build: bool, jobs: int | None) -> int:
    try:
        tests = fetch_tests(OUT / "tests")
        found = [page for page in pages(tests, version) if not asked or any(part in page for part in asked)]
        if not found:
            print(f"no page's path contains {' or '.join(asked)}")
            return 2
        results = OUT / browser / f"webgl{version}"
        results.mkdir(parents=True, exist_ok=True)
        if browser == "chrome":
            binary = None
            common.chrome_binary()
        elif build:
            binary = common.machopo_binary(profile)
        else:
            binary = common.ROOT / "target" / ("debug" if profile == "dev" else profile) / (
                "machopo.exe" if sys.platform == "win32" else "machopo")
        jobs = min(jobs or max((os.cpu_count() or 4) // 3, 1), len(found))
        server = Server(tests)
        start = time.monotonic()
        with open(results / "browser.log", "wb") as log:
            said = run_pages(found, results, [Browser(server, version, binary, log) for _ in range(jobs)])
        server.shutdown()
    except Problem as problem:
        print(problem)
        return 2
    system = SYSTEMS.get(sys.platform, sys.platform)
    expected = Expected(EXPECTED.read_text(encoding="utf-8") if binary else "", version, system)
    lines, is_expected = report(said, expected)
    print("\n".join(lines))
    passed = sum(one.is_ok() for one in said)
    print(f"WebGL {version}: {passed} of {len(said)} pages pass in {time.monotonic() - start:.0f} s; "
          f"what each said is in {results.relative_to(common.ROOT)}")
    return 0 if is_expected else 1

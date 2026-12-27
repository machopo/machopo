"""Attacks machopo's bindings as whoever broke V8 could (V8's sandbox's
assumptions): a page makes random DOM calls while it writes over the objects,
strings and buffers they take, in V8's heap, from its thread and a worker's.
V8's crash filter tells an access outside of its sandbox (a violation) from a
harmless crash. Each seed has a browser of its own.

    run.py MACHOPO [--narrow] [--first N] [--jobs N] [--seconds N]

MACHOPO is linked to a V8 with its testing API, built in the fork's checkout
(some 12 minutes, in a target directory of its own):

    GN_ARGS='v8_enable_memory_corruption_api=true' V8_FROM_SOURCE=1 \\
        cargo build --release --lib --features v8_enable_sandbox

--narrow writes only what our side reads itself (a wrapper's handle, a
string's length and characters, a buffer's fields), a call at a time, and puts
it back: V8 lives longer. Ends with 1 if there was a violation; every run that
didn't end harmlessly leaves its log in target/v8-attack/.
"""

import argparse
import collections
import concurrent.futures
import functools
import http.server
import json
import os
import re
import select
import sys
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "bench"))
import common  # noqa: E402

LOGS = ROOT / "target" / "v8-attack"
# Processes are started one at a time: each gets its log as this one's stderr.
STARTING = threading.Lock()


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


class Server(http.server.ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        pass  # A renderer that ended doesn't read its answer.


class Browser:
    """machopo over its remote debugging pipe, one page."""

    def __init__(self, machopo: str, profile: str, log):
        with STARTING:
            stderr = os.dup(2)
            os.dup2(log.fileno(), 2)
            try:
                self.process, self.to, self.of = common.start_with_pipe([
                    machopo, "--remote-debugging-pipe", "--headless",
                    "--disable-accelerated-video-decode", "--user-data-dir", profile,
                ])
            finally:
                os.dup2(stderr, 2)
                os.close(stderr)
        self.sent = 0
        self.read = b""

    def send(self, method: str, params: dict, session: str | None = None) -> int:
        self.sent += 1
        message = {"id": self.sent, "method": method, "params": params}
        if session:
            message["sessionId"] = session
        self.to.write(json.dumps(message).encode() + b"\0")
        self.to.flush()
        return self.sent

    def next(self, seconds: float) -> dict | None:
        end = time.monotonic() + seconds
        while b"\0" not in self.read:
            if not select.select([self.of], [], [], max(0, end - time.monotonic()))[0]:
                return None
            some = os.read(self.of.fileno(), 1 << 16)
            if not some:
                raise EOFError
            self.read += some
        message, self.read = self.read.split(b"\0", 1)
        return json.loads(message)

    def call(self, method: str, params: dict, session: str | None = None) -> dict:
        sent = self.send(method, params, session)
        while message := self.next(10):
            if message.get("id") == sent:
                return message["result"]
        raise TimeoutError(method)


def attack(machopo: str, page: str, seed: int) -> tuple[str, int]:
    """What became of the seed's renderer, and the steps it made."""
    done = False
    with tempfile.TemporaryFile() as log, tempfile.TemporaryDirectory(dir=LOGS) as profile:
        browser = Browser(machopo, profile, log)
        text = b""
        try:
            target = browser.call("Target.createTarget", {"url": "about:blank"})["targetId"]
            session = browser.call("Target.attachToTarget", {"targetId": target, "flatten": True})["sessionId"]
            browser.call("Runtime.enable", {}, session)
            browser.send("Page.navigate", {"url": page}, session)
            end = time.monotonic() + 6
            while time.monotonic() < end and not done:
                message = browser.next(0.1)
                if message is None:
                    log.seek(0)
                    text = log.read()
                    if b"renderer process ended" in text or b"violation detected" in text:
                        time.sleep(0.1)
                        break
                elif message.get("method") == "Runtime.consoleAPICalled":
                    done = str(message["params"]["args"][0].get("value")).startswith("done")
        except (EOFError, BrokenPipeError, TimeoutError) as error:
            print(f"seed {seed}: the browser: {error!r}", file=sys.stderr)
        finally:
            browser.process.kill()
            browser.process.wait()
        log.seek(0)
        text = log.read().decode("utf-8", "replace")
    steps = re.findall(r"\] step (\d+)", text)
    if "sandbox violation detected" in text:
        what = "VIOLATION"
    elif done:
        what = "went on to the end"
    elif panic := re.search(r"panicked at ([^\n]*)", text):
        what = f"panic at {panic[1]}"
    elif re.search("Caught harmless|Safely terminating|Stacktrace:", text):
        what = "harmless crash"
    elif "renderer process ended" in text:
        what = "ended without a word"
    else:
        what = "hung"
    if what not in ("went on to the end", "harmless crash"):
        (LOGS / f"{seed}.log").write_text(text, encoding="utf-8", newline="\n")
    return what, int(steps[-1]) if steps else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("machopo")
    parser.add_argument("--narrow", action="store_true")
    parser.add_argument("--first", type=int, default=1, metavar="N", help="the first seed (default 1)")
    parser.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) // 2), metavar="N")
    parser.add_argument("--seconds", type=float, default=60, metavar="N", help="how long to go on (default 60)")
    args = parser.parse_args()
    LOGS.mkdir(parents=True, exist_ok=True)
    os.environ["MACHOPO_V8_FLAGS"] = "--sandbox-testing --allow-natives-syntax"
    server = Server(("127.0.0.1", 0), functools.partial(Quiet, directory=HERE))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    end = time.monotonic() + args.seconds
    seeds = iter(range(args.first, sys.maxsize))
    next_seed = threading.Lock()
    results = collections.defaultdict(list)
    steps = 0

    def work():
        nonlocal steps
        while time.monotonic() < end:
            with next_seed:
                seed = next(seeds)
            page = f"http://127.0.0.1:{server.server_port}/attack.html#{seed}{'n' if args.narrow else ''}"
            what, made = attack(args.machopo, page, seed)
            with next_seed:
                results[what].append(seed)
                steps += made

    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        for worker in [pool.submit(work) for _ in range(args.jobs)]:
            worker.result()
    for what, seeds_of in sorted(results.items(), key=lambda item: -len(item[1])):
        print(f"{len(seeds_of):6} {what} (seed {min(seeds_of)})")
    print(f"{sum(map(len, results.values()))} seeds" + (f", {steps} steps" if args.narrow else ""))
    return int("VIOLATION" in results)


if __name__ == "__main__":
    sys.exit(main())

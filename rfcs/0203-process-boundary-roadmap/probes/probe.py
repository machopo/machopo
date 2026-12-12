"""How much a browser process holds for a page whose server decides the size.

Run as: python3 probe.py <repo> <browser: machopo|chromium> <case> [seconds]
Cases: img, script, syncxhr, fetch (the control: a streamed body not read),
ws-stalled (N sockets, each a 60 MiB message missing its last byte),
ws-unread (N sockets, complete 60 MiB messages, the page's main thread busy).
Prints, once a second: the browser process's RSS, its children's, and what
the server has sent.
"""

import base64
import re
import hashlib
import os
import socket
import struct
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

REPO = Path(sys.argv[1])
BROWSER = sys.argv[2]
CASE = sys.argv[3]
SECONDS = int(sys.argv[4]) if len(sys.argv) > 4 else 25

sys.path.insert(0, str(REPO / "scripts" / "bench"))
import common  # noqa: E402

MIB = 1 << 20
ENDLESS_TOTAL = int(os.environ.get("TOTAL_MIB", "1536")) * MIB  # then the server stalls, or ends if FINITE
FINITE = bool(os.environ.get("FINITE"))
ENDLESS_RATE = 96 * MIB  # a second
WS_SOCKETS = 20
WS_MESSAGE = 60 * MIB

sent = {"http": 0, "ws": 0}
ws_opened = [0]
lock = threading.Lock()
BLOCK = bytes(MIB)

PAGES = {
    "img": '<!doctype html><title>img</title><img src="/endless">',
    "script": '<!doctype html><title>script</title><script src="/endless"></script>',
    "syncxhr": (
        "<!doctype html><title>syncxhr</title><script>setTimeout(() => {"
        "const x = new XMLHttpRequest(); x.open('GET', '/endless', false); x.send(); }, 200);</script>"
    ),
    "finite": (
        "<!doctype html><title>waiting</title><script src='/endless' "
        "onload=\"document.title='load'\" onerror=\"document.title='error'\"></script>"
    ),
    "fetch": (
        "<!doctype html><title>fetch</title><script>"
        "fetch('/endless').then(r => { window.kept = r; document.title = 'head'; });</script>"
    ),
}


def ws_page(port: int, busy: bool) -> str:
    spin = "setTimeout(() => { const end = Date.now() + 120000; while (Date.now() < end); }, 0);" if busy else ""
    return (
        "<!doctype html><title>ws</title><script>"
        f"let open = 0; window.kept = []; for (let i = 0; i < {WS_SOCKETS}; i++) {{"
        f"const s = new WebSocket('ws://127.0.0.1:{port}/'); s.binaryType = 'arraybuffer';"
        f"s.onopen = () => {{ if (++open === {WS_SOCKETS}) {{ document.title = 'open'; {spin} }} }};"
        "window.kept.push(s); }</script>"
    )


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args) -> None:
        pass

    def do_GET(self) -> None:
        if self.path.startswith("/endless"):
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            done = 0
            start = time.monotonic()
            try:
                while done < ENDLESS_TOTAL:
                    self.wfile.write(b"100000\r\n" + BLOCK + b"\r\n")
                    done += MIB
                    with lock:
                        sent["http"] += MIB
                    ahead = done / ENDLESS_RATE - (time.monotonic() - start)
                    if ahead > 0:
                        time.sleep(ahead)
                if FINITE:
                    self.wfile.write(b"0\r\n\r\n")
                    return
                time.sleep(600)
            except OSError:
                pass
            return
        name = self.path.strip("/").split(".")[0]
        body = self.server.pages.get(name, "<!doctype html>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def ws_serve(listener: socket.socket, stalled: bool) -> None:
    def one(conn: socket.socket) -> None:
        try:
            request = b""
            while b"\r\n\r\n" not in request:
                request += conn.recv(4096)
            key = [line.split(b":", 1)[1].strip() for line in request.split(b"\r\n")
                   if line.lower().startswith(b"sec-websocket-key")][0]
            accept = base64.b64encode(hashlib.sha1(key + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest())
            conn.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                         b"Sec-WebSocket-Accept: " + accept + b"\r\n\r\n")
            with lock:
                ws_opened[0] += 1
            # Every socket open (and the busy page spinning) before any data.
            while ws_opened[0] < WS_SOCKETS:
                time.sleep(0.05)
            time.sleep(2)
            while True:
                conn.sendall(b"\x82\x7f" + struct.pack(">Q", WS_MESSAGE))
                left = WS_MESSAGE - (1 if stalled else 0)
                while left:
                    n = min(left, MIB)
                    conn.sendall(BLOCK[:n])
                    left -= n
                    with lock:
                        sent["ws"] += n
                if stalled:
                    time.sleep(600)
        except (OSError, IndexError):
            pass

    while True:
        conn, _ = listener.accept()
        threading.Thread(target=one, args=(conn,), daemon=True).start()


def rss(pid: int) -> int:
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) * 1024
    except OSError:
        pass
    return 0


def descendants(root: int) -> list[int]:
    parents = {}
    for entry in os.listdir("/proc"):
        if entry.isdigit():
            try:
                fields = Path(f"/proc/{entry}/stat").read_text().rsplit(")", 1)[1].split()
                parents[int(entry)] = int(fields[1])
            except (OSError, IndexError):
                pass
    found, frontier = [], [root]
    while frontier:
        parent = frontier.pop()
        for pid, ppid in parents.items():
            if ppid == parent:
                found.append(pid)
                frontier.append(pid)
    return found


def kind(pid: int) -> str:
    try:
        args = re.split(rb"[\0 ]", Path(f"/proc/{pid}/cmdline").read_bytes())
    except OSError:
        return "?"
    for arg in args:
        if arg.startswith(b"--type="):
            name = arg[7:].decode()
            if name == "utility":
                for other in args:
                    if other.startswith(b"--utility-sub-type="):
                        return other.split(b".")[-1].decode()
            return name
    return "other"


def main() -> None:
    http = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    http.daemon_threads = True
    ws_listener = socket.create_server(("127.0.0.1", 0))
    ws_port = ws_listener.getsockname()[1]
    http.pages = {**PAGES, "ws-stalled": ws_page(ws_port, False), "ws-unread": ws_page(ws_port, True)}
    threading.Thread(target=http.serve_forever, daemon=True).start()
    threading.Thread(target=ws_serve, args=(ws_listener, CASE == "ws-stalled"), daemon=True).start()
    url = f"http://127.0.0.1:{http.server_address[1]}/{CASE}.html"

    profile = tempfile.mkdtemp(prefix="probe-profile-")
    log = open(os.path.join(profile, "browser.log"), "wb")
    if BROWSER == "machopo":
        binary = REPO / "target" / "debug" / "machopo"
        process, to_browser, from_browser = common.start_with_pipe(
            [str(binary), "--remote-debugging-pipe", "--headless", "--user-data-dir", profile],
            stdin=__import__("subprocess").DEVNULL, stdout=log, stderr=log)
        pipe = common.CdpPipe(process, to_browser, from_browser)
    else:
        pipe = common.ChromePipe(
            ["--headless=new", "--no-first-run", "--disable-gpu", f"--user-data-dir={profile}", "about:blank"],
            binary=Path("/usr/bin/chromium-browser"))
    try:
        root = pipe.process.pid
        session = pipe.navigate(url)
        print(f"# {BROWSER} {CASE}: browser pid {root}; MiB, once a second")
        print(f"{'t':>3} {'browser':>8} {'children (by kind)':<44} {'sent':>6}")
        for second in range(SECONDS + 1):
            by_kind: dict[str, int] = {}
            for pid in descendants(root):
                by_kind[kind(pid)] = by_kind.get(kind(pid), 0) + rss(pid)
            children = " ".join(f"{k}={v // MIB}" for k, v in sorted(by_kind.items()) if v >= 8 * MIB)
            total = sent["ws"] if CASE.startswith("ws") else sent["http"]
            alive = "" if pipe.process.poll() is None else "  (browser ended)"
            print(f"{second:>3} {rss(root) // MIB:>8} {children:<44} {total // MIB:>6}{alive}", flush=True)
            if alive:
                break
            time.sleep(1)
        if CASE == "finite":
            try:
                print("# document.title:", pipe.evaluate("document.title", session))
            except RuntimeError as error:
                print("# evaluate failed:", error)
    finally:
        pipe.close(grace=5)
        log.close()
        print(f"# log: {profile}/browser.log")


main()

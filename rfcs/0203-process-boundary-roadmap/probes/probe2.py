"""More of what a page can make a browser hold or drop.

Run as: python3 probe2.py <repo> <machopo|chromium> <case> [seconds]
Cases:
  gzip-script  <script src> of a gzip body that decodes to 1536 MiB of zeros
  gzip-fetch   the same body by fetch(), not read (the control)
  page         a page that runs sized uploads, blobs and reads, each with a
               timeout; prints what each came to
"""

import json
import os
import re
import sys
import tempfile
import threading
import time
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

REPO = Path(sys.argv[1])
BROWSER = sys.argv[2]
CASE = sys.argv[3]
SECONDS = int(sys.argv[4]) if len(sys.argv) > 4 else 25

sys.path.insert(0, str(REPO / "scripts" / "bench"))
import common  # noqa: E402

MIB = 1 << 20
BLOCK = bytes(MIB)
sent = {"wire": 0, "decoded": 0, "uploaded": 0}
lock = threading.Lock()

PAGE_TESTS = r"""<!doctype html><title>running</title><script>
const MIB = 1 << 20;
window.results = {};
function timed(name, make, seconds = 20) {
  return Promise.race([
    make().then(v => String(v), e => 'rejected: ' + e),
    new Promise(r => setTimeout(() => r('NEVER SETTLED in ' + seconds + ' s'), seconds * 1000)),
  ]).then(v => { window.results[name] = v; document.title = name; });
}
const upload = mib => () => fetch('/sink', {method: 'POST', body: new Uint8Array(mib * MIB)})
    .then(r => r.text()).then(t => 'server got ' + t);
const blobOf = mib => new Blob(Array.from({length: mib / 50}, () => new Uint8Array(50 * MIB)));
(async () => {
  await timed('fetch 300 MiB .arrayBuffer()', () => fetch('/body?mib=300&finite=1').then(r => r.arrayBuffer()).then(b => b.byteLength / MIB + ' MiB'));
  await timed('fetch 300 MiB .blob()', () => fetch('/body?mib=300&finite=1').then(r => r.blob()).then(b => b.size / MIB + ' MiB'));
  await timed('upload 50 MiB', upload(50));
  await timed('upload 100 MiB', upload(100));
  await timed('upload 200 MiB', upload(200));
  await timed('blob 100 MiB .arrayBuffer()', () => blobOf(100).arrayBuffer().then(b => b.byteLength / MIB + ' MiB'));
  await timed('blob 200 MiB .arrayBuffer()', () => blobOf(200).arrayBuffer().then(b => b.byteLength / MIB + ' MiB'));
  await timed('fetch(blob: URL) 100 MiB', () => fetch(URL.createObjectURL(blobOf(100))).then(r => r.arrayBuffer()).then(b => b.byteLength / MIB + ' MiB'));
  await timed('fetch(blob: URL) 200 MiB', () => fetch(URL.createObjectURL(blobOf(200))).then(r => r.arrayBuffer()).then(b => b.byteLength / MIB + ' MiB'));
  await timed('sync XHR 100 MiB', () => new Promise(done => setTimeout(() => {
    const x = new XMLHttpRequest(); x.open('GET', '/body?mib=100&finite=1', false);
    try { x.send(); done(x.responseText.length / MIB + ' MiB'); } catch (e) { done('threw: ' + e); } }, 0)));
  await timed('img 200 MiB (onload/onerror)', () => new Promise(done => {
    const i = new Image(); i.onload = () => done('load'); i.onerror = () => done('error'); i.src = '/body?mib=200&finite=1'; }));
  document.title = 'done';
})();
</script>"""

PAGES = {
    "gzip-script": '<!doctype html><title>gz</title><script src="/body?mib=1536&gzip=1"></script>',
    "gzip-fetch": (
        "<!doctype html><title>gz</title><script>"
        "fetch('/body?mib=1536&gzip=1').then(r => { window.kept = r; document.title = 'head'; });</script>"
    ),
    "page": PAGE_TESTS,
}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args) -> None:
        pass

    def do_POST(self) -> None:
        left = int(self.headers.get("Content-Length", "0"))
        got = 0
        while left:
            piece = self.rfile.read(min(left, MIB))
            if not piece:
                break
            left -= len(piece)
            got += len(piece)
            with lock:
                sent["uploaded"] += len(piece)
        body = f"{got // MIB} MiB".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        url = urlparse(self.path)
        if url.path == "/body":
            query = parse_qs(url.query)
            total = int(query.get("mib", ["1536"])[0]) * MIB
            finite = "finite" in query
            gzip = "gzip" in query
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Cache-Control", "no-store")
            if gzip:
                self.send_header("Content-Encoding", "gzip")
            self.end_headers()
            packer = zlib.compressobj(6, zlib.DEFLATED, 31) if gzip else None
            done = 0
            try:
                while done < total:
                    piece = packer.compress(BLOCK) + packer.flush(zlib.Z_SYNC_FLUSH) if packer else BLOCK
                    self.wfile.write(f"{len(piece):x}\r\n".encode() + piece + b"\r\n")
                    done += MIB
                    with lock:
                        sent["wire"] += len(piece)
                        sent["decoded"] += MIB
                    if packer:
                        time.sleep(0.004)  # about 250 MiB of zeros a second
                if finite:
                    if packer:
                        piece = packer.flush()
                        self.wfile.write(f"{len(piece):x}\r\n".encode() + piece + b"\r\n")
                    self.wfile.write(b"0\r\n\r\n")
                    return
                time.sleep(600)
            except OSError:
                pass
            return
        body = PAGES.get(url.path.strip("/").split(".")[0], "<!doctype html>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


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
    threading.Thread(target=http.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{http.server_address[1]}/{CASE}.html"
    profile = tempfile.mkdtemp(prefix="probe-profile-")
    log = open(os.path.join(profile, "browser.log"), "wb")
    if BROWSER == "machopo":
        import subprocess

        process, to_browser, from_browser = common.start_with_pipe(
            [str(REPO / "target" / "debug" / "machopo"), "--remote-debugging-pipe", "--headless",
             "--user-data-dir", profile],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        pipe = common.CdpPipe(process, to_browser, from_browser)
    else:
        pipe = common.ChromePipe(
            ["--headless=new", "--no-first-run", "--disable-gpu", f"--user-data-dir={profile}", "about:blank"],
            binary=Path("/usr/bin/chromium-browser"))
    try:
        root = pipe.process.pid
        session = pipe.navigate(url)
        print(f"# {BROWSER} {CASE}: MiB, once a second")
        print(f"{'t':>3} {'browser':>8} {'children':<40} {'wire':>5} {'decoded':>7} {'upl':>5}  title")
        peak = 0
        for second in range(SECONDS + 1):
            by_kind: dict[str, int] = {}
            for pid in descendants(root):
                by_kind[kind(pid)] = by_kind.get(kind(pid), 0) + rss(pid)
            children = " ".join(f"{k}={v // MIB}" for k, v in sorted(by_kind.items())
                                if k in ("renderer", "NetworkService"))
            title = ""
            if CASE == "page":
                try:
                    title = pipe.evaluate("document.title", session)
                except RuntimeError as error:
                    title = f"({error})"
            peak = max(peak, rss(root))
            ended = pipe.process.poll() is not None
            print(f"{second:>3} {rss(root) // MIB:>8} {children:<40} {sent['wire'] // MIB:>5} "
                  f"{sent['decoded'] // MIB:>7} {sent['uploaded'] // MIB:>5}  {title}"
                  f"{'  (browser ended)' if ended else ''}", flush=True)
            if ended or title == "done":
                break
            time.sleep(1)
        print(f"# browser's peak RSS: {peak // MIB} MiB")
        if CASE == "page":
            try:
                results = json.loads(pipe.evaluate("JSON.stringify(window.results)", session))
                for name, value in results.items():
                    print(f"#   {name:<32} {value}")
            except RuntimeError as error:
                print("# results unreadable:", error)
    finally:
        pipe.close(grace=5)
        log.close()
        print(f"# log: {profile}/browser.log")


main()

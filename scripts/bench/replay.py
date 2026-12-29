"""Recorded web pages: what a site answered while machopo showed a page of
it, kept in a file, and answered again later with no network, so that runs
of different days and builds are given the same page.

The way Chromium's Web Page Replay and Firefox's mitmproxy recordings do
it: the browser is told that every host is this machine
(`--host-resolver-rules`) and to trust a root certificate made for the run
(`--additional-trust-anchors`), and a server here (`PageServer`) answers
for all of them, over TLS or not on one port. While recording, it asks the
real site and keeps what it said; replaying, it answers from the file.

Pages don't ask for quite the same things twice (a random number or the
time in a URL). As Web Page Replay does, a request whose URL wasn't
recorded gets the answer to the recorded one with the same method and path
whose query is the closest. Unlike it, the page's clock and `Math.random()`
are left alone, so two more things are looked for: the same path of a
sibling host (advertisements and playgrounds put a frame on a random name
of a domain of theirs), and a part of a file that was recorded whole (what
a video asks for goes with how far it has played). A request that has none
of these is a 404, and the report says so.

A recording is other people's work: they are kept beside the repo, on the
machine that made them (`RECORDINGS`), not in it.

Standard library, and the `openssl` command for the certificates.
"""

from __future__ import annotations

import hashlib
import http.client
import json
import os
import re
import shutil
import socket
import ssl
import subprocess
import sys
import threading
import time
import typing
import zipfile
from collections import Counter
from datetime import date
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qsl, urlsplit

ROOT = Path(__file__).resolve().parents[2]
# Beside the repo, with the other things that aren't machopo's: `target/`
# is cleaned, and a recording can't be made again as it was.
RECORDINGS = ROOT.parent / "third_party" / "recorded_pages"

# Of one connection, not of what is said on it; and the lengths, which the
# server writes itself.
CONNECTION_HEADERS = {"connection", "keep-alive", "proxy-connection", "transfer-encoding", "te", "trailer", "upgrade",
                      "content-length"}
# Asked of the site, these can have it answer 304, which is no answer to a
# request without them.
CONDITIONS = {"if-none-match", "if-modified-since"}
# Would send later requests to hosts and ports of its own.
UNKEPT_HEADERS = CONNECTION_HEADERS | {"alt-svc"}
# How long each of a host's addresses may take to answer. An advertiser's that
# never does would keep the page from finishing its load.
SITE_TIMEOUT = 10


class Exchange(typing.NamedTuple):
    """A request and what the site answered."""
    method: str
    url: str
    # The request's `Range`: another range's bytes are no answer to it.
    range: str
    # Of the request's body: what a page asks of one URL can be in it.
    sent: str
    status: int
    headers: list[list[str]]
    body: bytes


def host_and_path(url: str) -> tuple[str, str]:
    """`https://a.b.test` and `/x` of `https://a.b.test/x?q`."""
    scheme, _, rest = url.partition("?")[0].partition("://")
    host, slash, path = rest.partition("/")
    return f"{scheme}://{host}", slash + path


def siblings(origin: str) -> str | None:
    """What the origins of a domain's random names have in common:
    `https://*.b.test` of `https://a.b.test`, nothing of `https://b.test`."""
    scheme, _, host = origin.partition("://")
    parent = host.partition(".")[2]
    return f"{scheme}://*.{parent}" if "." in parent else None


def part_of(whole: Exchange, range: str) -> Exchange | None:
    """The `range` of a file, of the exchange that got all of it."""
    asked = re.fullmatch(r"bytes=(\d+)-(\d*)", range)
    given = next((value for name, value in whole.headers if name.lower() == "content-range"), "")
    size = len(whole.body)
    if not asked or whole.status not in (200, 206) or (whole.status == 206 and given != f"bytes 0-{size - 1}/{size}"):
        return None
    start, end = int(asked[1]), min(int(asked[2] or size), size - 1)
    if start > end:
        return None
    headers = [header for header in whole.headers if header[0].lower() != "content-range"]
    return whole._replace(range=range, status=206, body=whole.body[start:end + 1],
                          headers=[*headers, ["Content-Range", f"bytes {start}-{end}/{size}"]])


def digest(body: bytes) -> str:
    return hashlib.sha256(body).hexdigest()[:16]


def closeness(asked: str, recorded: str) -> float:
    """How alike two queries are, from 0 to 1: Web Page Replay's 2M/T, of T
    parameters in both and M found in both with the same value."""
    a, b = (Counter(parse_qsl(query, keep_blank_values=True)) for query in (asked, recorded))
    total = a.total() + b.total()
    return 2 * (a & b).total() / total if total else 1.0


class Recording:
    """What `page` asked for and was answered."""

    def __init__(self, page: str, made: str = "") -> None:
        self.page = page
        self.made = made or date.today().isoformat()
        self.exchanges: list[Exchange] = []
        # By method, origin and path, in the order recorded: the origin
        # itself, and `siblings` of it.
        self.by_path: dict[tuple[str, str | None, str], list[Exchange]] = {}
        self.lock = threading.Lock()

    def add(self, exchange: Exchange) -> None:
        with self.lock:
            self.exchanges.append(exchange)
            origin, path = host_and_path(exchange.url)
            for of in (origin, siblings(origin)):
                self.by_path.setdefault((exchange.method, of, path), []).append(exchange)

    def find(self, method: str, url: str, range: str, sent: str) -> Exchange | None:
        """The answer to a request: of those recorded for its URL, the first
        that was sent the same body, or the first; else the range of the
        file it is; else the closest query's (`closeness`), or a sibling
        host's."""
        origin, path = host_and_path(url)
        query = url.partition("?")[2]
        with self.lock:
            every = list(self.by_path.get((method, origin, path), []))
            kin = siblings(origin)
            related = list(self.by_path.get((method, kin, path), [])) if kin else []
        same = [e for e in every if e.url == url and e.range == range]
        if same:
            return next((e for e in same if e.sent == sent), same[0])
        if range:
            parts = (part_of(e, range) for e in every if e.url == url)
            return next((part for part in parts if part), None)
        for recorded in (every, related):
            close = [e for e in recorded if not e.range]
            if close:
                return max(close, key=lambda e: closeness(query, e.url.partition("?")[2]))
        return None

    def hosts(self) -> list[str]:
        return sorted({urlsplit(e.url).hostname or "" for e in self.exchanges if e.url.startswith("https:")})

    def save(self, path: Path) -> None:
        """Into `path`, a zip of `index.json` and the bodies; what was there
        stays until all of it is written."""
        path.parent.mkdir(parents=True, exist_ok=True)
        unfinished = path.with_suffix(".unfinished")
        index = {"page": self.page, "made": self.made,
                 "exchanges": [e._replace(body=len(e.body))._asdict() for e in self.exchanges]}
        with zipfile.ZipFile(unfinished, "w", zipfile.ZIP_DEFLATED) as out:
            out.writestr("index.json", json.dumps(index, indent=1))
            for number, exchange in enumerate(self.exchanges):
                out.writestr(f"{number}", exchange.body)
        unfinished.replace(path)

    @classmethod
    def load(cls, path: Path) -> Recording:
        with zipfile.ZipFile(path) as file:
            index = json.loads(file.read("index.json"))
            recording = cls(index["page"], index["made"])
            for number, fields in enumerate(index["exchanges"]):
                recording.add(Exchange(**{**fields, "body": file.read(f"{number}")}))
        return recording


def openssl() -> str:
    """The `openssl` command: on the PATH, or Git for Windows's."""
    found = shutil.which("openssl")
    if not found and sys.platform == "win32":
        git = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Git" / "usr" / "bin" / "openssl.exe"
        found = str(git) if git.exists() else None
    if not found:
        raise SystemExit("no `openssl` command: recorded pages need it for their certificates")
    return found


class Certificates:
    """A root of its own and, signed by it, a certificate for each host
    asked for, in `folder`, which the caller deletes: only the browser that
    is given `root` trusts them, and only for days."""

    CONFIG = """[req]
distinguished_name = name
x509_extensions = root
prompt = no
[name]
CN = machopo recorded pages
[root]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign
subjectKeyIdentifier = hash
"""

    def __init__(self, folder: Path) -> None:
        self.folder = folder
        self.openssl = openssl()
        self.contexts: dict[str, ssl.SSLContext] = {}
        self.lock = threading.Lock()
        self.root = folder / "root.pem"
        (folder / "openssl.cnf").write_text(self.CONFIG, encoding="utf-8", newline="\n")
        for key in ("root.key", "host.key"):
            self._run("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", key)
        self._run("req", "-x509", "-new", "-sha256", "-days", "3", "-config", "openssl.cnf", "-key", "root.key",
                  "-out", "root.pem")
        # Not the root's name: a certificate that names itself as its issuer
        # is taken for one it signed itself.
        self._run("req", "-new", "-sha256", "-config", "openssl.cnf", "-subj", "/CN=a recorded host", "-key",
                  "host.key", "-out", "host.csr")

    def _run(self, *arguments: str) -> None:
        done = subprocess.run([self.openssl, *arguments], cwd=self.folder, capture_output=True, text=True)
        if done.returncode != 0:
            raise RuntimeError(f"openssl {arguments[0]} failed: {done.stderr.strip()}")

    def context(self, host: str) -> ssl.SSLContext:
        """The TLS of a server that is `host`."""
        # It goes into OpenSSL's file.
        if not re.fullmatch(r"[A-Za-z0-9._-]+", host):
            raise ValueError(f"not a host's name: {host!r}")
        with self.lock:
            if host not in self.contexts:
                name = f"host-{len(self.contexts)}"
                # macOS takes a certificate for a server's only if it says
                # that it is one (extendedKeyUsage).
                (self.folder / f"{name}.cnf").write_text(
                    f"subjectAltName = DNS:{host}\nbasicConstraints = critical, CA:FALSE\n"
                    "extendedKeyUsage = serverAuth\nauthorityKeyIdentifier = keyid\n",
                    encoding="utf-8", newline="\n")
                self._run("x509", "-req", "-sha256", "-days", "3", "-in", "host.csr", "-CA", "root.pem", "-CAkey",
                          "root.key", "-set_serial", str(len(self.contexts) + 2), "-extfile", f"{name}.cnf",
                          "-out", f"{name}.pem")
                context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                context.load_cert_chain(self.folder / f"{name}.pem", self.folder / "host.key")
                self.contexts[host] = context
            return self.contexts[host]


def ask_site(method: str, url: str, headers: list[tuple[str, str]], body: bytes) -> Exchange:
    """What the real site answers; `OSError` or `HTTPException` if it
    doesn't. Its body stays compressed as it came."""
    parts = urlsplit(url)
    connect = http.client.HTTPSConnection if parts.scheme == "https" else http.client.HTTPConnection
    connection = connect(parts.netloc, timeout=SITE_TIMEOUT)
    try:
        target = (parts.path or "/") + (f"?{parts.query}" if parts.query else "")
        connection.putrequest(method, target, skip_accept_encoding=True)
        for name, value in headers:
            if name.lower() not in CONNECTION_HEADERS | CONDITIONS | {"host"}:
                connection.putheader(name, value)
        if body or method in ("POST", "PUT", "PATCH"):
            connection.putheader("Content-Length", str(len(body)))
        connection.endheaders(body or None)
        response = connection.getresponse()
        kept = [[name, value] for name, value in response.getheaders() if name.lower() not in UNKEPT_HEADERS]
        return Exchange(method, url, range_of(headers), digest(body), response.status, kept, response.read())
    finally:
        connection.close()


def range_of(headers: typing.Iterable[tuple[str, str]]) -> str:
    return next((value for name, value in headers if name.lower() == "range"), "")


class PageServer:
    """Answers for every host, on one port of this machine, from
    `recording`; what isn't in it, it asks `site` for and records (`None`:
    nothing is asked, and the browser gets a 404)."""

    def __init__(self, recording: Recording, certificates: Certificates,
                 site: typing.Callable[..., Exchange] | None = None) -> None:
        self.recording = recording
        self.certificates = certificates
        self.site = site
        # The requests answered: with their own URL's answer, with the
        # closest one's; and those that had none.
        self.same = self.close_to = 0
        self.missing: list[str] = []
        self.lock = threading.Lock()
        self.busy = 0
        self.last = time.monotonic()
        # Not made while the page is measured.
        for host in recording.hosts():
            certificates.context(host)
        server = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            # Headers and body are two writes: without this the second waits
            # for the client to acknowledge the first.
            disable_nagle_algorithm = True

            def log_message(self, *args) -> None:
                pass

            def answer(self) -> None:
                server._answer(self)

            do_GET = do_HEAD = do_POST = do_PUT = do_PATCH = do_DELETE = do_OPTIONS = answer

        class Httpd(ThreadingHTTPServer):
            # A page opens many connections at once.
            request_queue_size = 256

            def finish_request(self, request, client_address) -> None:
                # On the connection's own thread. A TLS client speaks first,
                # its handshake record's type 22; HTTP starts with a letter.
                try:
                    if request.recv(1, socket.MSG_PEEK) != b"\x16":
                        super().finish_request(request, client_address)
                        return
                    # It took the connection over from `request`.
                    with server._tls(request) as secure:
                        super().finish_request(secure, client_address)
                except (OSError, ValueError):
                    # The browser went, or named no host.
                    pass

        self.httpd = Httpd(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def switches(self) -> list[str]:
        """What has machopo (or Chrome, but for the certificates) ask this
        server for every host."""
        return ["--host-resolver-rules", f"MAP * 127.0.0.1:{self.port}",
                "--additional-trust-anchors", str(self.certificates.root)]

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()

    def wait_until_quiet(self, quiet: float = 2, timeout: float = 30) -> None:
        """Until nothing has been asked for `quiet` seconds, or `timeout`
        seconds have passed (some pages never stop)."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            with self.lock:
                if not self.busy and time.monotonic() - self.last >= quiet:
                    return
            time.sleep(0.1)

    def _tls(self, request: socket.socket) -> ssl.SSLSocket:
        def choose(connection: ssl.SSLSocket, host: str | None, _) -> int | None:
            try:
                connection.context = self.certificates.context(host or "")
            except (RuntimeError, ValueError):
                return ssl.ALERT_DESCRIPTION_UNRECOGNIZED_NAME
            return None

        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.sni_callback = choose
        return context.wrap_socket(request, server_side=True)

    def _answer(self, handler: BaseHTTPRequestHandler) -> None:
        with self.lock:
            self.busy += 1
        try:
            body = handler.rfile.read(int(handler.headers.get("Content-Length") or 0))
            scheme = "https" if isinstance(handler.connection, ssl.SSLSocket) else "http"
            url = f"{scheme}://{handler.headers.get('Host', '')}{handler.path}"
            answer = self._find(handler.command, url, list(handler.headers.items()), body)
            handler.send_response(answer.status)
            for name, value in answer.headers:
                handler.send_header(name, value)
            has_body = handler.command != "HEAD" and answer.status not in (204, 304)
            if has_body:
                handler.send_header("Content-Length", str(len(answer.body)))
            handler.end_headers()
            if has_body:
                handler.wfile.write(answer.body)
        finally:
            with self.lock:
                self.busy -= 1
                self.last = time.monotonic()

    def _find(self, method: str, url: str, headers: list[tuple[str, str]], body: bytes) -> Exchange:
        found = None
        if self.site is None:
            found = self.recording.find(method, url, range_of(headers), digest(body))
        # A WebSocket isn't an exchange to keep.
        elif not any(name.lower() == "upgrade" for name, _ in headers):
            try:
                found = self.site(method, url, headers, body)
                self.recording.add(found)
            except (OSError, http.client.HTTPException):
                pass
        with self.lock:
            if found is None:
                self.missing.append(f"{method} {url}")
            elif found.url == url:
                self.same += 1
            else:
                self.close_to += 1
        return found or Exchange(method, url, "", "", 404, [], b"")

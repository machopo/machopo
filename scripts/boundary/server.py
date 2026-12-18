"""The boundary suite's server: the scenarios' pages, the bodies they ask
for (made as they are sent, so a scenario moving gigabytes doesn't hold
them here), what they upload (counted, then dropped), and what they report.

One port, at 127.0.0.1: `localhost` there is another site than
`127.0.0.1`, so a page at one has its frames of the other in another
renderer; the browsers resolve every `*.test` host here too. A connection has a thread of its own: a body that stalls holds
only its own.

What a page can ask for (the pages' helpers are in `tests/boundary/harness.js`):

- `/pages/<file>`: a file of `tests/boundary/pages/`; `/harness.js`. With
  `?flip=NAME&to=URL`, once the switch NAME is on (`/flip?name=NAME`), a
  redirect to URL instead: a URL that is a page at first and redirects
  later, as a site's can.
- `/big?mib=N[&rate=R][&stall][&gzip][&html]`: N MiB of zeros, at R MiB a
  second if given; with `stall`, all but the last byte, and then nothing
  until the browser closes the connection; with `gzip`, gzip's encoding of
  them, chunked (a few KiB on the wire for each MiB the browser decodes);
  with `html`, an HTML document of spaces instead (a frame's).
- `/hang`: no answer, until the browser closes the connection.
- `/bigheader?mib=N`: a response whose one header is N MiB long, sent
  until the browser stops reading.
- `/ws?mib=N[&count=C][&stall]`: a WebSocket that sends C messages (1 if
  not given) of N MiB (`0` for empty binary frames), binary, then nothing;
  with `stall`, all but the last byte of the first.
- `/sink[?stall=NAME]`: a `POST`, whose body is counted and answered with
  its size; with `stall`, none of it is read until the switch NAME is on
  (`/flip?name=NAME`), so that the browser can't send it all (a minute
  at most, then the connection is closed).
- `/tiny`: two bytes.
- `/report?check=NAME&state=pending|pass|fail[&detail=TEXT]`,
  `/report?done`: what the page found (`harness.js`'s `expect` and
  `done`). A check says it is pending as it starts: one whose page stops
  answering stays so. `/report?error=TEXT`: what the page didn't catch,
  for the run's notes. `/report?tab=URL`: a tab the harness is to open
  (through DevTools: a page's `window.open()` without a click is blocked
  in Chrome). `/report?step=I&of=N&action=NAME`: a page that works
  through a list started its step I of N (the furthest one is kept, with
  its action), so a run that fails says how far it got.
"""

import base64
import errno
import hashlib
import socket
import threading
import time
import urllib.parse
import zlib
from dataclasses import dataclass, field
from pathlib import Path

MIB = 1 << 20
BLOCK = bytes(MIB)
SPACES = b" " * MIB
# The end of a `js` body: a script, spaces before it, that tells the page it
# ran, from a dedicated worker or to a shared worker's client.
SCRIPT_END = b"if (self.postMessage) postMessage('ran'); self.onconnect = e => e.ports[0].postMessage('ran');\n"


@dataclass
class Reports:
    """What the pages have said, and what the server has seen."""

    # Each check's state (`pending`, `pass`, `fail`) and what it got.
    checks: dict[str, tuple[str, str]] = field(default_factory=dict)
    done: bool = False
    open: int = 0
    accepted: int = 0
    sent: int = 0
    received: int = 0
    events: list[str] = field(default_factory=list)
    # The switches the pages turned on (`/flip`).
    switches: set[str] = field(default_factory=set)
    # The tabs the pages asked for, in order.
    tabs: list[str] = field(default_factory=list)
    # What the pages didn't catch, and how many times.
    errors: dict[str, int] = field(default_factory=dict)
    # The furthest step of its list a page started: the step, of how many,
    # and its action (`/report?step=`).
    step: tuple[int, int, str] | None = None


class Server:
    def __init__(self, folder: Path) -> None:
        self.folder = folder
        self.lock = threading.Lock()
        self.reports = Reports()
        self.listener = socket.create_server(("127.0.0.1", 0), backlog=1024)
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self._serve, daemon=True).start()

    def url(self, path: str, host: str = "127.0.0.1") -> str:
        return f"http://{host}:{self.port}{path}"

    def reset(self) -> None:
        """Forgets what the last scenario's pages said (the counts of what
        is still open stay)."""
        with self.lock:
            opened = self.reports.open
            self.reports = Reports(open=opened)

    def snapshot(self) -> Reports:
        with self.lock:
            reports = self.reports
            return Reports(dict(reports.checks), reports.done, reports.open, reports.accepted, reports.sent,
                           reports.received, list(reports.events), set(reports.switches), list(reports.tabs),
                           dict(reports.errors), reports.step)

    def close(self) -> None:
        self.listener.close()

    def _serve(self) -> None:
        while True:
            try:
                conn, _ = self.listener.accept()
            except OSError as error:
                # Transient descriptor exhaustion under a connection-flood
                # scenario must not kill the accept loop for later scenarios.
                if error.errno in (errno.EMFILE, errno.ENFILE):
                    time.sleep(0.05)
                    continue
                return
            with self.lock:
                self.reports.open += 1
                self.reports.accepted += 1
            try:
                threading.Thread(target=self._connection, args=(conn,), daemon=True).start()
            except RuntimeError as error:
                self._event(f"the server couldn't start a thread ({error}): what follows is its fault")
                conn.close()

    def _event(self, text: str) -> None:
        with self.lock:
            self.reports.events.append(text)

    def _count(self, sent: int = 0, received: int = 0) -> None:
        with self.lock:
            self.reports.sent += sent
            self.reports.received += received

    def _connection(self, conn: socket.socket) -> None:
        try:
            buffered = b""
            while True:
                while b"\r\n\r\n" not in buffered:
                    piece = conn.recv(65536)
                    if not piece:
                        return
                    buffered += piece
                head, buffered = buffered.split(b"\r\n\r\n", 1)
                lines = head.split(b"\r\n")
                method, target, _ = lines[0].decode("latin-1").split(" ", 2)
                headers = {key.strip().lower(): value.strip() for key, value in
                           (line.decode("latin-1").split(":", 1) for line in lines[1:] if b":" in line)}
                path, _, query = target.partition("?")
                params = dict(urllib.parse.parse_qsl(query, keep_blank_values=True))
                if method == "POST":
                    if "stall" in params and not self._until_flipped(params["stall"]):
                        return
                    buffered = self._receive(conn, buffered, int(headers.get("content-length", "0")))
                    if buffered is None:
                        return
                    continue
                if not self._answer(conn, path, params, headers):
                    return
        except (OSError, ValueError):
            pass
        finally:
            with self.lock:
                self.reports.open -= 1
            conn.close()

    def _receive(self, conn: socket.socket, buffered: bytes, length: int) -> bytes | None:
        """Reads a body of `length` bytes and answers with its size: what
        was read past it, or None if the connection ended first."""
        got = min(len(buffered), length)
        rest = buffered[got:]
        self._count(received=got)
        while got < length:
            piece = conn.recv(min(MIB, length - got))
            if not piece:
                self._event(f"an upload ended early, at {got // MIB} of {length // MIB} MiB")
                return None
            got += len(piece)
            self._count(received=len(piece))
        reply(conn, f"{got // MIB} MiB".encode())
        return rest

    def _answer(self, conn: socket.socket, path: str, params: dict[str, str], headers: dict[str, str]) -> bool:
        """Answers a `GET`: whether the connection goes on."""
        if path == "/report":
            with self.lock:
                if "done" in params:
                    self.reports.done = True
                elif "tab" in params:
                    self.reports.tabs.append(params["tab"])
                elif "step" in params:
                    step = (int(params["step"]), int(params.get("of", "0")), params.get("action", ""))
                    if self.reports.step is None or step[0] > self.reports.step[0]:
                        self.reports.step = step
                elif "error" in params:
                    self.reports.errors[params["error"]] = self.reports.errors.get(params["error"], 0) + 1
                elif "check" in params:
                    self.reports.checks[params["check"]] = (params.get("state", "fail"), params.get("detail", ""))
            reply(conn, b"ok")
        elif path == "/tiny":
            reply(conn, b"ok")
        elif path == "/flip":
            with self.lock:
                self.reports.switches.add(params.get("name", ""))
            reply(conn, b"ok")
        elif path == "/big" and "gzip" in params:
            return self._gzip(conn, params)
        elif path == "/big":
            return self._big(conn, params)
        elif path == "/hang":
            wait_closed(conn)
            return False
        elif path == "/bigheader":
            return self._big_header(conn, params)
        elif path == "/ws":
            return self._websocket(conn, params, headers)
        elif path.startswith("/pages/") and self._flipped(params):
            conn.sendall(b"HTTP/1.1 302 Found\r\nLocation: " + params["to"].encode() +
                         b"\r\nCache-Control: no-store\r\nContent-Length: 0\r\n\r\n")
        elif path == "/harness.js":
            reply(conn, (self.folder / "harness.js").read_bytes(), b"text/javascript")
        elif (file := self._page(path)) is not None:
            kind = b"text/javascript" if file.suffix == ".js" else b"text/html"
            reply(conn, file.read_bytes(), kind)
        else:
            conn.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
        return True

    def _until_flipped(self, name: str, seconds: float = 60) -> bool:
        """Waits for the switch `name` to be on: whether it came on in
        `seconds`. A thread a connection's: what it waits holds only that."""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            with self.lock:
                if name in self.reports.switches:
                    return True
            time.sleep(0.02)
        return False

    def _flipped(self, params: dict[str, str]) -> bool:
        with self.lock:
            return "to" in params and params.get("flip") in self.reports.switches

    def _send_zeros(self, conn: socket.socket, total: int) -> None:
        done = 0
        while done < total:
            n = min(MIB, total - done)
            conn.sendall(BLOCK[:n])
            done += n
            self._count(sent=n)

    def _gzip(self, conn: socket.socket, params: dict[str, str]) -> bool:
        total = int(float(params.get("mib", "1")) * MIB)
        conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\n"
                     b"Access-Control-Allow-Origin: *\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n")
        packer = zlib.compressobj(6, zlib.DEFLATED, 31)

        def chunk(data: bytes) -> None:
            if data:
                conn.sendall(f"{len(data):x}\r\n".encode() + data + b"\r\n")
                self._count(sent=len(data))

        done = 0
        while done < total:
            n = min(MIB, total - done)
            chunk(packer.compress(BLOCK[:n]))
            done += n
        chunk(packer.flush())
        conn.sendall(b"0\r\n\r\n")
        return True

    def _big_header(self, conn: socket.socket, params: dict[str, str]) -> bool:
        total = int(float(params.get("mib", "1")) * MIB)
        conn.sendall(b"HTTP/1.1 200 OK\r\nX-Big: ")
        letters = b"a" * MIB
        done = 0
        while done < total:
            n = min(MIB, total - done)
            conn.sendall(letters[:n])
            done += n
            self._count(sent=n)
        conn.sendall(b"\r\nContent-Length: 0\r\n\r\n")
        return True

    def _websocket(self, conn: socket.socket, params: dict[str, str], headers: dict[str, str]) -> bool:
        """A WebSocket's handshake, its messages, then what the page sends
        read and dropped until the browser closes the connection."""
        key = headers.get("sec-websocket-key", "")
        accept = base64.b64encode(hashlib.sha1((key + WEBSOCKET_GUID).encode()).digest())
        conn.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                     b"Sec-WebSocket-Accept: " + accept + b"\r\n\r\n")
        size = int(float(params.get("mib", "1")) * MIB)
        count = int(params.get("count", "1"))
        if size == 0:
            frame = websocket_header(0)
            batch_frames = 32768
            batch = frame * batch_frames
            left = count
            while left > 0:
                take = min(left, batch_frames)
                data = batch if take == batch_frames else frame * take
                conn.sendall(data)
                self._count(sent=len(data))
                left -= take
        else:
            for i in range(count):
                conn.sendall(websocket_header(size))
                if "stall" in params and i == 0:
                    self._send_zeros(conn, size - 1)
                    break
                self._send_zeros(conn, size)
        wait_closed(conn)
        return False

    def _page(self, path: str) -> Path | None:
        """The file of `pages/` that `path` names, if it does: nothing
        outside the folder, whatever `..` it has."""
        if not path.startswith("/pages/"):
            return None
        pages = (self.folder / "pages").resolve()
        file = (pages / urllib.parse.unquote(path[len("/pages/"):])).resolve()
        return file if file.is_relative_to(pages) and file.is_file() else None

    def _big(self, conn: socket.socket, params: dict[str, str]) -> bool:
        total = int(float(params.get("mib", "1")) * MIB)
        rate = float(params.get("rate", "0")) * MIB
        stall = "stall" in params
        # `js`: a script that runs (spaces, then `SCRIPT_END`), not zeros;
        # `html`, a document of spaces.
        js = "js" in params
        html = "html" in params
        kind = b"text/javascript" if js else b"text/html" if html else b"application/octet-stream"
        fill, end = (SPACES, SCRIPT_END) if js else (SPACES, b"") if html else (BLOCK, b"")
        conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: " + kind + b"\r\nCache-Control: no-store\r\n"
                     b"Access-Control-Allow-Origin: *\r\nContent-Length: " + str(total).encode() + b"\r\n\r\n")
        send = total - 1 if stall else total
        filled = max(total - len(end), 0)
        done = 0
        start = time.monotonic()
        while done < send:
            n = min(MIB, send - done)
            if done + n <= filled:
                piece = fill[:n]
            else:
                # The last piece: what is left of the fill, then of the end.
                spaces = max(filled - done, 0)
                piece = fill[:spaces] + end[done + spaces - filled : done + n - filled]
            conn.sendall(piece)
            done += n
            self._count(sent=n)
            if rate and done / rate > time.monotonic() - start:
                time.sleep(done / rate - (time.monotonic() - start))
        if stall:
            wait_closed(conn)
            return False
        return True


WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def websocket_header(size: int) -> bytes:
    """The head of a server's binary frame of `size` bytes, the whole
    message (unmasked, as a server's are)."""
    if size < 126:
        return bytes([0x82, size])
    if size < 1 << 16:
        return bytes([0x82, 126]) + size.to_bytes(2, "big")
    return bytes([0x82, 127]) + size.to_bytes(8, "big")


def reply(conn: socket.socket, body: bytes, kind: bytes = b"text/plain") -> None:
    conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: " + kind + b"\r\nCache-Control: no-store\r\n"
                 b"Access-Control-Allow-Origin: *\r\nContent-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)


def wait_closed(conn: socket.socket) -> None:
    """Until the other end closes `conn`: blocking `recv` avoids both
    `select`'s 1023 descriptor cap on Linux and allocating a kqueue/epoll fd
    per waiting connection."""
    while conn.recv(4096):
        pass

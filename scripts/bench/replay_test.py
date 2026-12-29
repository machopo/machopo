#!/usr/bin/env python3
"""Tests of recorded pages (`replay.py`): which recorded answer a request
gets, a recording's file, and its server, asked by Python's own client: over
TLS and not, recording a site that is a function here, then without it.
machopo's side is `raster_test.py`'s.

    python3 scripts/bench/replay_test.py
"""

from __future__ import annotations

import gzip
import http.client
import http.server
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import replay  # noqa: E402
from replay import Exchange  # noqa: E402


def exchange(url: str, body: bytes = b"", method: str = "GET", range: str = "", sent: str = "", status: int = 200,
             headers=()) -> Exchange:
    return Exchange(method, url, range, sent, status, [list(header) for header in headers], body)


class RecordingTests(unittest.TestCase):
    def find(self, recorded: list[Exchange], url: str, method: str = "GET", range: str = "", sent: str = ""):
        recording = replay.Recording("https://a.test/")
        for each in recorded:
            recording.add(each)
        found = recording.find(method, url, range, sent)
        return found and found.body

    def test_the_same_url_before_the_closest(self):
        recorded = [exchange("https://a.test/x?a=1&b=3", b"near"), exchange("https://a.test/x?a=1&b=2", b"same")]
        self.assertEqual(self.find(recorded, "https://a.test/x?a=1&b=2"), b"same")

    def test_the_closest_query_of_the_same_path(self):
        recorded = [exchange("https://a.test/x?a=0&b=0&t=1", b"far"), exchange("https://a.test/x?a=1&b=2&t=1", b"near"),
                    exchange("https://a.test/x?a=1&b=2&t=3", b"as near, later")]
        self.assertEqual(self.find(recorded, "https://a.test/x?b=2&a=1&t=2"), b"near")
        # Nothing in common is still the same path.
        self.assertEqual(self.find(recorded[:1], "https://a.test/x"), b"far")

    def test_another_path_host_scheme_method_or_range_is_no_answer(self):
        recorded = [exchange("https://a.test/x", b"x", range="bytes=0-1")]
        for url, method, asked in [("https://a.test/y", "GET", "bytes=0-1"), ("https://b.test/x", "GET", "bytes=0-1"),
                                   ("http://a.test/x", "GET", "bytes=0-1"), ("https://a.test/x", "POST", "bytes=0-1"),
                                   ("https://a.test/x", "GET", "bytes=2-3"), ("https://a.test/x", "GET", "")]:
            self.assertIsNone(self.find(recorded, url, method, asked), (url, method, asked))
        self.assertEqual(self.find(recorded, "https://a.test/x", range="bytes=0-1"), b"x")

    def test_a_domains_random_names(self):
        recorded = [exchange("https://1f.ads.test/frame?id=1", b"one"),
                    exchange("https://2e.ads.test/frame?id=2", b"two"), exchange("https://ads.test/top", b"top")]
        self.assertEqual(self.find(recorded, "https://3d.ads.test/frame?id=2"), b"two")
        # Its own host's first, however far its query.
        self.assertEqual(self.find(recorded, "https://1f.ads.test/frame?id=2"), b"one")
        for url in ("http://3d.ads.test/frame?id=2", "https://3d.ads.test/other", "https://a.3d.ads.test/frame?id=2",
                    "https://other.test/top", "https://3d.ads.test/top"):
            self.assertIsNone(self.find(recorded, url), url)

    def test_a_part_of_a_file_recorded_whole(self):
        video = "https://a.test/v.mp4"
        whole = exchange(video, b"0123456789", range="bytes=0-", status=206,
                         headers=[("Content-Range", "bytes 0-9/10"), ("Content-Type", "video/mp4")])
        recording = replay.Recording("https://a.test/")
        recording.add(exchange(video, b"89", range="bytes=8-", status=206, headers=[("Content-Range", "bytes 8-9/10")]))
        recording.add(whole)
        for asked, body, said in [("bytes=2-4", b"234", "bytes 2-4/10"), ("bytes=7-", b"789", "bytes 7-9/10"),
                                  ("bytes=9-99", b"9", "bytes 9-9/10")]:
            found = recording.find("GET", video, asked, "")
            self.assertEqual((found.status, found.body, found.headers),
                             (206, body, [["Content-Type", "video/mp4"], ["Content-Range", said]]))
        self.assertEqual(recording.find("GET", video, "bytes=8-", ""), recording.exchanges[0])
        for asked in ("bytes=10-", "bytes=4-2", "bytes=-3", "bytes=1-2,4-5", ""):
            self.assertIsNone(recording.find("GET", video, asked, ""), asked)
        # Of a plain answer too, but not of an error or another part.
        self.assertEqual(replay.part_of(exchange(video, b"0123"), "bytes=1-2").body, b"12")
        self.assertIsNone(replay.part_of(exchange(video, b"0123", status=404), "bytes=1-2"))
        self.assertIsNone(replay.part_of(recording.exchanges[0], "bytes=0-1"))

    def test_one_url_sent_different_bodies(self):
        recorded = [exchange("https://a.test/q", b"one", "POST", sent=replay.digest(b"1")),
                    exchange("https://a.test/q", b"two", "POST", sent=replay.digest(b"2"))]
        self.assertEqual(self.find(recorded, "https://a.test/q", "POST", sent=replay.digest(b"2")), b"two")
        self.assertEqual(self.find(recorded, "https://a.test/q", "POST", sent=replay.digest(b"3")), b"one")

    def test_how_alike_queries_are(self):
        self.assertEqual(replay.closeness("a=1&b=2", "b=2&a=1"), 1)
        self.assertEqual(replay.closeness("a=1&b=2", "a=1&b=3"), 0.5)
        self.assertEqual(replay.closeness("a=1&a=1", "a=1"), 2 / 3)
        self.assertEqual(replay.closeness("a=1&a=1", "a=1&a=1"), 1)
        self.assertEqual(replay.closeness("a=", "a"), 1)
        self.assertEqual(replay.closeness("a=&b=1", "b=1"), 2 / 3)
        self.assertEqual(replay.closeness("", ""), 1)
        self.assertEqual(replay.closeness("a=1", ""), 0)

    def test_its_file(self):
        recording = replay.Recording("https://a.test/", "2026-01-02")
        recording.add(exchange("https://a.test/", b"\x00\xff" * 9, headers=[("Set-Cookie", "a"), ("Set-Cookie", "b")]))
        recording.add(exchange("https://b.test/q", b"", "POST", "bytes=1-", "abc", 204))
        recording.add(exchange("http://plain.test/"))
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "new" / "a.zip"
            recording.save(path)
            loaded = replay.Recording.load(path)
            self.assertEqual([each.name for each in path.parent.iterdir()], ["a.zip"])
        self.assertEqual((loaded.page, loaded.made), ("https://a.test/", "2026-01-02"))
        self.assertEqual(loaded.exchanges, recording.exchanges)
        # Those that need a certificate.
        self.assertEqual(loaded.hosts(), ["a.test", "b.test"])
        self.assertEqual(loaded.find("POST", "https://b.test/q", "bytes=1-", "abc"), recording.exchanges[1])


class ServerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.folder.cleanup)
        cls.certificates = replay.Certificates(Path(cls.folder.name))

    def serve(self, recording: replay.Recording, site=None) -> replay.PageServer:
        server = replay.PageServer(recording, self.certificates, site)
        self.addCleanup(server.close)
        return server

    def ask(self, server: replay.PageServer, url: str, method: str = "GET", body: bytes | None = None, headers=None):
        """The server asked as machopo asks it: at its port, by the URL's
        name."""
        scheme, _, rest = url.partition("://")
        host, slash, path = rest.partition("/")
        connection = http.client.HTTPConnection("127.0.0.1", server.port, timeout=10)
        connection.connect()
        if scheme == "https":
            trust = ssl.create_default_context(cafile=self.certificates.root)
            connection.sock = trust.wrap_socket(connection.sock, server_hostname=host)
        connection.request(method, slash + path, body, {"Host": host, **(headers or {})})
        response = connection.getresponse()
        answer = response.status, response.getheaders(), response.read()
        connection.close()
        return answer

    def test_a_site_recorded_then_answered_without_it(self):
        asked = []

        def site(method, url, headers, body):
            asked.append((method, url, body))
            if "refuses" in url:
                raise ConnectionRefusedError
            return exchange(url, f"{method} {url} {body.decode()}".encode(), method, replay.range_of(headers),
                            replay.digest(body), 201, [("X-Of", url), ("Set-Cookie", "a=1"), ("Set-Cookie", "b=2")])

        recording = replay.Recording("https://www.a.test/")
        server = self.serve(recording, site)
        requests = [("https://www.a.test/p?q=1", "GET", None), ("http://b.test/", "GET", None),
                    ("https://www.a.test/form", "POST", b"sent")]
        live = [self.ask(server, *request) for request in requests]
        self.assertEqual(asked, [("GET", "https://www.a.test/p?q=1", b""), ("GET", "http://b.test/", b""),
                                 ("POST", "https://www.a.test/form", b"sent")])
        self.assertEqual([answer[0] for answer in live], [201] * 3)
        self.assertEqual(live[2][2], b"POST https://www.a.test/form sent")
        self.assertEqual([value for name, value in live[0][1] if name == "Set-Cookie"], ["a=1", "b=2"])
        # What the site didn't answer isn't in the recording, nor is a
        # WebSocket's opening.
        self.assertEqual(self.ask(server, "https://refuses.test/")[0], 404)
        self.assertEqual(self.ask(server, "https://www.a.test/ws", headers={"Upgrade": "websocket"})[0], 404)
        self.assertEqual(len(recording.exchanges), 3)
        self.assertEqual(server.missing, ["GET https://refuses.test/", "GET https://www.a.test/ws"])

        asked.clear()
        offline = self.serve(recording)
        again = [self.ask(offline, *request) for request in requests]

        def told(answers):
            return [(status, [each for each in headers if each[0] not in ("Date", "Server")], body)
                    for status, headers, body in answers]

        self.assertEqual(told(again), told(live))
        self.assertEqual(self.ask(offline, "https://www.a.test/p?q=2")[2], b"GET https://www.a.test/p?q=1 ")
        self.assertEqual(self.ask(offline, "https://www.a.test/none")[0], 404)
        self.assertEqual(asked, [])
        self.assertEqual((offline.same, offline.close_to, offline.missing),
                         (3, 1, ["GET https://www.a.test/none"]))

    def test_answers_with_no_body(self):
        recording = replay.Recording("https://a.test/")
        recording.add(exchange("https://a.test/", b"", "HEAD", headers=[("X-A", "1")]))
        recording.add(exchange("https://a.test/none", status=204))
        server = self.serve(recording)
        for method, path, status in [("HEAD", "", 200), ("GET", "none", 204)]:
            got = self.ask(server, f"https://a.test/{path}", method)
            self.assertEqual((got[0], got[2]), (status, b""))
            self.assertNotIn("Content-Length", dict(got[1]))

    def test_a_certificate_is_for_the_host_asked_for_alone(self):
        server = self.serve(replay.Recording("https://a.test/"))
        trust = ssl.create_default_context(cafile=self.certificates.root)
        with socket.create_connection(("127.0.0.1", server.port), timeout=10) as plain, \
                trust.wrap_socket(plain, server_hostname="deep.sub.a.test") as secure:
            self.assertEqual(secure.getpeercert()["subjectAltName"], (("DNS", "deep.sub.a.test"),))
        # The system's roots don't vouch for it.
        with socket.create_connection(("127.0.0.1", server.port), timeout=10) as plain:
            with self.assertRaises(ssl.SSLCertVerificationError):
                ssl.create_default_context().wrap_socket(plain, server_hostname="a.test")

    def test_a_certificate_says_it_is_a_servers(self):
        # macOS refuses one that doesn't; Python's client, and the other
        # systems', wouldn't notice.
        with tempfile.TemporaryDirectory() as folder:
            replay.Certificates(Path(folder)).context("a.test")
            text = subprocess.run([replay.openssl(), "x509", "-in", "host-0.pem", "-noout", "-text"], cwd=folder,
                                  capture_output=True, text=True, check=True).stdout
        self.assertIn("TLS Web Server Authentication", text)

    def test_what_isnt_a_name_never_reaches_openssl(self):
        for name in ("", "a.test\nsubjectAltName = DNS:b.test", "a test", "a,DNS:b"):
            with self.assertRaises(ValueError):
                self.certificates.context(name)

    def test_waiting_until_the_page_asks_for_nothing(self):
        answered, answer = threading.Event(), threading.Event()

        def site(method, url, headers, body):
            answered.set()
            answer.wait(10)
            return exchange(url)

        server = self.serve(replay.Recording("http://a.test/"), site)
        asking = threading.Thread(target=self.ask, args=(server, "http://a.test/"))
        asking.start()
        self.assertTrue(answered.wait(10))
        # A request is being answered: only the time limit ends the wait.
        waited = threading.Thread(target=server.wait_until_quiet, args=(0, 60))
        waited.start()
        waited.join(0.3)
        self.assertTrue(waited.is_alive())
        answer.set()
        waited.join(10)
        self.assertFalse(waited.is_alive())
        asking.join(10)


class SiteTests(unittest.TestCase):
    """What a site is asked (`ask_site`), by one of this machine's."""

    def test_the_request_as_the_page_made_it(self):
        seen = {}

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args) -> None:
                pass

            def do_POST(self) -> None:
                seen.update(path=self.path, headers=self.headers,
                            body=self.rfile.read(int(self.headers["Content-Length"])))
                body = gzip.compress(b"answer")
                self.send_response(200)
                for name, value in [("Content-Encoding", "gzip"), ("Content-Length", str(len(body))),
                                    ("Alt-Svc", 'h3=":443"'), ("X-Kept", "1"), ("X-Kept", "2")]:
                    self.send_header(name, value)
                self.end_headers()
                self.wfile.write(body)

        httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(httpd.server_close)
        self.addCleanup(httpd.shutdown)
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        host = f"127.0.0.1:{httpd.server_address[1]}"
        headers = [("Host", "elsewhere"), ("User-Agent", "machopo"), ("Accept-Encoding", "gzip, br"),
                   ("Range", "bytes=0-9"), ("If-None-Match", '"x"'), ("Connection", "keep-alive"),
                   ("Content-Length", "99")]
        got = replay.ask_site("POST", f"http://{host}/p?q=1", headers, b"sent")
        self.assertEqual((seen["path"], seen["body"]), ("/p?q=1", b"sent"))
        self.assertEqual(sorted((name.lower(), value) for name, value in seen["headers"].items()),
                         [("accept-encoding", "gzip, br"), ("content-length", "4"), ("host", host),
                          ("range", "bytes=0-9"), ("user-agent", "machopo")])
        # As it came, still compressed; of the headers, not those of the
        # connection, nor the way to another port.
        self.assertEqual(gzip.decompress(got.body), b"answer")
        self.assertEqual([header for header in got.headers if header[0] not in ("Server", "Date")],
                         [["Content-Encoding", "gzip"], ["X-Kept", "1"], ["X-Kept", "2"]])
        self.assertEqual((got.status, got.range, got.sent), (200, "bytes=0-9", replay.digest(b"sent")))


if __name__ == "__main__":
    unittest.main()

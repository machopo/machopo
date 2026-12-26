#!/usr/bin/env python3
"""Tests of the parts of `test.py players` that need no browser, no ffmpeg and
nothing from the network.

    python3 scripts/players/players_test.py [-k NAME]
"""

import hashlib
import io
import struct
import tempfile
import unittest
import urllib.request
from pathlib import Path
from unittest import mock

import players

ENCODERS = """Encoders:
 V..... = Video
 ------
 V....D libx264              libx264 H.264 / AVC (codec h264)
 V....D libopenh264          OpenH264 H.264 / AVC (codec h264)
 V....D libvpx-vp9           libvpx VP9 (codec vp9)
 A....D aac                  AAC (Advanced Audio Coding)
 A....D libopus              libopus Opus (codec opus)
"""


def folder(test: unittest.TestCase) -> Path:
    made = tempfile.TemporaryDirectory()
    test.addCleanup(made.cleanup)
    return Path(made.name)


class Libraries(unittest.TestCase):
    def download(self, into: Path, data: bytes, digest: str) -> mock.Mock:
        with mock.patch.dict(players.LIBRARIES, {"a@1/dist/a.js": digest}, clear=True), \
                mock.patch.object(urllib.request, "urlopen", return_value=io.BytesIO(data)) as asked, \
                mock.patch("builtins.print"):
            players.libraries(into)
        return asked

    def test_each_is_downloaded_once(self):
        into = folder(self) / "lib"
        digest = hashlib.sha256(b"it").hexdigest()
        self.assertEqual(self.download(into, b"it", digest).call_args.args[0],
                         "https://cdn.jsdelivr.net/npm/a@1/dist/a.js")
        self.assertEqual((into / "a.js").read_bytes(), b"it")
        self.assertFalse(self.download(into, b"other", digest).called)
        # Another version of the same name isn't it.
        newer = hashlib.sha256(b"newer").hexdigest()
        self.assertTrue(self.download(into, b"newer", newer).called)
        self.assertEqual((into / "a.js").read_bytes(), b"newer")

    def test_one_that_is_not_what_it_was_is_not_kept(self):
        into = folder(self)
        with self.assertRaisesRegex(players.Problem, "isn't what it was"):
            self.download(into, b"other", hashlib.sha256(b"it").hexdigest())
        self.assertEqual(list(into.iterdir()), [])


class Encoders(unittest.TestCase):
    def test_the_first_that_does_the_same_everywhere(self):
        self.assertEqual(players.h264_encoder(ENCODERS), "libx264")
        self.assertEqual(players.h264_encoder(ENCODERS.replace("libx264 ", "another ")), "libopenh264")

    def test_what_is_missing_is_said(self):
        without = "\n".join(line for line in ENCODERS.splitlines() if "264" not in line and "libopus" not in line)
        with self.assertRaisesRegex(players.Problem, "with libopus; one of libx264, "):
            players.h264_encoder(without)


class Mp4(unittest.TestCase):
    def box(self, kind: bytes, inside: bytes) -> bytes:
        return struct.pack(">I4s", 8 + len(inside), kind) + inside

    def test_the_index_and_the_setup_are_found(self):
        setup = self.box(b"moov", self.box(b"avcC", b"\x01\x42\xc0\x1f\xff"))
        file = self.box(b"ftyp", b"1234") + setup + self.box(b"sidx", b"12") + self.box(b"sidx", b"3")
        self.assertEqual(players.representation("a.mp4", file, 'width="1"'),
                         '<Representation id="a.mp4" width="1"><BaseURL>a.mp4</BaseURL>'
                         '<SegmentBase indexRange="33-42"><Initialization range="0-32"/></SegmentBase></Representation>')
        self.assertEqual(players.avc_codec(file), "avc1.42c01f")

    def test_a_box_that_ends_before_it_starts(self):
        with self.assertRaises(players.Problem):
            players.top_level_boxes(struct.pack(">I4s", 0, b"mdat"))


class Live(unittest.TestCase):
    VOD = ("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n"
           + "".join(f"#EXTINF:4.000000,\n0-{i:03}.ts\n" for i in range(10)) + "#EXT-X-ENDLIST\n")

    def listed(self, elapsed: float) -> list[str]:
        """The files, and where the times start over."""
        lines = players.live_playlist(self.VOD, elapsed).splitlines()
        return [line[2:5] if line.startswith("0-") else "over" for line in lines
                if line.startswith(("0-", "#EXT-X-DISCONTINUITY")) and "SEQUENCE" not in line]

    def number(self, elapsed: float, tag: str) -> int:
        lines = players.live_playlist(self.VOD, elapsed).splitlines()
        return int(next(line for line in lines if line.startswith(f"#EXT-X-{tag}:")).split(":")[1])

    def test_it_goes_on_forever(self):
        self.assertEqual(self.listed(0), ["006", "007", "008", "009", "over", "000"])
        self.assertEqual(self.listed(3.9), self.listed(0))
        self.assertEqual(self.listed(4), ["007", "008", "009", "over", "000", "001"])
        self.assertEqual(self.listed(16), ["over", "000", "001", "002", "003", "004"])
        self.assertEqual(self.listed(20), ["001", "002", "003", "004", "005"])
        self.assertEqual(self.listed(40), self.listed(0))
        self.assertNotIn("ENDLIST", players.live_playlist(self.VOD, 0))
        self.assertNotIn("VOD", players.live_playlist(self.VOD, 0))

    def test_its_numbers_go_on(self):
        self.assertEqual([self.number(at, "MEDIA-SEQUENCE") for at in (0, 4, 16, 40)], [6, 7, 10, 16])
        # How many times they started over before the first one listed.
        self.assertEqual([self.number(at, "DISCONTINUITY-SEQUENCE") for at in (0, 16, 20, 56, 60)], [0, 0, 1, 1, 2])


class Serving(unittest.TestCase):
    def setUp(self):
        self.root = folder(self) / "root"
        stream = self.root / "streams" / "hls-ts"
        stream.mkdir(parents=True)
        players.write(stream / "master.m3u8", "#EXTM3U\n0.m3u8\n")
        players.write(stream / "0.m3u8", Live.VOD)
        (stream / "0-000.ts").write_bytes(b"0123456789")
        (self.root.parent / "outside.ts").touch()
        self.server = players.Server(self.root)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    def get(self, path: str, asked: str | None = None) -> tuple[int, bytes, str | None]:
        request = urllib.request.Request(f"http://127.0.0.1:{self.server.server_address[1]}/{path}",
                                         headers={"Range": asked} if asked else {})
        try:
            with urllib.request.urlopen(request) as response:
                return response.status, response.read(), response.headers["Content-Range"]
        except urllib.error.HTTPError as error:
            with error:
                return error.code, error.read(), None

    def test_ranges(self):
        file = "streams/hls-ts/0-000.ts"
        self.assertEqual(self.get(file), (200, b"0123456789", None))
        self.assertEqual(self.get(file, "bytes=2-4"), (206, b"234", "bytes 2-4/10"))
        self.assertEqual(self.get(file, "bytes=7-"), (206, b"789", "bytes 7-9/10"))
        self.assertEqual(self.get(file, "bytes=7-99"), (206, b"789", "bytes 7-9/10"))
        self.assertEqual(self.get(file, "bytes=-3"), (206, b"789", "bytes 7-9/10"))
        self.assertEqual(self.get(file, "bytes=-"), (200, b"0123456789", None))

    def test_only_what_is_there(self):
        self.assertEqual(self.get("page.html")[0], 200)
        self.assertEqual(self.get("streams/hls-ts/1.ts")[0], 404)
        self.assertEqual(self.get("../outside.ts")[0], 404)

    def test_a_live_stream_is_another_view_of_the_one_with_an_end(self):
        url = self.server.url("hls", "live/master.m3u8")
        began = url.split("stream=streams/live/")[1].split("/")[0]
        self.assertEqual(self.get(f"streams/live/{began}/master.m3u8")[1], b"#EXTM3U\n0.m3u8\n")
        self.assertIn(b"#EXT-X-MEDIA-SEQUENCE:6\n", self.get(f"streams/live/{began}/0.m3u8")[1])
        earlier = f"{float(began) - 41:.3f}"
        self.assertIn(b"#EXT-X-MEDIA-SEQUENCE:16\n", self.get(f"streams/live/{earlier}/0.m3u8")[1])
        self.assertEqual(self.get(f"streams/live/{began}/0-000.ts")[1], b"0123456789")
        self.assertIn(b"ENDLIST", self.get("streams/hls-ts/0.m3u8")[1])


class Tab:
    """What `players.Tab` needs of a browser: what each question is answered."""

    def __init__(self, answers) -> None:
        self.answers = iter(answers)
        self.process = mock.Mock(**{"poll.return_value": None})

    def navigate(self, url: str, front: bool) -> str:
        return "session"

    def evaluate(self, expression: str, session: str):
        if "state()" in expression:
            return {}
        answer = next(self.answers)
        if isinstance(answer, Exception):
            raise answer
        return answer


class Waiting(unittest.TestCase):
    def test_until_it_is_met(self):
        tab = players.Tab(Tab([RuntimeError("no video yet"), False, True]), "")
        self.assertTrue(tab.until("starts", "x"))
        self.assertEqual(tab.failed, [])

    def test_it_is_asked_once_at_least(self):
        self.assertTrue(players.Tab(Tab([True]), "").until("stands", "x", 0))
        tab = players.Tab(Tab([False]), "")
        self.assertFalse(tab.until("stands", "x", 0))
        self.assertEqual(tab.failed, ["stands"])
        self.assertTrue(tab.lines[0].startswith("FAIL stands"))

    def test_a_browser_that_ended_is_not_waited_for(self):
        browser = Tab([RuntimeError("it has ended")])
        browser.process.poll.return_value = 1
        with self.assertRaisesRegex(RuntimeError, "it has ended"):
            players.Tab(browser, "").until("starts", "x")


class Decoders(unittest.TestCase):
    def test_who_decoded(self):
        traces = folder(self)
        (traces / "trace").write_bytes(b"VideoDecoder")
        self.assertEqual(players.decoded_by(traces), "CPU")
        (traces / "trace.12").write_bytes(b"\x0aVideoDecoder::Decode\x10")
        self.assertEqual(players.decoded_by(traces), "GPU")


if __name__ == "__main__":
    unittest.main()

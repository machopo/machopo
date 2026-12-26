"""`test.py players`: the players most sites use, over streams made here.

hls.js, dash.js, Shaka Player and video.js, as sites have them, play a stream
of 40 s in machopo (or in Chrome, for reference), each in one of its own, and
are driven as somebody watching does (`watch`; a live one, `watch_live`): what
they do with Media Source Extensions is what machopo is to take.

Nothing of it is in the repo: the players are downloaded once, each file of
the version and SHA-256 in `LIBRARIES`, into `target/players/lib/`, and `ffmpeg`
makes the streams once, in `target/players/streams/`. What a case said, its last
picture and the browser's own output are in `target/players/<browser>/`.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
import common  # noqa: E402

HERE = Path(__file__).resolve().parent
OUT = common.ROOT / "target" / "players"

# Each player's files: where in its npm package, and their SHA-256. To take a
# newer version, change both, and check the cases pass in Chrome.
LIBRARIES = {
    "hls.js@1.7.5/dist/hls.min.js": "99a4302fc2142d36c221ab34a88a0804efe1f4670b4420da8e2a712f4f77d85a",
    "dashjs@5.3.0/dist/modern/umd/dash.all.min.js": "dfd9f5cb0e3d5372d3e5eec709bdda644f21c381af4a01be2f7a62439d01e3db",
    "shaka-player@5.4.0/dist/shaka-player.compiled.js": "de7daaa75b29b6a916587723b5d5f3848d256e1be698c80a2c280218de6a260e",
    "shaka-player@5.4.0/dist/shaka-player.ui.js": "c4ebb989dad11c3863b686e44d46d780843a9ea487580e350c8f36537c8458bd",
    "shaka-player@5.4.0/dist/controls.css": "398e2a7b65f346241bcccbf50b829ca468a5c5e43b182fa28e3138a1e5c9eee9",
    "video.js@8.24.1/dist/video.min.js": "22394426b1c285f77afd575cd9cd63ae84f033ef08d39b315c2a5c6726d3f8b7",
    "video.js@8.24.1/dist/video-js.min.css": "076c48366e8a186bf243d5937f32a97410045612629b6fdbabc389abb6ce5cb9",
}

# What each player is given: HLS in MPEG-TS, which players take apart
# themselves, in fragmented MP4 with sound and pictures together, and apart
# with subtitles; DASH in MP4 with subtitles, in WebM, and as whole files with
# an index ("on demand"); and a live one.
HLS = {
    "hls-ts": "hls-ts/master.m3u8",
    "hls-mp4": "hls-mp4/master.m3u8",
    "hls-subtitles": "hls-subtitles/master.m3u8",
}
DASH = {"dash-mp4": "dash-mp4/manifest.mpd", "dash-files": "dash-files/manifest.mpd"}
WEBM = {"dash-webm": "dash-webm/manifest.mpd"}
LIVE = {"live": "live/master.m3u8"}
CASES = {
    f"{player}-{name}": (player, stream)
    for player, streams in {
        "hls": HLS | LIVE,
        "dash": DASH | WEBM,
        "shaka": HLS | DASH | WEBM | LIVE,
        "shaka-ui": {"dash-mp4": DASH["dash-mp4"]},
        # Its DASH takes no WebM.
        "videojs": HLS | DASH | LIVE,
    }.items()
    for name, stream in streams.items()
}

SECONDS = 40
SEGMENT = 4
# Width, height, and bits a second.
SIZES = ((1280, 720, 2_000_000), (640, 360, 700_000), (320, 180, 250_000))

# The encoders of H.264 that may be there, those that do the same everywhere
# first.
H264_ENCODERS = ("libx264", "libopenh264", "h264_videotoolbox", "h264_mf")


class Problem(Exception):
    """Why the cases can't be run."""


# --- what is served -----------------------------------------------------------


def libraries(folder: Path) -> None:
    """`LIBRARIES` in `folder`, downloaded where they aren't there yet."""
    folder.mkdir(parents=True, exist_ok=True)
    for path, digest in LIBRARIES.items():
        file = folder / path.rsplit("/", 1)[1]
        if file.exists() and hashlib.sha256(file.read_bytes()).hexdigest() == digest:
            continue
        print(f"downloading {path}", flush=True)
        try:
            with urllib.request.urlopen(f"https://cdn.jsdelivr.net/npm/{path}", timeout=60) as response:
                data = response.read()
        except OSError as error:
            raise Problem(f"{path} didn't download: {error}") from error
        got = hashlib.sha256(data).hexdigest()
        if got != digest:
            raise Problem(f"{path} isn't what it was: its SHA-256 is {got}, not {digest}")
        file.write_bytes(data)


def h264_encoder(encoders: str) -> str:
    """Which of `ffmpeg -encoders`' to use. The streams need the others."""
    names = set(re.findall(r"^ [A-Z.]{6} (\S+)", encoders, re.M))
    missing = [name for name in ("aac", "libvpx-vp9", "libopus") if name not in names]
    h264 = next((name for name in H264_ENCODERS if name in names), None)
    if h264 is None:
        missing.append(f"one of {', '.join(H264_ENCODERS)}")
    if missing:
        raise Problem(f"this ffmpeg can't encode with {'; '.join(missing)}")
    return h264


def streams(folder: Path) -> None:
    """The streams in `folder`, made by `ffmpeg`, unless they are there as this
    file makes them."""
    if shutil.which("ffmpeg") is None:
        raise Problem("the streams are made with ffmpeg, and there is none in PATH")
    shown = subprocess.run(["ffmpeg", "-hide_banner", "-encoders"], capture_output=True, text=True, errors="replace")
    encoder = h264_encoder(shown.stdout)
    made_by = f"{hashlib.sha256(Path(__file__).read_bytes()).hexdigest()} {encoder}\n"
    stamp = folder / "made-by"
    if stamp.exists() and stamp.read_text() == made_by:
        return
    print(f"making the streams ({encoder})", flush=True)
    # Whole or not at all, also with another run making them at the same time.
    with tempfile.TemporaryDirectory(dir=folder.parent, prefix="streams-", ignore_cleanup_errors=True) as made:
        new = Path(made) / "new"
        for name in ("hls-ts", "hls-mp4", "hls-subtitles", "dash-mp4", "dash-webm", "dash-files"):
            (new / name).mkdir(parents=True)
        encode(new, encoder)
        package_hls(new)
        package_dash(new)
        write(new / "made-by", made_by)
        if stamp.exists() and stamp.read_text() == made_by:
            return
        if folder.exists():
            folder.rename(Path(made) / "old")
        new.rename(folder)


def ffmpeg(folder: Path, *arguments: str) -> None:
    # Paths relative to `folder`: a playlist names its files as they are given.
    done = subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", *arguments],
                          cwd=folder, stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
    if done.returncode != 0:
        raise Problem(f"ffmpeg {' '.join(arguments)}\n{done.stderr.strip()}")


def encode(folder: Path, h264: str) -> None:
    """A test pattern and a tone in each size, a key frame every 2 s: H.264 with
    AAC, and VP9 and Opus apart."""
    def pattern(width: int, height: int) -> list[str]:
        return ["-f", "lavfi", "-i", f"testsrc2=s={width}x{height}:r=30:d={SECONDS}"]

    tone = ["-f", "lavfi", "-i", f"sine=f=440:b=2:d={SECONDS}:r=48000"]
    keys = ["-g", "60", "-keyint_min", "60", "-sc_threshold", "0", "-pix_fmt", "yuv420p"]
    # The same kind of stream from whichever encoder: what fails on one system
    # alone is then the system's.
    baseline = {"libx264": ["-profile:v", "baseline"], "h264_videotoolbox": ["-profile:v", "baseline"]}.get(h264, [])
    vp9 = ["-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-row-mt", "1"]
    jobs = [["-vn", *tone, "-c:a", "libopus", "-b:a", "96k", "sound.webm"]]
    for width, height, rate in SIZES:
        jobs.append([*pattern(width, height), *tone, "-c:v", h264, *baseline, "-b:v", str(rate), *keys,
                     "-c:a", "aac", "-ac", "2", "-b:a", "128k", f"{width}.mp4"])
    for width, height, rate in SIZES[:2]:
        jobs.append([*pattern(width, height), *vp9, "-b:v", str(rate), *keys, f"{width}.webm"])
    with ThreadPoolExecutor() as pool:
        list(pool.map(lambda job: ffmpeg(folder, *job), jobs))


def package_hls(folder: Path) -> None:
    inputs = [argument for width, _, _ in SIZES for argument in ("-i", f"{width}.mp4")]
    hls = ["-c", "copy", "-f", "hls", "-hls_time", str(SEGMENT), "-hls_playlist_type", "vod",
           "-master_pl_name", "master.m3u8"]
    mp4 = ["-hls_segment_type", "fmp4", "-hls_fmp4_init_filename", "%v.mp4"]
    together = [argument for i in range(len(SIZES)) for argument in ("-map", f"{i}:v", "-map", f"{i}:a")]
    variants = ["-var_stream_map", " ".join(f"v:{i},a:{i}" for i in range(len(SIZES)))]
    ffmpeg(folder, *inputs, *together, *hls, *variants, "-hls_segment_filename", "hls-ts/%v-%03d.ts", "hls-ts/%v.m3u8")
    ffmpeg(folder, *inputs, *together, *hls, *mp4, *variants,
           "-hls_segment_filename", "hls-mp4/%v-%03d.m4s", "hls-mp4/%v.m3u8")
    apart = [argument for i in range(len(SIZES)) for argument in ("-map", f"{i}:v")] + ["-map", "0:a"]
    variants = ["-var_stream_map", " ".join(f"v:{i},agroup:sound" for i in range(len(SIZES)))
                + " a:0,agroup:sound,default:yes,language:en"]
    ffmpeg(folder, *inputs, *apart, *hls, *mp4, *variants,
           "-hls_segment_filename", "hls-subtitles/%v-%03d.m4s", "hls-subtitles/%v.m3u8")

    lines = "\n".join(f"00:00:{at:02}.000 --> 00:00:{at + 1:02}.500\nLine {at // 2 + 1}\n" for at in range(0, SECONDS, 2))
    for place in ("hls-subtitles", "dash-mp4"):
        write(folder / place / "subtitles.vtt", f"WEBVTT\n\n{lines}")
    write(folder / "hls-subtitles" / "subtitles.m3u8",
          f"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{SECONDS}\n#EXT-X-PLAYLIST-TYPE:VOD\n"
          f"#EXTINF:{SECONDS}.0,\nsubtitles.vtt\n#EXT-X-ENDLIST\n")
    # ffmpeg has no subtitles in a master playlist but those it makes itself.
    master = folder / "hls-subtitles" / "master.m3u8"
    text = re.sub(r"^(#EXT-X-STREAM-INF:.*)$", r'\1,SUBTITLES="text"', master.read_text(), flags=re.M)
    media = ('#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="text",NAME="English",LANGUAGE="en",DEFAULT=YES,AUTOSELECT=YES,'
             'URI="subtitles.m3u8"')
    write(master, text.replace("#EXTM3U\n", f"#EXTM3U\n{media}\n", 1))


def package_dash(folder: Path) -> None:
    sets = ["-c", "copy", "-f", "dash", "-seg_duration", str(SEGMENT),
            "-adaptation_sets", "id=0,streams=v id=1,streams=a"]
    ffmpeg(folder, "-i", "1280.mp4", "-i", "640.mp4", "-i", "320.mp4",
           "-map", "0:v", "-map", "1:v", "-map", "2:v", "-map", "0:a", *sets, "dash-mp4/manifest.mpd")
    ffmpeg(folder, "-i", "1280.webm", "-i", "640.webm", "-i", "sound.webm",
           "-map", "0", "-map", "1", "-map", "2", *sets, "-dash_segment_type", "webm", "dash-webm/manifest.mpd")
    manifest = folder / "dash-mp4" / "manifest.mpd"
    text = ('<AdaptationSet id="2" contentType="text" mimeType="text/vtt" lang="en">'
            '<Role schemeIdUri="urn:mpeg:dash:role:2011" value="subtitle"/>'
            '<Representation id="text" bandwidth="256"><BaseURL>subtitles.vtt</BaseURL></Representation></AdaptationSet>')
    write(manifest, manifest.read_text().replace("</Period>", f"{text}</Period>", 1))

    # Each a file with an index of its own, which a player asks for by ranges:
    # most sites' DASH, and nothing ffmpeg writes a manifest for.
    fragments = "+dash+global_sidx"
    pictures = ""
    for width, height, rate in SIZES:
        name = f"{width}.mp4"
        ffmpeg(folder, "-i", name, "-map", "0:v", "-c", "copy", "-movflags", f"{fragments}+frag_keyframe",
               f"dash-files/{name}")
        data = (folder / "dash-files" / name).read_bytes()
        pictures += representation(name, data, f'codecs="{avc_codec(data)}" bandwidth="{rate}" '
                                               f'width="{width}" height="{height}"')
    ffmpeg(folder, "-i", "1280.mp4", "-map", "0:a", "-c", "copy", "-movflags", fragments,
           "-frag_duration", "2000000", "dash-files/sound.mp4")
    sound = representation("sound.mp4", (folder / "dash-files" / "sound.mp4").read_bytes(),
                           'codecs="mp4a.40.2" bandwidth="128000" audioSamplingRate="48000"')
    parts = "".join(f'<AdaptationSet mimeType="{kind}/mp4" subsegmentAlignment="true" subsegmentStartsWithSAP="1">'
                    f"{inside}</AdaptationSet>" for kind, inside in (("video", pictures), ("audio", sound)))
    write(folder / "dash-files" / "manifest.mpd",
          f'<?xml version="1.0"?>\n<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" '
          f'mediaPresentationDuration="PT{SECONDS}S" minBufferTime="PT2S" '
          f'profiles="urn:mpeg:dash:profile:isoff-on-demand:2011"><Period>{parts}</Period></MPD>\n')


def write(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8", newline="\n")


def representation(name: str, mp4: bytes, attributes: str) -> str:
    """The `<Representation>` of an MP4 file with its index (`sidx`) in front."""
    boxes = top_level_boxes(mp4)
    (index, index_end), (_, setup_end) = boxes[b"sidx"], boxes[b"moov"]
    return (f'<Representation id="{name}" {attributes}><BaseURL>{name}</BaseURL>'
            f'<SegmentBase indexRange="{index}-{index_end}"><Initialization range="0-{setup_end}"/></SegmentBase>'
            "</Representation>")


def top_level_boxes(mp4: bytes) -> dict[bytes, tuple[int, int]]:
    """Where the first of each kind of box starts, and its last byte."""
    boxes: dict[bytes, tuple[int, int]] = {}
    at = 0
    while at + 8 <= len(mp4):
        size, kind = struct.unpack(">I4s", mp4[at:at + 8])
        if size < 8:
            raise Problem(f"a box of {size} bytes in what ffmpeg made")
        boxes.setdefault(kind, (at, at + size - 1))
        at += size
    return boxes


def avc_codec(mp4: bytes) -> str:
    """H.264's codec string: the profile, its constraints and the level, which
    follow the version in an `avcC`."""
    at = mp4.index(b"avcC") + 5
    return f"avc1.{mp4[at:at + 3].hex()}"


# How many segments a live playlist lists.
WINDOW = 5


def live_playlist(playlist: str, elapsed: float) -> str:
    """A media playlist of whole segments as a live one that goes on with them
    forever: `WINDOW` of them, one more in place of the oldest each time one's
    time has passed. The end of the last and the start of the first, where the
    times start over (`EXT-X-DISCONTINUITY`), are in it from the start, just
    after where a player begins, so each comes to play over them."""
    segments = re.findall(r"^(#EXTINF:[^\n]*\n[^#\n]+)$", playlist, re.M)
    first = len(segments) - WINDOW + 1 + int(elapsed // SEGMENT)
    lines = ["#EXTM3U", "#EXT-X-VERSION:3", f"#EXT-X-TARGETDURATION:{SEGMENT}", f"#EXT-X-MEDIA-SEQUENCE:{first}",
             f"#EXT-X-DISCONTINUITY-SEQUENCE:{(first - 1) // len(segments)}"]
    for number in range(first, first + WINDOW):
        if number % len(segments) == 0:
            lines.append("#EXT-X-DISCONTINUITY")
        lines.append(segments[number % len(segments)])
    return "\n".join(lines) + "\n"


TYPES = common.TYPES | {
    ".m3u8": "application/vnd.apple.mpegurl",
    ".mpd": "application/dash+xml",
    ".ts": "video/mp2t",
    ".m4s": "video/iso.segment",
    ".mp4": "video/mp4",
    ".webm": "video/webm",
    ".vtt": "text/vtt",
}


def byte_range(header: str | None, length: int) -> tuple[int, int] | None:
    """The first and the last byte a `Range` header asks for, of `length`; all
    of them (`None`) without one that can be answered."""
    asked = re.fullmatch(r"bytes=(\d*)-(\d*)", header or "")
    if not asked or asked.group(0) == "bytes=-":
        return None
    first, last = asked.groups()
    if not first:
        start, end = max(length - int(last), 0), length - 1
    else:
        start, end = int(first), min(int(last), length - 1) if last else length - 1
    return (start, end) if start <= end else None


class Server(ThreadingHTTPServer):
    """The page, the players and the streams, on a port of its own. A live
    stream is `live/<when it began>/...`: `hls-ts`, its playlists live."""

    daemon_threads = True
    request_queue_size = 128

    def __init__(self, folder: Path) -> None:
        self.folder = folder.resolve()
        super().__init__(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, request, client_address) -> None:
        # A player that gives up on a request closes its connection.
        if not isinstance(sys.exception(), ConnectionError):
            super().handle_error(request, client_address)

    def url(self, player: str, stream: str) -> str:
        if stream.startswith("live/"):
            stream = stream.replace("live/", f"live/{time.time():.3f}/", 1)
        return f"http://127.0.0.1:{self.server_address[1]}/page.html?player={player}&stream=streams/{stream}"

    def get(self, path: str) -> tuple[bytes, str] | None:
        """What is at `path` and its type, if there is anything."""
        if path == "page.html":
            return (HERE / path).read_bytes(), TYPES[".html"]
        live = re.fullmatch(r"streams/live/([\d.]+)/([^/]+)", path)
        if live:
            path = f"streams/hls-ts/{live.group(2)}"
        file = (self.folder / path).resolve()
        if self.folder not in file.parents or not file.is_file():
            return None
        body = file.read_bytes()
        if live and file.suffix == ".m3u8" and file.name != "master.m3u8":
            body = live_playlist(body.decode(), time.time() - float(live.group(1))).encode()
        return body, TYPES.get(file.suffix, "application/octet-stream")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server: Server

    def log_message(self, *_: object) -> None:
        pass

    def do_GET(self) -> None:
        found = self.server.get(self.path.split("?", 1)[0].lstrip("/"))
        body, content_type = found or (b"", "text/plain")
        part = byte_range(self.headers.get("Range"), len(body)) if found else None
        self.send_response(404 if not found else 206 if part else 200)
        if part:
            self.send_header("Content-Range", f"bytes {part[0]}-{part[1]}/{len(body)}")
            body = body[part[0]:part[1] + 1]
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)


# --- the cases ----------------------------------------------------------------


class Tab:
    """The page of a case in a browser's tab, and what became of it."""

    def __init__(self, pipe: common.CdpPipe, url: str) -> None:
        self.pipe = pipe
        self.session = pipe.navigate(url, front=isinstance(pipe, common.ChromePipe))
        self.lines: list[str] = []
        self.failed: list[str] = []

    def ask(self, expression: str):
        return self.pipe.evaluate(expression, self.session)

    def do(self, statement: str) -> None:
        self.ask(f"void ({statement})")

    def until(self, what: str, condition: str, seconds: float = 20) -> bool:
        """Waits until `condition`, or it is one of the things that failed."""
        start = time.monotonic()
        while True:
            try:
                met = self.ask(f"Boolean({condition})")
            except RuntimeError:
                # Between two documents, or the player isn't there yet.
                if self.pipe.process.poll() is not None:
                    raise
                met = False
            # `>=`: the clock may not have moved yet (15 ms a step on Windows).
            if met or time.monotonic() >= start + seconds:
                break
            time.sleep(0.05)
        if not met:
            self.failed.append(what)
        self.lines.append(f"{'ok  ' if met else 'FAIL'} {what} ({time.monotonic() - start:.1f} s) "
                          f"{json.dumps(self.ask('window.state && state()'))}")
        return met


def watch(tab: Tab, widths: tuple[int, int]) -> None:
    """The whole of a stream that has an end, with the pictures of the two
    `widths`: what somebody does who watches it."""
    if not tab.until("starts", "window.choose && video.currentTime > 3 && pictured()", 30):
        return
    for width in widths:
        tab.do(f"choose({width})")
        tab.until(f"pictures of {width}", f"video.videoWidth === {width} && !video.seeking && video.readyState >= 3 "
                                          "&& pictured()")
    for to in (30, 5.5):
        tab.do(f"video.currentTime = {to}")
        tab.until(f"on from {to} s", f"!video.seeking && video.currentTime > {to + 1} && video.currentTime < {to + 6} "
                                     "&& pictured()")
    tab.do("video.pause()")
    tab.do("window.pausedAt = video.currentTime")
    time.sleep(0.5)
    tab.until("stands while it is paused", "video.paused && video.currentTime === pausedAt", 0)
    tab.do("video.play()")
    tab.do(f"video.currentTime = {SECONDS - 4}")
    tab.until("ends", "over()")
    tab.do("video.currentTime = 0")
    tab.do("video.play()")
    tab.until("again from its start", "!video.ended && video.currentTime > 1 && video.currentTime < 10 && pictured()")


def watch_live(tab: Tab) -> None:
    """A live stream: from where the player begins, over where its times start
    over, then a seek back and one to its edge."""
    if not tab.until("starts", "window.choose && !video.paused && video.readyState >= 3 && pictured()", 30):
        return
    # The first segment listed is at 0 to each player, whatever its own times.
    over = SEGMENT * (WINDOW - 1)
    tab.until("goes on where its times start over", f"video.currentTime > {over + 1} && pictured()", 30)
    # What was there has gone from the playlist: each player finds its own way.
    tab.do("video.currentTime = video.seekable.start(0) + 1")
    tab.do("window.from = video.currentTime")
    tab.until("goes on from a seek back", "!video.seeking && video.currentTime > from + 1 && pictured()")
    tab.do("video.currentTime = video.seekable.end(video.seekable.length - 1)")
    tab.do("window.from = video.currentTime")
    tab.until("goes on from its edge", "!video.seeking && video.currentTime > from + 1 && pictured()", 30)


# Chrome's name for it, and machopo's.
CPU_ONLY = "--disable-accelerated-video-decode"


def run_case(name: str, server: Server, browser: str, binary: Path | None, gpu: bool) -> tuple[str, list[str], str]:
    """The case's name, what failed, and with `gpu`, which lets the GPU decode,
    whether machopo's did."""
    player, stream = CASES[name]
    results = OUT / browser
    profile = tempfile.TemporaryDirectory(prefix="machopo-players-", ignore_cleanup_errors=True)
    trace = {"MACHOPO_TRACE": str(Path(profile.name) / "trace")} if gpu else {}
    switches = () if gpu else (CPU_ONLY,)
    with profile, open(results / f"{name}.log", "wb") as log:
        if binary is None:
            pipe: common.CdpPipe = common.ChromePipe([
                "--headless=new", f"--user-data-dir={profile.name}", "--no-first-run", "--no-default-browser-check",
                f"--window-size={common.WINDOW[0]},{common.WINDOW[1]}", *switches, "about:blank"])
        else:
            pipe = common.MachopoPipe(binary, log, trace, arguments=switches)
        tab = None
        try:
            tab = Tab(pipe, server.url(player, stream))
            if name.endswith("-live"):
                watch_live(tab)
            else:
                watch(tab, (640, 1280) if stream in WEBM.values() else (320, 1280))
            tab.lines += ["", *tab.ask("log")]
            shot = pipe.call("Page.captureScreenshot", {}, tab.session)["data"]
            (results / f"{name}.png").write_bytes(base64.b64decode(shot))
            failed = tab.failed
        except RuntimeError as error:
            failed = [*(tab.failed if tab else []), str(error)]
        finally:
            pipe.close()
        write(results / f"{name}.txt", "\n".join([*(tab.lines if tab else []), *failed]) + "\n")
        return name, failed, decoded_by(Path(profile.name)) if trace and binary else ""


def decoded_by(traces: Path) -> str:
    """`GPU` or `CPU`: Viz's decoders, which are the GPU's, have a slice for
    each picture, whose name is in the trace if there was one."""
    found = any(b"VideoDecoder::Decode" in file.read_bytes() for file in traces.glob("trace*"))
    return "GPU" if found else "CPU"


def main(asked: list[str], browser: str, profile: str, build: bool, jobs: int | None, gpu: bool) -> int:
    cases = [name for name in CASES if not asked or any(part in name for part in asked)]
    if not cases:
        print(f"no such case (the cases: {', '.join(CASES)})")
        return 2
    try:
        libraries(OUT / "lib")
        streams(OUT / "streams")
    except Problem as problem:
        print(problem)
        return 2
    (OUT / browser).mkdir(parents=True, exist_ok=True)
    if browser == "chrome":
        binary = None
        common.chrome_binary()
    elif build:
        binary = common.machopo_binary(profile)
    else:
        binary = common.ROOT / "target" / ("debug" if profile == "dev" else profile) / (
            "machopo.exe" if sys.platform == "win32" else "machopo")
    # Each decodes a video or two and does little else. A GPU's driver is given
    # one at a time: where it fails, the computer may need to start again.
    jobs = jobs or (1 if gpu else max((os.cpu_count() or 4) // 2, 1))
    server = Server(OUT)
    start = time.monotonic()
    failures = 0
    with ThreadPoolExecutor(jobs) as pool:
        for name, failed, decoder in pool.map(lambda case: run_case(case, server, browser, binary, gpu), cases):
            failures += bool(failed)
            print(f"{name:24} {'; '.join(failed) or 'ok'}{f' ({decoder})' if decoder else ''}", flush=True)
    server.shutdown()
    print(f"{len(cases)} cases in {time.monotonic() - start:.0f} s, {failures} failed; "
          f"what each said is in {(OUT / browser).relative_to(common.ROOT)}")
    return 1 if failures else 0

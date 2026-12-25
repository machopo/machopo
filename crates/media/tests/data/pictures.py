#!/usr/bin/env python3
"""Makes the files with pictures: `h264.packets` and `vp9.packets`, which `media_ffmpeg` has for its tests, each twice,
and the sound of `chirp.m4a` or of `chirp-opus.oga`; and `h264_grays.packets`, `h264_large.packets` and
`vp9_hidden.packets`, once, with none.

    python3 crates/media/tests/data/pictures.py

It needs an `ffmpeg` on the PATH. That only puts them into the files: nothing is encoded again.
"""

import struct
import subprocess
import tempfile
from pathlib import Path

OUT = Path(__file__).resolve().parent
SAMPLES = OUT.parents[2] / "media_ffmpeg/tests/samples"
# As the 24th of which second each is shown, in the order in which they are decoded, but for those of the grays.
SHOWN = [0, 4, 2, 1, 3, 8, 6, 5, 7, 12, 10, 9, 11, 16, 14, 13, 15, 20, 18, 17, 19, 23, 21, 22]
START = b"\0\0\0\1"


def units(data: bytes, count: int, header: str) -> tuple[list[bytes], bytes]:
    """The first `count` of those that have their length before them, and what is after them."""
    found = []
    while data and len(found) < count:
        size = struct.calcsize(header)
        end = size + struct.unpack(header, data[:size])[0]
        found.append(data[size:end])
        data = data[end:]
    return found, data


def clip(name: str) -> tuple[bytes, list[bytes]]:
    """What a decoder is told of the clip `name`, and its packets."""
    data = (SAMPLES / f"{name}.packets").read_bytes()
    _, _, _, extra, count = struct.unpack("<5I", data[:20])
    record, data = data[20 : 20 + extra], data[20 + extra :]
    return record, units(data, count, "<I")[0]


def h264(name: str) -> bytes:
    """The clip `name` as a file of nothing but it."""
    record, packets = clip(name)
    sequence, rest = units(record[6:], 1, ">H")
    picture, _ = units(rest[1:], 1, ">H")
    stream = b"".join(START + unit for unit in sequence + picture)
    for packet in packets:
        stream += b"".join(START + unit for unit in units(packet, len(packet), ">I")[0])
    return stream


def vp9(name: str, width: int, height: int) -> bytes:
    """The clip `name` as a file of nothing but it (IVF), 24 a second."""
    _, frames = clip(name)
    stream = struct.pack("<4s2H4s2H4I", b"DKIF", 0, 32, b"VP90", width, height, 24, 1, len(frames), 0)
    for time, frame in enumerate(frames):
        stream += struct.pack("<IQ", len(frame), time) + frame
    return stream


def main() -> None:
    shown = "+".join(f"{time}*eq(N,{at})" for at, time in enumerate(SHOWN))
    times = f"setts=pts='({shown})/(24*TB)':dts='(N-2)/(24*TB)':duration='1/(24*TB)'"
    in_order = "setts=pts='N/(24*TB)':dts='N/(24*TB)':duration='1/(24*TB)'"
    copy = ["-c", "copy", "-bitexact"]
    with tempfile.TemporaryDirectory() as directory:
        raw, once = Path(directory, "one.h264"), Path(directory, "one.mp4")
        raw.write_bytes(h264("h264"))
        grays = Path(directory, "grays.h264")
        grays.write_bytes(h264("h264_grays"))
        large = Path(directory, "large.h264")
        large.write_bytes(h264("h264_large"))
        small = Path(directory, "one.ivf")
        small.write_bytes(vp9("vp9", 177, 145))
        hidden = Path(directory, "hidden.ivf")
        hidden.write_bytes(vp9("vp9_hidden", 640, 360))
        for arguments in [
            # What says how all of them are decoded is in the file's index.
            ["-framerate", "24", "-i", raw, *copy, "-bsf:v", f"{times},filter_units=remove_types=7|8"]
            + ["-video_track_timescale", "12288", once],
            ["-stream_loop", "1", "-i", once, "-i", OUT / "chirp.m4a", "-t", "2", *copy, OUT / "pictures.mp4"],
            ["-i", OUT / "pictures.mp4", *copy, "-movflags", "+frag_keyframe+delay_moov+default_base_moof"]
            + [OUT / "pictures-fragments.mp4"],
            ["-stream_loop", "1", "-i", small, "-i", OUT / "chirp-opus.oga", "-t", "2", *copy, OUT / "pictures.webm"],
            ["-framerate", "24", "-i", grays, *copy, "-bsf:v", f"{in_order},filter_units=remove_types=7|8"]
            + ["-video_track_timescale", "12288", OUT / "grays.mp4"],
            ["-framerate", "24", "-i", large, *copy, "-bsf:v", f"{times},filter_units=remove_types=7|8"]
            + ["-video_track_timescale", "12288", OUT / "moving.mp4"],
            ["-i", hidden, *copy, OUT / "moving.webm"],
        ]:
            subprocess.run(["ffmpeg", "-hide_banner", "-v", "error", "-y", *arguments], check=True)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Makes the files with pictures: `h264.packets`, which `media_ffmpeg` has for its tests, twice, and the sound of
`chirp.m4a`.

    python3 crates/media/tests/data/pictures.py

It needs an `ffmpeg` on the PATH. That only puts them into the files: nothing is encoded again.
"""

import struct
import subprocess
import tempfile
from pathlib import Path

OUT = Path(__file__).resolve().parent
PACKETS = OUT.parents[2] / "media_ffmpeg/tests/samples/h264.packets"
# As the 24th of which second each is shown, in the order in which they are decoded.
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


def main() -> None:
    data = PACKETS.read_bytes()
    _, _, _, extra, count = struct.unpack("<5I", data[:20])
    record, data = data[20 : 20 + extra], data[20 + extra :]
    sequence, rest = units(record[6:], 1, ">H")
    picture, _ = units(rest[1:], 1, ">H")
    packets, _ = units(data, count, "<I")
    stream = b"".join(START + unit for unit in sequence + picture)
    for packet in packets:
        stream += b"".join(START + unit for unit in units(packet, len(packet), ">I")[0])

    shown = "+".join(f"{time}*eq(N,{at})" for at, time in enumerate(SHOWN))
    times = f"setts=pts='({shown})/(24*TB)':dts='(N-2)/(24*TB)':duration='1/(24*TB)'"
    copy = ["-c", "copy", "-bitexact"]
    with tempfile.TemporaryDirectory() as directory:
        raw, once = Path(directory, "one.h264"), Path(directory, "one.mp4")
        raw.write_bytes(stream)
        for arguments in [
            # What says how all of them are decoded is in the file's index.
            ["-framerate", "24", "-i", raw, *copy, "-bsf:v", f"{times},filter_units=remove_types=7|8"]
            + ["-video_track_timescale", "12288", once],
            ["-stream_loop", "1", "-i", once, "-i", OUT / "chirp.m4a", "-t", "2", *copy, OUT / "pictures.mp4"],
            ["-i", OUT / "pictures.mp4", *copy, "-movflags", "+frag_keyframe+delay_moov+default_base_moof"]
            + [OUT / "pictures-fragments.mp4"],
        ]:
            subprocess.run(["ffmpeg", "-hide_banner", "-v", "error", "-y", *arguments], check=True)


if __name__ == "__main__":
    main()

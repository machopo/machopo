#!/usr/bin/env python3
"""Makes the clips the FFmpeg fork doesn't have, and what they decode to.

    python3 crates/media_ffmpeg/tests/samples/make.py

It needs an `ffmpeg` with libx264 and libvpx-vp9 on the PATH, any build but the
fork's, and macOS: the only encoder of HE-AAC at hand is its `afconvert`. Other
versions of them encode to other bytes, so the clips are kept, not made again.
`README.md` says what is in the files.
"""

import json
import re
import struct
import subprocess
import tempfile
from pathlib import Path

OUT = Path(__file__).resolve().parent
MOVING = "testsrc2=size={size}:rate=30,format=yuv444p,noise=alls=12:allf=t"
SOUND = (
    "aevalsrc=0.4*sin(2*PI*(200+900*t)*t)+0.05*random(0)|0.4*sin(2*PI*(3000-700*t)*t)+0.05*random(1)"
    ":s=48000:c=stereo"
)
X264 = ["-c:v", "libx264", "-preset", "slow", "-crf", "34", "-threads", "1", "-x264-params"]
H264, VP9, AAC = 0, 1, 2
VIDEOS = {
    # 96 by 64, of which 92 by 58 are shown.
    "h264_cropped": (H264, "96x64", 4, "yuv420p", [*X264, "crop-rect=2,4,2,2"]),
    "h264_colors": (H264, "64x64", 2, "yuv420p", [*X264, "fullrange=on:colorprim=bt2020:transfer=iec61966-2-1:colormatrix=bt709"]),
    "h264_interlaced": (H264, "96x64", 6, "yuv420p", [*X264, "tff=1:cabac=0:bframes=1:slices=2"]),
    "h264_10bit": (H264, "64x64", 2, "yuv420p10le", [*X264, "bframes=0"]),
    "vp9_444": (VP9, "64x64", 2, "yuv444p", ["-c:v", "libvpx-vp9", "-crf", "50", "-b:v", "0", "-threads", "1"]),
}
# `afconvert`'s name for each, and its bits per second.
SOUNDS = {"he_aac": ("aach", "48000"), "he_aac_v2": ("aacp", "32000")}


def ffmpeg(*args: str) -> bytes:
    return subprocess.run(["ffmpeg", "-hide_banner", "-v", "error", "-y", *args], check=True, stdout=subprocess.PIPE).stdout


def packets(clip: Path, codec: int) -> bytes:
    """`clip`'s `.packets`. MP4 keeps a packet's bytes together, so where ffprobe says one is
    and how long is all of it."""
    show = "packet=pos,size:stream=extradata,sample_rate,channels"
    probe = ["ffprobe", "-v", "error", "-show_streams", "-show_data", "-show_packets", "-show_entries", show, "-of", "json"]
    found = json.loads(subprocess.run([*probe, str(clip)], check=True, stdout=subprocess.PIPE).stdout)
    stream, data = found["streams"][0], clip.read_bytes()
    extradata = b""
    for line in stream.get("extradata", "").splitlines():
        if dump := re.match(r"[0-9a-f]{8}: ((?:[0-9a-f]{2,4} ?)+)", line):
            extradata += bytes.fromhex(dump[1].replace(" ", ""))
    cut = [data[int(p["pos"]) : int(p["pos"]) + int(p["size"])] for p in found["packets"]]
    head = struct.pack("<5I", codec, int(stream.get("sample_rate", 0)), stream.get("channels", 0), len(extradata), len(cut))
    return head + extradata + b"".join(struct.pack("<I", len(p)) + p for p in cut)


def fnv1a(data: bytes) -> int:
    value = 0xCBF29CE484222325
    for byte in data:
        value = (value ^ byte) * 0x100000001B3 % 2**64
    return value


def main() -> None:
    kept = (OUT / "expected.txt").read_text().splitlines()
    expected = {line.split(" ")[0]: line for line in kept}
    with tempfile.TemporaryDirectory() as folder:
        clip = Path(folder) / "clip.mp4"
        for name, (codec, size, frames, pixels, encode) in VIDEOS.items():
            source = MOVING.format(size=size)
            ffmpeg("-f", "lavfi", "-i", source, "-pix_fmt", pixels, "-frames:v", str(frames), *encode, "-map_metadata", "-1", str(clip))
            (OUT / f"{name}.packets").write_bytes(packets(clip, codec))
            # `unaligned`, or what is cropped at the left is rounded to what assembly likes.
            raw = ffmpeg("-flags", "unaligned", "-i", str(clip), "-fps_mode", "passthrough", "-f", "rawvideo", "-")
            expected[name] = f"{name} {frames} {fnv1a(raw):016x}"
        sound = Path(folder) / "sound.wav"
        ffmpeg("-f", "lavfi", "-i", SOUND, "-t", "0.4", "-c:a", "pcm_s16le", str(sound))
        for name, (format, rate) in SOUNDS.items():
            subprocess.run(["afconvert", "-f", "mp4f", "-d", format, "-b", rate, str(sound), str(clip)], check=True)
            (OUT / f"{name}.packets").write_bytes(packets(clip, AAC))
            # Every sample the decoder gives, with what the container says to leave out.
            raw = ffmpeg("-flags2", "+skip_manual", "-i", str(clip), "-f", "s16le", "-")
            (OUT / f"{name}.s16").write_bytes(raw)
            expected[name] = f"{name} {len(raw) // 4}"
    (OUT / "expected.txt").write_text("\n".join(expected.values()) + "\n", newline="\n")


if __name__ == "__main__":
    main()

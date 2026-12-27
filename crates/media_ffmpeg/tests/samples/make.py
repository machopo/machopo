#!/usr/bin/env python3
"""Makes the clips the FFmpeg fork doesn't have, and what they decode to.

    python3 crates/media_ffmpeg/tests/samples/make.py [--pictures] [CLIP...]

All of them, or those that are named; with `--pictures`, of clips of H.264 that are here
only the `.pictures`. It needs an `ffmpeg` with libx264 and
libvpx-vp9 on the PATH, any build but the fork's whose decoder of H.264 is FFmpeg's
own, and for `he_aac` and `he_aac_v2` macOS: the only encoder of HE-AAC at hand is its
`afconvert`. Other versions of them encode to other bytes, so the clips are kept, not
made again.
`README.md` says what is in the files.
"""

import json
import re
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

OUT = Path(__file__).resolve().parent
MOVING = "testsrc2=size={size}:rate=30,format=yuv444p,noise=alls=12:allf=t"
LARGE = "testsrc2=size={size}:rate=30"
# What an encoder makes pictures for that it doesn't show, as others are made from them.
ZOOM = "mandelbrot=size={size}:rate=30:end_scale=0.03:end_pts=60"
GRAYS = "nullsrc=size={size}:rate=30,format=yuv420p,geq=lum='30+8*N':cb=128:cr=128"
SOUND = (
    "aevalsrc=0.4*sin(2*PI*(200+900*t)*t)+0.05*random(0)|0.4*sin(2*PI*(3000-700*t)*t)+0.05*random(1)"
    ":s=48000:c=stereo"
)
X264 = ["-c:v", "libx264", "-preset", "slow", "-crf", "34", "-threads", "1", "-x264-params"]
# It makes those only if it has seen all of them before.
VP9_IN_TWO_PASSES = ["-c:v", "libvpx-vp9", "-deadline", "good", "-cpu-used", "2", "-crf", "60", "-b:v", "0", "-threads", "1", "-lag-in-frames", "12"]
VP9_WITHOUT_LOSS = ["-c:v", "libvpx-vp9", "-lossless", "1", "-deadline", "best", "-cpu-used", "0", "-threads", "1"]
H264, VP9, AAC = 0, 1, 2
VIDEOS = {
    # B-frames, CABAC, 8x8 transforms, and a height the coded one is cropped to.
    "h264": (H264, MOVING, "178x146", 24, "yuv420p", ["-c:v", "libx264", "-preset", "slow", "-crf", "30", "-threads", "1"]),
    # 96 by 64, of which 92 by 58 are shown.
    "h264_cropped": (H264, MOVING, "96x64", 4, "yuv420p", [*X264, "crop-rect=2,4,2,2"]),
    # 16 by 144, of which 6 by 130 are shown: less than a block across.
    "h264_narrow": (H264, MOVING, "6x130", 6, "yuv420p", [*X264, "bframes=2:b-adapt=0"]),
    "h264_colors": (H264, MOVING, "64x64", 2, "yuv420p", [*X264, "fullrange=on:colorprim=bt2020:transfer=iec61966-2-1:colormatrix=bt709"]),
    "h264_interlaced": (H264, MOVING, "96x64", 6, "yuv420p", [*X264, "tff=1:cabac=0:bframes=1:slices=2"]),
    "h264_10bit": (H264, MOVING, "64x64", 2, "yuv420p10le", [*X264, "bframes=0"]),
    "h264_grays": (H264, GRAYS, "640x360", 24, "yuv420p", [*X264, "qp=4:bframes=0:scenecut=0:fullrange=off:colormatrix=bt709"]),
    # 640 by 368, of which 636 by 362 are shown. A key every 12 pictures, the first alone
    # one that nothing after it goes back past.
    "h264_large": (H264, LARGE, "640x368", 24, "yuv420p", [*X264, "crop-rect=2,4,2,2:ref=4:bframes=3:b-adapt=0:slices=4:keyint=12:scenecut=0:open-gop=1"]),
    # 512 by 384, of which 502 by 374 are shown.
    "h264_full_range": (H264, LARGE, "512x384", 12, "yuv420p", [*X264, "crop-rect=4,2,6,8:ref=3:bframes=2:b-adapt=0:sar=4/3:fullrange=on:colormatrix=smpte170m"]),
    # A key every 12 pictures.
    "vp9_hidden": (VP9, ZOOM, "640x360", 24, "yuv420p", [*VP9_IN_TWO_PASSES, "-auto-alt-ref", "6", "-g", "12"]),
    "vp9_full_range": (VP9, ZOOM + ",scale=501:363:out_range=full:out_color_matrix=bt601", "502x364", 12, "yuv420p", [*VP9_IN_TWO_PASSES, "-auto-alt-ref", "1", "-color_range", "pc", "-colorspace", "smpte170m"]),
    "vp9_444": (VP9, MOVING, "64x64", 2, "yuv444p", ["-c:v", "libvpx-vp9", "-crf", "50", "-b:v", "0", "-threads", "1"]),
}
# FFmpeg's own encoder makes the first. The others are `afconvert`'s: its name for each, and
# its bits per second.
SOUNDS = {"aac": None, "he_aac": ("aach", "48000"), "he_aac_v2": ("aacp", "32000")}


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


def stream(clip: bytes) -> tuple[bytes, list[int]]:
    """A clip of H.264 as one stream of start codes, and where in it each packet begins."""
    start = b"\0\0\0\1"
    extra, count = struct.unpack("<2I", clip[12:20])
    record, clip = clip[20 : 20 + extra], clip[20 + extra :]
    found, sets = b"", record[5:]
    for few in (0x1F, 0xFF):
        many, sets = sets[0] & few, sets[1:]
        for _ in range(many):
            size = int.from_bytes(sets[:2], "big")
            found, sets = found + start + sets[2 : 2 + size], sets[2 + size :]
    begins = []
    for _ in range(count):
        size = int.from_bytes(clip[:4], "little")
        packet, clip = clip[4 : 4 + size], clip[4 + size :]
        begins.append(len(found))
        while packet:
            size = int.from_bytes(packet[:4], "big")
            found, packet = found + start + packet[4 : 4 + size], packet[4 + size :]
    return found, begins


def pictures(name: str, folder: Path) -> None:
    """Writes what `name`, which is here, decodes to, as VP9 that loses nothing."""
    data, begins = stream((OUT / f"{name}.packets").read_bytes())
    clip, kept = folder / "clip.h264", folder / "kept.mp4"
    clip.write_bytes(data)
    of_h264 = ["-flags", "unaligned", "-c:v", "h264", "-i", str(clip), "-fps_mode", "passthrough"]
    ffmpeg(*of_h264, *VP9_WITHOUT_LOSS, "-pix_fmt", "yuv420p", str(kept))
    raw = [ffmpeg(*of, "-f", "rawvideo", "-") for of in (of_h264, ["-i", str(kept), "-fps_mode", "passthrough"])]
    assert raw[0] == raw[1], f"{name}: something is lost"
    probe = ["ffprobe", "-v", "error", "-c:v", "h264", "-show_entries", "frame=pkt_pos", "-of", "json", str(clip)]
    found = json.loads(subprocess.run(probe, check=True, stdout=subprocess.PIPE).stdout)
    # That of the first is where the sets are that come before it.
    shown = [max(int(frame["pkt_pos"]), begins[0]) for frame in found["frames"]]
    order = bytes(shown.index(at) for at in begins)
    made = packets(kept, VP9)
    extra, count = struct.unpack("<2I", made[12:20])
    assert (extra, count) == (0, len(order)), f"{name}: {extra}, {count}"
    head = made[:12] + struct.pack("<2I", len(order), count)
    (OUT / f"{name}.pictures").write_bytes(head + order + made[20:])


def fnv1a(data: bytes) -> int:
    value = 0xCBF29CE484222325
    for byte in data:
        value = (value ^ byte) * 0x100000001B3 % 2**64
    return value


def main() -> None:
    if sys.argv[1:2] == ["--pictures"]:
        with tempfile.TemporaryDirectory() as folder:
            for name in sys.argv[2:]:
                pictures(name, Path(folder))
        return
    names = sys.argv[1:] or [*VIDEOS, *SOUNDS]
    kept = (OUT / "expected.txt").read_text().splitlines()
    expected = {line.split(" ")[0]: line for line in kept}
    with tempfile.TemporaryDirectory() as folder:
        clip = Path(folder) / "clip.mp4"
        for name in [name for name in names if name not in SOUNDS]:
            codec, source, size, frames, pixels, encode = VIDEOS[name]
            source = source.format(size=size)
            twice = ["-passlogfile", str(Path(folder) / name), "-pass"]
            for encode in [[*encode, *twice, number] for number in "12"] if "-auto-alt-ref" in encode else [encode]:
                ffmpeg("-f", "lavfi", "-i", source, "-pix_fmt", pixels, "-frames:v", str(frames), *encode, "-map_metadata", "-1", str(clip))
            (OUT / f"{name}.packets").write_bytes(packets(clip, codec))
            # `unaligned`, or what is cropped at the left is rounded to what assembly likes.
            raw = ffmpeg("-flags", "unaligned", "-i", str(clip), "-fps_mode", "passthrough", "-f", "rawvideo", "-")
            expected[name] = f"{name} {frames} {fnv1a(raw):016x}"
            if codec == H264 and pixels == "yuv420p":
                pictures(name, Path(folder))
        sound = Path(folder) / "sound.wav"
        ffmpeg("-f", "lavfi", "-i", SOUND, "-t", "0.4", "-c:a", "pcm_s16le", str(sound))
        for name in [name for name in names if name in SOUNDS]:
            if SOUNDS[name] is None:
                ffmpeg("-f", "lavfi", "-i", SOUND, "-t", "0.4", "-c:a", "aac", "-b:a", "96k", "-map_metadata", "-1", str(clip))
            else:
                format, rate = SOUNDS[name]
                subprocess.run(["afconvert", "-f", "mp4f", "-d", format, "-b", rate, str(sound), str(clip)], check=True)
            (OUT / f"{name}.packets").write_bytes(packets(clip, AAC))
            # Every sample the decoder gives, with what the container says to leave out.
            raw = ffmpeg("-flags2", "+skip_manual", "-i", str(clip), "-f", "s16le", "-")
            (OUT / f"{name}.s16").write_bytes(raw)
            expected[name] = f"{name} {len(raw) // 4}"
    (OUT / "expected.txt").write_text("\n".join(expected.values()) + "\n", newline="\n")


if __name__ == "__main__":
    main()

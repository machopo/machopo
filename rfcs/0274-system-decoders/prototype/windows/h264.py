"""Each H.264 decoded by Media Foundation on the CPU, in a sandbox, and by `ffmpeg` on the CPU, compared byte for byte:
`h264.py <mfprobe's folder> <a folder to work in> [mfprobe's options]`."""
import hashlib, subprocess, sys
from pathlib import Path

BIN, WORK, OPTIONS = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), sys.argv[3:]
HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
NOISE = "testsrc2=size={}:rate=30:duration={},noise=alls=10:allf=t"
X264 = "-c:v libx264 -preset medium -crf 26 -x264-params"
# Its size, its seconds, its pixels, and what the encoder is told.
CLIPS = {
    **{f"size_{w}x{h}": (f"{w}x{h}", 1, "yuv420p", "bframes=2") for w, h in [(16, 16), (18, 34), (48, 48), (64, 48), (126, 90), (144, 144), (320, 180), (480, 270), (854, 480), (1366, 768), (608, 1080)]},
    **{f"crop_{w}x{h}": (f"{w}x{h}", 1, "yuv420p", "bframes=2") for w, h in [(2, 2), (4, 4), (8, 8), (14, 14), (2, 16), (16, 2), (6, 130), (16, 18), (1920, 8)]},
    "crop_left": ("640x368", 1, "yuv420p", "crop-rect=2,4,2,2"),
    "baseline": ("320x240", 1, "yuv420p", "bframes=0:cabac=0:8x8dct=0:weightp=0"),
    "slices_refs": ("1280x720", 1, "yuv420p", "slices=8:ref=16:bframes=3:b-pyramid=normal"),
    "open_gop": ("640x360", 2, "yuv420p", "keyint=12:open-gop=1:bframes=3"),
    "interlaced": ("720x576", 2, "yuv420p", "tff=1:bframes=2"),
    "interlaced_cavlc": ("352x288", 2, "yuv420p", "bff=1:cabac=0:slices=2"),
    "fake_interlaced": ("640x352", 1, "yuv420p", "fake-interlaced=1"),
    "full_range": ("640x360", 1, "yuv420p", "fullrange=on"),
    "no_deblock": ("640x360", 1, "yuv420p", "no-deblock=1"),
    "level_5_1": ("4096x2304", 0.2, "yuv420p", "bframes=2"),
    "over_5_1": ("4096x4096", 0.1, "yuv420p", "bframes=0"),
    "8k": ("7680x4320", 0.1, "yuv420p", "bframes=0"),
    "10bit": ("640x360", 0.2, "yuv420p10le", "bframes=0"),
    "422": ("640x360", 0.2, "yuv422p", "bframes=0"),
    "444": ("640x360", 0.2, "yuv444p", "bframes=0"),
    "gray": ("640x360", 0.2, "gray", "bframes=0"),
}


def run(*command, **more):
    return subprocess.run([str(c) for c in command], capture_output=True, **more)


def compare(name, clip, raw=None):
    run(sys.executable, HERE / "packets.py", clip, WORK / "x.pk", "--video", check=True)
    ours = run(BIN / "mfprobe", WORK / "x.pk", "--sandbox=renderer", "--warm=load", "--no-start", f"--out={WORK / 'mf.yuv'}", *OPTIONS, text=True)
    lines = [line.strip() for line in ours.stdout.splitlines()]
    theirs = run("ffmpeg", "-v", "error", "-flags", "unaligned", "-i", raw or clip, "-map", "0:v:0", "-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-").stdout
    told = next((line for line in lines if " in, " in line), None)
    if told is None:
        return print(f"{name}: {[line for line in lines if not line.startswith(('before', 'loaded'))]} {ours.stderr.strip()[-200:]}")
    data = (WORK / "mf.yuv").read_bytes()
    told = told.split("; ")[1].split(", not numbers")[0]
    result = "the same"
    if data != theirs:
        shape = next((line for line in lines if line.startswith("[Shape")), "")
        result = f"NOT THE SAME: {len(data)} and {len(theirs)} bytes; {shape[:200]}"
        if len(data) == len(theirs) and data:
            different = [i for i in range(0, len(data)) if data[i] != theirs[i]] if len(data) < 5e7 else []
            result += f"; {len(different)} bytes differ, by {max((abs(data[i] - theirs[i]) for i in different), default=0)} at most"
    print(f"{name}: {result}; {told}")
    for line in lines:
        if line.startswith("errors"):
            print("   ", line[:300])
    if data != theirs and raw is None:
        # Again, with nothing said of what is cropped.
        whole = WORK / "whole.mp4"
        run("ffmpeg", "-v", "error", "-y", "-i", clip, "-map", "0:v:0", "-c", "copy", "-bsf:v", "h264_metadata=crop_left=0:crop_right=0:crop_top=0:crop_bottom=0", whole)
        # From what `ffmpeg` can't have the shown size of.
        run("ffmpeg", "-v", "error", "-y", "-i", whole, "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264", WORK / "whole.h264")
        compare("    not cropped", whole, WORK / "whole.h264")


def main():
    WORK.mkdir(exist_ok=True)
    for name in ["grays", "moving", "pictures"]:
        compare(name, REPO / f"crates/media/tests/data/{name}.mp4")
    for name, (size, seconds, pixels, told) in CLIPS.items():
        clip = WORK / f"{name}.mp4"
        if not clip.exists():
            made = run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", NOISE.format(size, seconds), "-pix_fmt", pixels, *X264.split(), told, clip, text=True)
            if made.returncode or not clip.exists():
                print(f"{name}: not made: {made.stderr.strip()[:200]}")
                clip.unlink(missing_ok=True)
                continue
        compare(name, clip)


main()

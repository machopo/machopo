"""clip -> packets file: u32 codec (1 = H.264 Annex B, 2 = VP9), u32 width, u32 height, u32 count,
then for each packet, in decode order: i64 pts (in 100 ns), u32 key, u32 length, its bytes."""
import json, struct, subprocess, sys, tempfile, os
src, out = sys.argv[1:3]
def probe(path, *entries):
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", ":".join(entries), "-of", "json", path], capture_output=True, text=True, check=True)
    return json.loads(r.stdout)
info = probe(src, "stream=codec_name,width,height", "packet=pts_time,size,flags")
stream, packets = info["streams"][0], info["packets"]
codec = {"h264": 1, "vp9": 2}[stream["codec_name"]]
with tempfile.TemporaryDirectory() as d:
    if codec == 1:
        raw = os.path.join(d, "raw.h264")
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", src, "-map", "0:v:0", "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264", raw], check=True)
        data = open(raw, "rb").read()
        sizes = [int(p["size"]) for p in probe(raw, "packet=size")["packets"]]
        assert sum(sizes) == len(data), (sum(sizes), len(data))
        parts, at = [], 0
        for size in sizes:
            parts.append(data[at:at + size]); at += size
    else:
        raw = os.path.join(d, "raw.ivf")
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", src, "-map", "0:v:0", "-c", "copy", "-f", "ivf", raw], check=True)
        data = open(raw, "rb").read()
        at, parts = struct.unpack_from("<H", data, 6)[0], []
        while at < len(data):
            size = struct.unpack_from("<I", data, at)[0]
            parts.append(data[at + 12:at + 12 + size]); at += 12 + size
assert len(parts) == len(packets), (len(parts), len(packets))
with open(out, "wb") as f:
    f.write(struct.pack("<IIII", codec, stream["width"], stream["height"], len(parts)))
    for p, part in zip(packets, parts):
        f.write(struct.pack("<qII", round(float(p["pts_time"]) * 1e7), int("K" in p["flags"]), len(part)) + part)
print(out, stream["codec_name"], stream["width"], stream["height"], len(parts), "packets")

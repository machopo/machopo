"""clip -> what `mfprobe` reads (`src/clip.rs` has the format): `packets.py <clip> <out>`, a video's packets in Annex B.
It takes an MP4 or the like by ffprobe, or a `.packets` of `media_ffmpeg`'s samples (AAC, or H.264 as MP4 has it)."""
import json, re, struct, subprocess, sys

START = b"\0\0\0\1"


def annex_b_of_avcc(extra: bytes) -> tuple[bytes, int]:
    head, at = b"", 6
    for count in (extra[5] & 31, None):
        if count is None:
            count, at = extra[at], at + 1
        for _ in range(count):
            n = struct.unpack_from(">H", extra, at)[0]
            head += START + extra[at + 2 : at + 2 + n]
            at += 2 + n
    return head, (extra[4] & 3) + 1


def annex_b(packet: bytes, length: int) -> bytes:
    out, at = b"", 0
    while at + length <= len(packet):
        n = int.from_bytes(packet[at : at + length], "big")
        out += START + packet[at + length : at + length + n]
        at += length + n
    return out


def is_key(packet: bytes) -> bool:
    return any(m[1][0] & 31 == 5 for m in re.finditer(rb"\x00\x00\x01(.)", packet, re.S))


def read(path: str):
    if path.endswith(".packets"):
        data = open(path, "rb").read()
        codec, rate, channels, n, count = struct.unpack_from("<5I", data)
        extra, at, packets = data[20 : 20 + n], 20 + n, []
        for i in range(count):
            size = struct.unpack_from("<I", data, at)[0]
            packets.append((i * 333333, data[at + 4 : at + 4 + size]))
            at += 4 + size
        return codec, rate, channels, extra, packets
    show = "packet=pts_time,pos,size:stream=codec_name,extradata,sample_rate,channels,width,height"
    stream = "v:0" if "--video" in sys.argv else "a:0" if "--audio" in sys.argv else "0"
    run = subprocess.run(["ffprobe", "-v", "error", "-select_streams", stream, "-show_streams", "-show_data", "-show_packets", "-show_entries", show, "-of", "json", path], check=True, stdout=subprocess.PIPE)
    found = json.loads(run.stdout)
    stream, data = found["streams"][0], open(path, "rb").read()
    extra = b""
    for line in stream.get("extradata", "").splitlines():
        if dump := re.match(r"[0-9a-f]{8}: ((?:[0-9a-f]{2,4} ?)+)", line):
            extra += bytes.fromhex(dump[1].replace(" ", ""))
    packets = [(round(float(p.get("pts_time", 0)) * 1e7), data[int(p["pos"]) :][: int(p["size"])]) for p in found["packets"]]
    if stream["codec_name"] == "h264":
        return 0, stream["width"], stream["height"], extra, packets
    assert stream["codec_name"] == "aac", stream["codec_name"]
    return 2, int(stream["sample_rate"]), stream["channels"], extra, packets


def main():
    src, out = sys.argv[1:3]
    codec, a, b, extra, packets = read(src)
    if codec == 0:
        head, length = annex_b_of_avcc(extra)
        packets = [(pts, annex_b(packet, length)) for pts, packet in packets]
        packets = [(pts, (head if is_key(packet) else b"") + packet) for pts, packet in packets]
        extra = b""
    with open(out, "wb") as f:
        f.write(struct.pack("<5I", codec, a, b, len(extra), len(packets)) + extra)
        for pts, packet in packets:
            f.write(struct.pack("<qII", pts, int(codec == 2 or is_key(packet)), len(packet)) + packet)
    print(out, codec, a, b, extra.hex(), len(packets), "packets")


main()

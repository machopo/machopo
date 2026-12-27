"""Each AAC decoded by Media Foundation in the renderer's sandbox, and by `ffmpeg`, compared: `aac.py <mfprobe's folder> <a folder to work in>`."""
import struct, subprocess, sys
from pathlib import Path

BIN, WORK = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
RATES = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350]
MASKS = {1: "mono", 2: "stereo", 3: "3.0", 4: "4.0", 5: "5.0", 6: "5.1", 8: "7.1(wide)"}


def run(*command, **more):
    return subprocess.run([str(c) for c in command], capture_output=True, **more)


def asc(rate, number):
    return struct.pack(">H", 2 << 11 | RATES.index(rate) << 7 | number << 3)


def write(path, rate, channels, extra, packets):
    data = struct.pack("<5I", 2, rate, channels, len(extra), len(packets)) + extra
    path.write_bytes(data + b"".join(struct.pack("<qII", round(i * 1024e7 / rate), 1, len(p)) + p for i, p in enumerate(packets)))


def packets_of(path):
    data = path.read_bytes()
    n, count = struct.unpack_from("<II", data, 12)
    extra, at, packets = data[20 : 20 + n], 20 + n, []
    for _ in range(count):
        size = struct.unpack_from("<I", data, at + 12)[0]
        packets.append(data[at + 16 : at + 16 + size])
        at += 16 + size
    return extra, packets


def adts(extra, packets):
    """What `ffmpeg` reads, with nothing said of what to leave out."""
    bits = int.from_bytes(extra[:2], "big")
    index, number = bits >> 7 & 15, bits >> 3 & 15
    out = b""
    for packet in packets:
        size = len(packet) + 7
        out += bytes([0xFF, 0xF1, 1 << 6 | index << 2 | number >> 2, (number & 3) << 6 | size >> 11, size >> 3 & 255, (size & 7) << 5 | 0x1F, 0xFC]) + packet
    return out


def made(name, rate, channels, *encode):
    clip, path = WORK / f"{name}.m4a", WORK / f"{name}.pk"
    if not path.exists():
        tones = "|".join(f"0.3*sin(2*PI*{min(rate // 5, 300 + 170 * c)}*t+2*sin(3*t))+0.03*random({c})" for c in range(channels))
        done = run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"aevalsrc={tones}:s={rate}:c={MASKS[channels]}:d=2", "-c:a", "aac", *encode, clip, text=True)
        if done.returncode:
            return print(f"{name}: not made: {done.stderr.strip()[:150]}")
        run(sys.executable, HERE / "packets.py", clip, path, check=True)
    return path


def compare(name, path, channels, *options):
    extra, packets = packets_of(path)
    (WORK / "x.aac").write_bytes(adts(extra, packets))
    run("ffmpeg", "-v", "error", "-y", "-f", "aac", "-i", WORK / "x.aac", "-c:a", "pcm_f32le", "-f", "f32le", WORK / "ff.f32")
    ours = run(BIN / "mfprobe", path, "--sandbox=renderer", "--warm=load", "--no-start", f"--out={WORK / 'mf.f32'}", *options, text=True)
    lines = [line.strip() for line in ours.stdout.splitlines()]
    told = next((line for line in lines if " in, " in line), "")
    shape = next((line for line in lines if line.startswith("[Shape")), "")
    shape = " ".join(part for part in shape.split(", ") if part[:4] in ("rate", "chan", "mask"))
    if not told:
        return print(f"{name}: {' / '.join(lines)[-200:]} {ours.stderr.strip()[-200:]}")
    print(f"{name}: {told.split(';')[1].split(', in order')[0].strip()}; {shape}")
    for line in lines:
        if line.startswith("errors") or "not numbers 0" not in told:
            print("   ", line[:300])
    print("   ", run(BIN / "compare", WORK / "mf.f32", WORK / "ff.f32", channels, text=True).stdout.strip())


def main():
    WORK.mkdir(exist_ok=True)
    for name in ["aac", "he_aac", "he_aac_v2"]:
        run(sys.executable, HERE / "packets.py", REPO / f"crates/media_ffmpeg/tests/samples/{name}.packets", WORK / f"{name}.pk", check=True)
        compare(name, WORK / f"{name}.pk", 2)
    for number in ["3", "4", "5", "6", "7", "6_sbr"]:
        data, at, packets = (REPO / f"crates/media_platform/tests/samples/channels_{number}.packets").read_bytes(), 0, []
        while at < len(data):
            size = struct.unpack_from("<I", data, at)[0]
            packets.append(data[at + 4 : at + 4 + size])
            at += 4 + size
        channels = {"7": 8}.get(number, int(number[0]))
        core = 24000 if "sbr" in number else 48000
        write(WORK / f"channels_{number}.pk", 48000, channels, asc(core, int(number[0])), packets)
        compare(f"channels_{number}", WORK / f"channels_{number}.pk", channels)
    for rate in RATES[:-1]:
        for channels in (1, 2):
            if path := made(f"lc_{rate}_{channels}", rate, channels, "-aac_pns", "0"):
                compare(path.stem, path, channels)
    if path := made("lc_pns", 48000, 2, "-b:a", "48k"):
        compare("lc_pns", path, 2)


main()

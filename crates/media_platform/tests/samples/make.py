"""Makes the sounds of `README.md`, beside this script. It needs an `ffmpeg` that
encodes AAC, and macOS's `afconvert` for the one with SBR."""

import json
import struct
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).parent
# The tones of WAVE's channels, in its order, all of them whole in 1,024 frames at
# 48,000 Hz.
TONES = [375, 562.5, 750, 93.75, 937.5, 1125, 1312.5, 1500]
# The number of an arrangement, what `ffmpeg` calls it, and its channels in the order
# of the tones. Of 7.1, the format has two at the front beside the middle; decoders
# take them for the ones at the left and the right, and those for the sides.
ARRANGEMENTS = {
    3: ("3.0", "FL FR FC"),
    4: ("4.0", "FL FR FC BC"),
    5: ("5.0", "FL FR FC BL BR"),
    6: ("5.1", "FL FR FC LFE BL BR"),
    7: ("7.1(wide)", "FLC FRC FC LFE BL BR FL FR"),
}
# Those in the middle of the sound: its start is sharp.
PACKETS = range(8, 16)
# Of the sound that starts late, those in which it does.
STARTING = range(10, 16)


def run(*command: object) -> str:
    return subprocess.run([str(part) for part in command], check=True, capture_output=True, text=True).stdout


def tones(number: int, to: Path) -> int:
    layout, channels = ARRANGEMENTS[number]
    count = len(channels.split())
    sources = [f"sine=frequency={tone}:sample_rate=48000:duration=1[c{at}]" for at, tone in enumerate(TONES[:count])]
    places = "|".join(f"{at}.0-{channel}" for at, channel in enumerate(channels.split()))
    join = "".join(f"[c{at}]" for at in range(count)) + f"join=inputs={count}:channel_layout={layout}:map={places}"
    run("ffmpeg", "-v", "error", "-y", "-filter_complex", ";".join([*sources, join]), "-c:a", "pcm_f32le", to)
    return count


def packets(file: Path) -> list[bytes]:
    shown = json.loads(run("ffprobe", "-v", "error", "-show_packets", "-of", "json", file))["packets"]
    data = file.read_bytes()
    return [data[int(packet["pos"]) :][: int(packet["size"])] for packet in shown]


def write(name: str, all_of_it: list[bytes], which: range = PACKETS) -> None:
    kept = [all_of_it[at] for at in which]
    (HERE / name).write_bytes(b"".join(struct.pack("<I", len(packet)) + packet for packet in kept))


def main() -> None:
    with tempfile.TemporaryDirectory() as folder:
        wave, coded = Path(folder) / "tones.wav", Path(folder) / "tones.m4a"
        for number in ARRANGEMENTS:
            count = tones(number, wave)
            run("ffmpeg", "-v", "error", "-y", "-i", wave, "-c:a", "aac", "-aac_pns", "0", "-b:a", f"{count * 40}k", coded)
            write(f"channels_{number}.packets", packets(coded))
        tones(6, wave)
        run("afconvert", "-f", "m4af", "-d", "aach", "-l", "AAC_5_1", wave, coded)
        write("channels_6_sbr.packets", packets(coded))
        late = "sine=frequency=700:sample_rate=32000:duration=1,adelay=400"
        run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", late, "-c:a", "aac", "-b:a", "64k", coded)
        write("starts.packets", packets(coded), STARTING)
        slow = "sine=frequency=375:sample_rate=16000:duration=1"
        run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", slow, "-c:a", "aac", "-aac_pns", "0", "-b:a", "40k", coded)
        write("slow.packets", packets(coded))


if __name__ == "__main__":
    main()

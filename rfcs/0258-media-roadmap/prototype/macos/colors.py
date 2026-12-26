"""PROTOTYPE (not merged): whether two pictures of the window (`screencapture -l`)
show the same colors where the video is.

    python3 colors.py <reference.png> <other.png> ...

What `bench` printed is next to each, as `.txt`: it says where the video is.
Prints a few points of each, and how far the furthest of all points is from
the reference's, away from the edges of the bars (where scaling the chroma
differs).
"""
import re
import struct
import subprocess
import sys
import tempfile


def pixels(path):
    """`path` as rows of BGR(A), the numbers that are in it."""
    with tempfile.NamedTemporaryFile(suffix=".bmp") as out:
        subprocess.run(["sips", "-s", "format", "bmp", path, "--out", out.name], check=True, capture_output=True)
        data = open(out.name, "rb").read()
    start, _, w, h, _, bits = struct.unpack_from("<IIiiHH", data, 10)
    size, stride = bits // 8, (w * bits // 8 + 3) & ~3
    rows = [data[start + y * stride:start + y * stride + w * size] for y in range(abs(h))]
    return w, abs(h), size, rows[::-1] if h > 0 else rows


def main():
    shots = {path: pixels(path) for path in sys.argv[1:]}
    w, h, _, _ = shots[sys.argv[1]]
    said = re.search(r"; \d+x(\d+) at .* at (\d+),(\d+) as (\d+)x(\d+)", open(sys.argv[1].replace(".png", ".txt")).read())
    content, x, y, vw, vh = map(int, said.groups())
    # The content is the window's lowest rows, below the title.
    left, top = x, h - content + y
    # The middle of each bar, over the whole height.
    points = [(left + (2 * i + 1) * vw // 48, top + (2 * j + 1) * vh // 54) for i in range(24) for j in range(27)]

    def at(shot, x, y):
        _, _, size, rows = shot
        return tuple(rows[y][x * size:x * size + 3][::-1])

    few = [points[i] for i in (13, 200, 340, 480, 620)]
    reference = shots[sys.argv[1]]
    for path, shot in shots.items():
        assert shot[:2] == (w, h), (path, shot[:2])
        off = [max(abs(a - b) for a, b in zip(at(reference, *p), at(shot, *p))) for p in points]
        name = path.rsplit("/", 1)[-1].removesuffix(".png")
        print(f"{name:22} off by {max(off):3} at most, {sum(off) / len(off):5.2f} on average, by over 2 at {sum(v > 2 for v in off)} of {len(off)}",
              *(at(shot, *p) for p in few))


if __name__ == "__main__":
    main()

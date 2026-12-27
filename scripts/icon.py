#!/usr/bin/env python3
"""machopo's icon, drawn in every form the platforms take it in:

    python3 scripts/icon.py          # draws resources/icon/ again

The icon is two shapes, `BACKGROUND` and `LETTER` below. Change them (or the
colors) and run this; the files it writes are committed, so a build needs
nothing to draw with.

Standard library only.
"""

from __future__ import annotations

import argparse
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FOLDER = ROOT / "resources" / "icon"

# The shapes, in a square of 64: machopo.org's mark, an M on its accent color.
SIDE = 64
RADIUS = 15
BACKGROUND = (0xD9, 0x53, 0x1E)
LETTER = [(13, 49), (13, 15), (22, 15), (32, 31), (42, 15), (51, 15), (51, 49), (42, 49), (42, 30), (32, 46), (22, 30),
          (22, 49)]
LETTER_COLOR = (0xFF, 0xFF, 0xFF)

# What Windows picks from: the taskbar's, the title bar's and Explorer's sizes
# at the scales it has.
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 256]
# macOS' types of image and their sizes in pixels (the `@2x` ones too).
ICNS_TYPES = [(b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256), (b"ic14", 512),
              (b"ic09", 512), (b"ic10", 1024)]
# macOS' icons leave a margin around the square: 824 of 1024.
MAC_FILL = 824 / 1024
LINUX_SIZE = 256


def _spans(points: list[tuple[float, float]], y: float) -> list[tuple[float, float]]:
    """Where the line at `y` is inside the polygon, left to right."""
    crossings = []
    for (x0, y0), (x1, y1) in zip(points, points[1:] + points[:1]):
        if (y0 <= y) != (y1 <= y):
            crossings.append(x0 + (y - y0) * (x1 - x0) / (y1 - y0))
    crossings.sort()
    return list(zip(crossings[::2], crossings[1::2]))


def _square_span(y: float) -> list[tuple[float, float]]:
    """The same of the square with round corners."""
    if not 0 <= y <= SIDE:
        return []
    into = max(RADIUS - y, y - (SIDE - RADIUS), 0)
    inset = RADIUS - (RADIUS * RADIUS - into * into) ** 0.5
    return [(inset, SIDE - inset)]


def _cover(row: list[float], spans: list[tuple[float, float]], scale: float, offset: float, weight: float) -> None:
    """Adds to each pixel of `row` how much of it `spans` cover."""
    for left, right in spans:
        left, right = left * scale + offset, right * scale + offset
        for x in range(max(int(left), 0), min(int(right) + 1, len(row))):
            covered = min(right, x + 1) - max(left, x)
            if covered > 0:
                row[x] += covered * weight


def draw(size: int, fill: float = 1.0) -> bytes:
    """The icon as `size` rows of RGBA, its square `fill` of the width."""
    scale = size * fill / SIDE
    offset = size * (1 - fill) / 2
    lines = 16 if size <= 64 else 8
    pixels = bytearray()
    for y in range(size):
        square, letter = [0.0] * size, [0.0] * size
        for line in range(lines):
            at = (y + (line + 0.5) / lines - offset) / scale
            _cover(square, _square_span(at), scale, offset, 1 / lines)
            _cover(letter, _spans(LETTER, at), scale, offset, 1 / lines)
        for inside, white in zip(square, letter):
            white = min(white, 1.0)
            pixels += bytes(round(b + (l - b) * white) for b, l in zip(BACKGROUND, LETTER_COLOR))
            pixels.append(round(min(inside, 1.0) * 255))
    return bytes(pixels)


def png(size: int, pixels: bytes) -> bytes:
    def chunk(kind: bytes, body: bytes) -> bytes:
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    rows = b"".join(b"\0" + pixels[y * size * 4:(y + 1) * size * 4] for y in range(size))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


def _bitmap(size: int, pixels: bytes) -> bytes:
    """An icon's image as Windows has had it from the start: BGRA from the
    bottom up, then a mask of one bit a pixel, which the alpha is used over."""
    rows = [pixels[y * size * 4:(y + 1) * size * 4] for y in range(size)]
    colors = b"".join(bytes(row[i + channel] for i in range(0, len(row), 4) for channel in (2, 1, 0, 3))
                      for row in reversed(rows))
    mask = b"\0" * ((size + 31) // 32 * 4) * size
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(colors) + len(mask), 0, 0, 0, 0)
    return header + colors + mask


def ico() -> bytes:
    # The largest is a PNG, as it is in Windows' own icons: a bitmap of it is
    # a quarter of a megabyte.
    images = [(size, png(size, draw(size)) if size >= 256 else _bitmap(size, draw(size))) for size in ICO_SIZES]
    at = 6 + 16 * len(images)
    entries = b""
    for size, image in images:
        # A width of 256 doesn't fit its byte, and is 0.
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), at)
        at += len(image)
    return struct.pack("<HHH", 0, 1, len(images)) + entries + b"".join(image for _, image in images)


def icns() -> bytes:
    images = {size: png(size, draw(size, MAC_FILL)) for size in {size for _, size in ICNS_TYPES}}
    body = b"".join(kind + struct.pack(">I", len(images[size]) + 8) + images[size] for kind, size in ICNS_TYPES)
    return b"icns" + struct.pack(">I", len(body) + 8) + body


def svg() -> bytes:
    def color(rgb: tuple[int, int, int]) -> str:
        return "#%02x%02x%02x" % rgb

    letter = "M" + "L".join(f"{x} {y}" for x, y in LETTER) + "z"
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIDE} {SIDE}">\n'
            f'  <rect width="{SIDE}" height="{SIDE}" rx="{RADIUS}" fill="{color(BACKGROUND)}"/>\n'
            f'  <path d="{letter}" fill="{color(LETTER_COLOR)}"/>\n'
            "</svg>\n").encode()


def files() -> dict[str, bytes]:
    return {"machopo.svg": svg(), "machopo.png": png(LINUX_SIZE, draw(LINUX_SIZE)), "machopo.ico": ico(),
            "machopo.icns": icns()}


def main() -> int:
    argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter).parse_args()
    FOLDER.mkdir(parents=True, exist_ok=True)
    for name, data in files().items():
        (FOLDER / name).write_bytes(data)
        print(f"{name}: {len(data):,} bytes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

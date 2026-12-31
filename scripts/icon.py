#!/usr/bin/env python3
"""machopo's icon, drawn in every form the platforms take it in:

    python3 scripts/icon.py          # draws resources/icon/ again

The icon is a four-point guiding star above two flowing waves on a rounded
vermilion square (`BACKGROUND` below). Change the shapes or colors here and
run this; the files it writes are committed, so a build needs nothing to draw
with.

Standard library only.
"""

from __future__ import annotations

import argparse
import math
import re
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FOLDER = ROOT / "resources" / "icon"

# Rounded square canvas (128x128, 15/64 corner ratio) in machopo.org's
# vermilion accent color.
SIDE = 128
RADIUS = 30
BACKGROUND = (0xD9, 0x53, 0x1E)

STAR_COLOR = (0xFF, 0xFF, 0xFF)
UPPER_WAVE_COLOR = (0xFF, 0xFF, 0xFF)
LOWER_WAVE_COLOR = (0xFF, 0xCF, 0xB8)

# Four-point guiding star centered at (64, 35) and two G1-smooth S-waves
# centered at (64, 77) and (64, 98).
STAR_PATH = (
    "M64,12.5"
    "C64,30.275,68.2,35,84,35"
    "C68.2,35,64,39.725,64,57.5"
    "C64,39.725,59.8,35,44,35"
    "C59.8,35,64,30.275,64,12.5Z"
)
UPPER_WAVE_PATH = (
    "M18.48,76.74"
    "C31.05,63.19,54.15,62.04,67.68,72.01"
    "C80.53,81.48,92.20,81.82,102.48,70.74"
    "C106.83,66.04,113.87,72.57,109.52,77.26"
    "C96.95,90.81,73.85,91.96,60.32,81.99"
    "C47.47,72.52,35.80,72.18,25.52,83.26"
    "C21.17,87.96,14.13,81.43,18.48,76.74Z"
)
LOWER_WAVE_PATH = (
    "M28.07,97.78"
    "C37.94,87.13,56.34,86.06,67.04,93.78"
    "C77.21,101.12,85.99,101.49,94.07,92.78"
    "C97.69,88.87,103.56,94.31,99.93,98.22"
    "C90.06,108.87,71.66,109.94,60.96,102.22"
    "C50.79,94.88,42.01,94.51,33.93,103.22"
    "C30.31,107.13,24.44,101.69,28.07,97.78Z"
)

# What Windows picks from: the taskbar's, the title bar's and Explorer's sizes
# at the scales it has.
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 256]
# macOS' types of image and their sizes in pixels (the `@2x` ones too).
ICNS_TYPES = [(b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256), (b"ic14", 512),
              (b"ic09", 512), (b"ic10", 1024)]
# macOS' icons leave a margin around the square: 824 of 1024.
MAC_FILL = 824 / 1024
LINUX_SIZE = 256

_PATH_TOKENS = re.compile(r"[A-Za-z]|[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")
_CURVE_STEPS = 32


def _flatten_cubic(
    p0: tuple[float, float], p1: tuple[float, float], p2: tuple[float, float], p3: tuple[float, float]
) -> list[tuple[float, float]]:
    x0, y0 = p0
    x1, y1 = p1
    x2, y2 = p2
    x3, y3 = p3
    points = []
    for step in range(1, _CURVE_STEPS + 1):
        t = step / _CURVE_STEPS
        mt = 1.0 - t
        mt2, t2 = mt * mt, t * t
        points.append((
            mt2 * mt * x0 + 3.0 * mt2 * t * x1 + 3.0 * mt * t2 * x2 + t2 * t * x3,
            mt2 * mt * y0 + 3.0 * mt2 * t * y1 + 3.0 * mt * t2 * y2 + t2 * t * y3,
        ))
    return points


def _parse_path(path_data: str) -> list[tuple[float, float]]:
    """Flatten the SVG path's cubic curves and lines into canvas-space vertices."""
    tokens = _PATH_TOKENS.findall(path_data)
    index, command = 0, ""
    cx = cy = sx = sy = 0.0
    points: list[tuple[float, float]] = []

    def number() -> float:
        nonlocal index
        value = float(tokens[index])
        index += 1
        return value

    while index < len(tokens):
        if tokens[index].isalpha():
            command = tokens[index]
            index += 1
        if command == "M":
            cx, cy = sx, sy = number(), number()
            points.append((cx, cy))
            command = "L"
        elif command == "L":
            cx, cy = number(), number()
            points.append((cx, cy))
        elif command == "C":
            x1, y1, x2, y2, x, y = number(), number(), number(), number(), number(), number()
            points.extend(_flatten_cubic((cx, cy), (x1, y1), (x2, y2), (x, y)))
            cx, cy = x, y
        elif command in ("Z", "z"):
            cx, cy = sx, sy
            command = ""
        else:
            raise ValueError(f"unsupported SVG path command: {command!r}")

    return points


# Edges binned by integer y-row so scanlines at 1024px stay fast without external libraries.
_Edge = tuple[float, float, float, float, int]
_Shape = tuple[float, float, list[list[_Edge]]]


def _edge_buckets(points: list[tuple[float, float]]) -> _Shape:
    buckets: list[list[_Edge]] = [[] for _ in range(SIDE)]
    min_y, max_y = float(SIDE), 0.0
    for (x0, y0), (x1, y1) in zip(points, points[1:] + points[:1]):
        if y0 == y1:
            continue
        if y0 < y1:
            edge: _Edge = (y0, y1, x0, (x1 - x0) / (y1 - y0), 1)
            lo, hi = y0, y1
        else:
            edge = (y1, y0, x1, (x0 - x1) / (y0 - y1), -1)
            lo, hi = y1, y0
        if lo < min_y:
            min_y = lo
        if hi > max_y:
            max_y = hi
        start = max(0, min(SIDE - 1, math.floor(lo)))
        end = max(0, min(SIDE - 1, math.floor(hi)))
        for row in range(start, end + 1):
            buckets[row].append(edge)
    return min_y, max_y, buckets


_SHAPES: list[tuple[_Shape, tuple[int, int, int]]] = [
    (_edge_buckets(_parse_path(STAR_PATH)), STAR_COLOR),
    (_edge_buckets(_parse_path(UPPER_WAVE_PATH)), UPPER_WAVE_COLOR),
    (_edge_buckets(_parse_path(LOWER_WAVE_PATH)), LOWER_WAVE_COLOR),
]


def _spans(shape: _Shape, y: float) -> list[tuple[float, float]]:
    """Where the line at `y` is inside the polygon under SVG's nonzero winding rule."""
    min_y, max_y, buckets = shape
    if y < min_y or y >= max_y:
        return []
    bucket = buckets[max(0, min(SIDE - 1, math.floor(y)))]
    crossings = []
    for y0, y1, x0, inv_slope, direction in bucket:
        if y0 <= y < y1:
            crossings.append((x0 + (y - y0) * inv_slope, direction))
    if not crossings:
        return []
    crossings.sort()
    spans = []
    winding = 0
    span_start = 0.0
    for x, direction in crossings:
        prev = winding
        winding += direction
        if prev == 0 and winding != 0:
            span_start = x
        elif prev != 0 and winding == 0:
            spans.append((span_start, x))
    return spans


def _square_span(y: float) -> list[tuple[float, float]]:
    """The same of the square with round corners."""
    if not 0 <= y <= SIDE:
        return []
    into = max(RADIUS - y, y - (SIDE - RADIUS), 0)
    inset = RADIUS - (RADIUS * RADIUS - into * into) ** 0.5
    return [(inset, SIDE - inset)]


def _cover(row: list[float], spans: list[tuple[float, float]], scale: float, offset: float, weight: float) -> None:
    """Adds to each pixel of `row` how much of it `spans` cover."""
    width = len(row)
    for left, right in spans:
        left, right = left * scale + offset, right * scale + offset
        for x in range(max(int(left), 0), min(int(right) + 1, width)):
            covered = min(right, x + 1) - max(left, x)
            if covered > 0:
                row[x] += covered * weight


def draw(size: int, fill: float = 1.0, rounded: bool = True) -> bytes:
    """The icon as `size` rows of RGBA, its square `fill` of the width."""
    scale = size * fill / SIDE
    offset = size * (1 - fill) / 2
    lines = 16 if size <= 64 else 8
    weight = 1 / lines
    bg_bytes = bytes(BACKGROUND)
    pixels = bytearray()
    for y in range(size):
        square = [0.0] * size if rounded else None
        layers = [[0.0] * size for _ in _SHAPES]
        for line in range(lines):
            at = (y + (line + 0.5) / lines - offset) / scale
            if square is not None:
                _cover(square, _square_span(at), scale, offset, weight)
            for layer, (shape, _) in zip(layers, _SHAPES):
                _cover(layer, _spans(shape, at), scale, offset, weight)
        for x in range(size):
            inside = min(square[x], 1.0) if square is not None else 1.0
            if inside <= 0.0:
                pixels += bg_bytes
                pixels.append(0)
                continue
            r, g, b = float(BACKGROUND[0]), float(BACKGROUND[1]), float(BACKGROUND[2])
            for layer, (_, (cr, cg, cb)) in zip(layers, _SHAPES):
                cov = min(layer[x], 1.0)
                if cov > 0.0:
                    r += (cr - r) * cov
                    g += (cg - g) * cov
                    b += (cb - b) * cov
            pixels.append(round(r))
            pixels.append(round(g))
            pixels.append(round(b))
            pixels.append(round(inside * 255))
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


def ico(sizes: list[int] = ICO_SIZES) -> bytes:
    # The largest is a PNG, as it is in Windows' own icons: a bitmap of it is
    # a quarter of a megabyte.
    images = [(size, png(size, draw(size)) if size >= 256 else _bitmap(size, draw(size))) for size in sizes]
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

    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIDE} {SIDE}">\n'
        f'  <rect width="{SIDE}" height="{SIDE}" rx="{RADIUS}" fill="{color(BACKGROUND)}"/>\n'
        f'  <path d="{STAR_PATH}" fill="{color(STAR_COLOR)}"/>\n'
        f'  <path d="{UPPER_WAVE_PATH}" fill="{color(UPPER_WAVE_COLOR)}"/>\n'
        f'  <path d="{LOWER_WAVE_PATH}" fill="{color(LOWER_WAVE_COLOR)}"/>\n'
        "</svg>\n"
    ).encode()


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

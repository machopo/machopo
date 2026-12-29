#!/usr/bin/env python3
"""machopo's icon, drawn in every form the platforms take it in:

    python3 scripts/icon.py          # draws resources/icon/ again

The icon is Google Noto Color Emoji's water wave (U+1F30A) centered on a
rounded square (`BACKGROUND` below). Change the shapes or colors here and run
this; the files it writes are committed, so a build needs nothing to draw with.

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

# Rounded square canvas (128x128, same 15/64 corner ratio as before) with a
# soft sky-blue backdrop so both the white foam and deep-blue wave outline stay
# legible on light and dark desktops.
SIDE = 128
RADIUS = 30
BACKGROUND = (0xDF, 0xF3, 0xFF)

# Google Noto Color Emoji water wave (2D/svg/emoji_u1f30a.svg), scaled and
# optically centered inside the rounded square.
WAVE_SCALE = 0.78
WAVE_TX = 14.18
WAVE_TY = 13.57

WAVE_GRADIENT_CENTER = (59.8514, -1.4049)
WAVE_GRADIENT_RADIUS = 113.7073
WAVE_GRADIENT_STOPS = [
    (0.4232, (0x45, 0xD6, 0xF0)),
    (0.5178, (0x41, 0xCD, 0xE9)),
    (0.6737, (0x37, 0xB4, 0xD7)),
    (0.8704, (0x27, 0x8B, 0xBA)),
    (1.0000, (0x1B, 0x6D, 0xA4)),
]
WAVE_OUTLINE_COLOR = (0x1B, 0x6D, 0xA4)
WAVE_FOAM_COLOR = (0xFF, 0xFF, 0xFF)

WAVE_BODY_PATH = (
    "M14.66,115.74c1.37,1.06,5.32-5.77,20.2-6.68c15.93-0.98,33.56,11.69,57.71,11.69"
    "c21.41,0,32.5-10.48,31.74-12.15c-0.51-1.11-8.96-3.15-18.68-8.2c-11.69-6.07-24-12.15-33.41-25.82"
    "c-6.03-8.75-10.33-18.83-4.4-26.73c5.92-7.9,20.96-4.25,20.96-4.25l-20.5-22.17L29.25,32.07"
    "L9.5,81.58l2.13,25.21L14.66,115.74z"
)
WAVE_OUTLINE_PATH = (
    "M59.26,36.11c0,0,4.77,1.52,11.16,4.85c10.63,5.55,17.07,14.28,23.64,14.82"
    "c6.82,0.55,10.31-3.38,8.82-11.58c-1.39-7.65-12.68-16.63-12.68-16.63s10.31,1.94,10.31-3.97"
    "c0-6.07-5.56-8.99-14.31-12c-5.83-2-21.51-6.44-42.53,1.52c-9.04,3.42-20.08,9.74-28.46,21.85"
    "C4.25,50.81,2.03,71.41,4.11,87.05c2.52,18.89,10.38,28.63,10.57,28.71"
    "c0.19,0.08,1.22-22.21,10.01-31.88c7.49-8.24,15.15-4.86,24.25-5.31"
    "c10.73-0.53,15.52-11.61,7.33-20.06c-7.03-7.26-18.68-6.61-18.68-6.61s3.86-1.54,11.19-2.2"
    "c8.42-0.77,10.08-5.66,10.68-7.49C60.79,38.17,59.26,36.11,59.26,36.11z"
)
WAVE_FOAM_PATH = (
    "M38.15,36.3c-0.56-3.3,9.16-6.28,19.34-4.68c15.84,2.49,28.38,16.94,33.7,19.05"
    "c7.84,3.12,10.6-3.29,6.67-10.23c-4.05-7.17-14.77-13.27-14.37-15.64"
    "c0.72-4.21,11.7,2.2,12.37-2.48c0.45-3.1-7.75-7.56-15.54-9.55"
    "c-6.27-1.6-19.44-3.57-37.64,4.36C19.02,27.46,8.79,48.01,7.1,69.54"
    "c-1.6,20.42,6.2,35.64,6.2,35.64s0.53-15.24,8.17-23.63c5.58-6.12,12.74-8.42,20.51-6.94"
    "c12.96,2.48,18.61-6.89,12.38-13.66c-4.08-4.43-9.31-5.81-14.72-5.99"
    "c-9.35-0.3-14.38,2.83-14.65,1.77c-0.4-1.61,4.67-5.34,11.1-8.02"
    "c8.46-3.52,18.67-1.11,20.27-8.19c0.78-3.45-1.17-5.34-6.75-5.75"
    "C42.56,34.26,38.19,36.54,38.15,36.3z"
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
_CURVE_STEPS = 24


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
    last_ctrl: tuple[float, float] | None = None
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
        if command in ("M", "m"):
            x, y = number(), number()
            if command == "m":
                x += cx
                y += cy
            cx, cy = sx, sy = x, y
            points.append((cx, cy))
            last_ctrl = None
            command = "L" if command == "M" else "l"
        elif command in ("L", "l"):
            x, y = number(), number()
            if command == "l":
                x += cx
                y += cy
            cx, cy = x, y
            points.append((cx, cy))
            last_ctrl = None
        elif command in ("C", "c"):
            x1, y1, x2, y2, x, y = number(), number(), number(), number(), number(), number()
            if command == "c":
                x1 += cx
                y1 += cy
                x2 += cx
                y2 += cy
                x += cx
                y += cy
            points.extend(_flatten_cubic((cx, cy), (x1, y1), (x2, y2), (x, y)))
            last_ctrl = (x2, y2)
            cx, cy = x, y
        elif command in ("S", "s"):
            x2, y2, x, y = number(), number(), number(), number()
            if command == "s":
                x2 += cx
                y2 += cy
                x += cx
                y += cy
            x1, y1 = (2.0 * cx - last_ctrl[0], 2.0 * cy - last_ctrl[1]) if last_ctrl is not None else (cx, cy)
            points.extend(_flatten_cubic((cx, cy), (x1, y1), (x2, y2), (x, y)))
            last_ctrl = (x2, y2)
            cx, cy = x, y
        elif command in ("Z", "z"):
            cx, cy = sx, sy
            last_ctrl = None
            command = ""
        else:
            raise ValueError(f"unsupported SVG path command: {command!r}")

    return [(x * WAVE_SCALE + WAVE_TX, y * WAVE_SCALE + WAVE_TY) for x, y in points]


# Edges binned by integer y-row so scanlines at 1024px stay fast without external libraries.
_Edge = tuple[float, float, float, float, int]


def _edge_buckets(points: list[tuple[float, float]]) -> tuple[float, float, list[list[_Edge]]]:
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


_WAVE_BODY = _edge_buckets(_parse_path(WAVE_BODY_PATH))
_WAVE_OUTLINE = _edge_buckets(_parse_path(WAVE_OUTLINE_PATH))
_WAVE_FOAM = _edge_buckets(_parse_path(WAVE_FOAM_PATH))


def _spans(shape: tuple[float, float, list[list[_Edge]]], y: float) -> list[tuple[float, float]]:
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


def _wave_body_color(wx: float, wy: float) -> tuple[float, float, float]:
    """Radial gradient from Noto's SVG, evaluated in the wave's local coordinates."""
    t = math.hypot(wx - WAVE_GRADIENT_CENTER[0], wy - WAVE_GRADIENT_CENTER[1]) / WAVE_GRADIENT_RADIUS
    if t <= WAVE_GRADIENT_STOPS[0][0]:
        return WAVE_GRADIENT_STOPS[0][1]
    for (t0, c0), (t1, c1) in zip(WAVE_GRADIENT_STOPS, WAVE_GRADIENT_STOPS[1:]):
        if t <= t1:
            frac = (t - t0) / (t1 - t0)
            return (c0[0] + (c1[0] - c0[0]) * frac, c0[1] + (c1[1] - c0[1]) * frac, c0[2] + (c1[2] - c0[2]) * frac)
    return WAVE_GRADIENT_STOPS[-1][1]


def draw(size: int, fill: float = 1.0) -> bytes:
    """The icon as `size` rows of RGBA, its square `fill` of the width."""
    scale = size * fill / SIDE
    offset = size * (1 - fill) / 2
    lines = 16 if size <= 64 else 8
    weight = 1 / lines
    bg_bytes = bytes(BACKGROUND)
    out_r, out_g, out_b = WAVE_OUTLINE_COLOR
    foam_r, foam_g, foam_b = WAVE_FOAM_COLOR
    pixels = bytearray()
    for y in range(size):
        square = [0.0] * size
        body = [0.0] * size
        outline = [0.0] * size
        foam = [0.0] * size
        for line in range(lines):
            at = (y + (line + 0.5) / lines - offset) / scale
            _cover(square, _square_span(at), scale, offset, weight)
            _cover(body, _spans(_WAVE_BODY, at), scale, offset, weight)
            _cover(outline, _spans(_WAVE_OUTLINE, at), scale, offset, weight)
            _cover(foam, _spans(_WAVE_FOAM, at), scale, offset, weight)
        wy = ((y + 0.5 - offset) / scale - WAVE_TY) / WAVE_SCALE
        for x in range(size):
            inside = min(square[x], 1.0)
            if inside <= 0.0:
                pixels += bg_bytes
                pixels.append(0)
                continue
            r, g, b = float(BACKGROUND[0]), float(BACKGROUND[1]), float(BACKGROUND[2])
            cov = min(body[x], 1.0)
            if cov > 0.0:
                wx = ((x + 0.5 - offset) / scale - WAVE_TX) / WAVE_SCALE
                gr, gg, gb = _wave_body_color(wx, wy)
                r += (gr - r) * cov
                g += (gg - g) * cov
                b += (gb - b) * cov
            cov = min(outline[x], 1.0)
            if cov > 0.0:
                r += (out_r - r) * cov
                g += (out_g - g) * cov
                b += (out_b - b) * cov
            cov = min(foam[x], 1.0)
            if cov > 0.0:
                r += (foam_r - r) * cov
                g += (foam_g - g) * cov
                b += (foam_b - b) * cov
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

    stops = "\n".join(f'      <stop offset="{off:g}" stop-color="{color(rgb)}"/>' for off, rgb in WAVE_GRADIENT_STOPS)
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIDE} {SIDE}">\n'
        "  <defs>\n"
        f'    <radialGradient id="wave" cx="{WAVE_GRADIENT_CENTER[0]:g}" cy="{WAVE_GRADIENT_CENTER[1]:g}" '
        f'r="{WAVE_GRADIENT_RADIUS:g}" gradientUnits="userSpaceOnUse">\n'
        f"{stops}\n"
        "    </radialGradient>\n"
        "  </defs>\n"
        f'  <rect width="{SIDE}" height="{SIDE}" rx="{RADIUS}" fill="{color(BACKGROUND)}"/>\n'
        f'  <g transform="translate({WAVE_TX:g} {WAVE_TY:g}) scale({WAVE_SCALE:g})">\n'
        f'    <path d="{WAVE_BODY_PATH}" fill="url(#wave)"/>\n'
        f'    <path d="{WAVE_OUTLINE_PATH}" fill="{color(WAVE_OUTLINE_COLOR)}"/>\n'
        f'    <path d="{WAVE_FOAM_PATH}" fill="{color(WAVE_FOAM_COLOR)}"/>\n'
        "  </g>\n"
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

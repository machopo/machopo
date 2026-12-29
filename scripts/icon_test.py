"""Tests of `icon.py`: that what is in `resources/icon/` is what it draws,
in the forms Windows and macOS read.

    python3 scripts/icon_test.py [-k NAME]
"""

from __future__ import annotations

import struct
import sys
import unittest
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import icon  # noqa: E402


def pixels(png: bytes) -> tuple[int, bytes]:
    """The width of a PNG that `icon.png` wrote, and its pixels."""
    size, at, data = 0, 8, b""
    while at < len(png):
        length, kind = struct.unpack(">I4s", png[at:at + 8])
        body = png[at + 8:at + 8 + length]
        if kind == b"IHDR":
            size = struct.unpack(">I", body[:4])[0]
        elif kind == b"IDAT":
            data += body
        at += length + 12
    rows, wide = zlib.decompress(data), size * 4 + 1
    return size, b"".join(rows[y * wide + 1:(y + 1) * wide] for y in range(size))


def ico_images(ico: bytes) -> dict[int, bytes]:
    count = struct.unpack("<HHH", ico[:6])[2]
    images = {}
    for index in range(count):
        width, height, _, _, planes, depth, size, at = struct.unpack("<BBBBHHII", ico[6 + index * 16:22 + index * 16])
        assert (planes, depth) == (1, 32) and width == height
        images[width or 256] = ico[at:at + size]
    return images


def icns_images(icns: bytes) -> dict[bytes, bytes]:
    assert icns[:4] == b"icns" and struct.unpack(">I", icns[4:8])[0] == len(icns)
    images, at = {}, 8
    while at < len(icns):
        kind, size = struct.unpack(">4sI", icns[at:at + 8])
        images[kind] = icns[at + 8:at + size]
        at += size
    return images


def at(drawn: bytes, size: int, x: int, y: int) -> tuple[int, ...]:
    return tuple(drawn[(y * size + x) * 4:(y * size + x) * 4 + 4])


class Drawing(unittest.TestCase):
    def test_what_is_where(self):
        drawn = icon.draw(64)
        self.assertEqual(at(drawn, 64, 0, 0)[3], 0, "the corner is clear")
        self.assertEqual(at(drawn, 64, 32, 4), (*icon.BACKGROUND, 255), "the rounded-square backdrop")
        self.assertEqual(at(drawn, 64, 26, 17), (*icon.WAVE_FOAM_COLOR, 255), "the wave's white foam crest")
        self.assertEqual(at(drawn, 64, 27, 11), (*icon.WAVE_OUTLINE_COLOR, 255), "the wave's dark-blue outline")
        self.assertEqual(at(drawn, 64, 32, 24), (*icon.WAVE_GRADIENT_STOPS[0][1], 255), "the bright cyan upper body")
        self.assertEqual(at(drawn, 64, 47, 49), (*icon.WAVE_GRADIENT_STOPS[-1][1], 255), "the deep-blue lower base")
        # Mid-body sits between the lightest and darkest radial-gradient stops.
        mid = at(drawn, 64, 30, 41)
        self.assertEqual(mid[3], 255)
        self.assertLess(icon.WAVE_GRADIENT_STOPS[-1][1][1], mid[1])
        self.assertLess(mid[1], icon.WAVE_GRADIENT_STOPS[0][1][1])

    def test_rounded_square_alpha_is_symmetric(self):
        drawn = icon.draw(32)
        for y in range(32):
            alphas = [at(drawn, 32, x, y)[3] for x in range(32)]
            self.assertEqual(alphas, alphas[::-1])
        for x in range(32):
            alphas = [at(drawn, 32, x, y)[3] for y in range(32)]
            self.assertEqual(alphas, alphas[::-1])

    def test_macs_margin(self):
        drawn = icon.draw(128, icon.MAC_FILL)
        self.assertEqual(at(drawn, 128, 64, 11)[3], 0)
        self.assertEqual(at(drawn, 128, 64, 14)[3], 255)

    def test_smooth_cubic_reflects_previous_control_point(self):
        smooth = icon._parse_path("M0,0 C10,20 30,40 50,50 S90,20 100,0")
        explicit = icon._parse_path("M0,0 C10,20 30,40 50,50 C70,60 90,20 100,0")
        self.assertEqual(smooth, explicit)

    def test_unsupported_svg_command_raises(self):
        with self.assertRaises(ValueError):
            icon._parse_path("M0,0 A10,10 0 0 0 10,10")


class Files(unittest.TestCase):
    """The committed files, and those it would write now, by their pixels:
    another zlib packs the same ones into other bytes."""

    def both(self, name: str) -> list[bytes]:
        return [(icon.FOLDER / name).read_bytes(), self.written[name]]

    @classmethod
    def setUpClass(cls) -> None:
        cls.written = icon.files()

    def test_svg(self):
        committed, written = self.both("machopo.svg")
        self.assertEqual(committed, written)
        text = committed.decode("utf-8")
        self.assertIn("radialGradient", text)
        self.assertIn(icon.WAVE_BODY_PATH, text)
        self.assertIn(icon.WAVE_OUTLINE_PATH, text)
        self.assertIn(icon.WAVE_FOAM_PATH, text)

    def test_png(self):
        for png in self.both("machopo.png"):
            self.assertEqual(pixels(png), (icon.LINUX_SIZE, icon.draw(icon.LINUX_SIZE)))

    def test_ico(self):
        for ico in self.both("machopo.ico"):
            images = ico_images(ico)
            self.assertEqual(sorted(images), icon.ICO_SIZES)
            self.assertEqual(pixels(images.pop(256)), (256, icon.draw(256)))
            for size, image in images.items():
                self.check_bitmap(size, image)

    def check_bitmap(self, size: int, image: bytes) -> None:
        header, width, height, _, depth = struct.unpack("<IiiHH", image[:16])
        self.assertEqual((header, width, height, depth), (40, size, size * 2, 32))
        self.assertEqual(len(image), 40 + size * size * 4 + (size + 31) // 32 * 4 * size)
        drawn = icon.draw(size)
        # From the bottom up, blue first: the wave is neither vertically
        # symmetric nor invariant under red/blue channel swaps.
        for y in range(size):
            for x in range(size):
                blue, green, red, alpha = image[40 + (y * size + x) * 4:44 + (y * size + x) * 4]
                self.assertEqual((red, green, blue, alpha), at(drawn, size, x, size - 1 - y))

    def test_icns(self):
        for icns in self.both("machopo.icns"):
            images = icns_images(icns)
            self.assertEqual(list(images), [kind for kind, _ in icon.ICNS_TYPES])
            for kind, size in icon.ICNS_TYPES:
                if size <= 256:
                    self.assertEqual(pixels(images[kind]), (size, icon.draw(size, icon.MAC_FILL)))
                else:
                    self.assertEqual(pixels(images[kind])[0], size)


if __name__ == "__main__":
    unittest.main()

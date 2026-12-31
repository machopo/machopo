"""Tests of `licenses.py`: that no crate is given out without the text of a
license machopo may be given out with.

    python3 scripts/licenses_test.py [-k NAME]
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import licenses  # noqa: E402


class Expressions(unittest.TestCase):
    def test_what_satisfies_one(self):
        for expression, expected in {
            "MIT": [{"MIT"}],
            "MIT OR Apache-2.0": [{"MIT"}, {"Apache-2.0"}],
            "MIT/Apache-2.0": [{"MIT"}, {"Apache-2.0"}],
            "Apache-2.0 WITH LLVM-exception OR MIT": [{"Apache-2.0 WITH LLVM-exception"}, {"MIT"}],
            "MIT AND ISC": [{"MIT", "ISC"}],
            "(MIT OR ISC) AND Zlib": [{"MIT", "Zlib"}, {"ISC", "Zlib"}],
            "Zlib OR MIT AND ISC": [{"Zlib"}, {"MIT", "ISC"}],
        }.items():
            with self.subTest(expression):
                self.assertCountEqual(licenses.choices(expression), expected)

    def test_what_is_none(self):
        for expression in ("", "MIT OR", "(MIT", "MIT ISC", "AND MIT", "MIT)"):
            with self.subTest(expression), self.assertRaises(ValueError):
                licenses.choices(expression)

    def test_the_first_that_is_allowed(self):
        self.assertEqual(licenses.chosen("GPL-2.0-only OR BSD-3-Clause"), {"BSD-3-Clause"})
        for expression in ("GPL-3.0-only", "MIT AND GPL-2.0-only"):
            with self.subTest(expression), self.assertRaisesRegex(ValueError, "not a license"):
                licenses.chosen(expression)


class Crates(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def crate(self, name: str, license: str | None, files: dict[str, str]) -> dict:
        folder = self.folder / name
        for file, text in files.items():
            (folder / file).parent.mkdir(parents=True, exist_ok=True)
            (folder / file).write_text(text, encoding="utf-8")
        folder.mkdir(exist_ok=True)
        return {"id": name, "name": name, "version": "1.2.3", "license": license, "authors": ["Someone"],
                "repository": f"https://example.org/{name}", "manifest_path": str(folder / "Cargo.toml"),
                "source": "registry+https://github.com/rust-lang/crates.io-index"}

    def test_its_own_text_and_that_of_the_c_in_it(self):
        entry = licenses.crate_entry(self.crate("has", "MIT", {
            "LICENSE-MIT": "the text", "c/COPYING": "the C's", "src/license.rs": "no license"}))
        self.assertIn("has 1.2.3\nLicense: MIT\nSource: https://example.org/has\n", entry)
        self.assertIn("https://crates.io/crates/has/1.2.3", entry)
        self.assertIn("--- LICENSE-MIT ---\n\nthe text", entry)
        self.assertIn("--- c/COPYING ---\n\nthe C's", entry)
        self.assertNotIn("no license", entry)

    def test_one_without_a_file_has_the_kept_text(self):
        """Its C's license isn't its own."""
        for files in ({}, {"c/LICENSE": "the C's"}):
            entry = licenses.crate_entry(self.crate(f"none{len(files)}", "MIT", files))
            self.assertIn("Copyright (c) Someone", entry)
            self.assertIn("Permission is hereby granted", entry)

    def test_what_is_not_taken(self):
        entry = licenses.crate_entry(self.crate("zstd-sys", "MIT", {
            "LICENSE": "ours", "zstd/LICENSE": "BSD", "zstd/COPYING": "GPL"}))
        self.assertIn("--- zstd/LICENSE ---", entry)
        self.assertNotIn("GPL", entry)

    def test_every_one_that_is_wrong_is_named(self):
        crates = [self.crate("fine", "MIT", {"LICENSE": "x"}), self.crate("silent", None, {"LICENSE": "x"}),
                  self.crate("gpl", "GPL-3.0-only", {"LICENSE": "x"}), self.crate("textless", "CC0-1.0", {})]
        with self.assertRaises(ValueError) as raised:
            licenses.crates(crates)
        said = str(raised.exception).splitlines()
        self.assertEqual([line.split(" ")[0] for line in said], ["silent", "gpl", "textless"])

    def test_what_is_linked(self):
        """Not what only builds or tests it, nor machopo's own."""
        def package(name: str, source: str | None) -> dict:
            return {"id": name, "name": name, "version": "1", "source": source}

        def deps(*names: tuple[str, str | None]) -> list[dict]:
            return [{"pkg": name, "dep_kinds": [{"kind": kind}]} for name, kind in names]

        metadata = {
            "packages": [package("shell", None), package("own", None), package("used", "r"), package("deep", "r"),
                         package("builds", "r"), package("tests", "r")],
            "resolve": {"nodes": [
                {"id": "shell", "deps": deps(("own", None), ("builds", "build"), ("tests", "dev"))},
                {"id": "own", "deps": deps(("used", None))}, {"id": "used", "deps": deps(("deep", None))},
                {"id": "deep", "deps": []}, {"id": "builds", "deps": []}, {"id": "tests", "deps": []}]}}
        self.assertEqual([package["name"] for package in licenses.linked(metadata, "shell")], ["deep", "used"])


class V8(unittest.TestCase):
    def test_the_kept_ones_are_this_v8s(self):
        text = licenses.v8()
        for part in ("icu", "perfetto", "v8-fdlibm"):
            self.assertIn(f"\n{part}\n", text)

    def test_another_v8(self):
        with mock.patch.object(licenses, "v8_version", lambda: "999.0.0"), \
                self.assertRaisesRegex(ValueError, "licenses.py v8"):
            licenses.v8()


class BundledAssets(unittest.TestCase):
    def test_write_bundles_own_and_font_licenses(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fake_meta = mock.Mock(stdout='{"packages": [{"id": "s", "name": "shell", "source": null}], '
                                         '"resolve": {"nodes": [{"id": "s", "deps": []}]}}')
            fake_sysroot = mock.Mock(stdout=str(folder))
            doc = folder / "share" / "doc" / "rust" / "COPYRIGHT-library.html"
            doc.parent.mkdir(parents=True)
            doc.write_text("rust stdlib", encoding="utf-8")
            out = folder / "out"
            with mock.patch.object(licenses.subprocess, "run", side_effect=[fake_meta, fake_sysroot]):
                licenses.write("x86_64-unknown-linux-gnu", out)
            self.assertIn("SIL OPEN FONT LICENSE", (out / "Lato-font.txt").read_text(encoding="utf-8"))
            self.assertFalse((out / "Noto-Emoji-icon.txt").exists())


if __name__ == "__main__":
    unittest.main()

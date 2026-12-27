"""Tests of `ci.py`'s forks: `patches` exports a fork's commits since its
upstream (`upstream_rev`), `patches --check` checks that those patches on that
commit give the pinned commit's files, and `fork` checks a fork out to work
on and patches it in, in small repositories made for each test (an
upstream, a fork of it, and a checkout of the fork).

    python3 scripts/ci_patches_test.py [-k NAME]
"""

from __future__ import annotations

import argparse
import contextlib
import importlib.util
import io
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

_spec = importlib.util.spec_from_file_location("machopo_ci_py", Path(__file__).resolve().parent / "ci.py")
ci = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = ci
_spec.loader.exec_module(ci)

# Whatever the machine's configuration (Windows' core.autocrlf=true among
# it): the repositories hold the bytes the tests write.
CONFIG = ["-c", "core.autocrlf=false", "-c", "user.name=Test", "-c", "user.email=test@example.com"]


def git(cwd: Path, *args: str) -> str:
    out = subprocess.run(["git", *CONFIG, *args], cwd=cwd, capture_output=True, text=True)
    if out.returncode != 0:
        raise AssertionError(f"git {' '.join(args)}: {out.stderr}")
    return out.stdout.strip()


def commit(repo: Path, files: dict[str, bytes], message: str) -> str:
    for name, data in files.items():
        (repo / name).parent.mkdir(parents=True, exist_ok=True)
        (repo / name).write_bytes(data)
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", message)
    return git(repo, "rev-parse", "HEAD")


def pin(rev: str, upstream_rev: str | None) -> ci.Pin:
    return ci.Pin("unused", rev, upstream_rev=upstream_rev)


class Patches(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        # The fork: upstream's commits, then the fork's own. A file with
        # CRLF line endings and a binary one: both must survive the patches.
        self.fork = self.root / "fork"
        self.fork.mkdir()
        git(self.fork, "init", "-q", "-b", "main")
        git(self.fork, "config", "core.autocrlf", "false")
        commit(self.fork, {"src/lib.rs": b"fn a() {}\n", "NOTES.txt": b"one\r\ntwo\r\n"}, "Upstream's first")
        self.base = commit(self.fork, {"src/lib.rs": b"fn a() {}\nfn b() {}\n"}, "Upstream's second")
        git(self.fork, "switch", "-q", "-c", "machopo")
        commit(self.fork, {"src/lib.rs": b"fn a() {}\nfn b() { /* machopo: */ }\n"}, "Change b")
        commit(self.fork, {"NOTES.txt": b"one\r\ntwo\r\nthree\r\n", "font.bin": bytes(range(256))}, "Add a font")
        self.head = commit(self.fork, {"README.machopo.md": b"# The fork\n"}, "Add README.machopo.md")
        self.patches = self.root / "patches"

    def problems(self, path: Path, rev: str, upstream_rev: str | None = None) -> list[str]:
        return ci.patch_problems("fork", path, pin(rev, upstream_rev or self.base), self.patches)

    def test_exported_patches_give_the_fork(self) -> None:
        files = ci.export_patches(self.fork, self.base, self.head, self.patches)
        self.assertEqual(
            [file.name for file in files],
            ["0001-Change-b.patch", "0002-Add-a-font.patch", "0003-Add-README.machopo.md.patch"],
        )
        first = files[0].read_text(encoding="utf-8")
        self.assertTrue(first.startswith("From 0000000000000000000000000000000000000000 "), first)
        self.assertIn("Subject: [PATCH] Change b", first)
        self.assertNotIn("\n-- \n", first)  # no signature
        self.assertIn(b"\r\n", files[1].read_bytes())  # the CRLF file's lines, as they are
        self.assertIn(b"GIT binary patch", files[1].read_bytes())
        # Whole blob ids, the same in a shallow checkout and a whole one.
        self.assertRegex(first, re.compile(r"^index [0-9a-f]{40}\.\.[0-9a-f]{40} ", re.M))
        self.assertEqual(self.problems(self.fork, self.head), [])

    def test_exporting_again_writes_the_same_bytes(self) -> None:
        first = [file.read_bytes() for file in ci.export_patches(self.fork, self.base, self.head, self.patches)]
        again = [file.read_bytes() for file in ci.export_patches(self.fork, self.base, self.head, self.patches)]
        self.assertEqual(first, again)

    def test_exporting_replaces_the_old_patches(self) -> None:
        self.patches.mkdir()
        (self.patches / "0009-Gone.patch").write_text("old", encoding="utf-8")
        files = ci.export_patches(self.fork, self.base, self.head, self.patches)
        self.assertEqual(len(files), 3)
        self.assertFalse((self.patches / "0009-Gone.patch").exists())

    def test_a_commit_not_exported_is_told(self) -> None:
        ci.export_patches(self.fork, self.base, self.head, self.patches)
        newer = commit(self.fork, {"src/lib.rs": b"fn a() {}\nfn b() {}\nfn c() {}\n"}, "Add c")
        problems = self.problems(self.fork, newer)
        self.assertEqual(len(problems), 1)
        self.assertIn("src/lib.rs", problems[0])
        self.assertIn("ci.py patches fork", problems[0])

    def test_a_patch_changed_by_hand_is_told(self) -> None:
        files = ci.export_patches(self.fork, self.base, self.head, self.patches)
        files[2].unlink()
        problems = self.problems(self.fork, self.head)
        self.assertEqual(len(problems), 1)
        self.assertIn("README.machopo.md", problems[0])

    def test_a_patch_that_doesnt_apply_is_named(self) -> None:
        files = ci.export_patches(self.fork, self.base, self.head, self.patches)
        files[0].write_bytes(files[0].read_bytes().replace(b"+fn b() { /* machopo: */ }", b"+fn b() { /* other */ }"))
        files[1].unlink()
        (self.patches / "0004-Broken.patch").write_bytes(files[0].read_bytes())
        problems = self.problems(self.fork, self.head)
        self.assertEqual(len(problems), 1)
        self.assertIn("0004-Broken.patch doesn't apply", problems[0])

    def test_the_checks_index_and_files_stay_as_they_are(self) -> None:
        ci.export_patches(self.fork, self.base, self.head, self.patches)
        (self.fork / "src" / "lib.rs").write_bytes(b"staged\n")
        git(self.fork, "add", "src/lib.rs")
        (self.fork / "src" / "lib.rs").write_bytes(b"work of its own\n")
        self.assertEqual(self.problems(self.fork, self.head), [])
        self.assertEqual((self.fork / "src" / "lib.rs").read_bytes(), b"work of its own\n")
        self.assertEqual(git(self.fork, "status", "--porcelain"), "MM src/lib.rs")
        self.assertEqual(git(self.fork, "show", ":src/lib.rs"), "staged")

    def test_no_patches_is_upstream_itself(self) -> None:
        self.assertEqual(self.problems(self.fork, self.base), [])
        self.assertEqual(len(self.problems(self.fork, self.head)), 1)

    def test_patches_without_an_upstream_rev_are_told(self) -> None:
        ci.export_patches(self.fork, self.base, self.head, self.patches)
        problems = ci.patch_problems("fork", self.fork, pin(self.head, None), self.patches)
        self.assertEqual(len(problems), 1)
        self.assertIn("no upstream_rev", problems[0])
        self.assertEqual(ci.patch_problems("fork", self.fork, pin(self.head, None), self.root / "none"), [])

    def test_a_shallow_checkout_fetches_upstream_rev(self) -> None:
        ci.export_patches(self.fork, self.base, self.head, self.patches)
        checkout = self.root / "checkout"
        git(self.root, "clone", "-q", "--depth", "1", "--branch", "machopo", self.fork.as_uri(), str(checkout))
        self.assertFalse(ci.has_commit(checkout, self.base))
        self.assertEqual(self.problems(checkout, self.head), [])
        self.assertTrue(ci.has_commit(checkout, self.base))
        self.assertEqual(git(checkout, "rev-parse", "--is-shallow-repository"), "true")
        # Only the commit, not upstream's history before it.
        self.assertFalse(ci.has_commit(checkout, f"{self.base}^"))

    def test_a_shallow_checkout_is_deepened_to_export(self) -> None:
        checkout = self.root / "checkout"
        git(self.root, "clone", "-q", "--depth", "1", "--branch", "machopo", self.fork.as_uri(), str(checkout))
        ci.fetch_commit(checkout, self.base)
        self.assertEqual(len(ci.export_patches(checkout, self.base, self.head, self.patches)), 3)
        self.assertEqual(self.problems(self.fork, self.head), [])

    def test_a_fork_not_on_upstream_rev_isnt_exported(self) -> None:
        git(self.fork, "switch", "-q", "--orphan", "elsewhere")
        other = commit(self.fork, {"other.txt": b"other\n"}, "Elsewhere")
        with self.assertRaises(SystemExit) as raised:
            ci.export_patches(self.fork, self.base, other, self.patches)
        self.assertIn("doesn't descend from upstream_rev", str(raised.exception))
        self.assertFalse(self.patches.exists())


class Commands(unittest.TestCase):
    """`ci.py patches` (export and `--check`) and `ci.py third-party` on a fork
    checked out in `third_party/`, as Cargo.toml would pin it."""

    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(scratch.cleanup)
        root = Path(scratch.name)
        self.third_party = root / "third_party"
        self.fork = self.third_party / "fork"
        self.fork.mkdir(parents=True)
        git(self.fork, "init", "-q", "-b", "main")
        git(self.fork, "config", "core.autocrlf", "false")
        self.base = commit(self.fork, {"src/lib.rs": b"fn a() {}\n"}, "Upstream's")
        self.head = commit(self.fork, {"src/lib.rs": b"fn a() { /* machopo: */ }\n"}, "Change a")
        self.patches = root / "patches"
        values = {
            "THIRD_PARTY": self.third_party,
            "PATCHES": self.patches,
            "PARENT_CONFIG": root / ".cargo" / "config.toml",
            "third_party_pins": lambda: {},
        }
        for name, value in values.items():
            patcher = mock.patch.object(ci, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def pins(self, rev: str) -> mock._patch:
        return mock.patch.object(ci, "fork_pins", return_value={"fork": pin(rev, self.base)})

    def run_command(self, command, **args) -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = command(argparse.Namespace(**args))
        return code, out.getvalue()

    def test_patches_exports_at_the_pinned_commit(self) -> None:
        with self.pins(self.head):
            code, out = self.run_command(ci.cmd_patches, name="fork", check=False)
        self.assertEqual(code, 0, out)
        self.assertEqual([file.name for file in ci.patch_files(self.patches / "fork")], ["0001-Change-a.patch"])
        self.assertIn("1 patch in", out)

    def test_patches_wants_the_checkout_at_the_pin(self) -> None:
        with self.pins(self.base):
            code, out = self.run_command(ci.cmd_patches, name="fork", check=False)
        self.assertEqual(code, 1)
        self.assertIn("move the pin", out)
        self.assertFalse((self.patches / "fork").exists())

    def test_patches_without_name_or_check_is_told(self) -> None:
        with self.pins(self.head):
            code, out = self.run_command(ci.cmd_patches, name=None, check=False)
        self.assertEqual(code, 1)
        self.assertIn("--check", out)

    def test_patches_check_verifies_the_patches(self) -> None:
        with self.pins(self.head):
            self.assertEqual(self.run_command(ci.cmd_patches, name="fork", check=False)[0], 0)
            code, out = self.run_command(ci.cmd_patches, name=None, check=True)
            self.assertEqual(code, 0, out)
            self.assertIn("match", out)
            code, out = self.run_command(ci.cmd_patches, name="fork", check=True)
            self.assertEqual(code, 0, out)
            code, out = self.run_command(ci.cmd_patches, name="other", check=True)
            self.assertEqual(code, 1)
            self.assertIn("not a fork", out)
        newer = commit(self.fork, {"src/lib.rs": b"fn a() { /* newer */ }\n"}, "Change a again")
        with self.pins(newer):
            code, out = self.run_command(ci.cmd_patches, name=None, check=True)
        self.assertEqual(code, 1)
        self.assertIn("ci.py patches fork", out)

    def test_third_party_does_not_check_fork_patches(self) -> None:
        newer = commit(self.fork, {"src/lib.rs": b"fn a() { /* unexported */ }\n"}, "Unexported")
        with self.pins(newer):
            code, out = self.run_command(ci.cmd_third_party)
        self.assertEqual(code, 0, out)
        self.assertEqual(out.strip(), "third_party matches third_party.toml")


class Forks(unittest.TestCase):
    """`ci.py fork` and the checks of a fork's patches with no checkout of
    it: a fork with a `machopo` branch stands for the one on GitHub."""

    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.remote = self.root / "remote"
        self.remote.mkdir()
        git(self.remote, "init", "-q", "-b", "main")
        git(self.remote, "config", "core.autocrlf", "false")
        self.base = commit(self.remote, {"src/lib.rs": b"fn a() {}\n", "sub/lib.rs": b"\n"}, "Upstream's")
        git(self.remote, "switch", "-q", "-c", "machopo")
        self.head = commit(self.remote, {"src/lib.rs": b"fn a() { /* machopo: */ }\n"}, "Change a")
        self.url = self.remote.as_uri()
        self.third_party = self.root / "third_party"
        self.config = self.root / ".cargo" / "config.toml"
        self.patches = self.root / "patches"
        values = {
            "THIRD_PARTY": self.third_party,
            "PATCHES": self.patches,
            "PARENT_CONFIG": self.config,
            "FORKS": {"fork": ci.Fork("fork", {"fork": ".", "fork-sub": "sub"})},
            "third_party_pins": lambda: {},
        }
        for name, value in values.items():
            patcher = mock.patch.object(ci, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def pins(self, rev: str, upstream_rev: str | None = None) -> mock._patch:
        return mock.patch.object(ci, "fork_pins", return_value={"fork": ci.Pin(self.url, rev, upstream_rev=upstream_rev)})

    def fork(self, rev: str, off: bool = False, name: str | None = "fork") -> tuple[int, str]:
        out = io.StringIO()
        with self.pins(rev), contextlib.redirect_stdout(out):
            code = ci.cmd_fork(argparse.Namespace(name=name, off=off))
        return code, out.getvalue()

    def test_pins_are_cargo_tomls(self) -> None:
        manifest = self.root / "Cargo.toml"
        rev = f'git = "{self.url}", rev = "{self.head}"'
        manifest.write_text(
            f"[workspace.dependencies]\nfork = {{ {rev}, features = [] }}\nfork-sub = {{ {rev} }}\n", encoding="utf-8"
        )
        pins = ci.fork_pins(manifest)
        self.assertEqual((pins["fork"].repository, pins["fork"].ref), (self.url, self.head))
        manifest.write_text(
            f'[workspace.dependencies]\nfork = {{ {rev} }}\nfork-sub = {{ git = "{self.url}", rev = "{self.base}" }}\n',
            encoding="utf-8",
        )
        with self.assertRaises(SystemExit) as raised:
            ci.fork_pins(manifest)
        self.assertIn("one `git` and one `rev`", str(raised.exception))

    def test_patches_are_checked_with_no_checkout(self) -> None:
        ci.export_patches(self.remote, self.base, self.head, self.patches / "fork")
        seen_paths: list[Path] = []
        real_patch_problems = ci.patch_problems

        def inspect_repo(name: str, path: Path, fork_pin: ci.Pin, directory: Path) -> list[str]:
            seen_paths.append(path)
            self.assertEqual(git(path, "rev-parse", "--is-bare-repository"), "true")
            # The two commits alone, not the history between or before.
            self.assertEqual(git(path, "rev-parse", "--is-shallow-repository"), "true")
            return real_patch_problems(name, path, fork_pin, directory)

        with mock.patch.object(ci, "patch_problems", side_effect=inspect_repo):
            problems = ci.fork_patch_problems("fork", ci.Pin(self.url, self.head, upstream_rev=self.base))
        self.assertEqual(problems, [])
        self.assertEqual(len(seen_paths), 1)
        # Scratch bare repo is cleaned up and never placed under target/.
        self.assertFalse(seen_paths[0].exists())
        self.assertFalse((self.root / "machopo" / "target").exists())
        self.assertFalse((self.third_party / "fork").exists())
        newer = commit(self.remote, {"src/lib.rs": b"fn a() { /* newer */ }\n"}, "Change a again")
        problems = ci.fork_patch_problems("fork", ci.Pin(self.url, newer, upstream_rev=self.base))
        self.assertEqual(len(problems), 1)
        self.assertIn("ci.py patches fork", problems[0])
        # Same ref as upstream_rev with no patches also checks cleanly.
        for file in ci.patch_files(self.patches / "fork"):
            file.unlink()
        self.assertEqual(ci.fork_patch_problems("fork", ci.Pin(self.url, self.base, upstream_rev=self.base)), [])

    def test_a_fork_with_no_patches_isnt_fetched(self) -> None:
        with mock.patch.object(ci, "git", side_effect=AssertionError("git should not be called")):
            self.assertEqual(ci.fork_patch_problems("fork", ci.Pin(self.url, self.head)), [])

    def test_fork_checks_out_and_patches_in(self) -> None:
        self.config.parent.mkdir()
        elise = '[patch.crates-io]\nelise = { path = "third_party/elise/crates/elise" }\n'
        self.config.write_text(elise, encoding="utf-8")
        code, out = self.fork(self.head)
        self.assertEqual(code, 0, out)
        checkout = self.third_party / "fork"
        self.assertEqual(git(checkout, "rev-parse", "HEAD"), self.head)
        self.assertEqual(git(checkout, "branch", "--show-current"), "machopo")
        self.assertEqual(git(checkout, "rev-parse", "--is-shallow-repository"), "false")
        import tomllib

        config = tomllib.loads(self.config.read_text(encoding="utf-8"))
        self.assertEqual(
            config["patch"][self.url],
            {"fork": {"path": "third_party/fork"}, "fork-sub": {"path": "third_party/fork/sub"}},
        )
        self.assertIn("elise", config["patch"]["crates-io"])
        self.assertEqual(ci.patched_forks(), ["fork"])
        # Again: one patch, the checkout as it is.
        self.assertEqual(self.fork(self.head)[0], 0)
        self.assertEqual(self.config.read_text(encoding="utf-8").count("[patch."), 2)
        code, out = self.fork(self.head, off=True)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.config.read_text(encoding="utf-8"), elise)
        self.assertEqual(ci.patched_forks(), [])
        self.assertTrue(checkout.exists())

    def test_off_takes_out_a_config_it_alone_made(self) -> None:
        self.assertEqual(self.fork(self.head)[0], 0)
        self.assertEqual(self.fork(self.head, off=True)[0], 0)
        self.assertFalse(self.config.exists())
        self.assertIn("not patched in", self.fork(self.head, off=True)[1])

    def test_a_branch_past_the_pin_is_checked_out_at_the_pin(self) -> None:
        older = self.head
        commit(self.remote, {"src/lib.rs": b"fn a() { /* not pinned yet */ }\n"}, "Change a again")
        code, out = self.fork(older)
        self.assertEqual(code, 0, out)
        self.assertEqual(git(self.third_party / "fork", "rev-parse", "HEAD"), older)
        self.assertIn("past", out)

    def test_an_existing_shallow_checkout_is_fetched_whole_and_left_where_it_is(self) -> None:
        self.third_party.mkdir()
        git(self.third_party, "clone", "-q", "--depth", "1", "--branch", "machopo", self.url, "fork")
        checkout = self.third_party / "fork"
        mine = commit(checkout, {"src/lib.rs": b"work of my own\n"}, "Mine")
        code, out = self.fork(self.head)
        self.assertEqual(code, 0, out)
        self.assertEqual(git(checkout, "rev-parse", "--is-shallow-repository"), "false")
        self.assertEqual(git(checkout, "rev-parse", "HEAD"), mine)
        self.assertIn("1 commit past", out)

    def test_a_patch_of_the_fork_written_by_hand_is_left(self) -> None:
        self.config.parent.mkdir()
        by_hand = f'[patch."{self.url}"]\nfork = {{ path = "elsewhere" }}\n'
        self.config.write_text(by_hand, encoding="utf-8")
        code, out = self.fork(self.head)
        self.assertEqual(code, 1)
        self.assertIn("wouldn't be TOML", out)
        self.assertEqual(self.config.read_text(encoding="utf-8"), by_hand)

    def test_the_list_and_third_party_name_what_is_patched_in(self) -> None:
        self.assertIn("fork: from Cargo.toml", self.fork(self.head, name=None)[1])
        self.assertEqual(self.fork(self.head)[0], 0)
        self.assertIn("fork: patched in", self.fork(self.head, name=None)[1])
        out = io.StringIO()
        with self.pins(self.head), contextlib.redirect_stdout(out):
            self.assertEqual(ci.cmd_third_party(argparse.Namespace()), 0)
        self.assertIn("checkouts in", out.getvalue())

    def test_a_checkout_behind_the_pin_is_told(self) -> None:
        self.third_party.mkdir()
        git(self.third_party, "clone", "-q", "--branch", "machopo", self.url, "fork")
        git(self.third_party / "fork", "checkout", "-q", "--detach", self.base)
        code, out = self.fork(self.head)
        self.assertEqual(code, 0, out)
        self.assertIn("1 commit behind", out)

    def test_the_submodules_the_tests_need_are_checked_out(self) -> None:
        data = self.root / "data"
        data.mkdir()
        git(data, "init", "-q", "-b", "main")
        commit(data, {"case.wast": b"(module)\n"}, "A case")
        # A local submodule's clone is refused unless allowed (git 2.38).
        allow = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "protocol.file.allow", "GIT_CONFIG_VALUE_0": "always"}
        forks = {"fork": ci.Fork("fork", {"fork": "."}, ["tests/data"])}
        with mock.patch.dict(ci.os.environ, allow), mock.patch.object(ci, "FORKS", forks):
            git(self.remote, "submodule", "add", "-q", data.as_uri(), "tests/data")
            git(self.remote, "config", "-f", ".gitmodules", "submodule.tests/data.update", "none")
            head = commit(self.remote, {}, "Add the test data, as update = none")
            code, out = self.fork(head)
        self.assertEqual(code, 0, out)
        self.assertTrue((self.third_party / "fork" / "tests" / "data" / "case.wast").exists())

    def crate_commit(self, message: str) -> str:
        """A crate commit of the fork's `machopo` head, as the fork's
        workflow makes one: only the crate's files and the release's tag,
        on a branch of its own."""
        git(self.remote, "switch", "-q", "--orphan", "machopo-crate")
        crate = commit(self.remote, {"machopo-prebuilt-tag": b"machopo-v1-1\n"}, message)
        git(self.remote, "switch", "-q", "-f", "machopo")
        return crate

    def test_a_fork_pinned_by_a_crate_commit_is_worked_on_at_its_source(self) -> None:
        crate = self.crate_commit(f"Crate of it\n\nSource: {self.head}\nPrebuilt: machopo-v1-1\n")
        commit(self.remote, {"src/lib.rs": b"fn a() { /* not pinned yet */ }\n"}, "Change a again")
        forks = {"fork": ci.Fork("fork", {"fork": "."}, crate_commits=True)}
        with mock.patch.object(ci, "FORKS", forks):
            code, out = self.fork(crate)
            self.assertEqual(code, 0, out)
            self.assertEqual(git(self.third_party / "fork", "rev-parse", "HEAD"), self.head)
            self.assertIn("RUSTY_V8_MIRROR_TAG=machopo-v1-1", out)
            self.assertIn(f"at {self.head[:12]}, which Cargo.toml pins", self.fork(crate, name=None)[1])

    def test_a_crate_commit_that_names_no_source_is_told(self) -> None:
        crate = self.crate_commit("Crate of it\n")
        forks = {"fork": ci.Fork("fork", {"fork": "."}, crate_commits=True)}
        with mock.patch.object(ci, "FORKS", forks), self.assertRaises(SystemExit) as raised:
            self.fork(crate)
        self.assertIn("no `Source:`", str(raised.exception))

    def test_all_submodules_are_checked_out_for_a_fork_that_needs_them(self) -> None:
        data = self.root / "data"
        data.mkdir()
        git(data, "init", "-q", "-b", "main")
        commit(data, {"case.wast": b"(module)\n"}, "A case")
        allow = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "protocol.file.allow", "GIT_CONFIG_VALUE_0": "always"}
        forks = {"fork": ci.Fork("fork", {"fork": "."}, all_submodules=True)}
        with mock.patch.dict(ci.os.environ, allow), mock.patch.object(ci, "FORKS", forks):
            git(self.remote, "submodule", "add", "-q", data.as_uri(), "deps/data")
            git(self.remote, "submodule", "add", "-q", data.as_uri(), "deps/windows")
            git(self.remote, "config", "-f", ".gitmodules", "submodule.deps/windows.update", "none")
            head = commit(self.remote, {}, "Add a dependency, and one only Windows needs")
            code, out = self.fork(head)
            self.assertEqual(code, 0, out)
            self.assertIn("checking out its submodules", out)
            checkout = self.third_party / "fork"
            self.assertTrue((checkout / "deps" / "data" / "case.wast").exists())
            self.assertFalse((checkout / "deps" / "windows" / "case.wast").exists())
            # Nothing left to check out, the one left out included.
            self.assertEqual(ci.missing_submodules(checkout), [])
            self.assertNotIn("checking out its submodules", self.fork(head)[1])

    def test_v8_is_built_from_the_checkout_patched_in_only(self) -> None:
        out = io.StringIO()
        # Nothing is built, whatever it decides.
        build = mock.Mock(side_effect=AssertionError("it built V8"))
        with mock.patch.object(ci.subprocess, "run", build), contextlib.redirect_stdout(out):
            code = ci.cmd_v8(argparse.Namespace(profile="both", check=False))
        self.assertEqual(code, 1)
        self.assertIn("ci.py fork rusty_v8", out.getvalue())

    def test_an_unknown_fork_is_told(self) -> None:
        code, out = self.fork(self.head, name="other")
        self.assertEqual(code, 1)
        self.assertIn("not a fork", out)


class Pins(unittest.TestCase):
    """The repo's own pins: Cargo.toml's for the forks it fetches,
    third_party.toml's for the rest."""

    def test_the_forks_are_cargos(self) -> None:
        pins = ci.fork_pins()
        self.assertEqual(sorted(pins), sorted(ci.FORKS))
        for name, fork_pin in pins.items():
            self.assertEqual(fork_pin.repository, f"https://github.com/wusyong/{name}")
            self.assertRegex(fork_pin.ref, r"^[0-9a-f]{40}$")
        self.assertTrue(pins["taffy"].upstream_rev)
        self.assertEqual(ci.FORKS["wasmtime"].submodules, ["tests/spec_testsuite", "tests/component-model"])
        self.assertTrue(ci.FORKS["rusty_v8"].crate_commits)
        self.assertFalse(set(ci.FORKS) & set(ci.third_party_pins()))
        self.assertIn("wpt", ci.third_party_pins())


def make_tar_gz(files: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    return buf.getvalue()


class FakeResponse:
    def __init__(self, data: bytes) -> None:
        self._data = data

    def __enter__(self) -> FakeResponse:
        return self

    def __exit__(self, *_exc) -> None:
        return None

    def read(self) -> bytes:
        return self._data


class SyncArchive(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(scratch.cleanup)
        self.dest = Path(scratch.name) / "blink_perf"
        self.pin = ci.Pin("https://example.test/repo", "a" * 40, archive="dir")

    def http_error(self, code: int) -> urllib.error.HTTPError:
        return urllib.error.HTTPError("https://example.test", code, "err", {}, None)

    def test_retries_503_and_429_with_exponential_backoff_and_jitter(self) -> None:
        archive = make_tar_gz({"hello.txt": b"ok\n"})
        responses = [
            self.http_error(503),
            self.http_error(429),
            self.http_error(503),
            FakeResponse(archive),
        ]
        sleeps: list[float] = []
        out = io.StringIO()
        with (
            mock.patch.object(ci.urllib.request, "urlopen", side_effect=responses),
            mock.patch.object(ci.random, "uniform", side_effect=[0.6, 1.2, 0.8]),
            mock.patch.object(ci.time, "sleep", side_effect=sleeps.append),
            contextlib.redirect_stdout(out),
        ):
            problems = ci.sync_archive("blink_perf", self.dest, self.pin)
        self.assertEqual(problems, [])
        self.assertEqual((self.dest / "hello.txt").read_bytes(), b"ok\n")
        self.assertEqual((self.dest / ci.ARCHIVE_REV).read_text(encoding="utf-8"), self.pin.ref + "\n")
        base = ci.ARCHIVE_RETRY_SECONDS
        self.assertEqual(sleeps, [base * 0.6, base * 2 * 1.2, base * 4 * 0.8])

    def test_does_not_retry_404(self) -> None:
        sleeps: list[float] = []
        out = io.StringIO()
        with (
            mock.patch.object(ci.urllib.request, "urlopen", side_effect=self.http_error(404)),
            mock.patch.object(ci.time, "sleep", side_effect=sleeps.append),
            contextlib.redirect_stdout(out),
        ):
            problems = ci.sync_archive("blink_perf", self.dest, self.pin)
        self.assertEqual(len(problems), 1)
        self.assertIn("404", problems[0])
        self.assertEqual(sleeps, [])

    def test_gives_up_after_archive_attempts(self) -> None:
        sleeps: list[float] = []
        out = io.StringIO()
        with (
            mock.patch.object(
                ci.urllib.request,
                "urlopen",
                side_effect=[self.http_error(503) for _ in range(ci.ARCHIVE_ATTEMPTS)],
            ),
            mock.patch.object(ci.random, "uniform", return_value=1.0),
            mock.patch.object(ci.time, "sleep", side_effect=sleeps.append),
            contextlib.redirect_stdout(out),
        ):
            problems = ci.sync_archive("blink_perf", self.dest, self.pin)
        self.assertEqual(len(problems), 1)
        self.assertIn(f"in {ci.ARCHIVE_ATTEMPTS} tries", problems[0])
        expected = [ci.ARCHIVE_RETRY_SECONDS * (2**i) for i in range(ci.ARCHIVE_ATTEMPTS - 1)]
        self.assertEqual(sleeps, expected)


if __name__ == "__main__":
    unittest.main()

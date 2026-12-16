"""Tests of `sanity.py boundary`'s process-boundary rule checks, and of
`sanity.py tla`'s models' fingerprints of the protocols they describe, in
small synthetic workspaces.

    python3 scripts/sanity_boundary_test.py [-k NAME]
"""

from __future__ import annotations

import importlib.util
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

_spec = importlib.util.spec_from_file_location("machopo_sanity_py", Path(__file__).resolve().parent / "sanity.py")
sanity = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = sanity
_spec.loader.exec_module(sanity)


class ProtocolWireLen(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.write(
            "crates/protocol/src/msg.rs",
            """\
            #[derive(Debug, Serialize, Deserialize, MaxWireLen)]
            #[wire_len(check_message_limit)]
            pub enum RootMsg {
                Fixed(u32),
                Legacy {
                    #[wire_len(legacy_unbounded)]
                    url: String,
                },
            }

            #[cfg(test)]
            mod tests {
                #[derive(Serialize)]
                struct TestOnly {
                    #[wire_len(legacy_unbounded)]
                    s: String,
                }
            }
            """,
        )

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(textwrap.dedent(text), encoding="utf-8", newline="\n")

    def problems(
        self,
        *,
        legacy_counts=None,
        manual_impls=None,
        no_mwl_allowed=None,
        bounded_wire_inner=None,
        root_limits=None,
    ) -> list[str]:
        return sanity.protocol_wire_len_problems(
            self.root,
            legacy_counts={"crates/protocol/src/msg.rs": 1} if legacy_counts is None else legacy_counts,
            manual_impls={} if manual_impls is None else manual_impls,
            no_mwl_allowed={} if no_mwl_allowed is None else no_mwl_allowed,
            bounded_wire_inner={} if bounded_wire_inner is None else bounded_wire_inner,
            root_limits={"crates/protocol/src/msg.rs": ("RootMsg",)} if root_limits is None else root_limits,
        )

    def test_valid_protocol_passes_and_ignores_cfg_test(self) -> None:
        self.assertEqual(self.problems(), [])

    def test_new_legacy_unbounded_is_rejected(self) -> None:
        self.write(
            "crates/protocol/src/msg.rs",
            """\
            #[derive(Debug, Serialize, Deserialize, MaxWireLen)]
            #[wire_len(check_message_limit)]
            pub enum RootMsg {
                Legacy {
                    #[wire_len(legacy_unbounded)]
                    url: String,
                    #[wire_len(legacy_unbounded)]
                    extra: String,
                },
            }
            """,
        )
        probs = self.problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("has 2 `#[wire_len(legacy_unbounded)]`", probs[0])

    def test_stale_legacy_unbounded_count_fails_ratchet(self) -> None:
        self.write(
            "crates/protocol/src/msg.rs",
            """\
            #[derive(Debug, Serialize, Deserialize, MaxWireLen)]
            #[wire_len(check_message_limit)]
            pub enum RootMsg {
                Fixed(u32),
            }
            """,
        )
        probs = self.problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("dropped to 0 (listed 1)", probs[0])

    def test_deleted_legacy_file_fails_ratchet(self) -> None:
        probs = self.problems(
            legacy_counts={
                "crates/protocol/src/msg.rs": 1,
                "crates/protocol/src/gone.rs": 2,
            }
        )
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("crates/protocol/src/gone.rs", probs[0])

    def test_serialize_without_max_wire_len_is_rejected(self) -> None:
        self.write(
            "crates/protocol/src/extra.rs",
            """\
            #[derive(
                Debug,
                Serialize,
                Deserialize,
            )]
            pub struct UncheckedMsg {
                pub x: u32,
            }
            """,
        )
        probs = self.problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("`UncheckedMsg` derives `Serialize` without `MaxWireLen`", probs[0])

    def test_missing_check_message_limit_on_root_fails(self) -> None:
        self.write(
            "crates/protocol/src/msg.rs",
            """\
            #[derive(Debug, Serialize, Deserialize, MaxWireLen)]
            pub enum RootMsg {
                Legacy {
                    #[wire_len(legacy_unbounded)]
                    url: String,
                },
            }
            """,
        )
        probs = self.problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("missing `#[wire_len(check_message_limit)]`", probs[0])

    def test_manual_max_wire_len_requires_registration(self) -> None:
        self.write(
            "crates/protocol/src/extra.rs",
            """\
            #[derive(Debug, Serialize, Deserialize)]
            pub struct Custom(u32);
            impl MaxWireLen for Custom {
                const MAX_WIRE_LEN: usize = 5;
            }
            """,
        )
        probs = self.problems()
        self.assertTrue(any("manual `impl MaxWireLen for Custom`" in p for p in probs), probs)
        # Once registered in the audit list, both manual impl and missing derive pass.
        self.assertEqual(
            self.problems(manual_impls={("crates/protocol/src/extra.rs", "Custom"): "tested"}),
            [],
        )

    def test_comments_do_not_trigger_legacy_or_manual_checks(self) -> None:
        self.write(
            "crates/protocol/src/extra.rs",
            """\
            // #[wire_len(legacy_unbounded)]
            /// impl MaxWireLen for Fake
            pub struct LocalOnly(u32);
            """,
        )
        self.assertEqual(self.problems(), [])

    def test_bounded_wire_inner_types_registry_accepts_inner_and_rejects_stale_or_root(self) -> None:
        self.write(
            "crates/protocol/src/extra.rs",
            """\
            #[derive(Debug, Serialize, Deserialize)]
            pub struct InnerPayload {
                pub items: Vec<u8>,
            }
            """,
        )
        self.assertEqual(
            self.problems(
                bounded_wire_inner={
                    "crates/protocol/src/extra.rs": {
                        "InnerPayload": "carried inside BoundedWire",
                    }
                }
            ),
            [],
        )
        # Stale entry in registry fails.
        stale = self.problems(
            bounded_wire_inner={
                "crates/protocol/src/extra.rs": {
                    "InnerPayload": "carried inside BoundedWire",
                    "MissingPayload": "removed",
                }
            }
        )
        self.assertEqual(len(stale), 1, stale)
        self.assertIn("MissingPayload", stale[0])
        # Root message enum cannot be exempted as a BoundedWire inner type.
        overlap = self.problems(
            bounded_wire_inner={
                "crates/protocol/src/msg.rs": {
                    "RootMsg": "illegal root exemption",
                },
                "crates/protocol/src/extra.rs": {
                    "InnerPayload": "carried inside BoundedWire",
                },
            }
        )
        self.assertTrue(any("must not be listed in PROTOCOL_BOUNDED_WIRE_INNER_TYPES" in p for p in overlap), overlap)


class LetUnderscoreMustUse(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.write(
            "crates/demo/src/lib.rs",
            """\
            #![warn(clippy::let_underscore_must_use)]
            #![cfg_attr(test, allow(clippy::let_underscore_must_use, reason = "tests"))]
            mod sender;
            """,
        )
        self.write(
            "crates/demo/src/sender.rs",
            """\
            fn f() {
                #[expect(clippy::let_underscore_must_use, reason = "legacy unhandled send result")]
                let _ = Ok::<(), ()>(());
            }

            #[cfg(test)]
            mod tests {
                #[expect(clippy::let_underscore_must_use, reason = "ignored in test")]
                fn t() {}
            }
            """,
        )

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(textwrap.dedent(text), encoding="utf-8", newline="\n")

    def problems(self, *, expect_allowed=None) -> list[str]:
        return sanity.let_underscore_must_use_problems(
            self.root,
            crates=("demo",),
            expect_allowed={"crates/demo/src/sender.rs": 1} if expect_allowed is None else expect_allowed,
        )

    def test_valid_crate_passes_and_ignores_cfg_test(self) -> None:
        self.assertEqual(self.problems(), [])

    def test_missing_crate_root_warn_fails(self) -> None:
        self.write(
            "crates/demo/src/lib.rs",
            '#![cfg_attr(test, allow(clippy::let_underscore_must_use, reason = "tests"))]\n',
        )
        probs = self.problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("must enable `#![warn(clippy::let_underscore_must_use)]`", probs[0])

    def test_allow_in_module_is_rejected(self) -> None:
        self.write(
            "crates/demo/src/sender.rs",
            """\
            fn f() {
                #[allow(clippy::let_underscore_must_use)]
                let _ = Ok::<(), ()>(());
            }
            """,
        )
        probs = self.problems(expect_allowed={})
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("allows clippy::let_underscore_must_use", probs[0])

    def test_expect_without_reason_is_rejected(self) -> None:
        self.write(
            "crates/demo/src/sender.rs",
            """\
            fn f() {
                #[expect(clippy::let_underscore_must_use)]
                let _ = Ok::<(), ()>(());
            }
            """,
        )
        probs = self.problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("without a reason", probs[0])

    def test_new_expect_exceeds_ratchet(self) -> None:
        self.write(
            "crates/demo/src/sender.rs",
            """\
            fn f() {
                #[expect(clippy::let_underscore_must_use, reason = "legacy unhandled send result")]
                let _ = Ok::<(), ()>(());
                #[expect(clippy::let_underscore_must_use, reason = "new debt")]
                let _ = Ok::<(), ()>(());
            }
            """,
        )
        probs = self.problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("has 2 `#[expect(clippy::let_underscore_must_use)]` (allowed 1)", probs[0])

    def test_stale_expect_count_fails_ratchet(self) -> None:
        self.write("crates/demo/src/sender.rs", "fn f() {}\n")
        probs = self.problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("dropped to 0 (listed 1)", probs[0])


class ChannelsAndBadMessage(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(textwrap.dedent(text), encoding="utf-8", newline="\n")

    def test_browser_unbounded_channels_ratchet_and_ignore_bounded_and_oneshot(self) -> None:
        self.write(
            "crates/browser/src/q.rs",
            """\
            fn ok() {
                let _ = crossbeam_channel::bounded::<u8>(16);
                let _ = tokio::sync::mpsc::channel::<u8>(16);
                let _ = oneshot::channel::<u8>();
                let _ = renderer::channel();
                let _ = crossbeam_channel::unbounded::<u8>();
            }
            #[cfg(test)]
            mod tests {
                fn t() {
                    let _ = crossbeam_channel::unbounded::<u8>();
                }
            }
            """,
        )
        self.assertEqual(
            sanity.browser_unbounded_channel_problems(
                self.root,
                crates={"browser"},
                allowed_counts={"crates/browser/src/q.rs": 1},
            ),
            [],
        )
        # Adding a second unbounded channel fails.
        self.write(
            "crates/browser/src/q.rs",
            """\
            fn bad() {
                let _ = crossbeam_channel::unbounded::<u8>();
                let _ = tokio::sync::mpsc::unbounded_channel::<u8>();
            }
            """,
        )
        probs = sanity.browser_unbounded_channel_problems(
            self.root,
            crates={"browser"},
            allowed_counts={"crates/browser/src/q.rs": 1},
        )
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("has 2 unbounded browser-side channels (allowed 1)", probs[0])
        # Removing the unbounded channel triggers stale ratchet check.
        self.write("crates/browser/src/q.rs", "fn clean() { let _ = tokio::sync::mpsc::channel::<u8>(8); }\n")
        probs = sanity.browser_unbounded_channel_problems(
            self.root,
            crates={"browser"},
            allowed_counts={"crates/browser/src/q.rs": 1},
        )
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("dropped to 0 (listed 1)", probs[0])

    def test_cross_process_channel_creation_is_locked(self) -> None:
        self.write(
            "crates/browser/src/host.rs",
            "fn make() { let _ = ipc::endpoint::endpoint(ch, cfg); }\n",
        )
        self.write(
            "crates/ipc/src/internal.rs",
            "fn internal() { let _ = endpoint::endpoint(ch, cfg); }\n",
        )
        self.assertEqual(
            sanity.cross_process_channel_problems(
                self.root,
                allowed_counts={"crates/browser/src/host.rs": 1},
            ),
            [],
        )
        self.write(
            "crates/renderer/src/sneaky.rs",
            "fn sneaky() { let _ = ipc::platform::Channel::pair(); }\n",
        )
        probs = sanity.cross_process_channel_problems(
            self.root,
            allowed_counts={"crates/browser/src/host.rs": 1},
        )
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("crates/renderer/src/sneaky.rs", probs[0])

    def test_bad_message_legacy_pending_ratchet(self) -> None:
        self.write(
            "crates/browser/src/bad_message.rs",
            """\
            fn f() {
                let _ = BadMessageGuard::LegacyPending { note: "a" };
            }
            #[cfg(test)]
            mod tests {
                fn t() { let _ = BadMessageGuard::LegacyPending { note: "test" }; }
            }
            """,
        )
        self.assertEqual(sanity.bad_message_legacy_problems(self.root, allowed=1), [])
        probs = sanity.bad_message_legacy_problems(self.root, allowed=0)
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("has 1 `BadMessageGuard::LegacyPending`", probs[0])
        probs = sanity.bad_message_legacy_problems(self.root, allowed=2)
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("dropped to 1 (listed 2)", probs[0])

    def test_boundary_annotations_required_for_non_default_variants(self) -> None:
        self.write(
            "crates/protocol/src/demo.rs",
            """\
            pub enum DemoMsg {
                /// Fixed ping needs no annotation.
                Ping(u32),
                /// @boundary size=bounded; reply=Pong; auth=frame-owner
                Query {
                    request_id: u64,
                    url: BoundedString<256>,
                },
            }
            """,
        )
        enums = (("crates/protocol/src/demo.rs", "DemoMsg", "Renderer -> Browser"),)
        self.assertEqual(sanity.protocol_boundary_annotation_problems(self.root, root_enums=enums), [])

        # Missing annotation on variable-length / request_id variant fails.
        self.write(
            "crates/protocol/src/demo.rs",
            """\
            pub enum DemoMsg {
                Query {
                    request_id: u64,
                    url: BoundedString<256>,
                },
            }
            """,
        )
        probs = sanity.protocol_boundary_annotation_problems(self.root, root_enums=enums)
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("missing `/// @boundary ...`", probs[0])

        # Unknown key or missing `reply=` fails.
        self.write(
            "crates/protocol/src/demo.rs",
            """\
            pub enum DemoMsg {
                /// @boundary size=bounded; bogus=1
                Query {
                    request_id: u64,
                    url: BoundedString<256>,
                },
            }
            """,
        )
        probs = sanity.protocol_boundary_annotation_problems(self.root, root_enums=enums)
        self.assertTrue(any("unknown `@boundary` key `bogus`" in p for p in probs), probs)
        self.assertTrue(any("missing `reply=...`" in p for p in probs), probs)


    def test_sync_calls_are_listed_as_annotated(self) -> None:
        def write(listed: str) -> None:
            self.write(
                "crates/protocol/src/demo.rs",
                f"""\
                pub enum DemoMsg {{
                    /// @boundary size=fixed; reply=Answer (sync); auth=frame-owner
                    Ask {{ request_id: u64 }},
                    /// @boundary size=fixed; reply=Done; auth=frame-owner
                    Start {{ request_id: u64 }},
                }}

                impl DemoMsg {{
                    pub fn sync_request_id(&self) -> Option<u64> {{
                        match self {{
                            {listed}
                            _ => None,
                        }}
                    }}
                }}
                """,
            )

        def problems() -> list[str]:
            return sanity.sync_call_list_problems(
                self.root, rel="crates/protocol/src/demo.rs", enum_name="DemoMsg"
            )

        write("Self::Ask { request_id } => Some(*request_id),")
        self.assertEqual(problems(), [])
        write("")
        probs = problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("`DemoMsg::Ask` has a `(sync)` reply but isn't in", probs[0])
        write("Self::Ask { request_id } | Self::Start { request_id } => Some(*request_id),")
        probs = problems()
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("`DemoMsg::Start` is in `sync_request_id` but has no `(sync)` reply", probs[0])


class TlaFingerprints(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="\n")

    def test_a_described_file_that_changed_fails_until_updated(self) -> None:
        self.write("crates/demo/src/protocol.rs", "fn answer() {}\n")
        zero = "0" * 64
        model = f"---- MODULE M ----\n\\* describes crates/demo/src/protocol.rs sha256:{zero}\n====\n"
        self.write("crates/demo/tla/M.tla", model)
        probs = sanity.tla_fingerprint_problems(self.root)
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("crates/demo/src/protocol.rs changed since the model was read against it", probs[0])
        self.assertEqual(sanity.tla_fingerprint_problems(self.root, update=True), [])
        self.assertEqual(sanity.tla_fingerprint_problems(self.root), [])
        updated = (self.root / "crates/demo/tla/M.tla").read_text(encoding="utf-8")
        self.assertNotIn(zero, updated)
        self.assertTrue(updated.startswith("---- MODULE M ----\n\\* describes crates/demo/src/protocol.rs sha256:"))
        self.write("crates/demo/src/protocol.rs", "fn answer() { changed() }\n")
        self.assertEqual(len(sanity.tla_fingerprint_problems(self.root)), 1)
        (self.root / "crates/demo/src/protocol.rs").unlink()
        probs = sanity.tla_fingerprint_problems(self.root, update=True)
        self.assertEqual(probs, ["crates/demo/tla/M.tla: describes crates/demo/src/protocol.rs, which isn't there"])


if __name__ == "__main__":
    unittest.main()

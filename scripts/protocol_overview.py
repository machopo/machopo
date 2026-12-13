#!/usr/bin/env python3
"""Generates `crates/protocol/MESSAGES.md` from the root cross-process message
enums and their `/// @boundary` annotations.

    python3 scripts/protocol_overview.py          # regenerate crates/protocol/MESSAGES.md
    python3 scripts/protocol_overview.py --check  # fail if out of date
"""

from __future__ import annotations

import argparse
import importlib.util
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "protocol" / "MESSAGES.md"

_spec = importlib.util.spec_from_file_location("machopo_sanity_py", Path(__file__).resolve().parent / "sanity.py")
sanity = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = sanity
_spec.loader.exec_module(sanity)


def render_overview(root: Path = ROOT) -> str:
    lines: list[str] = [
        "# 跨行程訊息總覽",
        "",
        "本表由 `scripts/protocol_overview.py` 直接從 `crates/protocol/src/` 的頂層跨行程訊息 enum 與 `/// @boundary` 標註產生；修改訊息後執行 `python3 scripts/protocol_overview.py` 更新（CI 以 `--check` 驗證同步）。",
        "",
        "大小為固定且不帶等待回答或狀態保留的訊息不需額外標註（表中顯示為預設 `fixed`）；帶變長欄位、`request_id` 或 IPC pipe／file handle 的訊息皆須具 `/// @boundary` 標註。",
        "",
    ]

    cache: dict[str, str] = {}
    summary_rows: list[tuple[str, str, int, int, int]] = []
    sections: list[str] = []

    for rel, enum_name, direction in sanity.PROTOCOL_ROOT_MESSAGE_ENUMS:
        path = root / rel
        if rel not in cache:
            cache[rel] = sanity.strip_cfg_test_modules(path.read_text(encoding="utf-8"))
        variants = sanity.parse_enum_variants(cache[rel], enum_name)
        legacy_count = 0
        annotated_count = 0

        sec = [
            f"## `{enum_name}`（{direction}）",
            "",
            f"定義於 `{rel}`。",
            "",
            "| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |",
            "| --- | --- | --- | --- | --- |",
        ]
        for v in variants:
            tags, _ = sanity.parse_boundary_tags(v["doc"])
            has_legacy = "legacy_unbounded" in v["body"]
            if has_legacy:
                legacy_count += 1
            if tags is not None:
                annotated_count += 1
            size = (tags or {}).get("size", "fixed")
            reply = (tags or {}).get("reply", "—")
            retain = (tags or {}).get("retain", "—")
            auth = (tags or {}).get("auth", "—")
            sec.append(f"| `{v['name']}` | `{size}` | {reply} | {retain} | {auth} |")
        sec.append("")
        sections.append("\n".join(sec))
        summary_rows.append((enum_name, direction, len(variants), annotated_count, legacy_count))

    lines.append("## 摘要")
    lines.append("")
    lines.append("| 頂層 Enum | 方向 | 變體數 | 非預設標註數 | 含舊無界欄位 |")
    lines.append("| --- | --- | ---: | ---: | ---: |")
    for ename, direction, total, ann, leg in summary_rows:
        lines.append(f"| `{ename}` | {direction} | {total} | {ann} | {leg} |")
    lines.append("")
    lines.extend(sections)
    return "\n".join(lines).rstrip() + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="exit non-zero if crates/protocol/MESSAGES.md is stale")
    args = parser.parse_args()

    rendered = render_overview(ROOT)
    if args.check:
        if not OUT.is_file():
            print(f"{OUT.relative_to(ROOT).as_posix()}: missing; run `python3 scripts/protocol_overview.py`")
            return 1
        actual = OUT.read_text(encoding="utf-8")
        if actual != rendered:
            print(f"{OUT.relative_to(ROOT).as_posix()}: out of date; run `python3 scripts/protocol_overview.py`")
            return 1
        print("crates/protocol/MESSAGES.md is up to date")
        return 0

    OUT.write_text(rendered, encoding="utf-8", newline="\n")
    print(f"wrote {OUT.relative_to(ROOT).as_posix()}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

---
name: machopo-rfc-workflow
description: >-
  撰寫新功能 RFC 草稿、整理設計選項與決定、推進 RFC 分階段實作、更新 `progress.md`
  與 `docs/` 文件，或準備將 RFC branch merge 回 `main` 時使用。
---

# RFC 與文件維護流程

動任何文件前先讀 `docs/README.md`；開新 RFC、進階段或收尾前讀 `rfcs/README.md` 的「流程」。

## 設計與開工前

1. **新功能先寫 RFC 草稿**：從 `rfcs/0000-template/` 複製，依序編號並更新 `rfcs/README.md` 索引。
2. **大的實作選擇先列選項和建議，確認後再做**：附上優缺點比較、效能與成本考量，並對照 Chromium 怎麼做（無關時才省略）。
3. **大的工作分段做**（RFC 的「分階段」）：每段開始前只列那一段要決定的事，不要一次丟出全部。確認後寫進 RFC 的「已決定的事項」（日期、選了什麼、不選什麼、為什麼）。
4. **開 branch 規則**：草稿先 commit 並 push 到 `origin/main`，再從與 `origin/main` 一致的 `main` 開出以編號命名的 branch（如 `0013`）；不在 `main` 上做 RFC 實作。

## 文件單一來源與引用規則

- 原則：**每件事只寫在一個地方，其他地方指過去**（`docs/README.md`）。
- **RFC 編號與路徑只寫在 `rfcs/` 裡**：`rfcs/` 以外（其他文件、程式碼、測試清單）只寫現在的行為和理由，不寫是哪份 RFC 做的或哪份會做，也不寫 MVP 文件和階段代號。
- 程式碼註解解釋「為什麼」，**不引用 `docs/` 的文件**。
- 測試數字只寫在 RFC 的 `progress.md`；日期寫絕對日期（如 `2026-09-30`）。
- `rfcs/pre-rfcs/` 已凍結，只讀不改；已完成的 RFC 基本上不再更新。

## 實作與收尾檢查點

- **做到一半設計改變**：照 `docs/README.md` 的「做到一半、有設計改變時」，直接改原本段落並留理由，不要在後面追加矛盾段落。
- **完成一步 / 一小段**：逐條照 `docs/README.md` 的「完成一步時」更新 `progress.md`、`docs/limitations.md`、`docs/test-gaps.md`、`docs/architecture.md`、`about:demo` 與情境測試，grep 改動影響到的其他文件，並跑 `python3 scripts/sanity.py docs`。
- **一份 RFC 做完或階段 merge**（等人要求才執行 merge）：
  1. 逐條照 `docs/README.md` 的「一份 RFC 做完時」整理 `progress.md`、RFC 正文與相關文件。
  2. 一律 fast-forward：`git fetch origin` → 確認本地 `main` 與 `origin/main` 一致 → branch rebase 到最新 `main` → 跑完檢查 → `git merge --ff-only`。
  3. 整份 RFC 完成 merge 後跑 `cargo clean`。

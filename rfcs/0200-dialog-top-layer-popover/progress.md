# RFC 0200 進度：`<dialog>`、Top Layer、`::backdrop`、`inert` 與 Popover API

- 狀態：🚧 進行中：2026-12-12（第 1 階段完成）
- 設計文件：`rfcs/0200-dialog-top-layer-popover/README.md`
- 開發環境：Windows 11（x86_64）

## 階段狀態

| 階段 | 內容 | 狀態 | Commit |
| --- | --- | --- | --- |
| 第 1 階段 | Top Layer 渲染管線、`::backdrop`、`inert` 全套行為、CSS 偽類／UA 樣式、修復 compositor `fixed` + `backdrop-filter` 捲動補償與 DevTools | ✅ 完成 | — |
| 第 2 階段 | `<dialog>`（`HTMLDialogElement`）、`<form method="dialog">`、`ToggleEvent`、`Escape`／`closedBy` 與焦點管理 | ⏳ 待開始 | — |
| 第 3 階段 | Popover API（`auto`／`manual`）、light dismiss、invoker、`about:demo` 情境與文件收尾 | ⏳ 待開始 | — |

## 做過的檢查

### 2026-12-12 — 第 1 階段

- **型別大小與不變量**：
  - `dom::Node` 維持 `56 B`（`TopLayerData` 掛在既有 `ElementData` 懶分配，`DocumentData` 掛 `top_layer`／`top_layer_version`／`modal_dialog`）。
  - `computed_style::ComputedStyle` 維持 `<= 176 B`（`is_inert: bool` 落在既有 1-byte padding，零額外位元組）。
  - 零新增 `unsafe`、零新增外部 crate、零 `dom_wasm` WIT 變動。
- **單元與整合測試**：
  - `cargo test -p computed_style -p css -p dom`：全數通過（`18 + 60 + 355`），含 `top_layer` 與 `is_inert`（HTML 命名空間限制、flat-tree／shadow slot、modal dialog 逃出祖先 `inert`、移除節點自動清理）。
  - `cargo test -p style_resolver -p style`：全數通過（`25 + 66` 與 `18 + 642`），含 `top_layer_backdrop_and_inert_adjustments_and_partial_cache_hits`、`top_layer_pseudos_backdrop_and_inert_style_propagation`、平行樣式一致與 bytecode 交叉比對。
  - `cargo test -p layout -p paint -p compositor`：全數通過（含 `stacking::top_layer_paints_and_hit_tests_above_root_stacking_context_and_respects_inert`、`StyleDifference::between` `is_inert -> Paint`、`fixed_backdrop_filter_stays_pinned_to_viewport_when_scrolled`）。
  - `cargo test -p dom_api -p renderer`：全數通過（`55 + 260` 與 `205`），含 `focus::inert_focus_tabbing_and_iframe_escape`、`editing::inert_text_control_is_not_mutable`、`ranges::selection_to_string_omits_inert_text_while_range_keeps_it`、`dom_agent::tests::get_top_layer_elements_and_backdrop_backend_id`。
  - `cargo test --workspace --no-fail-fast`：所有 crate 皆通過，僅 `shell` 整合測試中的 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 在 992 項測試滿載平行啟動多行程時耗時 `14.79s` 超過測試內部的 `10s` 牆鐘上限（`crates/shell/tests/it/automation_pipe.rs:3703`，與本改動無關）；單獨重跑該項以 `2.10s` 通過。
- **WPT**：
  - `python scripts/test.py wpt inert/ css/cssom/getComputedStyle-pseudo.html css/filter-effects/backdrop-filter-fixed-clip.html`：`18/18` 測試、`110/110` 檢查（含 `92` 項子測試）全數符合預期，0 項非預期失敗。
  - 新納管 16 份 `inert/` WPT（`57/57` 子測試全過、無 `.ini` 失敗例外）；`css/cssom/getComputedStyle-pseudo.html` 中的 `Unknown pseudo-element with a known identifier: backdrop` 由 `PRECONDITION_FAILED` 轉為通過並已移出 `.ini`。
  - `inert/` 尚未納管的 13 份中：3 份待第 2 階段 `<dialog>.showModal()`（`inert-with-modal-dialog-001/002/003.html`），其餘 10 份依賴尚未實作之功能（`window.find()`、`requestFullscreen()`、`document.execCommand()`、`contenteditable` 鍵盤輸入、`<frameset>`、`<canvas>` fallback focusability、可互動捲軸）。
- **Mutation test**（`python scripts/test.py mutate rfcs/0200-dialog-top-layer-popover/mutate-stage1.toml`）：
  - `18/18` 全部抓到（`18 caught`、`0 missed`、`0 build failed`），覆蓋 `dom`（3）、`style_resolver`（2）、`style`（2）、`layout`（1）、`paint`（3）、`compositor`（2）、`dom_api`（4）、`renderer`（1）；執行完畢確認所有檔案還原且 `target/mutate/originals` 不存在。
- **靜態檢查與格式**：
  - 改動 `.rs` 檔已以 `rustfmt --edition 2024` 排版，`cargo fmt --check` 通過，所有變更文字檔為 LF（0 CRLF）。
  - `python scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）皆通過。
  - `cargo clippy --workspace --all-targets -- -D warnings` 零警告通過。

# RFC 0200 進度：`<dialog>`、Top Layer、`::backdrop`、`inert` 與 Popover API

- 狀態：🚧 進行中：2026-12-12（第 2 階段完成，待審核與第 3 階段展開）
- 設計文件：`rfcs/0200-dialog-top-layer-popover/README.md`
- 開發環境：Windows 11（x86_64）

## 階段狀態

| 階段 | 內容 | 狀態 | Commit |
| --- | --- | --- | --- |
| 第 1 階段 | Top Layer 渲染管線、`::backdrop`、`inert` 全套行為、CSS 偽類／UA 樣式、修復 compositor `fixed` + `backdrop-filter` 捲動補償與 DevTools | ✅ 完成 | `9ddd8b44` |
| 第 2 階段 | `<dialog>`（`HTMLDialogElement`）、`<form method="dialog">`、`ToggleEvent`、`Escape`／`closedBy` 與焦點管理 | ✅ 完成 | — |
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

### 2026-12-12 — 第 2 階段

- **型別大小與不變量**：
  - `dom::Node` 維持 `56 B`（`<dialog>` 欄位：`return_value`、`previously_focused`、合併 `toggle` 任務狀態、`close_watcher_id`、`requesting_close` 均掛在既有的懶分配 `TopLayerData`；內部 `CloseWatcherStack` 掛在 `DocumentData`）。
  - `computed_style::ComputedStyle` 維持 `<= 176 B`。
  - 零新增 `unsafe`、零新增外部 crate、`dom_wasm` WIT 僅新增 1 行型別別名 `type html-dialog-element = node;`（零新增 WIT 函式）。
- **實作重點與過程修正**：
  - 內部 `CloseWatcherStack`（`2-1A`）：實作 HTML §6.6.7 close watcher 分組與 user-activation 防濫用（不暴露 `window.CloseWatcher`），並在 `notify_activation` 串接 user activation。
  - `hit_backdrop: bool`（`2-2A`）：於 `paint::HitTestResult`、`dom_api::Hit` 與 `renderer::FrameView::hit_test` 透傳，支援 `<dialog closedby="any">` 點擊 `::backdrop` 觸發 light dismiss 而不誤關 `<dialog>` 本體或溢位子元素。
  - `HTMLDialogElement`（`open`、`returnValue`、`closedBy`、`show()`、`showModal()`、`close()`、`requestClose()`）、`ToggleEvent`（含 shadow retargeting 與 `beforetoggle`／合併 `toggle` 任務）、`<form method="dialog">`、dialog focusing steps（含 `autofocus`、`delegatesFocus`、inert fixup 與不捲動焦點復原）、`Escape` 與 `closedby="any"` light dismiss。
  - WPT 驗證期間額外修正 9 處既有邊界問題：`requestClose()` 斷線／非 fully active／重入防護；slot 投射子元素與 modal／modeless 離焦後焦點復原差異；pointer capture 期間 `mouse_up` light dismiss 目標；WebDriver `send_keys` 不對不可聚焦之 `body`/`html` 搶焦；`dialog:modal` 補上 UA `visibility: visible`；全元素 inert 時 `deepest_hit_at` 退回 `Document`；`is_top_layer_visible` 擋掉 `<img>`/`<canvas>`/`<iframe>` 與 `table-column`/`table-column-group` 祖先但保留 `<svg><foreignObject><dialog>`；`<input type="image">` 於 `style_resolver::hints` 補映 HTML `width`/`height` 屬性。
- **單元與整合測試**：
  - 新增 `dom` `top_layer` 測試（`ToggleEventData`、coalesced `toggle`、`CloseWatcherStack` 分組與防濫用、`dialog_closed_by_state`）、`style_resolver::hints` `image_input_maps_width_and_height_dimensions`、`paint::stacking` `hit_backdrop` 與 `top_layer_visibility_skips_iframe_and_table_column_but_keeps_svg_foreign_object`、`dom_js::dialog`（3 項整合測試涵蓋反射、事件合併、`requestClose`、`<form method="dialog">`、`Escape`、light dismiss 與焦點復原），並同步更新 `dom_api::table` 與 `dom_wasm::wit`。
  - `cargo test --workspace --no-fail-fast`：所有受影響 crate（含 `dom`、`style_resolver`、`layout`、`paint`、`dom_api` 260/260、`dom_js`、`dom_wasm`、`renderer`）皆通過；全量平行負載下另有 4 項無關測試受系統滿載競態／牆鐘上限影響（`blob_storage` 1 項與 `shell` 3 項），單獨重跑全數快速通過（`blob_storage` 0.01s、`shell` 3 項 2.66s）。
- **WPT**（`2-3A`）：
  - `python scripts/test.py wpt html/semantics/interactive-elements/the-dialog-element/ inert/ html/semantics/interfaces.html html/dom/reflection-misc.html html/interaction/focus/the-autofocus-attribute/autofocus-dialog.html css/css-animations/dialog-animation.html css/css-animations/dialog-backdrop-animation.html`：**152/152 測試、6,376/6,376 項檢查全數符合預期（0 項非預期失敗、0 項非預期通過）**。
  - 新納管 129 份 `html/semantics/interactive-elements/the-dialog-element/`（127 份 100% 通過無 `.ini`；`dialog-closedby-corner-cases.html` 29/30 與 `dialog-light-dismiss-pointer-capture.html` 1/2 附單項 `.ini`）與 2 份 `inert/inert-with-modal-dialog-001..002.html`（僅 `Selection.toString()` 原始 DOM 空白未折疊項目列於 `.ini`）；另 20 份待第 3 階段 Popover API 或超出本 RFC／既有能力範圍者暫未納管。
  - 收斂 5 份既有 `.ini`：刪除轉為 100% 通過的 `dialog-animation.html.ini`、`dialog-backdrop-animation.html.ini`、`autofocus-dialog.html.ini`，並從 `interfaces.html.ini`（3 項）與 `reflection-misc.html.ini`（38 項）移除所有 `<dialog>` 失敗項目（合計 45 項子測試轉綠）。
- **Mutation test**（`python scripts/test.py mutate rfcs/0200-dialog-top-layer-popover/mutate-stage2.toml`）：
  - **22/22 全部抓到**（`22 caught`、`0 missed`、`0 build failed`），覆蓋 `dom`（5）、`style_resolver`（1）、`layout`（2）、`paint`（1）、`dom_api`（13）；執行完畢確認所有檔案還原且 `target/mutate/originals` 不存在。
- **靜態檢查與格式**：
  - 改動 `.rs` 檔已以 `rustfmt --edition 2024` 排版，`cargo fmt --check` 通過，所有變更文字檔為 LF（0 CRLF）。
  - `python scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）皆通過。
  - `cargo clippy --workspace --all-targets -- -D warnings` 零警告通過。

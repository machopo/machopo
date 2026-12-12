# RFC 0200 進度：`<dialog>`、Top Layer、`::backdrop`、`inert` 與 Popover API

- 狀態：✅ 已完成：2026-12-12
- 設計文件：`rfcs/0200-dialog-top-layer-popover/README.md`
- 開發環境：Windows 11（x86_64）

## 階段狀態

| 階段 | 內容 | 狀態 | Commit |
| --- | --- | --- | --- |
| 第 1 階段 | Top Layer 渲染管線、`::backdrop`、`inert` 全套行為、CSS 偽類／UA 樣式、修復 compositor `fixed` + `backdrop-filter` 捲動補償與 DevTools | ✅ 已完成：2026-12-12 | `d2ee6b07` |
| 第 2 階段 | `<dialog>`（`HTMLDialogElement`）、`<form method="dialog">`、`ToggleEvent`、`Escape`／`closedBy` 與焦點管理 | ✅ 已完成：2026-12-12 | `72621ae6` |
| 第 3 階段 | Popover API（`auto`／`manual`）、light dismiss、invoker、`about:demo` 情境與文件收尾 | ✅ 已完成：2026-12-12 | — |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| DOM 狀態與生命週期 | `TopLayerData` 懶分配（守住 `dom::Node == 56 B`）、文件級 Top Layer 堆疊與版本號、`is_inert`（HTML 命名空間、flat-tree／shadow slot、modal dialog 逃出祖先 `inert`、離樹自動清理）、`ToggleEventData`、合併 `toggle` 任務（含 `DETACHED_TOGGLE_BIT`）、內部 `CloseWatcherStack` 分組與 user-activation 防濫用、`dialog_closed_by_state`、`auto_popover_list`、invoker 與 `sequential_focus_starting_point` | `cargo test -p dom top_layer` |
| Style、Layout、Paint 與 Compositor | `ComputedStyle` 既有 padding 內 1-byte 繼承 `is_inert`（`<= 176 B`、`StyleDifference::Paint`）、`:modal`／`:popover-open`／`:open`、`PseudoId::Backdrop`（`RuleIndex::backdrop` 延遲分桶、originating element 繼承、5-slot 動畫、平行樣式與 bytecode 交叉比對）、`html.css` UA 規則、`<input type="image">` `width`/`height` hints、`LAYOUT_VIEW` Top Layer 獨立掛載與增量 `BoxTree::update`、`Painter`／反序 `hit_test`（含 `hit_backdrop`、`inert` 穿透與 `<iframe>`/`table-column` 排除但保留 `<svg><foreignObject><dialog>`），以及 compositor `position: fixed` + `backdrop-filter` 捲動補償 | `cargo test -p computed_style -p css -p style_resolver -p style -p layout -p paint -p compositor` |
| 焦點、編輯、選取與 DevTools | `inert` 阻擋焦點／`Tab`／`autofocus`／編輯並從 `Selection.toString()` 略過、`dom_api` 宣告表與 `dom_wasm` WIT（僅補 1 行 `type html-dialog-element = node;`、零新增 WIT 函式）、DevTools `DOM.getTopLayerElements` 與 `::backdrop` 節點／樣式檢視 | `cargo test -p dom_api -p dom_wasm -p renderer` |
| `<dialog>` 與 Popover 整合行為 | `HTMLDialogElement` 反射／`show()`／`showModal()`／`close()`／`requestClose()`／`<form method="dialog">`／`ToggleEvent` 合併與 shadow retargeting／`Escape`／`closedby="any"` light dismiss／焦點復原；Popover 屬性反射／`showPopover()`／`hidePopover()`／`togglePopover()`／invoker `popoverTargetElement`＆`popoverTargetAction`／`auto` 祖先堆疊／light dismiss／與 `<dialog>` 交互及 invoker-scoped 焦點導覽 | `cargo test -p dom_js --test it dialog::`（3 passed）、`cargo test -p dom_js --test it popover::`（3 passed） |
| 視窗焦點與互動情境 | `BrowserView`／`AutomationSession` 區分直接頁內鍵盤注入（`Input.dispatchKeyEvent`／`ElementSendKeys` `TakeFocus` 頁內迴繞）與視窗鍵盤輸入（`Tab` 進出網址列）；`about:demo` `#dialog-popover-demo` 涵蓋 `<dialog>`、`showModal()`、`::backdrop`、`inert`、`<form method="dialog">`、`popover="auto"`/`"manual"`、light dismiss 與 `Escape` | `cargo test -p shell --test it windowless::`（34 passed）、`python scripts/test.py scenarios dialog-popover`（2 runs，0 failed：`mac`／`other`） |
| 上游 WPT（累計新納管 245 份檔案） | 第 1 階段納管 16 份 `inert/`（57/57 全過）並收斂 `getComputedStyle-pseudo.html.ini`；第 2 階段納管 129 份 `the-dialog-element/` 與 2 份 `inert-with-modal-dialog-001..002.html` 並收斂 5 份既有 `.ini`（45 項轉綠）；第 3 階段納管 93 份 `html/semantics/popovers/`（11 份附最小 `.ini` 標註未在範圍內或上游缺口）與 5 份延後之 `<dialog>`+Popover 測試並自 `custom-elements/reactions/HTMLElement.html.ini` 移除 2 項已過項目 | 第 1 階段：`inert/` 等 18 tests／110 checks 全符合預期；第 2 階段：`the-dialog-element/`＋`inert/` 等 152 tests／6,376 checks 全符合預期；第 3 階段：`popovers/`＋`<dialog>`＋`HTMLElement` 等 253 tests／2,515 checks 全符合預期（修正 `shell` `TakeFocus` 後重驗 7 份 Popover 焦點 WPT：12 tests／83 checks，0 unexpected） |

## 做過的檢查

### 實作期間發現並修正的問題

- **第 2 階段**：WPT 驗證抓到並修補 9 處邊界條件：`requestClose()` 斷線／非 fully active／重入防護；slot 投射子元素與 modal／modeless 離焦後焦點復原差異；pointer capture 期間 `mouse_up` light dismiss 目標；WebDriver `send_keys` 不對不可聚焦之 `body`/`html` 搶焦；`dialog:modal` 補上 UA `visibility: visible`；全元素 inert 時 `deepest_hit_at` 退回 `Document`；`is_top_layer_visible` 擋掉 `<img>`/`<canvas>`/`<iframe>` 與 `table-column`/`table-column-group` 祖先但保留 `<svg><foreignObject><dialog>`；`<input type="image">` 補映 HTML `width`/`height` presentational hint。
- **第 3 階段**：
  - `cargo test --workspace` 抓到迴歸：`shell` `windowless::tab_goes_between_the_address_field_and_the_page` 失敗（`#out` 得到 `"blur a b a blur"` 而非 `"blur a b blur"`），原因是先前在 `AutomationSession::on_contents_event` 對所有 `ContentsEvent::TakeFocus` 無條件於頁內呼叫 `set_initial_focus`，搶先於 `BrowserView::take_focus` 將焦點移往網址列。修正為在 `AutomationSession` 追蹤透過直接頁內鍵盤注入（`Input.dispatchKeyEvent` 與 WebDriver `ElementSendKeys`）輸入的 `direct_key_tabs`（遇 `Machopo.dispatchWindowInput` `Input::Key` 或關頁即清除），僅對該集合設定 `BrowserView::wrap_next_take_focus(tab)` 改走頁內迴繞；修正後 `windowless::`（34/34）、7 份 Popover 焦點 WPT（12 tests／83 checks）與 `dialog-popover` 情境（2/2）全數通過。
  - Popover WPT 驗證期間另補齊：聚焦期間移除 `popover` 屬性保留雙 `toggle` 任務順序（`DETACHED_TOGGLE_BIT`）、`popover_hide_depth` 防止 `beforetoggle` 重入破壞堆疊、Top Layer `:hover` 鏈邊界與遞迴 `collect_focus_scope`（處理 invoker-scoped popover、shadow／`<slot>` 邊界與 `sequential_focus_starting_point`）。

### Mutation test（合計 58/58 caught）

三份暫存 mutation spec（`mutate-stage1.toml`、`mutate-stage2.toml`、`mutate-stage3.toml`）均已於完成後刪除，並確認所有受測檔案還原且 `target/mutate/originals` 不存在。

- **第 1 階段（2026-12-12，`mutate-stage1.toml`）**：**18/18 caught**（`0 missed`、`0 build failed`），覆蓋 `dom`（3）、`style_resolver`（2）、`style`（2）、`layout`（1）、`paint`（3）、`compositor`（2）、`dom_api`（4）、`renderer`（1）。
- **第 2 階段（2026-12-12，`mutate-stage2.toml`）**：**22/22 caught**（`0 missed`、`0 build failed`），覆蓋 `dom`（5）、`style_resolver`（1）、`layout`（2）、`paint`（1）、`dom_api`（13）。
- **第 3 階段（2026-12-12，`mutate-stage3.toml`）**：**18/18 caught**（`0 missed`、`0 build failed`），覆蓋 `dom`、`dom_api::popover`、`dom_api::activation`、`dom_api::input`、`dom_api::focus` 與 `dom_api::dialog`。

### 靜態與全區檢查（2026-12-12，Windows 11）

- **型別與安全不變量**：`dom::Node == 56 B`、`computed_style::ComputedStyle <= 176 B`、零新增 `unsafe`、零新增外部 crate、`dom_wasm` WIT 僅補 1 行 `type html-dialog-element = node;`。
- **格式與靜態檢查**：`cargo fmt --check` 通過（所有變更文字檔為 LF，0 CRLF）；`cargo clippy --workspace --all-targets -- -D warnings` 零警告通過；`python scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）皆通過。
- **全區測試**：`cargo test --workspace --no-fail-fast` 全區 crate 皆通過；除上述已修補並重驗通過之 `windowless::tab_goes_between_the_address_field_and_the_page` 外，全量平行負載下另有 2 項既有無關測試受系統滿載競態／10 秒牆鐘上限影響（`blob_storage` `bytes_and_file_slice_registration_and_range_reads` 與 `shell` `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`），單獨重跑均快速通過（分別為 `0.01s` 與 `2.09s`）。
- **GC 檢查提醒**：本 RFC 於 `dom::DocumentData`、`dom::ElementData`（`TopLayerData`）、`dom::Event`（`ToggleEventData`）與 `dom::ElementAnimationsData` 新增 GC 欄位，merge 回 `main` 後須於 CI 手動觸發 `nightly.yml` 驗證 GC。

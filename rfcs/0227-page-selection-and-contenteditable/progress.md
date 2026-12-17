# RFC 0227 進度：一般網頁文字滑鼠選取、跨 Shadow 選取與 `contenteditable` 編輯

- Branch：`0227`
- 開始日期：2026-12-17
- 設計文件：[`README.md`](README.md)

## 第 1 階段：一般頁面文字選取與複製（✅ 完成，2026-12-17）

- [x] 確認第 1 階段細部決定（`1-1A`、`1-2A`、`1-3A`）
- [x] `layout` 跨節點 `position_for_point`（含 `position_for_point_in_element`、UA shadow 回推至 host、replaced 邊界與 `contenteditable` 覆蓋 `user-select: none`）與範圍感知排版文字序列化（`BoxTree::rendered_text_in_range`、`Selection.toString()`）
- [x] 一般頁面滑鼠選取（單擊／拖曳／Shift+點／雙擊跨 inline 選詞／三擊選段與 `<br>` 分段）、`user-select`（`auto`/`text`/`none`/`all`）、可取消 `selectstart`（含非收合守門與 `<canvas>`／控制項起選保護）、`focus` 監聽器 `select()` 保留、拖曳 I-beam 游標與 50 ms `InternalTask::DragAutoscroll`（一般頁面容器／viewport 與 `<textarea>`／`<input>` 共用）
- [x] 一般頁面 `Cmd/Ctrl+A` 全選、`Cmd/Ctrl+C` 複製與跨 frame／跨 OOPIF 單一活躍選取（`RendererHostMsg::SelectionFocusClaimed`、`RendererMsg::ClearSelection`）
- [x] 第 1 階段單元測試、整合測試、mutation test、`selection/` WPT 檢查與靜態檢查

### 做過的檢查（第 1 階段，2026-12-17）

- `cargo test --workspace -- --test-threads=8`：70 suites，7,979 passed，0 failed，3 ignored（含新增 `layout`、`browser::authorization`、`shell::selections`、`shell::clipboard` 測試）
- `python3 scripts/test.py wpt --processes 8 selection/`：34,612 checks（34,420 subtests，192 tests），0 unexpected（移除 8 份全綠 `.ini`，縮減 2 份 `.ini`，共新增 29 個通過 subtest，並修復既有 `selection/textcontrols/click-input-after-iframe-focus.html`）
- Mutation test（`python3 scripts/test.py mutate`，12 個涵蓋 `layout`／`browser`／`dom_api`／`renderer` 關鍵邏輯的 mutant）：12/12 caught（100%）；強化自動捲動斷言過程中另抓出並修正跨 `<input>`/`<textarea>` UA shadow 拖選漏接 bug
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`）、`python3 scripts/sanity_boundary_test.py`（21/21）：全數通過

## 第 2 階段：跨 Shadow Boundary 選取與 `Selection.getComposedRanges()`（✅ 完成，2026-12-17）

- [x] 確認第 2 階段細部決定（`2-1A`、`2-2A`、`2-3A`）
- [x] `dom::Selection` 雙軌表示（同樹單 `Range` 零額外 GC 分配快路徑、跨 Shadow 雙 live 端點 `composed_start`/`composed_end` + 方向，傳統單樹 `range` 收合於 `composed_end`）、`SelectionEditor::NodeWillBeRemoved` 對應的 shadow host / shadow-including 祖先移除收合、shadow-including 樹序比較與 `FlatBoundary` flat-tree 順序比較
- [x] `Selection.getComposedRanges(options)` WebIDL 與 `ShadowRoot` retargeting、`Selection.containsNode()` flat-tree 可見性判定、跨 Shadow 滑鼠拖選／Shift+點／雙擊／三擊／`user-select: all`、`<slot>` 視覺重排選區繪製與非收合游標抑制、flat-tree `BoxTree::rendered_text_in_range` 與複製
- [x] `selection/shadow-dom/` WPT 收斂與第 2 階段單元測試／整合測試／mutation test

### 做過的檢查（第 2 階段，2026-12-17）

- `cargo test --workspace -- --test-threads=8`：71 suites，8,030 passed，0 failed，3 ignored（含新增 `dom::shadow`、`layout::inner_text`、`shell::selections`、`shell::selection_painting`、`shell::clipboard` 跨 Shadow 測試，並更新 `dom_js::selections::a_selection_in_a_shadow_tree`）
- `python3 scripts/test.py wpt --processes 8 selection/`：34,612 checks（34,420 subtests，192 tests），34,609 expected，3 skipped，0 unexpected（移除 16 份 `.ini` 檔並重新啟用 `selection/shadow-dom/cross-shadow-boundary-6.html`，縮減 2 份 `.ini`，另依 `2-2A` 更新 `selection-range-in-shadow-after-the-shadow-removed.tentative.html.ini`，淨增 61 個通過檢查）
- Mutation test（`python3 scripts/test.py mutate`，12 個涵蓋 `dom`／`layout`／`dom_api`／`renderer` 關鍵邏輯的 mutant）：12/12 caught（100%）
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 共 702 份文件）：全數通過

## 第 3 階段：`contenteditable` 導覽、游標、空行高度與 `Selection.modify()`（✅ 完成，2026-12-17）

- [x] 確認第 3 階段細部決定（`3-1A`、`3-2A`、`3-3A`）
- [x] `layout` 空 editing host 單行高度（`HasLineIfEmpty` 與 `is_inner_editor` 分流、`contenteditable` 動態切換觸發 `NEEDS_REATTACH`）與跨節點視覺行查詢（`VisualLine`、原子 `contenteditable="false"` 合併、bidi visual cluster）
- [x] `dom::Selection` caret affinity／`vertical_arrow_x`、跨節點游標移動引擎（`dom_api::selection_modify`、`Selection.modify()` 9 種 granularity、bidi 視覺／邏輯步進、UAX #29 詞句切分、可取消 `selectstart`、`NoLayout` fallback）與 `contenteditable` 鍵盤導覽
- [x] 同行程子 iframe 選取／游標／IME 底線遞迴收集與繪製修復、擴充 `FrameView::text_input_flags`/`text_input_state` 涵蓋 `contenteditable`（自動解除 macOS `Cmd+←/→` 衝突並支援非收合焦點 `caret_rect`）與 `scroll_selection_focus_into_view`
- [x] 第 3 階段單元測試／整合測試、mutation test 與 `selection/` WPT 收斂

### 做過的檢查（第 3 階段，2026-12-17）

- `cargo test --workspace -- --test-threads=8`：71 suites，8,033 passed，0 failed，3 ignored（含新增 `layout::caret::empty_editing_host_has_line_if_empty_and_visual_lines`、`renderer::frame_view::contenteditable_text_input_state_and_child_iframe_caret_and_composition`、`shell::selection_painting::carets` 新增 `ce-upstream-wrap-caret` 與 `iframe-ce-caret`、`shell::selections::selection_modify_and_contenteditable_keyboard_navigation`）
- `python3 scripts/test.py wpt --processes 8 selection/`：34,612 checks（34,420 subtests，192 tests），34,610 expected，2 skipped，0 unexpected（移除 15 份全綠 `.ini` 含 `selection/idlharness.window.js`、bidi 3 份、`modify.tentative.html` 與重新啟用 `crashtests/selection-modify-line-boundary-around-shadow.html`，並縮減 3 份 `.ini`，淨增 216 個通過檢查）
- Mutation test（`python3 scripts/test.py mutate`，12 個涵蓋 `dom`／`layout`／`renderer`／`dom_api` 關鍵邏輯的 mutant）：12/12 caught（100%）
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs` 共 702 份文件）：全數通過

## 第 4 階段：`contenteditable` 核心文字與結構編輯（✅ 完成，2026-12-17）

- [x] 確認第 4 階段細部決定（`4-1A`、`4-2A`、`4-3A`）
- [x] `InputEvent` Level 2：`dom::InputEventData` 補齊 `data_transfer: Member<DataTransfer>` 與 `target_ranges: Member<StaticRangeListNode>`（零 `Persistent`、零 `dom_wasm` WIT 擴張）、`InputEventInit` / `InputEvent.dataTransfer` / `InputEvent.getTargetRanges()`（trusted `beforeinput` 附帶實際目標 `[StaticRange]`，派發後與 `input`／表單控制項回傳 `[]`；untrusted 建構驗證 `StaticRange` 否則拋 `TypeError`；`insertFromPaste` 依 Blink `IsRichlyEditablePosition` 分流 `data` 與 `ReadOnly -> Protected` `dataTransfer`）
- [x] `dom_api::content_editable` 核心編輯引擎（集中式 DOM 變更原語 `edit_replace_text`／`edit_insert_node`／`edit_remove_node` 預留第 5 階段 Undo/Redo 掛鉤）：`plaintext-only`／`true` 打字、`white-space` 感知 NBSP 邊緣與連續空白保護及內部單空白自動還原、Enter 拆段（複製 inline 祖先與剝除 cloned `id`、`<h1>`–`<h6>` 尾端建 `<div>`、空 `<li>` 退出清單、`<pre>` 插 `\n`、`plaintext-only` 依 `white-space` 插 `\n` 或 `<br>`）與 `Shift+Enter` `<br>` + placeholder `<br>` 管理、跨節點 Backspace/Delete（沿用 `selection_modify::compute_extend_range` 支援字元／詞／行首尾刪除、`NoLayout` 結構 fallback、同結構根內相容區塊合併與空塊 placeholder `<br>` 維護）、`contenteditable="false"` 原子保護、純文字剪下／貼上（沿用 `ClipboardToken`／`ClipboardEvent` 與排版感知複製文字）、可編輯 `<a href>` 按 Enter 改走編輯而非導覽，以及 `webdriver::send_keys` 巢狀 `contenteditable` 支援
- [x] 第 4 階段單元測試／整合測試、mutation test 與 `uievents/` + `selection/` + `html/editing/` WPT 收斂

### 做過的檢查（第 4 階段，2026-12-17）

- `cargo test --workspace -- --test-threads=8`：71 suites，8,037 passed，0 failed，3 ignored（含新增 `dom_api::content_editable` 2 個單元測試、`dom_api::editing::contenteditable_core_editing_in_dom_api`、`shell::clipboard::contenteditable_editing_beforeinput_cut_paste_and_atomic_protection` 9 項端對端情境，並擴充 `dom_js::event_interfaces::input_events_are_made_and_read` 驗證 `InputEvent` Level 2 與 GC 安全）
- `python3 scripts/test.py wpt --processes 8 uievents/ selection/ html/editing/`：34,885 checks（34,644 subtests，241 tests），34,883 expected，2 skipped，0 unexpected（移除 7 份全綠 `.ini` 檔：`selection/` 2 份與 `uievents/textInput/` 5 份，淨增 12 個通過檢查含 2 份 `TIMEOUT -> OK`）
- Mutation test（`python3 scripts/test.py mutate`，12 個涵蓋 `dom`／`dom_api`／`dom_js`／`shell` 關鍵邏輯的 mutant）：12/12 caught（100%）；初次執行時抓出案例 9 中 `getSelection().collapse(...)` 將焦點移回外層 host 導致 `<a href>` 守門未被測到的測試漏失，補強後 12/12 全數攔截
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過

## 第 5 階段：`contenteditable` 系統 IME、有界 DOM Undo/Redo 與全案收尾（待開始）

- [ ] 確認第 5 階段細部決定
- [ ] 泛化 `CompositionState` 支援 `contenteditable` 系統 IME（`CompositionEvent`、底線與候選窗追蹤）
- [ ] 有界 DOM Undo/Redo 交易日誌（連續編輯合併與預算上限）
- [ ] `about:demo` 示範與 `tests/scenarios/` 情境測試、WPT 收斂、更新 `docs/` 與各 crate README、全量收尾檢查

# RFC 0199 進度：補齊高價值 Window API（`reportError`、`screen`、`visualViewport` 與 `window.stop`）

- 狀態：✅ 已完成：2026-12-11
- 設計文件：`rfcs/0199-window-apis/README.md`
- 開發環境：Windows 11（x86_64）

## 階段狀態

| 階段 | 內容 | 狀態 | Commit |
| --- | --- | --- | --- |
| 第 1 階段 | `self.reportError(error)`、`window.screen`（含 `ScreenOrientation` 與 `ScreenInfo` 管線）與舊相容屬性（`clientInformation`、`status`、`BarProp`） | ✅ 已完成：2026-12-11 | `5918ee92` |
| 第 2 階段 | `window.visualViewport`（含 `window` → `visualViewport` `resize` 與 `document` → `visualViewport` `scroll` 步驟）、子樹範圍 `window.stop()`、整合測試、WPT 與文件收尾 | ✅ 已完成：2026-12-11 | — |

## 驗收

| 測了什麼 | 怎麼驗證 |
| --- | --- |
| `ScreenInfo::sanitized()` 非有限座標、負寬高、零色深與 `normalize_screen_color_depth()`（含 `32 -> 24`）及 `is_portrait()` 邊界 | `cargo test -p protocol screen_info`（1 passed） |
| `FrameTree::subtree()` BFS 前序與不存在節點回傳空清單、`FrameTree::take_non_traversal_navigation()` 保留 `FrameLoadType::BackForward` 歷史遍歷 | `cargo test -p browser --lib subtree_and_non_traversal_navigation`（1 passed） |
| 宣告表與 `dom_wasm` WIT 豁免清單（`Screen`、`ScreenOrientation`、`BarProp`、`VisualViewport` 僅暴露於 JS，WIT 零變動） | 第 1 階段：`cargo test -p dom_api --test it table`（14 passed）、`cargo test -p dom_wasm --test it wit`（9 passed）；第 2 階段：`table`（13 passed）、`dom_wasm` `wit`（2 lib + 3 it passed） |
| `Frame::effective_screen_portrait()` 優先序與 `advance_screen_portrait()` 狀態轉移；`Frame::update_root_viewport_resize()` 忽略 `0×0` 與初始／未變尺寸、`FrameView::record_child_viewport_change()` 跳過首次初始化並偵測後續尺寸變更 | `cargo test -p renderer --lib screen_orientation`（1 passed）、`cargo test -p renderer --lib root_viewport_resize_ignores_initial_and_unchanged_sizes`（1 passed） |
| `window.screen`（優先序、不 flush layout、detached、`[SameObject]`／`[Replaceable]`、唯讀）、`screen.orientation`（`change`、`lock()` 驗證與拒絕、`unlock()`、非 fully active `InvalidStateError`）、舊相容屬性（`clientInformation`、`status`、六個 `BarProp`）、`self.reportError(error)`（型別／參數／receiver、不觸發物件 getter、re-entrancy、跨 realm receiver 與 `ErrorEvent` realm、detached）、`window.visualViewport`（次像素 `f64` 尺寸、`scale`、`pageLeft`／`pageTop`、detached 全歸 `0.0`、`window` → `visualViewport` `resize` 與 `document` → `visualViewport` `scroll` 排序，含於 `window.onresize` 內首次存取）、以及本地子樹 `window.stop()` 與 `<form>` planned navigation 取消（含 `notify_browser = false` 防迴圈） | `cargo test -p dom_js --test it screen::`（6 passed） |
| DedicatedWorker 未取消 `reportError()` 轉送 owner 與 `preventDefault()` 抑制；SharedWorker `reportError()` 不外溢 | `cargo test -p dom_js --test it worker::report_error`（1 passed） |
| 端對端視窗縮放（`window` → `visualViewport` `resize`）、`<iframe>` 縮放與 viewport 捲動事件順序、同行程 `window.stop()` 隔離兄弟 `<iframe>` 與中止 parser、以及 3 個真實 OS renderer 行程之跨行程 OOPIF `window.stop()` 隔離兄弟並觸及遠端子孫 `local_root` | `cargo test -p shell --test it window_apis::`（4 passed） |
| 上游 WPT（第 1 階段）：新納管 8 支（`html/webappapis/scripting/reporterror.any.js`、`reporterror-cross-realm-method.html`、`reporterror-in-detached-window-crash.html`、`screen-orientation/idlharness.window.js`、`lock-bad-argument.html`、`non-fully-active.html`、`orientation-reading.html`、`unlock.html`）；刪除 10 份全數轉綠之既有 `.ini`，自 `tests/wpt/metadata/css/cssom-view/idlharness.html.ini` 移除 22 項已通過失敗，並為 3 份 `requestFullscreen` 相關 `screen-orientation/*.ini` 補上說明 | `python scripts/test.py wpt`（50 tests，691 checks：641 subtests、50 tests，Expected 691、Unexpected 0） |
| 上游 WPT（第 2 階段）：新納管 15 支未縮放自動化 `visual-viewport/*.html`（零 `.ini`／零 `expected: FAIL`；註明排除 `-manual.html`、3 支 touch pinch-zoom 測試，以及因缺少 `window.resizeTo()` 殘留 popup 導致後續 `rAF` 停滯的 `resize-event-order.html`）；刪除 7 份全數轉綠之既有 `.ini`（`form-submit-and-window-stop.html.ini`、`cross-document-nav-stop.html.ini`、`cross-document-traversal-stop.html.ini`、`same-document-nav-stop.html.ini`、`same-document-traversal-stop.html.ini`、`aborted-parser.window.js.ini`、`xhr/open-after-stop.window.js.ini`）；自 `tests/wpt/metadata/css/cssom-view/idlharness.html.ini` 移除全部 28 項已通過之 `VisualViewport` 失敗並更新 `tests/wpt/metadata/xhr/abort-after-stop.window.js.ini` 註解 | `python scripts/test.py wpt` 跑 `visual-viewport/`、`abort-document-window-stop.sub.window.js`、`form-submit-and-window-stop.html`、`overlapping-navigations-and-traversals/`、`css/cssom-view/`、`aborted-parser.window.js`、`xhr/abort-after-stop.window.js`、`xhr/open-after-stop.window.js`（2552 checks：2264 subtests、288 tests，2544 expected［含 1 筆既有 intermittent］、3 skipped；25 支第 2 階段目標測試全數 0 unexpected） |

## 做過的檢查

### 實作期間發現並修正的問題

- **第 1 階段**：
  - `window.reportError.call(otherWindow, err)` 初版雖派發於 `otherWindow`，但仍在呼叫端 V8 context 建立 wrapper，導致 `event instanceof otherWindow.ErrorEvent` 為 `false`（由 `dom_js` `screen::report_error_semantics_cross_realm_reentrancy_and_detached` 抓到）；改為先於呼叫端 context 擷取 `v8::Exception::create_message()` 與來源位置，再進入 `global.get_creation_context(scope)` 呼叫 `report()`（`report_value()` 亦同步加上相同切換）。
  - `reportError()` 依 `html/webappapis/scripting/reporterror.any.js` 不得觸發傳入物件的 `name`、`message`、`fileName`、`lineNumber` 或 `toString` getter，改直接讀取 `message.get(scope)`。
  - `winit` 的 video mode `bit_depth()` 在 8-bit RGBA 顯示器常回報 `32`，依 `css/cssom-view/Screen-pixelDepth-Screen-colorDepth001.html` 與 Chromium 慣例，於 `protocol::renderer::normalize_screen_color_depth()` 將 `0`、`32` 及超出 `u8` 範圍的值正規化為 `24`。
  - `screen-orientation/non-fully-active.html` 要求非 fully active 文件呼叫 `lock()` 時 reject `InvalidStateError`、呼叫 `unlock()` 時同步拋出 `InvalidStateError`，已於 `crates/dom_api/src/screen.rs` 以 `history::is_fully_active()` 補齊。
- **第 2 階段**：
  - HTML `window.stop()` 不得中止 `FrameLoadType::BackForward` 歷史遍歷（由 `cross-document-traversal-stop.html` 與 `same-document-traversal-stop.html` 驗證），因此 `WebContents::stop_loading_subtree()` 區分 `stop_traversals` 參數：`window.stop()` 傳 `false`（經 `FrameTree::take_non_traversal_navigation()`），整頁 `WebContents::stop_loading()` 維持 `true`。
  - `window.stop()` 須取消已排入佇列但尚未執行之 `<form>` planned navigation（由 `form-submit-and-window-stop.html` 驗證），於 `DocumentData` 加入單調 `stop_generation`（`wrapping_add(1)`）並於 `FormAssociation::take_form_planned_navigation()` 比對。
  - `FrameClient::stop_loading(token)` 改於同步呼叫 `abort_for_navigation()` 之前送出，確保 `readystatechange` handler 內新發起的導覽在 FIFO 通道上排在 `StopLoading` 之後。
  - `visual-viewport/viewport-scrollbars-cause-resize-in-iframe.html` 初次執行抓到在 `onload` 內於首個 frame 前查詢 `iframe.contentWindow.visualViewport.width` 會誤將 `0×0 -> 300×150` 記為一次 `resize`；新增 `FrameView::child_viewport_initialized` 與 `record_child_viewport_change()` 抑制首次初始化，同時保留 `display: none` `<iframe>` 顯示時的 `resize` 通知（`viewport-resize-event-on-iframe-show.html`），重測 `visual-viewport/` 15/15 通過。
  - 大範圍 `css/cssom-view/` 回歸掃描中 `css/cssom-view/MediaQueryList-addListener-handleEvent.html` 單獨重跑仍出現 2 項既有跨 realm `handleEvent` `TypeError` 失敗（源自未改動的 `crates/dom_js/src/listeners.rs:1404`），另見 2 筆無關之既有 `.ini` unexpected-pass（`scrollIntoView-fixed-outside-of-viewport.html`、`cross-document-nav-same-document-traversal.html`）與 1 筆既有平行排程失敗（`cross-document-traversal-cross-document-nav.html`），均維持不動。

### Mutation test（合計 38/38 caught）

兩份暫存 spec（`mutate-stage1.toml` 與 `mutate-stage2.toml`）均已於完成後刪除，並確認 `target/mutate/originals` 不存在。

- **第 1 階段（2026-12-11，`mutate-stage1.toml`，19/19 caught，10m21s）**：
  - `crates/protocol/src/renderer.rs`（`protocol --lib -- screen_info`）：`protocol_screen_info_allows_non_finite_coord`（6 s）、`protocol_screen_info_allows_negative_extent`（4 s）、`protocol_screen_info_keeps_zero_color_depth`（4 s）、`protocol_screen_info_portrait_includes_square`（4 s）、`protocol_normalize_color_depth_keeps_32`（4 s）。
  - `crates/renderer/src/frame_view.rs`（`renderer --lib -- screen_orientation`）：`renderer_effective_portrait_skips_screen_info`（25 s）、`renderer_effective_portrait_skips_window_rect`（9 s）、`renderer_advance_portrait_fires_on_initial`（10 s）、`renderer_advance_portrait_clears_on_none`（10 s）。
  - `crates/dom_js/src/window.rs`、`crates/dom_js/src/listeners.rs`（`dom_js --test it -- screen::report_error`）：`dom_js_report_error_skips_missing_arg_check`（91 s）、`dom_js_report_error_skips_receiver_check`（76 s）、`dom_js_report_explicit_error_invokes_tostring`（83 s）、`dom_js_report_explicit_error_uses_caller_context`（74 s）。
  - `crates/dom_api/src/screen.rs`（`dom_js --test it -- screen::*`）：`dom_api_screen_skips_screen_info`（85 s）、`dom_api_screen_skips_window_screen_rect`（26 s）、`dom_api_orientation_lock_skips_enum_check`（28 s）、`dom_api_orientation_lock_skips_fully_active_check`（23 s）、`dom_api_orientation_unlock_skips_fully_active_check`（24 s）、`dom_api_bar_prop_always_visible`（24 s）。
- **第 2 階段（2026-12-11，`mutate-stage2.toml`，19/19 caught，38m27s 含 feature 切換 baseline 重編）**：
  - `crates/browser/src/frame_tree.rs`（`browser --lib -- subtree_and_non_traversal_navigation`）：`browser_subtree_skips_descendants`（10 s）、`browser_subtree_returns_unknown_node`（9 s）、`browser_take_non_traversal_drops_back_forward`（9 s）。
  - `crates/renderer/src/frame_view.rs`（`renderer --lib -- root_viewport_resize_ignores_initial_and_unchanged_sizes`）：`renderer_root_resize_fires_on_initial`（10 s）、`renderer_root_resize_fires_on_same_size`（10 s）、`renderer_root_resize_records_zero_initial`（10 s）、`renderer_child_viewport_change_fires_on_first`（10 s）、`renderer_child_viewport_change_ignores_equal_size`（10 s）。
  - `crates/dom_js/src/engine.rs`（`dom_js --test it -- screen::visual_viewport_metrics`）：`dom_js_scroll_skips_visual_viewport`（178 s）、`dom_js_resize_skips_visual_viewport`（173 s）。
  - `crates/dom_api/src/screen.rs`（`dom_js --test it -- screen::visual_viewport_metrics`）：`dom_api_visual_viewport_width_returns_zero`（183 s）、`dom_api_visual_viewport_height_returns_zero`（24 s）、`dom_api_visual_viewport_scale_returns_zero_when_active`（24 s）、`dom_api_visual_viewport_scale_returns_one_when_detached`（24 s）。
  - `crates/dom_api/src/frame_ops.rs`（`dom_js --test it -- screen::window_stop_scopes`）：`dom_api_stop_skips_clearing_navigation`（110 s）、`dom_api_stop_skips_bumping_stop_generation`（189 s）、`dom_api_stop_skips_notifying_browser`（181 s）、`dom_api_stop_echoes_on_remote_stop`（112 s）。
  - `crates/dom/src/form.rs`（`dom_js --test it -- screen::window_stop_scopes`）：`dom_form_ignores_stop_generation_mismatch`（32 s）。

### 靜態與全區檢查（2026-12-11，Windows 11）

- **第 1 階段（commit `5918ee92` 前）**：`python scripts/sanity.py` 7/7 通過（627 docs）；`cargo fmt --check` 通過（0 CRLF）；`cargo clippy --workspace --all-targets -- -D warnings` 0 warnings（1m09s）；`cargo test --workspace --no-fail-fast` 68 suites，7152 passed / 1 failed / 3 ignored（11m10s；既有平行取樣抖動 `automation_pipe::the_profiler_samples_the_pages_script` `[20501, 5397]`，單獨重跑 1 passed，3.60s）。
- **第 2 階段（收尾）**：`rustfmt --edition 2024` 與 `cargo fmt --check` 通過（0 diff，所有異動檔案 0 CRLF）；`python scripts/sanity.py` 7/7 通過（含 627 docs）；`cargo clippy --workspace --all-targets -- -D warnings` 0 clippy warnings（1m 04s）；`cargo test --workspace --no-fail-fast` 68 suites，7160 passed / 1 failed / 3 ignored（9m 57s）；唯一失敗為 Windows 平行負載下的時序抖動 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`（`10.2169608s`），單獨重跑 `cargo test -p shell --test it automation_pipe::a_client_not_reading_doesnt_hold_machopo_up -- --exact` 通過（1 passed，2.10s）。
- **視窗層備註**：第 1 階段觸及 `crates/shell/src/window.rs`（新增 `sync_screen_info()` 讀取 `current_monitor()` 並以 `(MonitorHandle, scale.to_bits())` 去重）；尚未於本機桌面彈出真視窗執行 `python scripts/test.py scenarios --window`，相關限制已記於 `docs/test-gaps.md`。
- **GC 檢查提醒**：本 RFC 新增 `dom::Screen`、`dom::BarProp` 與 `Window`／`EventTargetImpl`／`DocumentData`／`FormAssociation` 欄位，merge 回 `main` 後須於 CI 手動觸發 `nightly.yml` 驗證 GC。
